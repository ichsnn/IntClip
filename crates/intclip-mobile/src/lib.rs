//! IntClip Mobile (Tauri v2) — embeds `intclip-engine` in-process and bridges
//! Android/iOS platform services, Share Sheet URL capture, and the isolated
//! Privacy Media Browser (`intclip-shields`).

pub mod browser;
pub mod platform_bridge;

use browser::{BrowserSnapshot, MobileBrowserState, PreparedNavigation};
use intclip_core::{SecretCredential, SecretStore};
use intclip_engine::{Engine, EngineLaunchConfig};
use intclip_shields::{
    BlockDecision, DetectedStream, ProxyEnforcementConfig, ResourceType,
    STREAM_SNIFFER_USER_SCRIPT, WEBRTC_GUARD_JS,
};
use platform_bridge::{
    MOBILE_PROXY_CREDENTIAL_KEY, MobileBackgroundHost, MobileSecretStore, SharedUrlInbox,
    build_mobile_platform_services,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager, State};

#[derive(Clone)]
pub struct MobileAppState {
    pub engine: Arc<Mutex<Option<Engine>>>,
    pub secrets: Arc<MobileSecretStore>,
    pub background: Arc<MobileBackgroundHost>,
    pub shared_urls: Arc<SharedUrlInbox>,
    pub browser: Arc<MobileBrowserState>,
}

impl Default for MobileAppState {
    fn default() -> Self {
        Self::new()
    }
}

impl MobileAppState {
    pub fn new() -> Self {
        Self {
            engine: Arc::new(Mutex::new(None)),
            secrets: Arc::new(MobileSecretStore::new()),
            background: Arc::new(MobileBackgroundHost::new()),
            shared_urls: Arc::new(SharedUrlInbox::default()),
            browser: Arc::new(MobileBrowserState::new()),
        }
    }

    pub fn open_engine(
        &self,
        data_dir: PathBuf,
        default_output_dir: PathBuf,
    ) -> Result<Engine, String> {
        let mut guard = self.engine.lock().unwrap();
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let platform = build_mobile_platform_services(
            default_output_dir.clone(),
            Arc::clone(&self.secrets),
            Arc::clone(&self.background),
        );
        let engine = Engine::open(EngineLaunchConfig {
            data_dir,
            default_output_dir,
            legacy_dir: None,
            platform: Some(platform),
        })?;
        *guard = Some(engine.clone());
        Ok(engine)
    }

    pub fn get_engine(&self) -> Result<Engine, String> {
        self.engine
            .lock()
            .unwrap()
            .as_ref()
            .cloned()
            .ok_or_else(|| "Engine has not been initialized yet.".to_owned())
    }
}

fn mobile_paths(app: &tauri::AppHandle) -> (PathBuf, PathBuf) {
    let data_dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("IntClipMobileData"));
    let output_dir = app
        .path()
        .download_dir()
        .map(|d| d.join("IntClip"))
        .unwrap_or_else(|_| data_dir.join("downloads"));
    (data_dir, output_dir)
}

fn sync_proxy_secret_to_engine(engine: &Engine, cred: Option<&SecretCredential>) {
    let payload = match cred {
        Some(c) => json!({ "username": c.username, "password": c.secret }),
        None => json!({ "clear": true }),
    };
    let _ = engine.set_proxy_auth(&payload);
}

#[tauri::command]
async fn mobile_init(app: tauri::AppHandle, state: State<'_, MobileAppState>) -> Result<Value, String> {
    let already_open = state.engine.lock().unwrap().is_some();
    let (data_dir, output_dir) = mobile_paths(&app);
    let engine = state.open_engine(data_dir, output_dir)?;

    if !already_open {
        if let Ok(Some(cred)) = state.secrets.read_secret(MOBILE_PROXY_CREDENTIAL_KEY) {
            sync_proxy_secret_to_engine(&engine, Some(&cred));
        }
        let app_ev = app.clone();
        let app_term = app.clone();
        state.background.set_callbacks(
            Arc::new(move |prog| {
                let _ = app_ev.emit(
                    "intclip-background-progress",
                    json!({
                        "activeJobs": prog.active_jobs,
                        "queuedJobs": prog.queued_jobs,
                        "aggregatePercent": prog.aggregate_percent,
                        "aggregateSpeedBytesPerSec": prog.aggregate_speed_bytes_per_sec,
                        "activeTitle": prog.active_title
                    }),
                );
            }),
            Arc::new(move |ev| {
                let _ = app_term.emit("intclip-job-terminal", ev);
            }),
        );

        let rx = engine.subscribe_events();
        let app_jobs = app.clone();
        std::thread::spawn(move || {
            while let Ok(raw) = rx.recv() {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    let _ = app_jobs.emit("intclip-jobs-updated", val);
                }
            }
        });
    }

    Ok(json!({
        "health": engine.health(),
        "settings": engine.settings(),
        "jobs": engine.jobs_snapshot()["jobs"],
        "sharedUrl": state.shared_urls.take(),
        "browser": state.browser.snapshot()
    }))
}

