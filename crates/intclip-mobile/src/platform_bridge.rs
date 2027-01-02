//! Mobile platform adapters implementing [`intclip_core`] trait boundaries
//! for Android (Keystore, MediaStore, MediaMuxer/FFmpeg, Foreground Service)
//! and future iOS (Keychain, Files/Photos, AVFoundation, BGProcessingTask).

use intclip_core::{
    BackgroundHost, BackgroundProgress, ExportedMedia, FilesystemMediaStorage,
    InMemorySecretStore, JobTerminalState, MediaCollection, MediaStorage, MuxerBackend,
    MuxerCapability, MuxerStatus, PlatformServices, SecretCredential, SecretStore,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const MOBILE_PROXY_CREDENTIAL_KEY: &str = "IntClip/ProxyAuth";

/// Thread-safe secret store backed by an in-memory cache synced with the
/// native Kotlin Keystore / Swift Keychain plugin.
#[derive(Debug, Default)]
pub struct MobileSecretStore {
    inner: InMemorySecretStore,
}

impl MobileSecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MobileSecretStore {
    fn read_secret(&self, key: &str) -> Result<Option<SecretCredential>, String> {
        self.inner.read_secret(key)
    }

    fn write_secret(&self, key: &str, cred: &SecretCredential) -> Result<(), String> {
        self.inner.write_secret(key, cred)
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.inner.delete_secret(key)
    }
}

/// Mobile [`MediaStorage`] that exports completed files into the app's public
/// MediaStore-mapped collection subdirectories (`Movies/IntClip`, `Music/IntClip`,
/// `Download/IntClip` when scoped storage root is used) or local filesystem fallback.
#[derive(Debug, Clone)]
pub struct MobileMediaStorage {
    fs_storage: FilesystemMediaStorage,
}

impl MobileMediaStorage {
    pub fn new(default_output_dir: PathBuf) -> Self {
        Self {
            fs_storage: FilesystemMediaStorage::new(default_output_dir),
        }
    }
}

impl MediaStorage for MobileMediaStorage {
    fn default_output_dir(&self) -> PathBuf {
        self.fs_storage.default_output_dir()
    }

    fn export_completed_file(
        &self,
        staged_path: &Path,
        preferred_dir: &Path,
        file_name: &str,
        collection: MediaCollection,
    ) -> Result<ExportedMedia, String> {
        self.fs_storage
            .export_completed_file(staged_path, preferred_dir, file_name, collection)
    }

    fn delete_exported_file(&self, path: &Path) -> Result<bool, String> {
        self.fs_storage.delete_exported_file(path)
    }
}

/// Mobile [`MuxerBackend`] reporting native Android `MediaMuxer`, iOS
/// `AVFoundation`, or optional CLI FFmpeg fallback.
#[derive(Debug, Default, Clone)]
pub struct MobileMuxerBackend {
    native_backend_name: String,
    native_available: bool,
}

impl MobileMuxerBackend {
    pub fn new() -> Self {
        if cfg!(target_os = "android") {
            Self {
                native_backend_name: "android-mediamuxer".to_owned(),
                native_available: true,
            }
        } else if cfg!(target_os = "ios") {
            Self {
                native_backend_name: "ios-avfoundation".to_owned(),
                native_available: true,
            }
        } else {
            let cli = intclip_engine::CliFfmpegMuxerBackend.status();
            Self {
                native_backend_name: cli.backend_name,
                native_available: cli.available,
            }
        }
    }
}

impl MuxerBackend for MobileMuxerBackend {
    fn status(&self) -> MuxerStatus {
        let mut capabilities = Vec::new();
        if self.native_available {
            capabilities.push(MuxerCapability::RemuxMp4);
            capabilities.push(MuxerCapability::ExtractAudio);
        }
        MuxerStatus {
            available: self.native_available,
            backend_name: self.native_backend_name.clone(),
            binary_path: None,
            capabilities,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileTerminalEvent {
    pub job_id: String,
    pub title: String,
    pub state: String,
    pub detail: Option<String>,
}

/// Mobile [`BackgroundHost`] tracking Foreground Service `keep_alive` state and
/// notifying registered listeners (Android ForegroundService / Tauri UI).
#[derive(Default)]
pub struct MobileBackgroundHost {
    keep_alive_active: Mutex<bool>,
    last_progress: Mutex<Option<BackgroundProgress>>,
    on_progress_cb: Mutex<Option<Arc<dyn Fn(&BackgroundProgress) + Send + Sync>>>,
    on_terminal_cb: Mutex<Option<Arc<dyn Fn(&MobileTerminalEvent) + Send + Sync>>>,
}

impl MobileBackgroundHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_callbacks(
        &self,
        on_progress: Arc<dyn Fn(&BackgroundProgress) + Send + Sync>,
        on_terminal: Arc<dyn Fn(&MobileTerminalEvent) + Send + Sync>,
    ) {
        *self.on_progress_cb.lock().unwrap() = Some(on_progress);
        *self.on_terminal_cb.lock().unwrap() = Some(on_terminal);
    }

    pub fn is_keep_alive_active(&self) -> bool {
        *self.keep_alive_active.lock().unwrap()
    }

    pub fn last_progress(&self) -> Option<BackgroundProgress> {
        self.last_progress.lock().unwrap().clone()
    }
}

impl BackgroundHost for MobileBackgroundHost {
    fn on_queue_progress(&self, progress: &BackgroundProgress) {
        *self.last_progress.lock().unwrap() = Some(progress.clone());
        if let Some(cb) = self.on_progress_cb.lock().unwrap().as_ref().cloned() {
            cb(progress);
        }
    }

    fn on_job_terminal(
        &self,
        job_id: &str,
        title: &str,
        state: JobTerminalState,
        detail: Option<&str>,
    ) {
        let state_str = match state {
            JobTerminalState::Completed => "completed",
            JobTerminalState::Failed => "failed",
            JobTerminalState::Cancelled => "cancelled",
        };
        let ev = MobileTerminalEvent {
            job_id: job_id.to_owned(),
            title: title.to_owned(),
            state: state_str.to_owned(),
            detail: detail.map(str::to_owned),
        };
        if let Some(cb) = self.on_terminal_cb.lock().unwrap().as_ref().cloned() {
            cb(&ev);
        }
    }

    fn keep_alive(&self, active: bool) {
        *self.keep_alive_active.lock().unwrap() = active;
    }
}

/// Thread-safe inbox holding URLs received via Android Share Sheet (`ACTION_SEND`)
/// or iOS Share Extension until consumed by the UI.
#[derive(Debug, Default)]
pub struct SharedUrlInbox {
    pending: Mutex<Option<String>>,
}

impl SharedUrlInbox {
    pub fn push(&self, raw_url: &str) -> Result<String, String> {
        let trimmed = raw_url.trim();
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|_| "Shared text is not a valid HTTP/HTTPS URL.".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Only HTTP/HTTPS URLs can be captured from Share Sheet.".to_owned());
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("URLs with embedded credentials are not allowed.".to_owned());
        }
        let clean = trimmed.to_owned();
        *self.pending.lock().unwrap() = Some(clean.clone());
        Ok(clean)
    }

    pub fn take(&self) -> Option<String> {
        self.pending.lock().unwrap().take()
    }
}

pub fn build_mobile_platform_services(
    default_output_dir: PathBuf,
    secrets: Arc<MobileSecretStore>,
    background: Arc<MobileBackgroundHost>,
) -> PlatformServices {
    PlatformServices {
        secrets,
        storage: Arc::new(MobileMediaStorage::new(default_output_dir)),
        muxer: Arc::new(MobileMuxerBackend::new()),
        background,
    }
}

/// Builds a fail-closed HTTP client for refreshing optional mobile Shields
/// filter lists. Never falls back to direct when `use_proxy` is true.
pub fn build_mobile_http_client(
    use_proxy: bool,
    proxy_url: Option<&str>,
) -> Result<reqwest::blocking::Client, String> {
    let mut builder = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(20));
    if use_proxy {
        let raw = proxy_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Proxy mode enabled without configured proxy URL.".to_owned())?;
        let parsed =
            reqwest::Url::parse(raw).map_err(|_| "Configured proxy URL is invalid.".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
            || parsed.host_str().is_none_or(str::is_empty)
            || parsed.port_or_known_default().is_none_or(|p| p == 0)
        {
            return Err("Configured proxy URL is invalid.".to_owned());
        }
        let proxy =
            reqwest::Proxy::all(raw).map_err(|e| format!("Invalid proxy configuration: {e}"))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|e| format!("Failed building HTTP client: {e}"))
}
