use intclip_core::{
    BackgroundHost, BackgroundProgress, FilesystemMediaStorage, InMemorySecretStore,
    NullMuxerBackend, PlatformServices,
};
use intclip_engine::{Engine, EngineLaunchConfig};
use serde_json::json;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct RecordingBackground {
    keep_alive_calls: Mutex<Vec<bool>>,
    progress_updates: Mutex<Vec<usize>>,
}

impl BackgroundHost for RecordingBackground {
    fn on_queue_progress(&self, progress: &BackgroundProgress) {
        self.progress_updates
            .lock()
            .unwrap()
            .push(progress.active_jobs + progress.queued_jobs);
    }

    fn keep_alive(&self, active: bool) {
        self.keep_alive_calls.lock().unwrap().push(active);
    }
}

#[test]
fn embedded_engine_runs_in_process_with_custom_platform_services() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("intclip-embed-api-{nanos}"));
    let data_dir = root.join("data");
    let out_dir = root.join("downloads");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let recorder = Arc::new(RecordingBackground::default());
    let platform = PlatformServices {
        secrets: Arc::new(InMemorySecretStore::new()),
        storage: Arc::new(FilesystemMediaStorage::new(out_dir.clone())),
        muxer: Arc::new(NullMuxerBackend),
        background: Arc::clone(&recorder) as Arc<dyn BackgroundHost>,
    };

    let engine = Engine::open(EngineLaunchConfig {
        data_dir: data_dir.clone(),
        default_output_dir: out_dir.clone(),
        legacy_dir: None,
        platform: Some(platform),
    })
    .unwrap();

    let health = engine.health();
    assert_eq!(health["ok"], true);
    assert_eq!(health["muxerBackend"], "none");
    assert_eq!(engine.job_count(), 0);

    let events = engine.subscribe_events();
    let initial_snapshot = events.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(initial_snapshot.contains(r#""jobs":[]"#));

    let updated = engine
        .update_settings(&json!({ "maxConcurrentJobs": 4, "embedMetadata": true }))
        .unwrap();
    assert_eq!(updated["maxConcurrentJobs"], 4);
    assert_eq!(updated["embedMetadata"], true);

    let auth_res = engine
        .set_proxy_auth(&json!({ "username": "alice", "password": "secret" }))
        .unwrap();
    assert_eq!(auth_res["proxyAuthConfigured"], true);
    assert_eq!(engine.settings()["proxyAuthConfigured"], true);

    let dup = engine
        .find_duplicates(&json!({ "urls": ["https://example.test/video.m3u8"] }))
        .unwrap();
    assert_eq!(dup["duplicates"].as_array().unwrap().len(), 0);

    engine.pause_all_active();
    let _ = fs::remove_dir_all(&root);
}