#[tauri::command]
async fn engine_health(state: State<'_, MobileAppState>) -> Result<Value, String> {
    Ok(state.get_engine()?.health())
}

#[tauri::command]
async fn engine_jobs(state: State<'_, MobileAppState>) -> Result<Value, String> {
    Ok(state.get_engine()?.jobs_snapshot())
}

#[tauri::command]
async fn engine_settings(state: State<'_, MobileAppState>) -> Result<Value, String> {
    Ok(state.get_engine()?.settings())
}

#[tauri::command]
async fn engine_update_settings(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    let engine = state.get_engine()?;
    engine.update_settings(&payload).map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_inspect_qualities(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    let engine = state.get_engine()?;
    tauri::async_runtime::spawn_blocking(move || {
        engine.inspect_qualities(&payload).map_err(|(_, msg)| msg)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn engine_start_download(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    let engine = state.get_engine()?;
    engine.start_download(&payload).map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_pause_job(state: State<'_, MobileAppState>, id: String) -> Result<Value, String> {
    state.get_engine()?.pause_job(&id).map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_resume_job(
    state: State<'_, MobileAppState>,
    id: String,
    payload: Option<Value>,
) -> Result<Value, String> {
    state
        .get_engine()?
        .resume_job(&id, &payload.unwrap_or_else(|| json!({})))
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_cancel_job(state: State<'_, MobileAppState>, id: String) -> Result<Value, String> {
    state.get_engine()?.cancel_job(&id).map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_retry_job(
    state: State<'_, MobileAppState>,
    id: String,
    payload: Option<Value>,
) -> Result<Value, String> {
    state
        .get_engine()?
        .retry_job(&id, &payload.unwrap_or_else(|| json!({})))
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_delete_job(
    state: State<'_, MobileAppState>,
    id: String,
    delete_file: Option<bool>,
) -> Result<Value, String> {
    state
        .get_engine()?
        .delete_job(&id, delete_file.unwrap_or(false))
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_update_group(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    state
        .get_engine()?
        .update_jobs_group(&payload)
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_find_duplicates(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    state
        .get_engine()?
        .find_duplicates(&payload)
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_move_top(state: State<'_, MobileAppState>, id: String) -> Result<Value, String> {
    state
        .get_engine()?
        .move_job_to_top(&id)
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_reorder_queue(
    state: State<'_, MobileAppState>,
    payload: Value,
) -> Result<Value, String> {
    state
        .get_engine()?
        .reorder_queue(&payload)
        .map_err(|(_, msg)| msg)
}

#[tauri::command]
async fn engine_clear_partial_cache(state: State<'_, MobileAppState>) -> Result<Value, String> {
    Ok(state.get_engine()?.clear_partial_cache())
}

#[tauri::command]
async fn take_shared_url(state: State<'_, MobileAppState>) -> Result<Option<String>, String> {
    Ok(state.shared_urls.take())
}

#[tauri::command]
async fn submit_shared_url(
    app: tauri::AppHandle,
    state: State<'_, MobileAppState>,
    url: String,
) -> Result<String, String> {
    let clean = state.shared_urls.push(&url)?;
    let _ = app.emit("intclip-shared-url", json!({ "url": clean }));
    Ok(clean)
}

#[tauri::command]
async fn get_proxy_auth_status(state: State<'_, MobileAppState>) -> Result<Value, String> {
    let cred = state.secrets.read_secret(MOBILE_PROXY_CREDENTIAL_KEY)?;
    Ok(json!({
        "hasCredentials": cred.is_some(),
        "username": cred.map(|c| c.username)
    }))
}

#[tauri::command]
async fn save_proxy_credentials(
    state: State<'_, MobileAppState>,
    username: String,
    password: String,
) -> Result<Value, String> {
    let trimmed = username.trim();
    if trimmed.is_empty() || password.is_empty() {
        return Err("Both proxy username and password are required.".into());
    }
    let cred = SecretCredential {
        username: trimmed.to_owned(),
        secret: password,
    };
    state.secrets.write_secret(MOBILE_PROXY_CREDENTIAL_KEY, &cred)?;
    if let Ok(engine) = state.get_engine() {
        sync_proxy_secret_to_engine(&engine, Some(&cred));
    }
    Ok(json!({ "hasCredentials": true, "username": cred.username }))
}

#[tauri::command]
async fn clear_proxy_credentials(state: State<'_, MobileAppState>) -> Result<Value, String> {
    state.secrets.delete_secret(MOBILE_PROXY_CREDENTIAL_KEY)?;
    if let Ok(engine) = state.get_engine() {
        sync_proxy_secret_to_engine(&engine, None);
    }
    Ok(json!({ "hasCredentials": false, "username": Value::Null }))
}

#[tauri::command]
async fn browser_get_state(state: State<'_, MobileAppState>) -> Result<BrowserSnapshot, String> {
    Ok(state.browser.snapshot())
}

#[tauri::command]
async fn browser_prepare_navigation(
    state: State<'_, MobileAppState>,
    url: String,
    is_new_window: Option<bool>,
    use_proxy: Option<bool>,
    webview_proxy_supported: Option<bool>,
) -> Result<PreparedNavigation, String> {
    let proxy_url = state
        .get_engine()
        .ok()
        .and_then(|e| e.settings()["proxyUrl"].as_str().map(str::to_owned));
    let cfg = ProxyEnforcementConfig {
        use_proxy: use_proxy.unwrap_or(false),
        proxy_url,
        webview_proxy_supported: webview_proxy_supported.unwrap_or(true),
    };
    Ok(state
        .browser
        .prepare_navigation(&url, is_new_window.unwrap_or(false), &cfg))
}

#[tauri::command]
async fn browser_evaluate_subresource(
    state: State<'_, MobileAppState>,
    url: String,
    resource_type: ResourceType,
) -> Result<BlockDecision, String> {
    Ok(state.browser.evaluate_subresource(&url, resource_type))
}

#[tauri::command]
async fn browser_record_detected_stream(
    state: State<'_, MobileAppState>,
    url: String,
    content_type: Option<String>,
    content_length: Option<u64>,
    page_title: Option<String>,
    headers: Option<HashMap<String, String>>,
) -> Result<Option<DetectedStream>, String> {
    Ok(state.browser.record_detected_stream(
        &url,
        content_type.as_deref(),
        content_length,
        page_title.as_deref(),
        headers.unwrap_or_default(),
    ))
}

#[tauri::command]
async fn browser_get_detected_streams(
    state: State<'_, MobileAppState>,
) -> Result<Vec<DetectedStream>, String> {
    Ok(state.browser.get_detected_streams())
}

#[tauri::command]
async fn browser_toggle_site_shields(
    state: State<'_, MobileAppState>,
    host: String,
    enabled: bool,
) -> Result<BrowserSnapshot, String> {
    Ok(state.browser.toggle_site_shields(&host, enabled))
}

#[tauri::command]
async fn browser_set_global_shields(
    state: State<'_, MobileAppState>,
    enabled: bool,
) -> Result<BrowserSnapshot, String> {
    Ok(state.browser.set_global_shields(enabled))
}

#[tauri::command]
async fn browser_burn_session(state: State<'_, MobileAppState>) -> Result<BrowserSnapshot, String> {
    Ok(state.browser.burn_session())
}

#[tauri::command]
async fn browser_export_ios_content_rules(state: State<'_, MobileAppState>) -> Result<String, String> {
    Ok(state.browser.export_ios_content_rules())
}

#[tauri::command]
async fn browser_isolation_scripts() -> Result<Value, String> {
    Ok(json!({
        "webrtcGuard": WEBRTC_GUARD_JS,
        "streamSniffer": STREAM_SNIFFER_USER_SCRIPT
    }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(MobileAppState::new())
        .invoke_handler(tauri::generate_handler![
            mobile_init,
            engine_health,
            engine_jobs,
            engine_settings,
            engine_update_settings,
            engine_inspect_qualities,
            engine_start_download,
            engine_pause_job,
            engine_resume_job,
            engine_cancel_job,
            engine_retry_job,
            engine_delete_job,
            engine_update_group,
            engine_find_duplicates,
            engine_move_top,
            engine_reorder_queue,
            engine_clear_partial_cache,
            take_shared_url,
            submit_shared_url,
            get_proxy_auth_status,
            save_proxy_credentials,
            clear_proxy_credentials,
            browser_get_state,
            browser_prepare_navigation,
            browser_evaluate_subresource,
            browser_record_detected_stream,
            browser_get_detected_streams,
            browser_toggle_site_shields,
            browser_set_global_shields,
            browser_burn_session,
            browser_export_ios_content_rules,
            browser_isolation_scripts
        ])
        .run(tauri::generate_context!())
        .expect("error while running IntClip Mobile");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_mobile_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("intclip-mobile-{label}-{nanos}"))
    }

    #[test]
    fn mobile_app_state_embeds_engine_in_process_and_streams_events() {
        let root = temp_mobile_dir("engine");
        let data_dir = root.join("data");
        let out_dir = root.join("downloads");
        let state = MobileAppState::new();
        let engine = state.open_engine(data_dir, out_dir).unwrap();

        assert_eq!(engine.health()["ok"], true);
        assert!(!state.background.is_keep_alive_active());

        let events = engine.subscribe_events();
        let snap = events.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(snap.contains(r#""jobs":[]"#));

        let updated = engine
            .update_settings(&json!({ "maxConcurrentJobs": 3 }))
            .unwrap();
        assert_eq!(updated["maxConcurrentJobs"], 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn share_sheet_inbox_and_mobile_proxy_secrets_roundtrip() {
        let state = MobileAppState::new();
        assert!(state.shared_urls.push("javascript:alert(1)").is_err());
        assert!(state
            .shared_urls
            .push("https://user:pass@example.com/v.m3u8")
            .is_err());
        let saved = state
            .shared_urls
            .push("  https://example.com/live/master.m3u8  ")
            .unwrap();
        assert_eq!(saved, "https://example.com/live/master.m3u8");
        assert_eq!(
            state.shared_urls.take().as_deref(),
            Some("https://example.com/live/master.m3u8")
        );
        assert_eq!(state.shared_urls.take(), None);

        // Proxy secrets roundtrip through MobileSecretStore.
        let cred = SecretCredential {
            username: "mobileuser".into(),
            secret: "mobilepass".into(),
        };
        state
            .secrets
            .write_secret(MOBILE_PROXY_CREDENTIAL_KEY, &cred)
            .unwrap();
        assert_eq!(
            state.secrets.read_secret(MOBILE_PROXY_CREDENTIAL_KEY).unwrap(),
            Some(cred)
        );
        state
            .secrets
            .delete_secret(MOBILE_PROXY_CREDENTIAL_KEY)
            .unwrap();
        assert_eq!(
            state.secrets.read_secret(MOBILE_PROXY_CREDENTIAL_KEY).unwrap(),
            None
        );

        // Fail-closed HTTP client rejects proxy mode without URL.
        assert!(platform_bridge::build_mobile_http_client(true, None).is_err());
        assert!(platform_bridge::build_mobile_http_client(false, None).is_ok());
    }

    #[test]
    fn mobile_browser_shields_stream_sniffer_proxy_fail_closed_and_burn() {
        let browser = MobileBrowserState::new();

        // Fail-closed when proxy mode is enabled on unsupported WebView.
        let blocked_proxy = browser.prepare_navigation(
            "https://example.com/watch",
            false,
            &ProxyEnforcementConfig {
                use_proxy: true,
                proxy_url: Some("socks5h://127.0.0.1:9050".into()),
                webview_proxy_supported: false,
            },
        );
        assert!(!blocked_proxy.allowed);
        assert!(blocked_proxy.reason.unwrap().contains("blocked"));

        // Valid navigation strips tracking parameters & generates cosmetic CSS.
        let nav = browser.prepare_navigation(
            "https://example.com/watch?v=42&utm_source=x&fbclid=y",
            false,
            &ProxyEnforcementConfig {
                use_proxy: false,
                proxy_url: None,
                webview_proxy_supported: true,
            },
        );
        assert!(nav.allowed);
        assert_eq!(nav.sanitized_url.as_deref(), Some("https://example.com/watch?v=42"));
        assert!(nav.cosmetic_css.contains(".ad-banner"));

        // Blocks third-party tracker & pop-up / intent:// redirect.
        assert!(browser
            .evaluate_subresource(
                "https://www.google-analytics.com/analytics.js",
                ResourceType::Script
            )
            .blocked);
        assert!(!browser
            .prepare_navigation(
                "https://pop.example.com/ad",
                true,
                &ProxyEnforcementConfig {
                    use_proxy: false,
                    proxy_url: None,
                    webview_proxy_supported: true,
                }
            )
            .allowed);
        assert!(!browser
            .prepare_navigation(
                "intent://scan/#Intent;end",
                false,
                &ProxyEnforcementConfig {
                    use_proxy: false,
                    proxy_url: None,
                    webview_proxy_supported: true,
                }
            )
            .allowed);

        // Captures authorized stream & memory-only headers, then 1-tap Burn wipes everything.
        let mut headers = HashMap::new();
        headers.insert("Referer".into(), "https://example.com/watch?v=42".into());
        let stream = browser
            .record_detected_stream(
                "https://cdn.example.com/stream/master.m3u8",
                Some("application/vnd.apple.mpegurl"),
                None,
                Some("Example Stream"),
                headers,
            )
            .unwrap();
        assert_eq!(stream.title.as_deref(), Some("Example Stream"));
        assert_eq!(browser.get_detected_streams().len(), 1);

        let burned = browser.burn_session();
        assert_eq!(burned.current_url, "about:blank");
        assert_eq!(burned.blocked_count, 0);
        assert!(burned.detected_streams.is_empty());
        assert!(!burned.can_go_back);
    }
}
