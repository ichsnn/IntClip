//! Cross-platform trait boundaries isolating OS-specific integrations
//! (secret storage, media export, muxer backend, and background lifecycle)
//! from the shared Rust download engine.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Stored proxy or session credential pair kept out of plain config files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretCredential {
    pub username: String,
    pub secret: String,
}

/// Platform secret storage boundary (Windows Credential Manager, Android Keystore,
/// iOS Keychain, or in-memory store for tests).
pub trait SecretStore: Send + Sync {
    fn read_secret(&self, key: &str) -> Result<Option<SecretCredential>, String>;
    fn write_secret(&self, key: &str, cred: &SecretCredential) -> Result<(), String>;
    fn delete_secret(&self, key: &str) -> Result<(), String>;
}

/// Thread-safe in-memory [`SecretStore`] for headless tests and non-persistent runs.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    entries: Mutex<HashMap<String, SecretCredential>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for InMemorySecretStore {
    fn read_secret(&self, key: &str) -> Result<Option<SecretCredential>, String> {
        let guard = self
            .entries
            .lock()
            .map_err(|_| "Secret store lock poisoned.".to_owned())?;
        Ok(guard.get(key).cloned())
    }

    fn write_secret(&self, key: &str, cred: &SecretCredential) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "Secret store lock poisoned.".to_owned())?;
        guard.insert(key.to_owned(), cred.clone());
        Ok(())
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| "Secret store lock poisoned.".to_owned())?;
        guard.remove(key);
        Ok(())
    }
}

/// Logical destination bucket for exported media files (maps to Android MediaStore
/// collections or desktop folders).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCollection {
    Video,
    Audio,
    Download,
}

/// Result of exporting a completed download to platform media storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedMedia {
    pub path: PathBuf,
    pub content_uri: Option<String>,
    pub size_bytes: u64,
}

/// Platform media storage boundary (direct filesystem on desktop, MediaStore on Android,
/// Files/Photos on iOS).
pub trait MediaStorage: Send + Sync {
    fn default_output_dir(&self) -> PathBuf;
    fn export_completed_file(
        &self,
        staged_path: &Path,
        preferred_dir: &Path,
        file_name: &str,
        collection: MediaCollection,
    ) -> Result<ExportedMedia, String>;
    fn delete_exported_file(&self, path: &Path) -> Result<bool, String>;
}

/// Standard filesystem [`MediaStorage`] used on desktop and CLI targets.
#[derive(Debug, Clone)]
pub struct FilesystemMediaStorage {
    default_output_dir: PathBuf,
}

impl FilesystemMediaStorage {
    pub fn new(default_output_dir: PathBuf) -> Self {
        Self { default_output_dir }
    }
}

impl MediaStorage for FilesystemMediaStorage {
    fn default_output_dir(&self) -> PathBuf {
        self.default_output_dir.clone()
    }

    fn export_completed_file(
        &self,
        staged_path: &Path,
        preferred_dir: &Path,
        file_name: &str,
        _collection: MediaCollection,
    ) -> Result<ExportedMedia, String> {
        fs::create_dir_all(preferred_dir)
            .map_err(|e| format!("Failed creating destination folder: {e}"))?;
        let dest = preferred_dir.join(file_name);
        if staged_path != dest {
            if fs::rename(staged_path, &dest).is_err() {
                fs::copy(staged_path, &dest)
                    .map_err(|e| format!("Failed exporting media file: {e}"))?;
                let _ = fs::remove_file(staged_path);
            }
        }
        let size_bytes = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        Ok(ExportedMedia {
            path: dest,
            content_uri: None,
            size_bytes,
        })
    }

    fn delete_exported_file(&self, path: &Path) -> Result<bool, String> {
        if !path.is_file() {
            return Ok(false);
        }
        fs::remove_file(path).map_err(|e| format!("Tidak dapat menghapus file unduhan: {e}"))?;
        Ok(true)
    }
}

/// Capabilities exposed by a platform muxer/transcoder backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxerCapability {
    RemuxMp4,
    ExtractAudio,
    ClipTrim,
    EmbedSubtitles,
    EmbedMetadata,
    Thumbnails,
}

/// Availability and capability snapshot for [`MuxerBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxerStatus {
    pub available: bool,
    pub backend_name: String,
    pub binary_path: Option<PathBuf>,
    pub capabilities: Vec<MuxerCapability>,
}

/// Media muxing/post-processing backend boundary (FFmpeg CLI on desktop,
/// MediaMuxer/native FFmpeg on Android, AVFoundation/libav* on iOS).
pub trait MuxerBackend: Send + Sync {
    fn status(&self) -> MuxerStatus;

    fn supports(&self, cap: MuxerCapability) -> bool {
        let st = self.status();
        st.available && st.capabilities.contains(&cap)
    }
}

/// Placeholder [`MuxerBackend`] reporting no muxer installed.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullMuxerBackend;

impl MuxerBackend for NullMuxerBackend {
    fn status(&self) -> MuxerStatus {
        MuxerStatus {
            available: false,
            backend_name: "none".to_owned(),
            binary_path: None,
            capabilities: Vec::new(),
        }
    }
}

/// Aggregate progress snapshot reported to [`BackgroundHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundProgress {
    pub active_jobs: usize,
    pub queued_jobs: usize,
    pub aggregate_percent: u8,
    pub aggregate_speed_bytes_per_sec: u64,
    pub active_title: Option<String>,
}

/// Terminal state reported to [`BackgroundHost`] when a job finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobTerminalState {
    Completed,
    Failed,
    Cancelled,
}

/// Background execution lifecycle boundary (Desktop tray/notifications, Android
/// Foreground Service, iOS background tasks).
pub trait BackgroundHost: Send + Sync {
    fn on_queue_progress(&self, _progress: &BackgroundProgress) {}
    fn on_job_terminal(
        &self,
        _job_id: &str,
        _title: &str,
        _state: JobTerminalState,
        _detail: Option<&str>,
    ) {
    }
    fn keep_alive(&self, _active: bool) {}
}

/// No-op [`BackgroundHost`] for embedded/headless tests and CLI runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopBackgroundHost;

impl BackgroundHost for NoopBackgroundHost {}

/// Bundle of platform service implementations injected into `intclip-engine`.
#[derive(Clone)]
pub struct PlatformServices {
    pub secrets: Arc<dyn SecretStore>,
    pub storage: Arc<dyn MediaStorage>,
    pub muxer: Arc<dyn MuxerBackend>,
    pub background: Arc<dyn BackgroundHost>,
}

impl PlatformServices {
    pub fn desktop_default(default_output_dir: PathBuf) -> Self {
        Self {
            secrets: Arc::new(InMemorySecretStore::new()),
            storage: Arc::new(FilesystemMediaStorage::new(default_output_dir)),
            muxer: Arc::new(NullMuxerBackend),
            background: Arc::new(NoopBackgroundHost),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn platform_services_are_send_sync_and_in_memory_secrets_roundtrip() {
        assert_send_sync::<PlatformServices>();

        let store = InMemorySecretStore::new();
        assert_eq!(store.read_secret("proxy").unwrap(), None);
        store
            .write_secret(
                "proxy",
                &SecretCredential {
                    username: "alice".into(),
                    secret: "s3cr3t".into(),
                },
            )
            .unwrap();
        assert_eq!(
            store.read_secret("proxy").unwrap(),
            Some(SecretCredential {
                username: "alice".into(),
                secret: "s3cr3t".into(),
            })
        );
        store.delete_secret("proxy").unwrap();
        assert_eq!(store.read_secret("proxy").unwrap(), None);
    }

    #[test]
    fn filesystem_media_storage_exports_and_deletes_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("intclip-core-storage-{nanos}"));
        let stage_dir = root.join("stage");
        let dest_dir = root.join("dest");
        fs::create_dir_all(&stage_dir).unwrap();

        let staged = stage_dir.join("clip.mp4");
        fs::write(&staged, b"media-bytes").unwrap();

        let storage = FilesystemMediaStorage::new(dest_dir.clone());
        assert_eq!(storage.default_output_dir(), dest_dir);

        let exported = storage
            .export_completed_file(&staged, &dest_dir, "clip.mp4", MediaCollection::Video)
            .unwrap();
        assert_eq!(exported.path, dest_dir.join("clip.mp4"));
        assert_eq!(exported.size_bytes, 11);
        assert!(exported.path.is_file());
        assert!(!staged.exists());

        assert!(storage.delete_exported_file(&exported.path).unwrap());
        assert!(!storage.delete_exported_file(&exported.path).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn null_muxer_and_noop_background_behave_cleanly() {
        let services = PlatformServices::desktop_default(PathBuf::from("downloads"));
        assert!(!services.muxer.status().available);
        assert!(!services.muxer.supports(MuxerCapability::RemuxMp4));
        services.background.keep_alive(true);
        services.background.on_queue_progress(&BackgroundProgress {
            active_jobs: 1,
            queued_jobs: 0,
            aggregate_percent: 50,
            aggregate_speed_bytes_per_sec: 1024,
            active_title: Some("Sample".into()),
        });
        services.background.on_job_terminal(
            "job-1",
            "Sample",
            JobTerminalState::Completed,
            None,
        );
    }
}
