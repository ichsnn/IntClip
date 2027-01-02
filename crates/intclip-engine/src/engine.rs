use crate::{direct, postprocess, web};

use intclip_core::{
    BackgroundProgress, ClipRange, CoreError, DEFAULT_AUDIO_SUBFOLDER_NAME,
    DEFAULT_FILENAME_TEMPLATE, DEFAULT_MAX_CONCURRENT_JOBS, DEFAULT_SPEED_LIMIT_KBPS, FifoQueue,
    JobTerminalState, MAX_MAX_CONCURRENT_JOBS, MAX_SPEED_LIMIT_KBPS, MIN_MAX_CONCURRENT_JOBS,
    MuxerBackend, MuxerCapability, MuxerStatus, NetworkRoute, OperationContext, OutputFormat,
    PlatformServices, RoutingConfig, SourceAdapter, SubtitleMode, SubtitleOptions,
    is_valid_filename_template, is_valid_group_id, normalize_audio_track_ids,
    normalize_group_source, normalize_subtitle_languages, normalized_url_hash,
    render_filename_template_with_clip, sanitize_filename_stem, sanitize_group_title,
    sanitize_subfolder_name, unique_output_path, validate_output_dir_override,
};
use intclip_hls::{DownloadRequest, HlsAdapter, HostRateController};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ENGINE_NAME: &str = "IntClip Rust Engine";
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Desktop/CLI [`MuxerBackend`] backed by the resolved `ffmpeg` executable.
#[derive(Debug, Default, Clone, Copy)]
pub struct CliFfmpegMuxerBackend;

impl MuxerBackend for CliFfmpegMuxerBackend {
    fn status(&self) -> MuxerStatus {
        match web::resolve_ffmpeg() {
            Some(resolved) => MuxerStatus {
                available: true,
                backend_name: format!("ffmpeg-cli ({})", resolved.source.as_str()),
                binary_path: Some(resolved.path),
                capabilities: vec![
                    MuxerCapability::RemuxMp4,
                    MuxerCapability::ExtractAudio,
                    MuxerCapability::ClipTrim,
                    MuxerCapability::EmbedSubtitles,
                    MuxerCapability::EmbedMetadata,
                    MuxerCapability::Thumbnails,
                ],
            },
            None => MuxerStatus {
                available: false,
                backend_name: "missing".to_owned(),
                binary_path: None,
                capabilities: Vec::new(),
            },
        }
    }
}

/// Configuration for opening an embeddable [`Engine`] instance.
#[derive(Clone)]
pub struct EngineLaunchConfig {
    pub data_dir: PathBuf,
    pub default_output_dir: PathBuf,
    pub legacy_dir: Option<PathBuf>,
    pub platform: Option<PlatformServices>,
}

/// Embeddable IntClip download engine (in-process API for desktop sidecar,
/// Android Foreground Service, or direct Rust callers).
#[derive(Clone)]
pub struct Engine {
    app: Arc<App>,
}

impl Engine {
    pub fn open(config: EngineLaunchConfig) -> Result<Self, String> {
        let engine_settings = load_engine_config(&config.data_dir, &config.default_output_dir);
        let output_dir = engine_settings.output_dir.clone();
        let job_dir = config.data_dir.join(".jobs");
        fs::create_dir_all(&job_dir)
            .map_err(|e| format!("Failed creating job directory: {e}"))?;
        fs::create_dir_all(&config.data_dir)
            .map_err(|e| format!("Failed creating data directory: {e}"))?;
        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("Failed creating output directory: {e}"))?;
        let legacy_dir = config
            .legacy_dir
            .unwrap_or_else(|| config.data_dir.clone());
        let platform = config.platform.unwrap_or_else(|| {
            let mut services = PlatformServices::desktop_default(config.default_output_dir.clone());
            services.muxer = Arc::new(CliFfmpegMuxerBackend);
            services
        });
        let app = load_app_with_platform(
            config.data_dir,
            job_dir,
            config.default_output_dir,
            engine_settings,
            &legacy_dir,
            platform,
        )
        .map_err(|e| format!("Failed loading engine state: {e}"))?;
        Ok(Self { app: Arc::new(app) })
    }

    pub(crate) fn app(&self) -> &Arc<App> {
        &self.app
    }

    pub fn health(&self) -> Value {
        self.app.health_snapshot()
    }

    pub fn settings(&self) -> Value {
        self.app.settings_snapshot()
    }

    pub fn update_settings(&self, payload: &Value) -> Result<Value, (u16, String)> {
        apply_settings_update(&self.app, payload)
    }

    pub fn set_proxy_auth(&self, payload: &Value) -> Result<Value, (u16, String)> {
        update_proxy_auth_inner(&self.app, payload)
    }

    pub fn jobs_snapshot(&self) -> Value {
        self.app.jobs_snapshot()
    }

    pub fn job(&self, id: &str) -> Option<Value> {
        if !valid_id(id) {
            return None;
        }
        let output_dir = self.app.output_dir();
        let positions = self.app.queue_positions();
        let j = self.app.jobs.lock().unwrap().get(id).cloned()?;
        let mut pub_j = public_job(&j, &output_dir);
        pub_j["queuePosition"] = json!(positions.get(id).copied());
        Some(pub_j)
    }

    /// Subscribe to live JSON snapshots (`{"jobs": [...]}`) whenever job state changes.
    pub fn subscribe_events(&self) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        let app = Arc::clone(&self.app);
        std::thread::spawn(move || {
            let mut seen = app.events.current();
            if tx.send(app.jobs_snapshot().to_string()).is_err() {
                return;
            }
            loop {
                if let Some(next_seq) = app.events.wait_for_change(seen, Duration::from_secs(15)) {
                    seen = next_seq;
                    if tx.send(app.jobs_snapshot().to_string()).is_err() {
                        break;
                    }
                }
            }
        });
        rx
    }

    pub fn inspect_qualities(&self, payload: &Value) -> Result<Value, (u16, String)> {
        qualities_inner(payload, &self.app)
    }

    pub fn inspect_playlist(&self, payload: &Value) -> Result<Value, (u16, String)> {
        resolve_playlist_request(payload, &self.app).map_err(|e| (400, e))
    }

    pub fn inspect_thumbnail(&self, payload: &Value) -> Result<Value, (u16, String)> {
        thumbnail_inner(payload, &self.app)
    }

    pub fn start_download(&self, payload: &Value) -> Result<Value, (u16, String)> {
        start_download_inner(payload, &self.app)
    }

    pub fn pause_job(&self, id: &str) -> Result<Value, (u16, String)> {
        pause_job_inner(&self.app, id)
    }

    pub fn resume_job(&self, id: &str, payload: &Value) -> Result<Value, (u16, String)> {
        resume_job_inner(&self.app, id, payload)
    }

    pub fn cancel_job(&self, id: &str) -> Result<Value, (u16, String)> {
        cancel_job_inner(&self.app, id)
    }

    pub fn retry_job(&self, id: &str, payload: &Value) -> Result<Value, (u16, String)> {
        retry_job_inner(&self.app, id, payload)
    }

    pub fn delete_job(&self, id: &str, delete_file: bool) -> Result<Value, (u16, String)> {
        delete_job_inner(&self.app, id, delete_file)
    }

    pub fn update_jobs_group(&self, payload: &Value) -> Result<Value, (u16, String)> {
        apply_jobs_group_update(&self.app, payload)
    }

    pub fn find_duplicates(&self, payload: &Value) -> Result<Value, (u16, String)> {
        find_duplicate_jobs(&self.app, payload)
    }

    pub fn move_job_to_top(&self, id: &str) -> Result<Value, (u16, String)> {
        move_job_to_top_inner(&self.app, id)
    }

    pub fn reorder_queue(&self, payload: &Value) -> Result<Value, (u16, String)> {
        reorder_queue_inner(&self.app, payload)
    }

    pub fn extract_audio(&self, id: &str, payload: &Value) -> Result<Value, (u16, String)> {
        extract_audio_job_inner(&self.app, id, payload)
    }

    pub fn retrim_job(&self, id: &str, payload: &Value) -> Result<Value, (u16, String)> {
        retrim_job_inner(&self.app, id, payload)
    }

    pub fn clear_partial_cache(&self) -> Value {
        clear_partial_cache(&self.app)
    }

    pub fn ip_check(&self, use_proxy: bool) -> Result<Value, (u16, String)> {
        ip_check_inner(use_proxy, &self.app)
    }

    pub fn pause_all_active(&self) {
        if let Ok(map) = self.app.controls.lock() {
            for (_, ctrl) in map.values() {
                ctrl.pause.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn completed_file_path(&self, id: &str) -> Result<PathBuf, (u16, &'static str)> {
        resolve_completed_file(id, &self.app)
    }

    pub fn job_thumbnail_jpeg(&self, id: &str) -> Result<Vec<u8>, (u16, &'static str)> {
        job_thumbnail_bytes(id, &self.app)
    }

    pub fn api_token(&self) -> &str {
        &self.app.api_token
    }

    pub fn output_dir(&self) -> PathBuf {
        self.app.output_dir()
    }

    pub fn data_dir(&self) -> &Path {
        &self.app.data_dir
    }

    pub fn job_count(&self) -> usize {
        self.app.jobs.lock().unwrap().len()
    }

    pub fn platform(&self) -> &PlatformServices {
        &self.app.platform
    }
}
type Jobs = Arc<Mutex<HashMap<String, Value>>>;

#[derive(Clone)]
struct RunControl {
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
}

impl RunControl {
    fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            pause: Arc::new(AtomicBool::new(false)),
        }
    }
}

type Controls = Arc<Mutex<HashMap<String, (u64, RunControl)>>>;
type SessionHeaders = HashMap<String, HeaderMap>;

fn default_max_concurrent_jobs() -> usize {
    DEFAULT_MAX_CONCURRENT_JOBS
}

fn default_filename_template() -> String {
    DEFAULT_FILENAME_TEMPLATE.to_owned()
}

fn default_group_subfolders() -> bool {
    true
}

fn default_audio_subfolder_name() -> String {
    DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredEngineConfig {
    #[serde(default)]
    output_dir: Option<String>,
    #[serde(default = "default_max_concurrent_jobs")]
    max_concurrent_jobs: usize,
    #[serde(default)]
    speed_limit_kbps: u64,
    #[serde(default = "default_filename_template")]
    filename_template: String,
    #[serde(default)]
    proxy_url: Option<String>,
    #[serde(default = "default_group_subfolders")]
    group_subfolders: bool,
    #[serde(default)]
    audio_subfolders: bool,
    #[serde(default = "default_audio_subfolder_name")]
    audio_subfolder_name: String,
    #[serde(default)]
    embed_metadata: bool,
}

#[derive(Debug, Clone)]
struct EngineSettings {
    output_dir: PathBuf,
    custom_output_dir: Option<PathBuf>,
    max_concurrent_jobs: usize,
    speed_limit_kbps: u64,
    filename_template: String,
    proxy_url: Option<String>,
    group_subfolders: bool,
    audio_subfolders: bool,
    audio_subfolder_name: String,
    embed_metadata: bool,
}

#[derive(Clone)]
struct ProxyAuth {
    username: String,
    password: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProxyStatus {
    configured: bool,
    source: &'static str,
    env_override: Option<String>,
}

fn validate_saved_proxy_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Proxy URL cannot be empty.".to_owned());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "Proxy URL is invalid. Use http://, https://, socks5://, or socks5h:// with host:port.".to_owned())?;
    let scheme = parsed.scheme();
    if !matches!(scheme, "http" | "https" | "socks5" | "socks5h") {
        return Err(
            "Unsupported proxy scheme. Use http://, https://, socks5://, or socks5h://.".to_owned(),
        );
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Proxy URL in settings cannot contain embedded credentials. Store credentials in Windows Credential Manager instead."
                .to_owned(),
        );
    }
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err("Proxy URL must include a hostname or IP address.".to_owned());
    };
    let Some(port) = parsed.port_or_known_default().filter(|p| *p > 0) else {
        return Err("Proxy URL must include a valid port (1-65535).".to_owned());
    };
    if (!parsed.path().is_empty() && parsed.path() != "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Proxy URL must not include a path, query string, or fragment.".to_owned());
    }
    Ok(format!("{scheme}://{host}:{port}"))
}

fn redact_proxy_url(raw: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw.trim()).ok()?;
    let scheme = parsed.scheme();
    if !matches!(scheme, "http" | "https" | "socks5" | "socks5h") {
        return None;
    }
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    let port = parsed.port_or_known_default().filter(|p| *p > 0)?;
    Some(format!("{scheme}://{host}:{port}"))
}

fn resolve_proxy_with(
    env_var: Option<&str>,
    saved_url: Option<&str>,
    auth: Option<&ProxyAuth>,
) -> Result<(Option<String>, ProxyStatus), String> {
    if let Some(env_raw) = env_var.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = reqwest::Url::parse(env_raw)
            .map_err(|_| "Invalid proxy URL in HLS_PROXY_URL environment variable.".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
            || parsed.host_str().is_none_or(str::is_empty)
            || parsed.port_or_known_default().is_none_or(|p| p == 0)
        {
            return Err("Invalid proxy URL in HLS_PROXY_URL environment variable.".to_owned());
        }
        return Ok((
            Some(env_raw.to_owned()),
            ProxyStatus {
                configured: true,
                source: "env",
                env_override: redact_proxy_url(env_raw),
            },
        ));
    }

    if let Some(saved_raw) = saved_url.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = validate_saved_proxy_url(saved_raw)?;
        let mut parsed = reqwest::Url::parse(&normalized)
            .map_err(|_| "Saved proxy URL is invalid.".to_owned())?;
        if let Some(creds) = auth {
            if !creds.username.is_empty() {
                let _ = parsed.set_username(&creds.username);
                let _ = parsed.set_password(Some(&creds.password));
            }
        }
        return Ok((
            Some(parsed.to_string()),
            ProxyStatus {
                configured: true,
                source: "settings",
                env_override: None,
            },
        ));
    }

    Ok((
        None,
        ProxyStatus {
            configured: false,
            source: "unconfigured",
            env_override: None,
        },
    ))
}

#[derive(Debug, Clone)]
struct DownloadParams {
    url: String,
    source_type: String,
    quality_id: Option<String>,
    concurrency: usize,
    use_proxy: bool,
    file_name: String,
    output_dir: Option<PathBuf>,
    browser_headers: SessionHeaders,
    prior_elapsed_ms: u64,
    clip: Option<ClipRange>,
    subtitles: Option<SubtitleOptions>,
    audio_track_ids: Vec<String>,
    embed_metadata: bool,
}

struct PendingTask {
    job_id: String,
    run_id: u64,
    params: DownloadParams,
    control: RunControl,
}

struct SchedulerState {
    queue: FifoQueue,
    pending_tasks: HashMap<u64, PendingTask>,
}

struct SlotGuard {
    app: Arc<App>,
    job_id: String,
    run_id: u64,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        finish_run(&self.app, &self.job_id, self.run_id);
    }
}

pub(crate) struct EventHub {
    seq: Mutex<u64>,
    cv: Condvar,
}

impl EventHub {
    fn new() -> Self {
        Self {
            seq: Mutex::new(0),
            cv: Condvar::new(),
        }
    }

    pub(crate) fn current(&self) -> u64 {
        *self.seq.lock().unwrap()
    }

    fn notify(&self) {
        let mut seq = self.seq.lock().unwrap();
        *seq = seq.wrapping_add(1);
        self.cv.notify_all();
    }

    pub(crate) fn wait_for_change(&self, seen: u64, timeout: Duration) -> Option<u64> {
        let guard = self.seq.lock().unwrap();
        let (guard, result) = self.cv.wait_timeout_while(guard, timeout, |seq| *seq == seen).unwrap();
        if result.timed_out() && *guard == seen {
            None
        } else {
            Some(*guard)
        }
    }
}

pub(crate) struct App {
    pub(crate) jobs: Jobs,
    pub(crate) controls: Controls,
    pub(crate) scheduler: Mutex<SchedulerState>,
    next_run_id: AtomicU64,
    job_run_ids: Mutex<HashMap<String, u64>>,
    session_headers: Mutex<HashMap<String, SessionHeaders>>,
    reserved_outputs: Mutex<HashSet<String>>,
    thumbnails: Mutex<HashMap<String, Vec<u8>>>,
    host_limiters: Mutex<HashMap<String, Arc<HostRateController>>>,
    active_hosts: Mutex<HashMap<u64, (String, usize)>>,
    web_host_last_launch: Mutex<HashMap<String, Instant>>,
    pub(crate) data_dir: PathBuf,
    job_dir: PathBuf,
    default_output_dir: PathBuf,
    settings: RwLock<EngineSettings>,
    proxy_auth: RwLock<Option<ProxyAuth>>,
    pub(crate) events: EventHub,
    pub(crate) api_token: String,
    pub(crate) require_token: bool,
    pub(crate) allowed_extension_ids: Vec<String>,
    pub(crate) platform: PlatformServices,
}

fn generate_session_token() -> String {
    if let Ok(token) = std::env::var("INTCLIP_API_TOKEN") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let mut bytes = [0u8; 32];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert_eq!(status, 0, "BCryptGenRandom failed with status {status}");
    }
    #[cfg(unix)]
    {
        use std::fs::File;
        use std::io::Read;
        let mut urandom = File::open("/dev/urandom").expect("failed to open /dev/urandom");
        urandom
            .read_exact(&mut bytes)
            .expect("failed to read /dev/urandom");
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn parse_allowed_extension_ids() -> Vec<String> {
    std::env::var("INTCLIP_ALLOWED_EXTENSION_IDS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

impl App {
    pub(crate) fn output_dir(&self) -> PathBuf {
        self.settings.read().unwrap().output_dir.clone()
    }

    fn proxy_status(&self) -> ProxyStatus {
        let env_var = std::env::var("HLS_PROXY_URL").ok();
        let saved = self.settings.read().unwrap().proxy_url.clone();
        match resolve_proxy_with(env_var.as_deref(), saved.as_deref(), None) {
            Ok((_, status)) => status,
            Err(_) => {
                let source = if env_var.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    "env"
                } else if saved.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    "settings"
                } else {
                    "unconfigured"
                };
                ProxyStatus {
                    configured: false,
                    source,
                    env_override: env_var.as_deref().and_then(redact_proxy_url),
                }
            }
        }
    }

    fn effective_proxy_url(&self) -> Result<Option<String>, String> {
        let env_var = std::env::var("HLS_PROXY_URL").ok();
        let saved = self.settings.read().unwrap().proxy_url.clone();
        let auth = self.proxy_auth.read().unwrap().clone();
        let (url, _) = resolve_proxy_with(env_var.as_deref(), saved.as_deref(), auth.as_ref())?;
        Ok(url)
    }

    fn has_proxy_auth(&self) -> bool {
        self.proxy_auth.read().unwrap().is_some()
    }

    pub(crate) fn settings_snapshot(&self) -> Value {
        let s = self.settings.read().unwrap().clone();
        let status = self.proxy_status();
        let (partial_bytes, partial_count, _) = partial_cache_stats(self);
        json!({
            "outputDir": s.output_dir.to_string_lossy(),
            "defaultOutputDir": self.default_output_dir.to_string_lossy(),
            "maxConcurrentJobs": s.max_concurrent_jobs,
            "speedLimitKBps": s.speed_limit_kbps,
            "filenameTemplate": s.filename_template,
            "partialCacheBytes": partial_bytes,
            "partialCacheCount": partial_count,
            "proxyUrl": s.proxy_url,
            "proxyConfigured": status.configured,
            "proxySource": status.source,
            "proxyEnvOverride": status.env_override,
            "proxyAuthConfigured": self.has_proxy_auth(),
            "groupSubfolders": s.group_subfolders,
            "audioSubfolders": s.audio_subfolders,
            "audioSubfolderName": s.audio_subfolder_name,
            "embedMetadata": s.embed_metadata
        })
    }

    pub(crate) fn health_snapshot(&self) -> Value {
        let ffmpeg = web::resolve_ffmpeg();
        let proxy_status = self.proxy_status();
        let muxer_status = self.platform.muxer.status();
        json!({
            "ok": true,
            "service": "HLS Privacy Engine",
            "runtime": "rust",
            "engine": ENGINE_NAME,
            "version": ENGINE_VERSION,
            "proxyConfigured": proxy_status.configured,
            "proxySource": proxy_status.source,
            "ytdlpAvailable": web::find_ytdlp().is_some(),
            "ffmpegAvailable": ffmpeg.is_some(),
            "ffmpegSource": ffmpeg.as_ref().map_or(web::ToolSource::Missing, |t| t.source).as_str(),
            "muxerBackend": muxer_status.backend_name,
            "outputDir": self.output_dir().to_string_lossy(),
            "dataDir": self.data_dir.to_string_lossy(),
            "storageMode": std::env::var("INTCLIP_STORAGE_MODE").unwrap_or_else(|_| "standalone".into()),
            "portableWarning": std::env::var("INTCLIP_PORTABLE_WARNING").ok(),
            "apiAuth": if self.require_token { "token" } else { "token+extension-origin" }
        })
    }

    pub(crate) fn queue_positions(&self) -> HashMap<String, usize> {
        let sched = self.scheduler.lock().unwrap();
        sched
            .queue
            .pending_job_ids()
            .into_iter()
            .enumerate()
            .map(|(idx, id)| (id, idx + 1))
            .collect()
    }

    pub(crate) fn jobs_snapshot(&self) -> Value {
        let output_dir = self.output_dir();
        let positions = self.queue_positions();
        let mut list: Vec<_> = self.jobs.lock().unwrap().values().cloned().collect();
        list.sort_by_key(|j| std::cmp::Reverse(j["createdAt"].as_u64().unwrap_or(0)));
        let list: Vec<_> = list
            .into_iter()
            .map(|j| {
                let mut pub_j = public_job(&j, &output_dir);
                let qpos = j["id"]
                    .as_str()
                    .and_then(|id| positions.get(id).copied());
                pub_j["queuePosition"] = json!(qpos);
                pub_j
            })
            .collect();
        json!({ "jobs": list })
    }

    fn notify_jobs(&self) {
        self.events.notify();
        let (active_jobs, queued_jobs, progress_sum, speed_sum, active_title) = {
            let jobs = self.jobs.lock().unwrap();
            let mut active = 0usize;
            let mut queued = 0usize;
            let mut pct_sum = 0u64;
            let mut spd_sum = 0u64;
            let mut title: Option<String> = None;
            for j in jobs.values() {
                let status = j["status"].as_str().unwrap_or("");
                if status == "queued" {
                    queued += 1;
                } else if !matches!(status, "completed" | "error" | "cancelled" | "paused") {
                    active += 1;
                    pct_sum += j["progress"].as_u64().unwrap_or(0).min(100);
                    spd_sum += j["speedBytesPerSec"].as_u64().unwrap_or(0);
                    if title.is_none() {
                        title = j["outputName"]
                            .as_str()
                            .or_else(|| j["fileName"].as_str())
                            .map(str::to_owned);
                    }
                }
            }
            (active, queued, pct_sum, spd_sum, title)
        };
        let aggregate_percent = if active_jobs > 0 {
            (progress_sum / active_jobs as u64).min(100) as u8
        } else {
            0
        };
        self.platform.background.on_queue_progress(&BackgroundProgress {
            active_jobs,
            queued_jobs,
            aggregate_percent,
            aggregate_speed_bytes_per_sec: speed_sum,
            active_title,
        });
        self.platform
            .background
            .keep_alive(active_jobs > 0 || queued_jobs > 0);
    }

    fn alloc_run_id(&self) -> u64 {
        self.next_run_id.fetch_add(1, Ordering::Relaxed)
    }
}

fn partial_root(data_dir: &Path) -> PathBuf {
    data_dir.join(".partial")
}

fn job_partial_dir(data_dir: &Path, job_id: &str) -> PathBuf {
    partial_root(data_dir).join(job_id)
}

fn has_partial_files(data_dir: &Path, job_id: &str) -> bool {
    if !valid_id(job_id) {
        return false;
    }
    let dir = job_partial_dir(data_dir, job_id);
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| entry.path().is_file())
}

fn has_resumable_partial_files(data_dir: &Path, job_id: &str) -> bool {
    if !valid_id(job_id) {
        return false;
    }
    let dir = job_partial_dir(data_dir, job_id);
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let Ok(meta) = entry.metadata() else {
            return false;
        };
        if !meta.is_file() || meta.len() == 0 {
            return false;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".tmp") || (name.starts_with("joined-") && name.ends_with(".media")) {
            return false;
        }
        true
    })
}

const MULTI_JOB_SAME_HOST_CAP: usize = 8;
const WEB_HOST_LAUNCH_STAGGER: Duration = Duration::from_millis(1500);

fn host_group_key(url: &str) -> String {
    let Some(host) = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
    else {
        return "unknown".to_owned();
    };
    if host == "youtu.be"
        || host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host.ends_with(".googlevideo.com")
    {
        return "youtube.com".to_owned();
    }
    if host == "localhost" || host.parse::<IpAddr>().is_ok() || !host.contains('.') {
        return host;
    }
    let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return host;
    }
    let last_two = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    let is_two_part_tld = matches!(
        last_two.as_str(),
        "co.id"
            | "ac.id"
            | "or.id"
            | "web.id"
            | "co.uk"
            | "org.uk"
            | "co.jp"
            | "com.au"
            | "net.au"
            | "com.br"
            | "com.sg"
            | "co.kr"
    );
    if is_two_part_tld && parts.len() >= 3 {
        format!("{}.{last_two}", parts[parts.len() - 3])
    } else {
        last_two
    }
}

fn compute_host_cap(active_reqs: &[usize]) -> usize {
    let max_req = active_reqs.iter().copied().max().unwrap_or(8).max(1);
    if active_reqs.len() <= 1 {
        max_req
    } else {
        max_req.min(MULTI_JOB_SAME_HOST_CAP).max(1)
    }
}

fn register_active_host(
    app: &App,
    run_id: u64,
    host_key: &str,
    requested_concurrency: usize,
) -> (usize, Arc<HostRateController>) {
    let requested = requested_concurrency.clamp(1, 32);
    let active_reqs: Vec<usize> = {
        let mut active = app.active_hosts.lock().unwrap();
        active.insert(run_id, (host_key.to_owned(), requested));
        active
            .values()
            .filter(|(k, _)| k == host_key)
            .map(|(_, c)| *c)
            .collect()
    };
    let count = active_reqs.len().max(1);
    let cap = compute_host_cap(&active_reqs);
    let limiter = {
        let mut map = app.host_limiters.lock().unwrap();
        let entry = map
            .entry(host_key.to_owned())
            .or_insert_with(|| Arc::new(HostRateController::new(cap)));
        entry.set_max_concurrency(cap);
        Arc::clone(entry)
    };
    (count, limiter)
}

fn active_host_count(app: &App, host_key: &str) -> usize {
    app.active_hosts
        .lock()
        .unwrap()
        .values()
        .filter(|(k, _)| k == host_key)
        .count()
        .max(1)
}

fn unregister_active_host(app: &App, run_id: u64) {
    let removed = app.active_hosts.lock().unwrap().remove(&run_id);
    let Some((host_key, _)) = removed else {
        return;
    };
    let remaining_reqs: Vec<usize> = app
        .active_hosts
        .lock()
        .unwrap()
        .values()
        .filter(|(k, _)| k == &host_key)
        .map(|(_, c)| *c)
        .collect();
    if !remaining_reqs.is_empty() {
        let cap = compute_host_cap(&remaining_reqs);
        if let Some(limiter) = app.host_limiters.lock().unwrap().get(&host_key) {
            limiter.set_max_concurrency(cap);
        }
    }
}

fn effective_web_concurrency(requested: usize, same_host_active: usize) -> usize {
    let clamped = requested.clamp(1, 16);
    if same_host_active <= 1 {
        clamped
    } else {
        (clamped / same_host_active).clamp(1, 4)
    }
}

fn reserve_web_host_stagger_delay(
    app: &App,
    host_key: &str,
    stagger: Duration,
) -> Duration {
    let mut launches = app.web_host_last_launch.lock().unwrap();
    let now = Instant::now();
    let slot = match launches.get(host_key).copied() {
        Some(prev) if prev + stagger > now => prev + stagger,
        _ => now,
    };
    launches.insert(host_key.to_owned(), slot);
    slot.saturating_duration_since(now)
}

fn wait_web_host_stagger(
    app: &App,
    host_key: &str,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    job_id: &str,
    run_id: u64,
) -> Result<(), RunOutcome> {
    let delay = reserve_web_host_stagger_delay(app, host_key, WEB_HOST_LAUNCH_STAGGER);
    if delay.is_zero() {
        return Ok(());
    }
    let deadline = Instant::now() + delay;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) || !is_current_run(app, job_id, run_id) {
            return Err(RunOutcome::Cancelled);
        }
        if pause.load(Ordering::Relaxed) {
            return Err(RunOutcome::Paused);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    Ok(())
}

fn cleanup_job_partial_dir(data_dir: &Path, job_id: &str) {
    if !valid_id(job_id) {
        return;
    }
    let dir = job_partial_dir(data_dir, job_id);
    if dir.exists() {
        let _ = fs::remove_dir_all(dir);
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size_bytes(&p));
            }
        }
    }
    total
}

fn partial_cache_stats(app: &App) -> (u64, usize, usize) {
    let root = partial_root(&app.data_dir);
    let Ok(entries) = fs::read_dir(root) else {
        return (0, 0, 0);
    };
    let active_ids: HashSet<String> = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, job)| {
            !matches!(
                job["status"].as_str(),
                Some("completed" | "error" | "cancelled" | "paused")
            )
        })
        .map(|(id, _)| id.clone())
        .collect();
    let mut total_bytes = 0u64;
    let mut count = 0usize;
    let mut active_count = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if active_ids.contains(&id) {
            active_count += 1;
        }
        let size = dir_size_bytes(&path);
        total_bytes = total_bytes.saturating_add(size);
        count += 1;
    }
    (total_bytes, count, active_count)
}

pub(crate) fn clear_partial_cache(app: &Arc<App>) -> Value {
    let root = partial_root(&app.data_dir);
    let active_ids: HashSet<String> = app
        .jobs
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, job)| {
            !matches!(
                job["status"].as_str(),
                Some("completed" | "error" | "cancelled" | "paused")
            )
        })
        .map(|(id, _)| id.clone())
        .collect();
    let mut removed_entries = 0usize;
    let mut freed_bytes = 0u64;
    let mut removed_ids = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            if active_ids.contains(&id) {
                continue;
            }
            let size = dir_size_bytes(&path);
            if fs::remove_dir_all(&path).is_ok() {
                removed_entries += 1;
                freed_bytes = freed_bytes.saturating_add(size);
                removed_ids.push(id);
            }
        }
    }
    if !removed_ids.is_empty() {
        let mut jobs = app.jobs.lock().unwrap();
        let mut changed = false;
        let now_ts = now();
        for id in &removed_ids {
            if let Some(job) = jobs.get_mut(id) {
                if matches!(job["status"].as_str(), Some("paused" | "error")) {
                    job["progress"] = json!(0);
                    job["downloadedBytes"] = json!(0);
                    job["completedSegments"] = json!(0);
                    job["totalSegments"] = json!(0);
                    job["speedBytesPerSec"] = json!(0);
                    job["elapsedMs"] = json!(0);
                    job["updatedAt"] = json!(now_ts);
                    let _ = persist(&app.job_dir, job);
                    changed = true;
                }
            }
        }
        drop(jobs);
        if changed {
            app.notify_jobs();
        }
    }
    let (partial_bytes, partial_count, _) = partial_cache_stats(app);
    json!({
        "ok": true,
        "removedEntries": removed_entries,
        "freedBytes": freed_bytes,
        "partialCacheBytes": partial_bytes,
        "partialCacheCount": partial_count
    })
}

#[cfg(test)]
fn load_app(
    data_dir: PathBuf,
    job_dir: PathBuf,
    default_output_dir: PathBuf,
    settings: EngineSettings,
    legacy_dir: &Path,
) -> Result<App, Box<dyn std::error::Error>> {
    let mut platform = PlatformServices::desktop_default(default_output_dir.clone());
    platform.muxer = Arc::new(CliFfmpegMuxerBackend);
    load_app_with_platform(
        data_dir,
        job_dir,
        default_output_dir,
        settings,
        legacy_dir,
        platform,
    )
}

fn load_app_with_platform(
    data_dir: PathBuf,
    job_dir: PathBuf,
    default_output_dir: PathBuf,
    settings: EngineSettings,
    legacy_dir: &Path,
    platform: PlatformServices,
) -> Result<App, Box<dyn std::error::Error>> {
    let mut jobs = HashMap::new();
    restore_records(&data_dir, &job_dir, legacy_dir, &mut jobs)?;
    let mut reserved_outputs = HashSet::new();
    for job in jobs.values() {
        if job["status"] == "paused" {
            if let Some(key) = job["reservationKey"].as_str().filter(|s| !s.is_empty()) {
                reserved_outputs.insert(key.to_owned());
            } else if let Some(file_name) = job["fileName"].as_str().filter(|s| !s.is_empty()) {
                let dir = job["outputDir"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| settings.output_dir.clone());
                reserved_outputs.insert(reservation_key(&dir, file_name));
            }
        }
    }
    let max_concurrent = settings.max_concurrent_jobs;
    Ok(App {
        jobs: Arc::new(Mutex::new(jobs)),
        controls: Arc::new(Mutex::new(HashMap::new())),
        scheduler: Mutex::new(SchedulerState {
            queue: FifoQueue::new(max_concurrent),
            pending_tasks: HashMap::new(),
        }),
        next_run_id: AtomicU64::new(1),
        job_run_ids: Mutex::new(HashMap::new()),
        session_headers: Mutex::new(HashMap::new()),
        reserved_outputs: Mutex::new(reserved_outputs),
        thumbnails: Mutex::new(HashMap::new()),
        host_limiters: Mutex::new(HashMap::new()),
        active_hosts: Mutex::new(HashMap::new()),
        web_host_last_launch: Mutex::new(HashMap::new()),
        data_dir,
        job_dir,
        default_output_dir,
        settings: RwLock::new(settings),
        proxy_auth: RwLock::new(None),
        events: EventHub::new(),
        api_token: generate_session_token(),
        require_token: std::env::var("INTCLIP_REQUIRE_TOKEN").is_ok_and(|v| v == "1"),
        allowed_extension_ids: parse_allowed_extension_ids(),
        platform,
    })
}

fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.json")
}

fn load_engine_config(data_dir: &Path, default_output_dir: &Path) -> EngineSettings {
    let parsed = fs::read_to_string(config_path(data_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<StoredEngineConfig>(&raw).ok());
    match parsed {
        Some(cfg) => {
            let custom_output_dir = cfg
                .output_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let output_dir = custom_output_dir
                .clone()
                .unwrap_or_else(|| default_output_dir.to_path_buf());
            EngineSettings {
                output_dir,
                custom_output_dir,
                max_concurrent_jobs: cfg
                    .max_concurrent_jobs
                    .clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS),
                speed_limit_kbps: cfg.speed_limit_kbps.min(MAX_SPEED_LIMIT_KBPS),
                filename_template: if is_valid_filename_template(&cfg.filename_template) {
                    cfg.filename_template.trim().to_owned()
                } else {
                    DEFAULT_FILENAME_TEMPLATE.to_owned()
                },
                proxy_url: cfg
                    .proxy_url
                    .as_deref()
                    .and_then(|raw| validate_saved_proxy_url(raw).ok()),
                group_subfolders: cfg.group_subfolders,
                audio_subfolders: cfg.audio_subfolders,
                audio_subfolder_name: if cfg.audio_subfolder_name.trim().is_empty() {
                    DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned()
                } else {
                    sanitize_subfolder_name(&cfg.audio_subfolder_name)
                },
                embed_metadata: cfg.embed_metadata,
            }
        }
        None => EngineSettings {
            output_dir: default_output_dir.to_path_buf(),
            custom_output_dir: None,
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_JOBS,
            speed_limit_kbps: DEFAULT_SPEED_LIMIT_KBPS,
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
            proxy_url: None,
            group_subfolders: true,
            audio_subfolders: false,
            audio_subfolder_name: DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned(),
            embed_metadata: false,
        },
    }
}

fn save_engine_config(data_dir: &Path, settings: &EngineSettings) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let stored = StoredEngineConfig {
        output_dir: settings
            .custom_output_dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned()),
        max_concurrent_jobs: settings
            .max_concurrent_jobs
            .clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS),
        speed_limit_kbps: settings.speed_limit_kbps.min(MAX_SPEED_LIMIT_KBPS),
        filename_template: if is_valid_filename_template(&settings.filename_template) {
            settings.filename_template.trim().to_owned()
        } else {
            DEFAULT_FILENAME_TEMPLATE.to_owned()
        },
        proxy_url: settings
            .proxy_url
            .as_deref()
            .and_then(|raw| validate_saved_proxy_url(raw).ok()),
        group_subfolders: settings.group_subfolders,
        audio_subfolders: settings.audio_subfolders,
        audio_subfolder_name: if settings.audio_subfolder_name.trim().is_empty() {
            DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned()
        } else {
            sanitize_subfolder_name(&settings.audio_subfolder_name)
        },
        embed_metadata: settings.embed_metadata,
    };
    let payload = serde_json::to_string(&stored)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let target = config_path(data_dir);
    let tmp = data_dir.join(format!("config.{}.tmp", std::process::id()));
    fs::write(&tmp, payload)?;
    match fs::rename(&tmp, &target) {
        Ok(()) => Ok(()),
        Err(first) => {
            if target.exists() {
                fs::remove_file(&target)?;
                fs::rename(&tmp, &target)
            } else {
                let _ = fs::remove_file(&tmp);
                Err(first)
            }
        }
    }
}

fn restore_records(
    data_dir: &Path,
    job_dir: &Path,
    legacy_dir: &Path,
    jobs: &mut HashMap<String, Value>,
) -> std::io::Result<()> {
    // Restore the Rust store first, then import legacy records only when absent.
    let legacy_jobs_dir = legacy_dir.join(".jobs");
    for (dir, legacy) in [(job_dir, false), (legacy_jobs_dir.as_path(), true)] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.path().extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            let Ok(mut job) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if !valid_id(job["id"].as_str().unwrap_or("")) {
                continue;
            }
            let version = job["schemaVersion"].as_u64().unwrap_or(0);
            // Do not overwrite or downgrade metadata written by a newer runtime.
            if version > 1 {
                eprintln!(
                    "[migration] skipped future job schema in {}",
                    entry.path().display()
                );
                continue;
            }
            let id = job["id"].as_str().unwrap().to_owned();
            if jobs.contains_key(&id) {
                continue;
            }
            if version == 0 {
                job["schemaVersion"] = json!(1);
            }
            if job["sourceType"].as_str().is_none() {
                job["sourceType"] = json!("hls");
            }
            let file_name = safe_name(job["fileName"].as_str().unwrap_or("hls-video"));
            if job["fileName"].as_str().is_none() {
                job["fileName"] = json!(format!("{file_name}.mp4"));
            }
            if job["output"]["path"].as_str().is_none() {
                let candidate = legacy_dir.join(format!(
                    "{id}-{}",
                    job["fileName"].as_str().unwrap_or("video.mp4")
                ));
                if candidate.is_file() {
                    let size = fs::metadata(&candidate).ok().map(|m| m.len());
                    job["output"] = json!({"path":candidate.to_string_lossy(),"sizeBytes":size});
                }
            }
            let mut needs_persist = legacy;
            if let Some(status) = job["status"].as_str().map(str::to_owned) {
                match status.as_str() {
                    "completed" | "cancelled" => {
                        cleanup_job_partial_dir(data_dir, &id);
                    }
                    "error" => {}
                    "paused" => {
                        job["phase"] = json!("paused");
                        job["speedBytesPerSec"] = json!(0);
                        job["error"] = Value::Null;
                        job["finishedAt"] = Value::Null;
                    }
                    _ => {
                        let has_source = job["sourceUrl"]
                            .as_str()
                            .is_some_and(|u| !u.trim().is_empty());
                        if has_source && has_partial_files(data_dir, &id) {
                            job["status"] = json!("paused");
                            job["phase"] = json!("paused");
                            job["speedBytesPerSec"] = json!(0);
                            job["error"] = Value::Null;
                            job["finishedAt"] = Value::Null;
                            job["updatedAt"] = json!(now());
                            needs_persist = true;
                        } else {
                            job["status"] = json!("error");
                            job["phase"] = json!("error");
                            job["error"] = json!("Engine restarted; this download could not be resumed.");
                            job["finishedAt"] = json!(now());
                            job["updatedAt"] = json!(now());
                            needs_persist = true;
                        }
                    }
                }
            }
            if needs_persist {
                // Persist validated/migrated copy; source JSON and media remain available.
                persist(job_dir, &job)?;
            }
            jobs.insert(id, job);
        }
    }
    Ok(())
}

fn context(app: &App, use_proxy: bool, concurrency: usize) -> Result<OperationContext, String> {
    let proxy_url = if use_proxy {
        Some(app.effective_proxy_url()?.unwrap_or_default())
    } else {
        None
    };
    let context = OperationContext {
        routing: RoutingConfig {
            route: if use_proxy {
                NetworkRoute::Proxy
            } else {
                NetworkRoute::Direct
            },
            proxy_url,
        },
        concurrency: concurrency.clamp(1, 32),
    };
    context.validate().map_err(|e| match e {
        CoreError::ProxyUnavailable => {
            "Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.".to_owned()
        }
        CoreError::InvalidConcurrency(value) => format!("Invalid concurrency: {value}."),
        CoreError::InvalidTransition { .. } => "Invalid job status transition.".to_owned(),
    })?;
    Ok(context)
}

fn browser_headers(p: &Value) -> HashMap<String, HeaderMap> {
    let allowed = ["cookie", "authorization", "referer", "origin", "user-agent"];
    let mut result = HashMap::new();
    let Some(origins) = p["browserHeadersByOrigin"].as_object() else {
        return result;
    };
    for (origin, raw_headers) in origins.iter().take(32) {
        let Ok(url) = reqwest::Url::parse(origin) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || url.origin().ascii_serialization() != *origin
        {
            continue;
        }
        let Some(raw_headers) = raw_headers.as_object() else {
            continue;
        };
        let mut headers = HeaderMap::new();
        for (name, value) in raw_headers {
            if !allowed.contains(&name.to_ascii_lowercase().as_str()) {
                continue;
            }
            let (Ok(name), Some(value)) = (HeaderName::from_bytes(name.as_bytes()), value.as_str())
            else {
                continue;
            };
            if let Ok(value) = HeaderValue::from_str(value) {
                headers.insert(name, value);
            }
        }
        if !headers.is_empty() {
            result.insert(origin.clone(), headers);
        }
    }
    result
}
fn request_client(app: &App, use_proxy: bool, timeout: u64) -> Result<Client, String> {
    let mut b = Client::builder()
        .timeout(Duration::from_secs(timeout))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(10));
    if use_proxy {
        let p = app
            .effective_proxy_url()?
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        b = b.proxy(reqwest::Proxy::all(p).map_err(|_| "Proxy URL tidak valid.")?);
    }
    b.build()
        .map_err(|_| "Invalid proxy configuration.".to_owned())
}
fn streaming_request_client_for_url(
    app: &App,
    use_proxy: bool,
    url: &str,
) -> Result<Client, String> {
    let mut b = Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(10));
    if use_proxy {
        let p = app
            .effective_proxy_url()?
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        b = b.proxy(reqwest::Proxy::all(p).map_err(|_| "Proxy URL tidak valid.")?);
    } else if let Some(ip) = direct::preferred_local_ip_for_url(url) {
        b = b.local_address(ip);
    }
    b.build()
        .map_err(|_| "Invalid proxy configuration.".to_owned())
}
fn direct_inspect_client(app: &App, use_proxy: bool, url: &str) -> Result<Client, String> {
    let mut b = Client::builder()
        .timeout(Duration::from_secs(20))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(10));
    if use_proxy {
        let p = app
            .effective_proxy_url()?
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        b = b.proxy(reqwest::Proxy::all(p).map_err(|_| "Proxy URL tidak valid.")?);
    } else if let Some(ip) = direct::preferred_local_ip_for_url(url) {
        b = b.local_address(ip);
    }
    b.build()
        .map_err(|_| "Invalid proxy configuration.".to_owned())
}
fn playlist_request_headers(
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
) -> HeaderMap {
    let mut headers = reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            browser_headers
                .get(parsed.origin().ascii_serialization().as_str())
                .cloned()
        })
        .unwrap_or_default();
    if !headers.contains_key(reqwest::header::USER_AGENT) {
        let fallback_ua = browser_headers
            .values()
            .find_map(|map| map.get(reqwest::header::USER_AGENT).cloned())
            .unwrap_or_else(|| HeaderValue::from_static(direct::DEFAULT_USER_AGENT));
        headers.insert(reqwest::header::USER_AGENT, fallback_ua);
    }
    headers
}
fn fetch_playlist(
    url: &str,
    use_proxy: bool,
    browser_headers: &HashMap<String, HeaderMap>,
    app: &App,
) -> Result<(String, String), String> {
    validate_url(url)?;
    let client = request_client(app, use_proxy, 30)?;
    let res = client
        .get(url)
        .headers(playlist_request_headers(url, browser_headers))
        .send()
        .map_err(|e| network_error(&e))?;
    if !res.status().is_success() {
        return Err(format!(
            "HTTP request failed (status {}).",
            res.status().as_u16()
        ));
    }
    let final_url = res.url().to_string();
    let text = res.text().map_err(|e| network_error(&e))?;
    Ok((text, final_url))
}
fn validate_url(value: &str) -> Result<(), String> {
    let u = reqwest::Url::parse(value)
        .map_err(|_| "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".to_owned())?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return Err("URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".into());
    }
    Ok(())
}
fn network_error(e: &reqwest::Error) -> String {
    if let Some(s) = e.status() {
        format!("HTTP request failed (status {}).", s.as_u16())
    } else if e.is_timeout() {
        "Request timed out.".into()
    } else {
        "Network request failed.".into()
    }
}
struct HlsInspectResult {
    qualities: Vec<Value>,
    selected_id: String,
    duration_secs: Option<f64>,
    subtitles: Vec<Value>,
    audio_tracks: Vec<Value>,
    is_master: bool,
    variant_urls: Vec<String>,
}

fn inspect_hls_text(
    text: &str,
    base_url: &str,
    use_proxy: bool,
    headers: &HashMap<String, HeaderMap>,
    app: &App,
) -> Result<HlsInspectResult, String> {
    let ctx = context(app, use_proxy, 8)?;
    let parsed = HlsAdapter.inspect(text, &ctx).map_err(|e| e.message())?;
    let mut duration_secs: Option<f64> = None;
    let mut subtitles: Vec<Value> = Vec::new();
    let mut audio_tracks: Vec<Value> = Vec::new();
    let mut is_master = false;
    let mut variant_urls: Vec<String> = Vec::new();
    let mut seen_variants = HashSet::new();
    let base_parsed = reqwest::Url::parse(base_url).ok();
    let base_query = base_parsed
        .as_ref()
        .and_then(|b| b.query())
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let mut push_variant = |raw_uri: &str| {
        if let Some(mut resolved_url) = base_parsed.as_ref().and_then(|b| b.join(raw_uri).ok()) {
            let resolved = resolved_url.to_string();
            if seen_variants.insert(resolved.clone()) {
                variant_urls.push(resolved);
            }
            if resolved_url.query().is_none() {
                if let Some(query) = base_query.as_deref() {
                    resolved_url.set_query(Some(query));
                    let with_query = resolved_url.to_string();
                    if seen_variants.insert(with_query.clone()) {
                        variant_urls.push(with_query);
                    }
                }
            }
        } else {
            let resolved = raw_uri.to_owned();
            if seen_variants.insert(resolved.clone()) {
                variant_urls.push(resolved);
            }
        }
    };
    let mut qualities = match parsed {
        intclip_hls::Inspection::Master {
            qualities,
            audio_renditions,
            subtitle_renditions,
        } => {
            is_master = true;
            for q in &qualities {
                push_variant(&q.uri);
            }
            for (idx, audio) in audio_renditions.iter().enumerate() {
                if let Some(uri) = audio.uri.as_deref() {
                    push_variant(uri);
                    let lang = audio.effective_lang();
                    audio_tracks.push(json!({
                        "id": audio.track_id(idx),
                        "lang": lang,
                        "label": audio.display_label(),
                        "groupId": audio.group_id,
                        "channels": audio.channels,
                        "isDefault": audio.is_default,
                        "source": "hls"
                    }));
                }
            }
            for sub in &subtitle_renditions {
                if let Some(uri) = sub.uri.as_deref() {
                    push_variant(uri);
                }
            }
            if let Some(first) = qualities.first() {
                if let Some(base) = base_parsed.as_ref() {
                    if let Ok(variant_url) = base.join(&first.uri) {
                        let fetched = fetch_playlist(variant_url.as_str(), use_proxy, headers, app)
                            .or_else(|err| {
                                if variant_url.query().is_none() {
                                    if let Some(query) = base_query.as_deref() {
                                        let mut signed = variant_url.clone();
                                        signed.set_query(Some(query));
                                        return fetch_playlist(
                                            signed.as_str(),
                                            use_proxy,
                                            headers,
                                            app,
                                        );
                                    }
                                }
                                Err(err)
                            });
                        if let Ok((variant_text, final_variant_url)) = fetched {
                            if seen_variants.insert(final_variant_url.clone()) {
                                variant_urls.push(final_variant_url);
                            }
                            if let Ok(intclip_hls::Inspection::Media(media)) =
                                HlsAdapter.inspect(&variant_text, &ctx)
                            {
                                duration_secs = media.total_duration_seconds();
                            }
                        }
                    }
                }
            }
            let mut seen_sub_langs = HashSet::new();
            for sub in subtitle_renditions {
                if sub.uri.is_none() {
                    continue;
                }
                let lang = sub.effective_lang();
                if !seen_sub_langs.insert(lang.to_ascii_lowercase()) {
                    continue;
                }
                subtitles.push(json!({
                    "lang": lang,
                    "label": sub.display_label(),
                    "source": "hls",
                    "isDefault": sub.is_default,
                    "forced": sub.forced
                }));
            }
            qualities
                .into_iter()
                .map(|q| {
                    json!({
                        "id": q.id,
                        "label": q.label,
                        "bandwidth": q.bandwidth.unwrap_or(0),
                        "width": q.width.unwrap_or(0),
                        "height": q.height.unwrap_or(0)
                    })
                })
                .collect::<Vec<_>>()
        }
        intclip_hls::Inspection::Media(media) => {
            duration_secs = media.total_duration_seconds();
            vec![json!({
                "id": "source",
                "label": "Source playlist quality",
                "bandwidth": 0,
                "width": 0,
                "height": 0
            })]
        }
    };
    let selected = qualities
        .first()
        .and_then(|x| x["id"].as_str())
        .unwrap_or("source")
        .to_owned();
    qualities.push(json!({
        "id": "audio-m4a",
        "label": "Audio only (M4A)",
        "bandwidth": 0,
        "width": 0,
        "height": 0,
        "format": "m4a"
    }));
    qualities.push(json!({
        "id": "audio-mp3",
        "label": "Audio only (MP3)",
        "bandwidth": 0,
        "width": 0,
        "height": 0,
        "format": "mp3"
    }));
    Ok(HlsInspectResult {
        qualities,
        selected_id: selected,
        duration_secs,
        subtitles,
        audio_tracks,
        is_master,
        variant_urls,
    })
}

pub(crate) fn qualities_inner(p: &Value, app: &App) -> Result<Value, (u16, String)> {
    let url = p["url"]
        .as_str()
        .ok_or((400, "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".to_owned()))?;
    validate_url(url).map_err(|e| (400, e))?;
    let use_proxy = p["useProxy"].as_bool().unwrap_or(false);
    let headers = browser_headers(p);
    let proxy_url = if use_proxy {
        app.effective_proxy_url().map_err(|e| (400, e))?
    } else {
        None
    };

    let result: Result<Value, String> = (|| {
        let hls_payload = |text: &str, final_url: String| -> Result<Value, String> {
            let hls = inspect_hls_text(text, &final_url, use_proxy, &headers, app)?;
            Ok(json!({
                "sourceType": "hls",
                "resolvedUrl": final_url,
                "durationSecs": hls.duration_secs,
                "qualities": hls.qualities,
                "selectedId": hls.selected_id,
                "subtitles": hls.subtitles,
                "audioTracks": hls.audio_tracks,
                "isMaster": hls.is_master,
                "variantUrls": hls.variant_urls
            }))
        };

        if web::is_m3u8_url(url) {
            let (text, final_url) = fetch_playlist(url, use_proxy, &headers, app)?;
            return hls_payload(&text, final_url);
        }

        if p["sourceType"].as_str() == Some("hls") {
            let (text, final_url) = fetch_playlist(url, use_proxy, &headers, app)?;
            if web::is_hls_body(&text) {
                return hls_payload(&text, final_url);
            }
        }

        if p["sourceType"].as_str() == Some("direct") || direct::is_direct_media_url(url) {
            let client = direct_inspect_client(app, use_proxy, url)?;
            if let Ok(info) = direct::inspect_direct_media(url, &client, &headers) {
                return Ok(json!({
                    "sourceType": "direct",
                    "resolvedUrl": info.resolved_url,
                    "title": info.title,
                    "qualities": [{ "id": "direct-source", "label": info.quality_label }],
                    "selectedId": "direct-source",
                    "subtitles": [],
                    "audioTracks": []
                }));
            }
        }

        let try_html_or_hls = |fallback_err: Option<String>| -> Result<Value, String> {
            let (text, final_url) = match fetch_playlist(url, use_proxy, &headers, app) {
                Ok(v) => v,
                Err(e) => return Err(fallback_err.unwrap_or(e)),
            };
            if web::is_hls_body(&text) {
                let hls = inspect_hls_text(&text, &final_url, use_proxy, &headers, app)?;
                return Ok(json!({
                    "sourceType": "hls",
                    "resolvedUrl": final_url,
                    "durationSecs": hls.duration_secs,
                    "qualities": hls.qualities,
                    "selectedId": hls.selected_id,
                    "subtitles": hls.subtitles,
                    "audioTracks": hls.audio_tracks,
                    "isMaster": hls.is_master,
                    "variantUrls": hls.variant_urls
                }));
            }
            if let Some(found) = web::extract_hls_from_html(&text, &final_url) {
                let (hls_text, resolved) = fetch_playlist(&found.m3u8_url, use_proxy, &headers, app)?;
                let hls = inspect_hls_text(&hls_text, &resolved, use_proxy, &headers, app)?;
                let thumbnail = found.poster_url.as_deref().and_then(|poster| {
                    let client = request_client(app, use_proxy, 10).ok()?;
                    web::fetch_thumbnail_data_url(&client, poster)
                });
                return Ok(json!({
                    "sourceType": "hls",
                    "resolvedUrl": resolved,
                    "title": found.title,
                    "thumbnail": thumbnail,
                    "durationSecs": hls.duration_secs,
                    "qualities": hls.qualities,
                    "selectedId": hls.selected_id,
                    "subtitles": hls.subtitles,
                    "audioTracks": hls.audio_tracks,
                    "isMaster": hls.is_master,
                    "variantUrls": hls.variant_urls
                }));
            }
            Err(fallback_err.unwrap_or_else(|| {
                "No HLS (.m3u8) stream found on this page. Install yt-dlp (e.g. winget install yt-dlp.yt-dlp) to download from YouTube and other websites.".to_owned()
            }))
        };

        if web::find_ytdlp().is_some() {
            let client = request_client(app, use_proxy, 15)?;
            match web::inspect_ytdlp(url, use_proxy, proxy_url.as_deref(), &client) {
                Ok(info) => {
                    if info
                        .extractor
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case("generic"))
                    {
                        if let Ok((text, final_url)) =
                            fetch_playlist(url, use_proxy, &headers, app)
                        {
                            if web::is_hls_body(&text) {
                                return hls_payload(&text, final_url);
                            }
                        }
                    }
                    return Ok(json!({
                        "sourceType": "web",
                        "resolvedUrl": url,
                        "title": info.title,
                        "thumbnail": info.thumbnail,
                        "extractor": info.extractor,
                        "durationSecs": info.duration_secs,
                        "qualities": info.qualities,
                        "selectedId": info.selected_id,
                        "subtitles": info.subtitles,
                        "audioTracks": info.audio_tracks
                    }));
                }
                Err(ytdlp_err) => try_html_or_hls(Some(ytdlp_err)),
            }
        } else {
            try_html_or_hls(None)
        }
    })();

    result.map_err(|e| (400, e))
}
pub(crate) fn resolve_playlist_request(p: &Value, app: &App) -> Result<Value, String> {
    let url = p["url"]
        .as_str()
        .ok_or("URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.")?;
    validate_url(url)?;
    let use_proxy = p["useProxy"].as_bool().unwrap_or(false);
    let _ = context(app, use_proxy, 1)?;
    let offset = p["offset"].as_u64().unwrap_or(0) as usize;
    let limit = p["limit"]
        .as_u64()
        .map(|v| v as usize)
        .unwrap_or(web::DEFAULT_PLAYLIST_LIMIT)
        .clamp(1, web::MAX_PLAYLIST_LIMIT);
    let proxy_url = if use_proxy {
        app.effective_proxy_url()?
    } else {
        None
    };
    let inspected =
        web::inspect_ytdlp_playlist(url, offset, limit, use_proxy, proxy_url.as_deref())?;
    let entries: Vec<Value> = inspected
        .entries
        .into_iter()
        .map(|entry| {
            json!({
                "index": entry.index,
                "title": entry.title,
                "url": entry.url,
                "durationSeconds": entry.duration_secs,
                "thumbnailUrl": entry.thumbnail_url,
                "unavailable": entry.unavailable
            })
        })
        .collect();
    Ok(json!({
        "title": inspected.title,
        "extractor": inspected.extractor,
        "totalCount": inspected.total_count,
        "offset": inspected.offset,
        "limit": inspected.limit,
        "nextOffset": inspected.next_offset,
        "hasMore": inspected.has_more,
        "skippedCount": inspected.skipped_count,
        "entries": entries
    }))
}

pub(crate) fn thumbnail_inner(p: &Value, app: &App) -> Result<Value, (u16, String)> {
    let proxy = p["useProxy"].as_bool().unwrap_or(false);
    if let Some(image_url) = p["imageUrl"].as_str() {
        validate_url(image_url).map_err(|e| (400, e))?;
        let t = context(app, proxy, 1)
            .and_then(|_| request_client(app, proxy, 8))
            .map(|client| web::fetch_thumbnail_data_url(&client, image_url))
            .map_err(|e| (400, e))?;
        return Ok(json!({ "thumbnail": t }));
    }
    let url = p["url"]
        .as_str()
        .ok_or((400, "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".to_owned()))?;
    if p["sourceType"].as_str() == Some("direct") || direct::is_direct_media_url(url) {
        return Ok(json!({ "thumbnail": null }));
    }
    let headers = browser_headers(p);
    let result = context(app, proxy, 8)
        .and_then(|ctx| {
            HlsAdapter
                .preview_with_ffmpeg_and_headers(
                    url,
                    &ctx,
                    web::find_ffmpeg().as_deref(),
                    &headers,
                )
                .map_err(|e| e.message())
        })
        .map_err(|e| (400, e))?;
    Ok(json!({ "thumbnail": result }))
}

fn is_current_run(app: &App, job_id: &str, run_id: u64) -> bool {
    app.job_run_ids
        .lock()
        .unwrap()
        .get(job_id)
        .copied()
        == Some(run_id)
}

fn enqueue_task(app: &Arc<App>, task: PendingTask) {
    let job_id = task.job_id.clone();
    let run_id = task.run_id;
    let control = task.control.clone();
    app.job_run_ids.lock().unwrap().insert(job_id.clone(), run_id);
    app.controls.lock().unwrap().insert(job_id.clone(), (run_id, control));
    {
        let mut sched = app.scheduler.lock().unwrap();
        sched.pending_tasks.insert(run_id, task);
        sched.queue.enqueue(job_id, run_id);
    }
    dispatch_queued(app);
}

fn dispatch_queued(app: &Arc<App>) {
    dispatch_queued_with(app, |task, state| {
        std::thread::spawn(move || run_download(task, state));
    });
}

fn dispatch_queued_with(
    app: &Arc<App>,
    mut launcher: impl FnMut(PendingTask, Arc<App>),
) {
    let mut to_launch = Vec::new();
    {
        let mut sched = app.scheduler.lock().unwrap();
        while let Some((_job_id, run_id)) = sched.queue.next_dispatchable() {
            let Some(task) = sched.pending_tasks.remove(&run_id) else {
                sched.queue.finish(run_id);
                continue;
            };
            if task.control.cancel.load(Ordering::Relaxed)
                || task.control.pause.load(Ordering::Relaxed)
            {
                sched.queue.finish(run_id);
                continue;
            }
            to_launch.push(task);
        }
    }
    for task in to_launch {
        let now_ts = now();
        let started_at = now_ts.saturating_sub(task.params.prior_elapsed_ms);
        let mut notified = false;
        {
            let mut jobs = app.jobs.lock().unwrap();
            if is_current_run(app, &task.job_id, task.run_id) {
                if let Some(job) = jobs.get_mut(&task.job_id) {
                    if !matches!(
                        job["status"].as_str(),
                        Some("completed" | "error" | "cancelled" | "paused")
                    ) {
                        job["status"] = json!("downloading_playlist");
                        job["phase"] = json!("downloading_playlist");
                        job["startedAt"] = json!(started_at);
                        job["updatedAt"] = json!(now_ts);
                        let _ = persist(&app.job_dir, job);
                        notified = true;
                    }
                }
            }
        }
        if notified {
            app.notify_jobs();
            launcher(task, Arc::clone(app));
        } else {
            finish_run(app, &task.job_id, task.run_id);
        }
    }
}

fn finish_run(app: &Arc<App>, job_id: &str, run_id: u64) {
    {
        let mut sched = app.scheduler.lock().unwrap();
        sched.queue.finish(run_id);
        sched.pending_tasks.remove(&run_id);
    }
    {
        let mut controls = app.controls.lock().unwrap();
        if controls
            .get(job_id)
            .is_some_and(|(active_run_id, _)| *active_run_id == run_id)
        {
            controls.remove(job_id);
        }
    }
    let is_paused = app
        .jobs
        .lock()
        .unwrap()
        .get(job_id)
        .is_some_and(|j| j["status"] == "paused");
    if !is_paused {
        release_job_reservation(app, job_id);
    }
    unregister_active_host(app, run_id);
    dispatch_queued(app);
}

fn utc_date_iso() -> String {
    let days = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn compact_quality_token(quality_id: Option<&str>, quality_label: Option<&str>) -> Option<String> {
    if let Some(id) = quality_id {
        if id == "audio-m4a" {
            return Some("M4A".into());
        }
        if id == "audio-mp3" {
            return Some("MP3".into());
        }
        if let Some(h) = id.strip_prefix("web-h") {
            if !h.is_empty() && h.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("{h}p"));
            }
        }
    }
    quality_label
        .and_then(|raw| raw.split(" · ").next())
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("best available")
                && !s.eq_ignore_ascii_case("auto")
                && !s.eq_ignore_ascii_case("source playlist quality")
        })
        .map(str::to_owned)
}

fn reservation_key(dir: &Path, file_name: &str) -> String {
    format!(
        "{}|{}",
        dir.to_string_lossy().to_ascii_lowercase(),
        file_name.to_ascii_lowercase()
    )
}

fn reserve_unique_file_name(app: &App, dir: &Path, stem: &str, ext: &str) -> (String, String) {
    let mut reserved = app.reserved_outputs.lock().unwrap();
    let dir_prefix = format!("{}|", dir.to_string_lossy().to_ascii_lowercase());
    let local_reserved: HashSet<String> = reserved
        .iter()
        .filter_map(|key| key.strip_prefix(&dir_prefix).map(str::to_owned))
        .collect();
    let unique_path = unique_output_path(dir, stem, ext, &local_reserved);
    let file_name = unique_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{stem}.{ext}"));
    let key = reservation_key(dir, &file_name);
    reserved.insert(key.clone());
    (file_name, key)
}

fn release_job_reservation(app: &App, job_id: &str) {
    let key = app
        .jobs
        .lock()
        .unwrap()
        .get(job_id)
        .and_then(|j| j["reservationKey"].as_str().map(str::to_owned));
    if let Some(key) = key {
        app.reserved_outputs.lock().unwrap().remove(&key);
    }
}

fn parse_optional_seconds(value: Option<&Value>, label: &str) -> Result<Option<f64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(num)) => num
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| format!("{label} must be a finite number.")),
        Some(_) => Err(format!("{label} must be a number or null.")),
    }
}

fn parse_clip_range_from_payload(p: &Value) -> Result<Option<ClipRange>, String> {
    let start_seconds = parse_optional_seconds(p.get("clipStartSeconds"), "clipStartSeconds")?;
    let end_seconds = parse_optional_seconds(p.get("clipEndSeconds"), "clipEndSeconds")?;
    let accurate = p.get("clipAccurate").and_then(Value::as_bool).unwrap_or(false);
    let duration_secs = parse_optional_seconds(p.get("durationSecs"), "durationSecs")
        .ok()
        .flatten();
    ClipRange {
        start_seconds,
        end_seconds,
        accurate,
    }
    .validate(duration_secs)
}

fn clip_range_from_job(job: &Value) -> Option<ClipRange> {
    let start_seconds = job["clipStartSeconds"].as_f64();
    let end_seconds = job["clipEndSeconds"].as_f64();
    let accurate = job["clipAccurate"].as_bool().unwrap_or(false);
    ClipRange {
        start_seconds,
        end_seconds,
        accurate,
    }
    .validate(None)
    .ok()
    .flatten()
}

fn parse_subtitle_options_from_payload(p: &Value) -> Result<Option<SubtitleOptions>, String> {
    let mode = match p.get("subtitleMode") {
        None | Some(Value::Null) => SubtitleMode::None,
        Some(Value::String(raw)) => SubtitleMode::parse(raw)?,
        Some(_) => return Err("subtitleMode must be a string.".into()),
    };
    let raw_langs: Vec<String> = match p.get("subtitleLanguages") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(_) => return Err("subtitleLanguages must be an array of strings.".into()),
    };
    let languages = normalize_subtitle_languages(&raw_langs)?;
    let opts = SubtitleOptions { mode, languages };
    if opts.is_active() {
        Ok(Some(opts))
    } else {
        Ok(None)
    }
}

fn subtitle_options_from_job(job: &Value) -> Option<SubtitleOptions> {
    let mode = job["subtitleMode"]
        .as_str()
        .and_then(|s| SubtitleMode::parse(s).ok())?;
    let raw_langs: Vec<String> = job["subtitleLanguages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let languages = normalize_subtitle_languages(&raw_langs).ok()?;
    let opts = SubtitleOptions { mode, languages };
    opts.is_active().then_some(opts)
}

fn resolve_download_source_type(
    raw_source_type: Option<&str>,
    quality_id: Option<&str>,
) -> String {
    match raw_source_type {
        Some("web") => "web".to_owned(),
        Some("direct") => "direct".to_owned(),
        Some("hls") => "hls".to_owned(),
        _ if quality_id == Some("direct-source") => "direct".to_owned(),
        _ if quality_id.is_some_and(|q| q.starts_with("web-")) => "web".to_owned(),
        _ => "hls".to_owned(),
    }
}

fn resolve_effective_embed_metadata(requested: bool, ffmpeg_available: bool) -> (bool, Option<String>) {
    if requested && !ffmpeg_available {
        (
            false,
            Some(
                "FFmpeg is not installed; skipped embedding metadata, chapters, and cover art."
                    .to_owned(),
            ),
        )
    } else {
        (requested, None)
    }
}

fn parse_audio_track_ids_from_payload(p: &Value) -> Result<Vec<String>, String> {
    let Some(raw) = p.get("audioTrackIds") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err("audioTrackIds must be an array of track IDs.".to_owned());
    };
    let mut items = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(s) = entry.as_str() else {
            return Err("audioTrackIds entries must be strings.".to_owned());
        };
        items.push(s.to_owned());
    }
    normalize_audio_track_ids(&items)
}

fn resolve_job_output_dir(
    default_dir: &Path,
    explicit_output_dir: Option<PathBuf>,
    group_title: Option<&str>,
    use_group_subfolder: bool,
    output_format: OutputFormat,
    audio_subfolders: bool,
    audio_subfolder_name: &str,
) -> (PathBuf, Option<PathBuf>) {
    let has_explicit_dir = explicit_output_dir.is_some();
    let mut target_dir = explicit_output_dir.unwrap_or_else(|| default_dir.to_path_buf());
    let mut custom_target = has_explicit_dir;

    if !has_explicit_dir && audio_subfolders && output_format.is_audio_only() {
        let audio_folder = if audio_subfolder_name.trim().is_empty() {
            DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned()
        } else {
            sanitize_subfolder_name(audio_subfolder_name)
        };
        target_dir = target_dir.join(audio_folder);
        custom_target = true;
    }

    if use_group_subfolder {
        if let Some(title) = group_title {
            target_dir = target_dir.join(sanitize_subfolder_name(title));
            custom_target = true;
        }
    }

    (
        target_dir.clone(),
        if custom_target { Some(target_dir) } else { None },
    )
}

pub(crate) fn start_download_inner(
    p: &Value,
    app: &Arc<App>,
) -> Result<Value, (u16, String)> {
    let url = p["url"]
        .as_str()
        .ok_or((400, "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".to_owned()))?;
    validate_url(url).map_err(|e| (400, e))?;
    let clip = parse_clip_range_from_payload(p).map_err(|e| (400, e))?;
    if clip.is_some() && web::find_ffmpeg().is_none() {
        return Err((
            400,
            "FFmpeg is required for clip trimming. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH.".to_owned(),
        ));
    }
    let id = format!("{}-{}", now_nanos(), std::process::id());
    let raw_output_name = sanitize_filename_stem(p["outputName"].as_str().unwrap_or("hls-video"));
    let now_ts = now();
    let use_proxy = p["useProxy"].as_bool().unwrap_or(false);
    let concurrency = (p["concurrency"].as_u64().unwrap_or(8) as usize).clamp(1, 32);
    let quality_id = p["qualityId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let quality_label = p["qualityLabel"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let output_format = OutputFormat::from_quality_id(quality_id.as_deref());
    let raw_subtitles = parse_subtitle_options_from_payload(p).map_err(|e| (400, e))?;
    let subtitles = raw_subtitles.and_then(|s| s.effective_for(output_format));
    let audio_track_ids = parse_audio_track_ids_from_payload(p).map_err(|e| (400, e))?;
    let audio_track_label = p["audioTrackLabel"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if subtitles.as_ref().is_some_and(|s| s.mode.requires_ffmpeg()) && web::find_ffmpeg().is_none() {
        return Err((
            400,
            "FFmpeg is required for SRT conversion or embedding subtitles into MP4. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH.".to_owned(),
        ));
    }
    let explicit_output_dir = match p.get("outputDir") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            if raw.trim().is_empty() {
                None
            } else {
                let dir = validate_output_dir_override(raw).map_err(|msg| (400, msg))?;
                if let Err(err) = fs::create_dir_all(&dir) {
                    return Err((
                        400,
                        format!("Cannot create or access outputDir folder: {err}"),
                    ));
                }
                Some(dir)
            }
        }
        Some(_) => {
            return Err((400, "outputDir must be a folder path string or null.".to_owned()));
        }
    };
    let raw_group_id = match p.get("groupId") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if is_valid_group_id(trimmed) {
                Some(trimmed.to_owned())
            } else {
                return Err((400, "Invalid groupId format.".to_owned()));
            }
        }
        Some(_) => return Err((400, "groupId must be a string or null.".to_owned())),
    };
    let mut group_title = match p.get("groupTitle") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => sanitize_group_title(raw),
        Some(_) => return Err((400, "groupTitle must be a string or null.".to_owned())),
    };
    if let (Some(gid), None) = (raw_group_id.as_deref(), group_title.as_ref()) {
        let existing_title = app
            .jobs
            .lock()
            .unwrap()
            .values()
            .find(|j| j["groupId"].as_str() == Some(gid))
            .and_then(|j| j["groupTitle"].as_str())
            .and_then(sanitize_group_title);
        if let Some(found) = existing_title {
            group_title = Some(found);
        } else {
            return Err((
                400,
                "groupTitle is required when groupId is provided.".to_owned(),
            ));
        }
    }
    let group_id = match (raw_group_id, group_title.as_ref()) {
        (Some(gid), Some(_)) => Some(gid),
        (None, Some(_)) => Some(format!("grp-{}-{}", now_nanos(), std::process::id())),
        _ => None,
    };
    let group_source = if group_id.is_some() {
        Some(
            normalize_group_source(p.get("groupSource").and_then(Value::as_str))
                .unwrap_or("manual")
                .to_owned(),
        )
    } else {
        None
    };
    let group_index = if group_id.is_some() {
        p.get("groupIndex").and_then(Value::as_u64)
    } else {
        None
    };
    let settings_snap = app.settings.read().unwrap().clone();
    let embed_requested = p
        .get("embedMetadata")
        .and_then(Value::as_bool)
        .unwrap_or(settings_snap.embed_metadata);
    let (embed_metadata, metadata_warning) =
        resolve_effective_embed_metadata(embed_requested, web::find_ffmpeg().is_some());
    let use_group_subfolder = p
        .get("groupSubfolder")
        .and_then(Value::as_bool)
        .unwrap_or(settings_snap.group_subfolders);
    let (effective_dir, output_dir) = resolve_job_output_dir(
        &settings_snap.output_dir,
        explicit_output_dir,
        group_title.as_deref(),
        use_group_subfolder,
        output_format,
        settings_snap.audio_subfolders,
        &settings_snap.audio_subfolder_name,
    );
    let url_hash = normalized_url_hash(url);
    let template = app.settings.read().unwrap().filename_template.clone();
    let quality_token = compact_quality_token(quality_id.as_deref(), quality_label.as_deref());
    let date_token = utc_date_iso();
    let clip_token = clip.and_then(|c| c.filename_token());
    let clip_label = clip.and_then(|c| c.display_label());
    let templated_stem = render_filename_template_with_clip(
        &template,
        &raw_output_name,
        quality_token.as_deref(),
        Some(&date_token),
        clip_token.as_deref(),
    );
    let (file_name, res_key) =
        reserve_unique_file_name(app, &effective_dir, &templated_stem, output_format.extension());
    let source_type = resolve_download_source_type(p["sourceType"].as_str(), quality_id.as_deref());
    let parsed_headers = browser_headers(p);
    let requires_browser_session = parsed_headers
        .values()
        .any(|h| h.contains_key("cookie") || h.contains_key("authorization"));
    let mut job = json!({
        "id": id,
        "schemaVersion": 1,
        "sourceType": source_type,
        "outputFormat": output_format.extension(),
        "status": "queued",
        "phase": "queued",
        "progress": 0,
        "downloadedBytes": 0,
        "totalSegments": 0,
        "completedSegments": 0,
        "speedBytesPerSec": 0,
        "error": null,
        "route": if use_proxy { "proxy" } else { "direct" },
        "egressIp": null,
        "fileName": file_name,
        "outputName": raw_output_name,
        "outputDir": output_dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
        "reservationKey": res_key,
        "requiresBrowserSession": requires_browser_session,
        "clipStartSeconds": clip.and_then(|c| c.start_seconds),
        "clipEndSeconds": clip.and_then(|c| c.end_seconds),
        "clipAccurate": clip.is_some_and(|c| c.accurate),
        "clipLabel": clip_label,
        "subtitleMode": subtitles.as_ref().map_or("none", |s| s.mode.as_str()),
        "subtitleLanguages": subtitles.as_ref().map(|s| s.languages.clone()).unwrap_or_default(),
        "subtitleLabel": subtitles.as_ref().and_then(SubtitleOptions::display_label),
        "subtitleFiles": [],
        "audioTrackIds": audio_track_ids,
        "audioTrackLabel": audio_track_label,
        "embedMetadata": embed_metadata,
        "metadataWarning": metadata_warning,
        "createdAt": now_ts,
        "updatedAt": now_ts,
        "startedAt": null,
        "finishedAt": null,
        "output": null,
        "fileSize": null,
        "fileUrl": null,
        "sourceUrl": url,
        "selectedQualityId": quality_id,
        "selectedQualityLabel": quality_label,
        "concurrency": concurrency,
        "useProxy": use_proxy,
        "elapsedMs": 0,
        "qualityLabel": null
    });
    if let Some(obj) = job.as_object_mut() {
        obj.insert("groupId".into(), json!(group_id));
        obj.insert("groupTitle".into(), json!(group_title));
        obj.insert("groupSource".into(), json!(group_source));
        obj.insert("groupIndex".into(), json!(group_index));
        obj.insert("urlHash".into(), json!(url_hash));
    }
    persist(&app.job_dir, &job).map_err(|_| (500, "job persistence failed".to_owned()))?;
    app.jobs.lock().unwrap().insert(id.clone(), job);
    if !parsed_headers.is_empty() {
        // Strictly memory-only; never persisted to disk.
        app.session_headers
            .lock()
            .unwrap()
            .insert(id.clone(), parsed_headers.clone());
    }
    app.notify_jobs();
    let route = if use_proxy { "proxy" } else { "direct" };
    println!("[job {id}] queued (route={route}, format={})", output_format.extension());
    let run_id = app.alloc_run_id();
    let task = PendingTask {
        job_id: id.clone(),
        run_id,
        params: DownloadParams {
            url: url.to_owned(),
            source_type,
            quality_id,
            concurrency,
            use_proxy,
            file_name,
            output_dir,
            browser_headers: parsed_headers,
            prior_elapsed_ms: 0,
            clip,
            subtitles,
            audio_track_ids,
            embed_metadata,
        },
        control: RunControl::new(),
    };
    enqueue_task(app, task);
    Ok(json!({ "id": id }))
}

#[cfg(test)]
fn prepare_retry_task(app: &App, id: &str) -> Result<(PendingTask, Value), (u16, String)> {
    prepare_retry_task_with_options(app, id, false, HashMap::new())
        .map(|(task, payload, _)| (task, payload))
}

fn prepare_retry_task_with_options(
    app: &App,
    id: &str,
    fresh: bool,
    incoming_headers: SessionHeaders,
) -> Result<(PendingTask, Value, bool), (u16, String)> {
    let mut jobs = app.jobs.lock().unwrap();
    let Some(job) = jobs.get_mut(id) else {
        return Err((404, "Job tidak ditemukan.".into()));
    };
    let status = job["status"].as_str().unwrap_or("").to_owned();
    if !matches!(status.as_str(), "error" | "cancelled") {
        return Err((409, "Only failed or cancelled downloads can be retried.".into()));
    }
    let Some(url) = job["sourceUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return Err((400, "Retry unavailable: source URL was not stored for this job.".into()));
    };
    if let Err(err) = validate_url(&url) {
        return Err((400, err));
    }
    let quality_id = job["selectedQualityId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let quality_label = job["selectedQualityLabel"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let output_format = OutputFormat::from_quality_id(quality_id.as_deref());
    let source_type = match job["sourceType"].as_str() {
        Some("web") => "web".to_owned(),
        Some("direct") => "direct".to_owned(),
        Some("hls") => "hls".to_owned(),
        _ if quality_id.as_deref() == Some("direct-source") => "direct".to_owned(),
        _ if quality_id.as_deref().is_some_and(|q| q.starts_with("web-")) => "web".to_owned(),
        _ => "hls".to_owned(),
    };
    let concurrency = (job["concurrency"].as_u64().unwrap_or(8) as usize).clamp(1, 32);
    let use_proxy = job["useProxy"].as_bool().unwrap_or(false);
    let existing_file_name = job["fileName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fallback_name = existing_file_name.as_deref().unwrap_or("hls-video");
    let output_name = sanitize_filename_stem(job["outputName"].as_str().unwrap_or(fallback_name));
    let output_dir = job["outputDir"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let effective_dir = output_dir.clone().unwrap_or_else(|| app.output_dir());
    let template = app.settings.read().unwrap().filename_template.clone();
    let quality_token = compact_quality_token(quality_id.as_deref(), quality_label.as_deref());
    let date_token = utc_date_iso();
    let clip = clip_range_from_job(job);
    let subtitles = subtitle_options_from_job(job).and_then(|s| s.effective_for(output_format));
    let audio_track_ids = job["audioTrackIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let embed_metadata = job["embedMetadata"].as_bool().unwrap_or(false);
    let clip_token = clip.and_then(|c| c.filename_token());
    let templated_stem = render_filename_template_with_clip(
        &template,
        &output_name,
        quality_token.as_deref(),
        Some(&date_token),
        clip_token.as_deref(),
    );
    let mut resume_partial =
        !fresh && status == "error" && has_resumable_partial_files(&app.data_dir, id);
    drop(jobs);

    let (file_name, res_key) = if resume_partial {
        let reused = existing_file_name.as_ref().and_then(|name| {
            let key = reservation_key(&effective_dir, name);
            let mut reserved = app.reserved_outputs.lock().unwrap();
            if !reserved.contains(&key) && !effective_dir.join(name).exists() {
                reserved.insert(key.clone());
                Some((name.clone(), key))
            } else {
                None
            }
        });
        if let Some(pair) = reused {
            pair
        } else {
            if source_type == "web" {
                // yt-dlp .part filenames are tied to the target filename; start fresh if renamed.
                resume_partial = false;
            }
            reserve_unique_file_name(app, &effective_dir, &templated_stem, output_format.extension())
        }
    } else {
        reserve_unique_file_name(app, &effective_dir, &templated_stem, output_format.extension())
    };

    let stored_headers = app
        .session_headers
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .unwrap_or_default();
    let headers = if !incoming_headers.is_empty() {
        incoming_headers
    } else {
        stored_headers
    };

    let mut jobs = app.jobs.lock().unwrap();
    let Some(job) = jobs.get_mut(id) else {
        app.reserved_outputs.lock().unwrap().remove(&res_key);
        return Err((404, "Job tidak ditemukan.".into()));
    };
    let now_ts = now();
    let prior_elapsed_ms = if resume_partial {
        job["elapsedMs"].as_u64().unwrap_or(0)
    } else {
        0
    };
    job["status"] = json!("queued");
    job["phase"] = json!("queued");
    job["speedBytesPerSec"] = json!(0);
    job["error"] = Value::Null;
    job["output"] = Value::Null;
    job["fileUrl"] = Value::Null;
    job["egressIp"] = Value::Null;
    job["finishedAt"] = Value::Null;
    job["updatedAt"] = json!(now_ts);
    job["route"] = json!(if use_proxy { "proxy" } else { "direct" });
    job["sourceType"] = json!(source_type);
    job["outputFormat"] = json!(output_format.extension());
    job["concurrency"] = json!(concurrency);
    job["useProxy"] = json!(use_proxy);
    job["outputName"] = json!(output_name);
    job["fileName"] = json!(file_name);
    job["reservationKey"] = json!(res_key);
    if !resume_partial {
        job["progress"] = json!(0);
        job["downloadedBytes"] = json!(0);
        job["completedSegments"] = json!(0);
        job["totalSegments"] = json!(0);
        job["elapsedMs"] = json!(0);
        job["fileSize"] = Value::Null;
        job["startedAt"] = Value::Null;
    }

    persist(&app.job_dir, job)
        .map_err(|_| (500, "Failed saving retry job state.".into()))?;
    if !resume_partial {
        cleanup_job_partial_dir(&app.data_dir, id);
    }
    let payload = public_job(job, &app.output_dir());
    drop(jobs);
    if !headers.is_empty() {
        app.session_headers
            .lock()
            .unwrap()
            .insert(id.to_owned(), headers.clone());
    }
    let run_id = app.alloc_run_id();
    let task = PendingTask {
        job_id: id.to_owned(),
        run_id,
        params: DownloadParams {
            url,
            source_type,
            quality_id,
            concurrency,
            use_proxy,
            file_name,
            output_dir,
            browser_headers: headers,
            prior_elapsed_ms,
            clip,
            subtitles,
            audio_track_ids,
            embed_metadata,
        },
        control: RunControl::new(),
    };
    Ok((task, payload, resume_partial))
}

pub(crate) fn retry_job_inner(
    app: &Arc<App>,
    id: &str,
    req_payload: &Value,
) -> Result<Value, (u16, String)> {
    let fresh = req_payload["fresh"].as_bool().unwrap_or(false);
    let incoming_headers = browser_headers(req_payload);
    let (task, mut payload, resume_partial) =
        prepare_retry_task_with_options(app, id, fresh, incoming_headers)?;
    let route = if task.params.use_proxy {
        "proxy"
    } else {
        "direct"
    };
    println!("[job {id}] retry queued (route={route}, resume_partial={resume_partial})");
    app.notify_jobs();
    enqueue_task(app, task);
    if let Some(latest) = app.jobs.lock().unwrap().get(id) {
        payload = public_job(latest, &app.output_dir());
    }
    Ok(payload)
}

fn pause_job_state(app: &Arc<App>, id: &str) -> Result<Value, (u16, String)> {
    let mut jobs = app.jobs.lock().unwrap();
    let Some(j) = jobs.get_mut(id) else {
        return Err((404, "Job tidak ditemukan.".into()));
    };
    let status = j["status"].as_str().unwrap_or("");
    if matches!(status, "paused" | "completed" | "error" | "cancelled") {
        return Err((409, "Only active or queued downloads can be paused.".into()));
    }
    if let Some((_, ctrl)) = app.controls.lock().unwrap().get(id) {
        ctrl.pause.store(true, Ordering::Relaxed);
    }
    let removed_runs = {
        let mut sched = app.scheduler.lock().unwrap();
        let runs = sched.queue.cancel_queued(id);
        for run_id in &runs {
            sched.pending_tasks.remove(run_id);
        }
        runs
    };
    j["status"] = json!("paused");
    j["phase"] = json!("paused");
    j["speedBytesPerSec"] = json!(0);
    j["error"] = Value::Null;
    j["finishedAt"] = Value::Null;
    j["updatedAt"] = json!(now());
    persist(&app.job_dir, j).ok();
    let payload = public_job(j, &app.output_dir());
    drop(jobs);
    if !removed_runs.is_empty() {
        let mut controls = app.controls.lock().unwrap();
        if controls
            .get(id)
            .is_some_and(|(run_id, _)| removed_runs.contains(run_id))
        {
            controls.remove(id);
        }
    }
    app.notify_jobs();
    Ok(payload)
}

pub(crate) fn pause_job_inner(app: &Arc<App>, id: &str) -> Result<Value, (u16, String)> {
    let payload = pause_job_state(app, id)?;
    println!("[job {id}] pause requested");
    Ok(payload)
}

fn prepare_resume_task(
    app: &App,
    id: &str,
    payload: &Value,
) -> Result<(PendingTask, Value), (u16, String)> {
    let incoming_headers = browser_headers(payload);
    let stored_headers = app
        .session_headers
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .unwrap_or_default();
    let resolved_headers = if !incoming_headers.is_empty() {
        incoming_headers
    } else {
        stored_headers
    };

    let mut jobs = app.jobs.lock().unwrap();
    let Some(job) = jobs.get_mut(id) else {
        return Err((404, "Job tidak ditemukan.".into()));
    };
    if job["status"].as_str() != Some("paused") {
        return Err((409, "Only paused downloads can be resumed.".into()));
    }
    let Some(url) = job["sourceUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return Err((400, "Resume unavailable: source URL was not stored for this job.".into()));
    };
    if let Err(err) = validate_url(&url) {
        return Err((400, err));
    }
    let requires_headers = job["requiresBrowserSession"].as_bool().unwrap_or(false);
    if requires_headers && resolved_headers.is_empty() {
        return Err((
            409,
            "Cannot resume after restart: this download used temporary browser-session headers that are kept in memory only. Re-capture the stream from the browser extension to download it again.".into(),
        ));
    }

    let quality_id = job["selectedQualityId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let output_format = OutputFormat::from_quality_id(quality_id.as_deref());
    let source_type = match job["sourceType"].as_str() {
        Some("web") => "web".to_owned(),
        Some("direct") => "direct".to_owned(),
        Some("hls") => "hls".to_owned(),
        _ if quality_id.as_deref() == Some("direct-source") => "direct".to_owned(),
        _ if quality_id.as_deref().is_some_and(|q| q.starts_with("web-")) => "web".to_owned(),
        _ => "hls".to_owned(),
    };
    let concurrency = (job["concurrency"].as_u64().unwrap_or(8) as usize).clamp(1, 32);
    let use_proxy = job["useProxy"].as_bool().unwrap_or(false);
    let output_dir = job["outputDir"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let effective_dir = output_dir.clone().unwrap_or_else(|| app.output_dir());
    let file_name = job["fileName"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("download.{}", output_format.extension()));
    let res_key = job["reservationKey"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| reservation_key(&effective_dir, &file_name));
    app.reserved_outputs.lock().unwrap().insert(res_key.clone());

    let clip = clip_range_from_job(job);
    let subtitles = subtitle_options_from_job(job).and_then(|s| s.effective_for(output_format));
    let audio_track_ids = job["audioTrackIds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let embed_metadata = job["embedMetadata"].as_bool().unwrap_or(false);
    let prior_elapsed_ms = job["elapsedMs"].as_u64().unwrap_or(0);
    job["status"] = json!("queued");
    job["phase"] = json!("queued");
    job["speedBytesPerSec"] = json!(0);
    job["error"] = Value::Null;
    job["finishedAt"] = Value::Null;
    job["updatedAt"] = json!(now());
    job["reservationKey"] = json!(res_key);
    job["fileName"] = json!(file_name);
    persist(&app.job_dir, job)
        .map_err(|_| (500, "Failed saving resumed job state.".into()))?;
    let pub_payload = public_job(job, &app.output_dir());
    drop(jobs);

    if !resolved_headers.is_empty() {
        app.session_headers
            .lock()
            .unwrap()
            .insert(id.to_owned(), resolved_headers.clone());
    }

    let run_id = app.alloc_run_id();
    let task = PendingTask {
        job_id: id.to_owned(),
        run_id,
        params: DownloadParams {
            url,
            source_type,
            quality_id,
            concurrency,
            use_proxy,
            file_name,
            output_dir,
            browser_headers: resolved_headers,
            prior_elapsed_ms,
            clip,
            subtitles,
            audio_track_ids,
            embed_metadata,
        },
        control: RunControl::new(),
    };
    Ok((task, pub_payload))
}

pub(crate) fn resume_job_inner(
    app: &Arc<App>,
    id: &str,
    payload: &Value,
) -> Result<Value, (u16, String)> {
    let (task, mut pub_payload) = prepare_resume_task(app, id, payload)?;
    let route = if task.params.use_proxy {
        "proxy"
    } else {
        "direct"
    };
    println!("[job {id}] resume queued (route={route})");
    app.notify_jobs();
    enqueue_task(app, task);
    if let Some(latest) = app.jobs.lock().unwrap().get(id) {
        pub_payload = public_job(latest, &app.output_dir());
    }
    Ok(pub_payload)
}

enum RunOutcome {
    Completed(intclip_hls::DownloadResult),
    Cancelled,
    Paused,
    Failed(String),
}

fn run_download(task: PendingTask, app: Arc<App>) {
    let _slot_guard = SlotGuard {
        app: Arc::clone(&app),
        job_id: task.job_id.clone(),
        run_id: task.run_id,
    };
    let id = task.job_id;
    let run_id = task.run_id;
    let params = task.params;
    let control = task.control;
    let cancel = control.cancel;
    let pause = control.pause;

    if cancel.load(Ordering::Relaxed)
        || pause.load(Ordering::Relaxed)
        || !is_current_run(&app, &id, run_id)
    {
        return;
    }

    let started = std::time::Instant::now();
    let prior_elapsed_ms = params.prior_elapsed_ms;
    let proxy = params.use_proxy;
    let speed_limit_kbps = app.settings.read().unwrap().speed_limit_kbps;
    let browser_headers = params.browser_headers;
    let partial_dir = job_partial_dir(&app.data_dir, &id);
    let host_key = host_group_key(&params.url);
    let (_same_host_active, host_limiter) =
        register_active_host(&app, run_id, &host_key, params.concurrency);
    let outcome: RunOutcome = match (|| -> Result<intclip_hls::DownloadResult, RunOutcome> {
        let ctx = context(&app, proxy, params.concurrency).map_err(RunOutcome::Failed)?;
        let client = request_client(&app, proxy, 15).map_err(RunOutcome::Failed)?;
        let ip = client
            .get("https://api.ipify.org")
            .send()
            .map_err(|e| RunOutcome::Failed(network_error(&e)))?
            .text()
            .map_err(|e| RunOutcome::Failed(network_error(&e)))?
            .trim()
            .to_owned();
        if ip.is_empty()
            || !ip
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, '.' | ':'))
        {
            return Err(RunOutcome::Failed(
                "Layanan pemeriksaan IP mengembalikan respons yang tidak valid.".into(),
            ));
        }
        if cancel.load(Ordering::Relaxed) || !is_current_run(&app, &id, run_id) {
            return Err(RunOutcome::Cancelled);
        }
        if pause.load(Ordering::Relaxed) {
            return Err(RunOutcome::Paused);
        }
        let mut j = app.jobs.lock().unwrap();
        if let Some(job) = j.get_mut(&id) {
            if matches!(
                job["status"].as_str(),
                Some("cancelled" | "paused" | "error" | "completed")
            ) {
                return Err(if job["status"] == "paused" {
                    RunOutcome::Paused
                } else {
                    RunOutcome::Cancelled
                });
            }
            job["egressIp"] = json!(ip);
            job["status"] = json!("downloading_playlist");
            job["phase"] = json!("downloading_playlist");
            persist(&app.job_dir, job).ok();
        }
        drop(j);
        app.notify_jobs();
        println!("[job {id}] egress check passed; resolving playlist");
        let target_output_dir = params
            .output_dir
            .clone()
            .unwrap_or_else(|| app.output_dir());
        fs::create_dir_all(&target_output_dir)
            .map_err(|e| RunOutcome::Failed(format!("Cannot create output folder: {e}")))?;
        let out = target_output_dir.join(&params.file_name);
        if params.source_type == "direct" {
            let client = streaming_request_client_for_url(&app, proxy, &params.url)
                .map_err(RunOutcome::Failed)?;
            let last_persist = Arc::new(Mutex::new(std::time::Instant::now()));
            let last_emit = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(1)));
            let out_res = direct::download_direct(
                &params.url,
                &out,
                &partial_dir,
                &client,
                &browser_headers,
                params.concurrency,
                speed_limit_kbps,
                params.clip.as_ref(),
                web::find_ffmpeg().as_deref(),
                &cancel,
                &pause,
                {
                    let app = Arc::clone(&app);
                    let id = id.clone();
                    move |dp| {
                        if !is_current_run(&app, &id, run_id) {
                            return;
                        }
                        let now_instant = std::time::Instant::now();
                        let persist_now = {
                            let mut last = last_persist.lock().unwrap();
                            if now_instant.duration_since(*last) >= Duration::from_secs(1) {
                                *last = now_instant;
                                true
                            } else {
                                false
                            }
                        };
                        let emit_now = {
                            let mut last = last_emit.lock().unwrap();
                            if now_instant.duration_since(*last) >= Duration::from_millis(200) {
                                *last = now_instant;
                                true
                            } else {
                                false
                            }
                        };
                        let mut changed = false;
                        if let Some(j) = app.jobs.lock().unwrap().get_mut(&id) {
                            if matches!(
                                j["status"].as_str(),
                                Some("cancelled" | "error" | "completed" | "paused")
                            ) {
                                return;
                            }
                            j["status"] = json!(dp.phase);
                            j["phase"] = json!(dp.phase);
                            j["progress"] = json!(dp.progress);
                            if dp.downloaded_bytes > 0 {
                                j["downloadedBytes"] = json!(dp.downloaded_bytes);
                            }
                            if dp.total_bytes > 0 {
                                j["fileSize"] = json!(dp.total_bytes);
                            }
                            if dp.speed_bytes_per_sec > 0 {
                                j["speedBytesPerSec"] = json!(dp.speed_bytes_per_sec);
                            }
                            j["elapsedMs"] =
                                json!(prior_elapsed_ms.saturating_add(started.elapsed().as_millis() as u64));
                            j["updatedAt"] = json!(now());
                            if persist_now {
                                let _ = persist(&app.job_dir, j);
                            }
                            changed = true;
                        }
                        if changed && emit_now {
                            app.notify_jobs();
                        }
                    }
                },
            )
            .map_err(|err| match err {
                direct::DirectDownloadError::Cancelled => RunOutcome::Cancelled,
                direct::DirectDownloadError::Paused => RunOutcome::Paused,
                direct::DirectDownloadError::Failed(msg) => RunOutcome::Failed(msg),
            })?;
            return Ok(intclip_hls::DownloadResult {
                path: out_res.path,
                size_bytes: out_res.size_bytes,
                downloaded_bytes: out_res.downloaded_bytes,
                selected_quality_label: Some(out_res.quality_label),
                subtitle_files: Vec::new(),
                subtitle_languages: Vec::new(),
            });
        }
        if params.source_type == "web" {
            wait_web_host_stagger(&app, &host_key, &cancel, &pause, &id, run_id)?;
            let web_concurrency = effective_web_concurrency(
                params.concurrency,
                active_host_count(&app, &host_key),
            );
            let proxy_url = if proxy {
                app.effective_proxy_url().map_err(RunOutcome::Failed)?
            } else {
                None
            };
            let last_persist = Arc::new(Mutex::new(std::time::Instant::now()));
            let last_emit = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(1)));
            let out_res = web::download_ytdlp(
                &params.url,
                &out,
                params.quality_id.as_deref(),
                web_concurrency,
                speed_limit_kbps,
                proxy,
                proxy_url.as_deref(),
                Some(&partial_dir),
                params.clip.as_ref(),
                params.subtitles.as_ref(),
                &params.audio_track_ids,
                params.embed_metadata,
                &cancel,
                &pause,
                {
                    let app = Arc::clone(&app);
                    let id = id.clone();
                    move |wp| {
                        if !is_current_run(&app, &id, run_id) {
                            return;
                        }
                        let now_instant = std::time::Instant::now();
                        let persist_now = {
                            let mut last = last_persist.lock().unwrap();
                            if now_instant.duration_since(*last) >= Duration::from_secs(1) {
                                *last = now_instant;
                                true
                            } else {
                                false
                            }
                        };
                        let emit_now = {
                            let mut last = last_emit.lock().unwrap();
                            if now_instant.duration_since(*last) >= Duration::from_millis(200) {
                                *last = now_instant;
                                true
                            } else {
                                false
                            }
                        };
                        let mut changed = false;
                        if let Some(j) = app.jobs.lock().unwrap().get_mut(&id) {
                            if matches!(
                                j["status"].as_str(),
                                Some("cancelled" | "error" | "completed" | "paused")
                            ) {
                                return;
                            }
                            j["status"] = json!(wp.phase);
                            j["phase"] = json!(wp.phase);
                            j["progress"] = json!(wp.progress);
                            if wp.downloaded_bytes > 0 {
                                j["downloadedBytes"] = json!(wp.downloaded_bytes);
                            }
                            if wp.total_bytes > 0 {
                                j["fileSize"] = json!(wp.total_bytes);
                            }
                            if wp.speed_bytes_per_sec > 0 {
                                j["speedBytesPerSec"] = json!(wp.speed_bytes_per_sec);
                            }
                            j["elapsedMs"] =
                                json!(prior_elapsed_ms.saturating_add(started.elapsed().as_millis() as u64));
                            j["updatedAt"] = json!(now());
                            if persist_now {
                                let _ = persist(&app.job_dir, j);
                            }
                            changed = true;
                        }
                        if changed && emit_now {
                            app.notify_jobs();
                        }
                    }
                },
            )
            .map_err(|err| match err {
                web::WebDownloadError::Cancelled => RunOutcome::Cancelled,
                web::WebDownloadError::Paused => RunOutcome::Paused,
                web::WebDownloadError::Failed(msg) => RunOutcome::Failed(msg),
            })?;
            return Ok(intclip_hls::DownloadResult {
                path: out_res.path,
                size_bytes: out_res.size_bytes,
                downloaded_bytes: out_res.downloaded_bytes,
                selected_quality_label: Some(out_res.quality_label),
                subtitle_files: out_res.subtitle_files,
                subtitle_languages: params
                    .subtitles
                    .as_ref()
                    .map(|s| s.languages.clone())
                    .unwrap_or_default(),
            });
        }
        let req = DownloadRequest {
            playlist_url: params.url.clone(),
            output_dir: target_output_dir.clone(),
            file_name: out.file_name().unwrap().to_string_lossy().into_owned(),
            selected_quality_id: params.quality_id.clone(),
            ffmpeg_path: web::find_ffmpeg(),
            speed_limit_kbps,
            partial_dir: Some(partial_dir.clone()),
            clip_start_seconds: params.clip.and_then(|c| c.start_seconds),
            clip_end_seconds: params.clip.and_then(|c| c.end_seconds),
            clip_accurate: params.clip.is_some_and(|c| c.accurate),
            subtitle_mode: params
                .subtitles
                .as_ref()
                .map_or(SubtitleMode::None, |s| s.mode),
            subtitle_languages: params
                .subtitles
                .as_ref()
                .map(|s| s.languages.clone())
                .unwrap_or_default(),
            audio_track_ids: params.audio_track_ids.clone(),
            metadata_title: if params.embed_metadata {
                Some(
                    Path::new(&params.file_name)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&params.file_name)
                        .to_owned(),
                )
            } else {
                None
            },
            cover_art_path: None,
        };
        let session_base_bytes = Arc::new(Mutex::new(None::<u64>));
        let last_phase_persist = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(5)));
        let last_phase_emit = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(1)));
        let last_phase_log = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(10)));
        HlsAdapter
            .download_to_resumable_with_phase_and_limiter(
                &req,
                &ctx,
                &cancel,
                &pause,
                &browser_headers,
                Some(host_limiter),
                Arc::new({
                    let app = Arc::clone(&app);
                    let id = id.clone();
                    let last_persist = Arc::new(Mutex::new(std::time::Instant::now()));
                    let last_emit = Arc::new(Mutex::new(std::time::Instant::now() - Duration::from_secs(1)));
                    let last_log = Arc::new(Mutex::new(std::time::Instant::now()));
                    let session_base_bytes = Arc::clone(&session_base_bytes);
                    move |done, total, bytes| {
                        if !is_current_run(&app, &id, run_id) {
                            return;
                        }
                        let base_bytes = {
                            let mut base = session_base_bytes.lock().unwrap();
                            *base.get_or_insert(bytes)
                        };
                        let session_bytes = bytes.saturating_sub(base_bytes);
                        let now_instant = std::time::Instant::now();
                        let persist_now = {
                            let mut last = last_persist.lock().unwrap();
                            if done == total || now_instant.duration_since(*last) >= Duration::from_secs(1) {
                                *last = now_instant;
                                true
                            } else { false }
                        };
                        let emit_now = {
                            let mut last = last_emit.lock().unwrap();
                            if done == total || now_instant.duration_since(*last) >= Duration::from_millis(200) {
                                *last = now_instant;
                                true
                            } else { false }
                        };
                        let log_now = {
                            let mut last = last_log.lock().unwrap();
                            if now_instant.duration_since(*last) >= Duration::from_secs(5) {
                                *last = now_instant;
                                true
                            } else { false }
                        };
                        let mut changed = false;
                        if let Some(j) = app.jobs.lock().unwrap().get_mut(&id) {
                            if matches!(
                                j["status"].as_str(),
                                Some("cancelled" | "error" | "completed" | "paused" | "merging" | "remuxing")
                            ) {
                                return;
                            }
                            j["status"] = json!("downloading_segments");
                            j["phase"] = json!("downloading_segments");
                            j["completedSegments"] = json!(done);
                            j["totalSegments"] = json!(total);
                            j["progress"] = json!(if total == 0 {
                                0
                            } else {
                                (done * 90 / total) as u8
                            });
                            j["downloadedBytes"] = json!(bytes);
                            j["speedBytesPerSec"] =
                                json!(session_bytes / started.elapsed().as_secs().max(1));
                            j["elapsedMs"] =
                                json!(prior_elapsed_ms.saturating_add(started.elapsed().as_millis() as u64));
                            j["updatedAt"] = json!(now());
                            if persist_now { let _ = persist(&app.job_dir, j); }
                            if log_now {
                                println!("[job {id}] downloading {done}/{total} segments ({:.0}%) · {} · {}", if total == 0 { 0.0 } else { done as f64 * 100.0 / total as f64 }, format_size(bytes), format_rate(session_bytes, started.elapsed()));
                            }
                            changed = true;
                        }
                        if changed && emit_now {
                            app.notify_jobs();
                        }
                    }
                }),
                Arc::new({
                    let app = Arc::clone(&app);
                    let id = id.clone();
                    move |phase, pct| {
                        if !is_current_run(&app, &id, run_id) {
                            return;
                        }
                        let phase_str = match phase {
                            intclip_hls::HlsPhase::DownloadingSegments => "downloading_segments",
                            intclip_hls::HlsPhase::Merging => "merging",
                            intclip_hls::HlsPhase::Remuxing => "remuxing",
                        };
                        let clamped = pct.clamp(90, 99);
                        let now_instant = std::time::Instant::now();
                        let mut phase_changed = false;
                        let mut updated = false;
                        if let Some(j) = app.jobs.lock().unwrap().get_mut(&id) {
                            if matches!(
                                j["status"].as_str(),
                                Some("cancelled" | "error" | "completed" | "paused")
                            ) {
                                return;
                            }
                            phase_changed = j["status"].as_str() != Some(phase_str);
                            let prev_pct = j["progress"].as_u64().unwrap_or(0) as u8;
                            let next_pct = clamped.max(prev_pct);
                            j["status"] = json!(phase_str);
                            j["phase"] = json!(phase_str);
                            j["progress"] = json!(next_pct);
                            j["speedBytesPerSec"] = json!(0);
                            j["elapsedMs"] =
                                json!(prior_elapsed_ms.saturating_add(started.elapsed().as_millis() as u64));
                            j["updatedAt"] = json!(now());
                            let persist_now = {
                                let mut last = last_phase_persist.lock().unwrap();
                                if phase_changed || now_instant.duration_since(*last) >= Duration::from_secs(2) {
                                    *last = now_instant;
                                    true
                                } else { false }
                            };
                            let log_now = {
                                let mut last = last_phase_log.lock().unwrap();
                                if phase_changed || now_instant.duration_since(*last) >= Duration::from_secs(5) {
                                    *last = now_instant;
                                    true
                                } else { false }
                            };
                            if persist_now {
                                let _ = persist(&app.job_dir, j);
                            }
                            if log_now {
                                let verb = if phase_str == "merging" { "merging segments" } else { "remuxing output" };
                                println!("[job {id}] {verb} ({next_pct}%)");
                            }
                            updated = true;
                        }
                        if updated {
                            let emit_now = {
                                let mut last = last_phase_emit.lock().unwrap();
                                if phase_changed || now_instant.duration_since(*last) >= Duration::from_millis(250) {
                                    *last = now_instant;
                                    true
                                } else { false }
                            };
                            if emit_now {
                                app.notify_jobs();
                            }
                        }
                    }
                }),
            )
            .map_err(|e| match e {
                intclip_hls::HlsError::Cancelled => RunOutcome::Cancelled,
                intclip_hls::HlsError::Paused => RunOutcome::Paused,
                other => RunOutcome::Failed(other.message()),
            })
    })() {
        Ok(r) => RunOutcome::Completed(r),
        Err(other) => other,
    };

    if !is_current_run(&app, &id, run_id) {
        return;
    }

    let mut clear_session_and_partial = false;
    let total_elapsed_ms = prior_elapsed_ms.saturating_add(started.elapsed().as_millis() as u64);
    let mut jobs = app.jobs.lock().unwrap();
    if let Some(job) = jobs.get_mut(&id) {
        let current_status = job["status"].as_str().unwrap_or("");
        match outcome {
            RunOutcome::Completed(r) => {
                clear_session_and_partial = true;
                job["status"] = json!("completed");
                job["phase"] = json!("completed");
                job["progress"] = json!(100);
                job["fileUrl"] = json!(format!("/files/{id}"));
                job["fileSize"] = json!(r.size_bytes);
                job["downloadedBytes"] = json!(r.downloaded_bytes);
                job["speedBytesPerSec"] =
                    json!(r.downloaded_bytes / started.elapsed().as_secs().max(1));
                job["elapsedMs"] = json!(total_elapsed_ms);
                job["output"] = json!({"path":r.path,"sizeBytes":r.size_bytes});
                job["qualityLabel"] = json!(r.selected_quality_label);
                job["subtitleFiles"] = json!(r.subtitle_files);
                if !r.subtitle_languages.is_empty() {
                    job["subtitleLanguages"] = json!(r.subtitle_languages);
                }
                job["error"] = Value::Null;
                job["finishedAt"] = json!(now());
                println!(
                    "[job {id}] completed · {} · {}",
                    format_size(r.size_bytes),
                    r.path.display()
                );
            }
            RunOutcome::Cancelled => {
                clear_session_and_partial = true;
                job["status"] = json!("cancelled");
                job["phase"] = json!("cancelled");
                job["speedBytesPerSec"] = json!(0);
                job["error"] = json!("Download cancelled.");
                job["finishedAt"] = json!(now());
                println!("[job {id}] cancelled");
            }
            RunOutcome::Paused => {
                if current_status == "cancelled" || cancel.load(Ordering::Relaxed) {
                    clear_session_and_partial = true;
                    job["status"] = json!("cancelled");
                    job["phase"] = json!("cancelled");
                    job["speedBytesPerSec"] = json!(0);
                    job["error"] = json!("Download cancelled.");
                    job["finishedAt"] = json!(now());
                    println!("[job {id}] cancelled");
                } else {
                    job["status"] = json!("paused");
                    job["phase"] = json!("paused");
                    job["speedBytesPerSec"] = json!(0);
                    job["error"] = Value::Null;
                    job["finishedAt"] = Value::Null;
                    job["elapsedMs"] = json!(total_elapsed_ms);
                    println!("[job {id}] paused");
                }
            }
            RunOutcome::Failed(e) => {
                if cancel.load(Ordering::Relaxed) || current_status == "cancelled" {
                    clear_session_and_partial = true;
                    job["status"] = json!("cancelled");
                    job["phase"] = json!("cancelled");
                    job["speedBytesPerSec"] = json!(0);
                    job["error"] = json!("Download cancelled.");
                    job["finishedAt"] = json!(now());
                    println!("[job {id}] cancelled");
                } else if pause.load(Ordering::Relaxed) || current_status == "paused" {
                    job["status"] = json!("paused");
                    job["phase"] = json!("paused");
                    job["speedBytesPerSec"] = json!(0);
                    job["error"] = Value::Null;
                    job["finishedAt"] = Value::Null;
                    job["elapsedMs"] = json!(total_elapsed_ms);
                    println!("[job {id}] paused");
                } else {
                    job["status"] = json!("error");
                    job["phase"] = json!("error");
                    job["speedBytesPerSec"] = json!(0);
                    job["error"] = json!(e.clone());
                    job["finishedAt"] = json!(now());
                    eprintln!("[job {id}] failed: {e}");
                }
            }
        }
        job["updatedAt"] = json!(now());
        let _ = persist(&app.job_dir, job);
    }
    let terminal_info = jobs.get(&id).and_then(|job| {
        let state = match job["status"].as_str() {
            Some("completed") => JobTerminalState::Completed,
            Some("error") => JobTerminalState::Failed,
            Some("cancelled") => JobTerminalState::Cancelled,
            _ => return None,
        };
        let title = job["outputName"]
            .as_str()
            .or_else(|| job["fileName"].as_str())
            .unwrap_or("Download")
            .to_owned();
        let detail = job["error"].as_str().map(str::to_owned);
        Some((state, title, detail))
    });
    drop(jobs);
    if clear_session_and_partial {
        app.session_headers.lock().unwrap().remove(&id);
        cleanup_job_partial_dir(&app.data_dir, &id);
    }
    app.notify_jobs();
    if let Some((state, title, detail)) = terminal_info {
        app.platform
            .background
            .on_job_terminal(&id, &title, state, detail.as_deref());
    }
}

pub(crate) fn cancel_job_inner(a: &App, id: &str) -> Result<Value, (u16, String)> {
    let mut jobs = a.jobs.lock().unwrap();
    let Some(j) = jobs.get_mut(id) else {
        return Err((404, "Job tidak ditemukan.".to_owned()));
    };
    if matches!(
        j["status"].as_str(),
        Some("completed" | "error" | "cancelled")
    ) {
        return Err((409, "Job sudah selesai.".to_owned()));
    }
    if let Some((_, ctrl)) = a.controls.lock().unwrap().get(id) {
        ctrl.cancel.store(true, Ordering::Relaxed);
    }
    {
        let mut sched = a.scheduler.lock().unwrap();
        let removed_runs = sched.queue.cancel_queued(id);
        for run_id in removed_runs {
            sched.pending_tasks.remove(&run_id);
        }
    }
    j["status"] = json!("cancelled");
    j["phase"] = json!("cancelled");
    j["speedBytesPerSec"] = json!(0);
    j["error"] = json!("Download cancelled.");
    j["finishedAt"] = json!(now());
    j["updatedAt"] = json!(now());
    persist(&a.job_dir, j).ok();
    let title = j["outputName"]
        .as_str()
        .or_else(|| j["fileName"].as_str())
        .unwrap_or("Download")
        .to_owned();
    let payload = public_job(j, &a.output_dir());
    drop(jobs);
    a.session_headers.lock().unwrap().remove(id);
    cleanup_job_partial_dir(&a.data_dir, id);
    a.notify_jobs();
    release_job_reservation(a, id);
    a.platform.background.on_job_terminal(
        id,
        &title,
        JobTerminalState::Cancelled,
        Some("Download cancelled."),
    );
    println!("[job {id}] cancellation requested");
    Ok(payload)
}

pub(crate) fn apply_settings_update(a: &Arc<App>, p: &Value) -> Result<Value, (u16, String)> {
    let Some(obj) = p.as_object() else {
        return Err((400, "Invalid settings payload.".into()));
    };
    let mut next = a.settings.read().unwrap().clone();
    let mut dir_changed = false;
    let mut max_concurrent_changed = false;

    if let Some(raw_dir) = obj.get("outputDir") {
        let next_custom = match raw_dir {
            Value::Null => None,
            Value::String(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(trimmed))
                }
            }
            _ => {
                return Err((400, "outputDir must be a folder path string or null.".into()));
            }
        };
        let resolved = next_custom
            .clone()
            .unwrap_or_else(|| a.default_output_dir.clone());
        fs::create_dir_all(&resolved)
            .map_err(|err| (400, format!("Cannot create or access folder: {err}")))?;
        next.custom_output_dir = next_custom;
        next.output_dir = resolved;
        dir_changed = true;
    }

    if let Some(raw_max) = obj.get("maxConcurrentJobs") {
        let parsed = match raw_max {
            Value::Null => DEFAULT_MAX_CONCURRENT_JOBS,
            Value::Number(num) => {
                let Some(val) = num.as_u64() else {
                    return Err((
                        400,
                        "maxConcurrentJobs must be an integer between 1 and 6.".into(),
                    ));
                };
                if !(MIN_MAX_CONCURRENT_JOBS as u64..=MAX_MAX_CONCURRENT_JOBS as u64)
                    .contains(&val)
                {
                    return Err((
                        400,
                        "maxConcurrentJobs must be an integer between 1 and 6.".into(),
                    ));
                }
                val as usize
            }
            _ => {
                return Err((
                    400,
                    "maxConcurrentJobs must be an integer between 1 and 6.".into(),
                ));
            }
        };
        if next.max_concurrent_jobs != parsed {
            max_concurrent_changed = true;
        }
        next.max_concurrent_jobs = parsed;
    }

    if let Some(raw_limit) = obj.get("speedLimitKBps") {
        let parsed = match raw_limit {
            Value::Null => DEFAULT_SPEED_LIMIT_KBPS,
            Value::Number(num) => {
                let Some(val) = num.as_u64() else {
                    return Err((
                        400,
                        "speedLimitKBps must be an integer between 0 and 1000000.".into(),
                    ));
                };
                if val > MAX_SPEED_LIMIT_KBPS {
                    return Err((
                        400,
                        "speedLimitKBps must be an integer between 0 and 1000000.".into(),
                    ));
                }
                val
            }
            _ => {
                return Err((
                    400,
                    "speedLimitKBps must be an integer between 0 and 1000000.".into(),
                ));
            }
        };
        next.speed_limit_kbps = parsed;
    }

    if let Some(raw_tpl) = obj.get("filenameTemplate") {
        let parsed = match raw_tpl {
            Value::Null => DEFAULT_FILENAME_TEMPLATE.to_owned(),
            Value::String(s) => {
                let trimmed = s.trim();
                if !is_valid_filename_template(trimmed) {
                    return Err((400, "Unsupported filenameTemplate value.".into()));
                }
                trimmed.to_owned()
            }
            _ => {
                return Err((400, "filenameTemplate must be a template string or null.".into()));
            }
        };
        next.filename_template = parsed;
    }

    if let Some(raw_proxy) = obj.get("proxyUrl") {
        let parsed = match raw_proxy {
            Value::Null => None,
            Value::String(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    match validate_saved_proxy_url(trimmed) {
                        Ok(normalized) => Some(normalized),
                        Err(msg) => return Err((400, msg)),
                    }
                }
            }
            _ => {
                return Err((400, "proxyUrl must be a string or null.".into()));
            }
        };
        next.proxy_url = parsed;
    }

    if let Some(raw_subfolders) = obj.get("groupSubfolders") {
        match raw_subfolders {
            Value::Bool(val) => next.group_subfolders = *val,
            Value::Null => next.group_subfolders = true,
            _ => {
                return Err((400, "groupSubfolders must be a boolean or null.".into()));
            }
        }
    }

    if let Some(raw_audio_sub) = obj.get("audioSubfolders") {
        match raw_audio_sub {
            Value::Bool(val) => next.audio_subfolders = *val,
            Value::Null => next.audio_subfolders = false,
            _ => {
                return Err((400, "audioSubfolders must be a boolean or null.".into()));
            }
        }
    }

    if let Some(raw_audio_name) = obj.get("audioSubfolderName") {
        match raw_audio_name {
            Value::Null => next.audio_subfolder_name = DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned(),
            Value::String(s) => {
                let trimmed = s.trim();
                next.audio_subfolder_name = if trimmed.is_empty() {
                    DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned()
                } else {
                    sanitize_subfolder_name(trimmed)
                };
            }
            _ => {
                return Err((
                    400,
                    "audioSubfolderName must be a folder name string or null.".into(),
                ));
            }
        }
    }

    if let Some(raw_embed) = obj.get("embedMetadata") {
        match raw_embed {
            Value::Bool(val) => next.embed_metadata = *val,
            Value::Null => next.embed_metadata = false,
            _ => {
                return Err((400, "embedMetadata must be a boolean or null.".into()));
            }
        }
    }

    save_engine_config(&a.data_dir, &next)
        .map_err(|err| (500, format!("Failed saving engine settings: {err}")))?;
    let next_max = next.max_concurrent_jobs;
    let next_dir = next.output_dir.clone();
    *a.settings.write().unwrap() = next;
    a.scheduler.lock().unwrap().queue.set_max_concurrent(next_max);
    if dir_changed {
        println!("[engine] output directory updated: {}", next_dir.display());
    }
    if max_concurrent_changed {
        dispatch_queued(a);
    }
    Ok(a.settings_snapshot())
}

pub(crate) fn update_proxy_auth_inner(a: &Arc<App>, p: &Value) -> Result<Value, (u16, String)> {
    let clear = p["clear"].as_bool().unwrap_or(false);
    if clear {
        *a.proxy_auth.write().unwrap() = None;
        return Ok(json!({ "ok": true, "proxyAuthConfigured": false }));
    }
    let username = p["username"].as_str().unwrap_or("").trim();
    let password = p["password"].as_str().unwrap_or("");
    if username.is_empty() && password.is_empty() {
        *a.proxy_auth.write().unwrap() = None;
        return Ok(json!({ "ok": true, "proxyAuthConfigured": false }));
    }
    if username.is_empty() || password.is_empty() {
        return Err((
            400,
            "Both proxy username and password are required.".to_owned(),
        ));
    }
    *a.proxy_auth.write().unwrap() = Some(ProxyAuth {
        username: username.to_owned(),
        password: password.to_owned(),
    });
    Ok(json!({ "ok": true, "proxyAuthConfigured": true }))
}
fn same_dir_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('/', r"\");
        let trimmed = s.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    norm(a) == norm(b)
}

fn move_file_safe(src: &Path, dest: &Path) -> std::io::Result<()> {
    if fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    if let Err(err) = fs::copy(src, dest) {
        let _ = fs::remove_file(dest);
        return Err(err);
    }
    fs::remove_file(src)
}

fn move_job_files_to_dir(
    job: &mut Value,
    base_output_dir: &Path,
    target_dir: &Path,
    reserved_in_target: &mut HashSet<String>,
) -> Result<Option<PathBuf>, String> {
    if job["status"].as_str() != Some("completed") {
        return Ok(None);
    }
    let Some(src_path) = job_output_path(job, base_output_dir).filter(|p| p.is_file()) else {
        return Ok(None);
    };
    if src_path.parent().is_some_and(|p| same_dir_path(p, target_dir)) {
        job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
        return Ok(None);
    }
    fs::create_dir_all(target_dir).map_err(|e| format!("Cannot create group folder: {e}"))?;

    let stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("video");
    let ext = src_path
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("mp4");
    let dest_path = unique_output_path(target_dir, stem, ext, reserved_in_target);
    let dest_name = dest_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{stem}.{ext}"));
    reserved_in_target.insert(dest_name.to_ascii_lowercase());

    move_file_safe(&src_path, &dest_path)
        .map_err(|e| format!("Could not move {dest_name}: {e}"))?;

    if let Some(obj) = job.get_mut("output").and_then(Value::as_object_mut) {
        obj.insert("path".into(), json!(dest_path.to_string_lossy().into_owned()));
    } else {
        let size = fs::metadata(&dest_path).ok().map(|m| m.len());
        job["output"] = json!({
            "path": dest_path.to_string_lossy().into_owned(),
            "sizeBytes": size
        });
    }
    job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
    job["fileName"] = json!(dest_name);

    if let Some(sub_arr) = job.get("subtitleFiles").and_then(Value::as_array).cloned() {
        let mut next_subs = Vec::with_capacity(sub_arr.len());
        for item in sub_arr {
            let Some(sub_str) = item.as_str() else {
                continue;
            };
            let sub_src = PathBuf::from(sub_str);
            if !sub_src.is_file() {
                next_subs.push(json!(sub_str));
                continue;
            }
            if sub_src.parent().is_some_and(|p| same_dir_path(p, target_dir)) {
                next_subs.push(json!(sub_str));
                continue;
            }
            let sub_stem = sub_src
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("subtitle");
            let sub_ext = sub_src
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("srt");
            let sub_dest = unique_output_path(target_dir, sub_stem, sub_ext, reserved_in_target);
            if let Some(sub_name) = sub_dest.file_name().and_then(|n| n.to_str()) {
                reserved_in_target.insert(sub_name.to_ascii_lowercase());
            }
            if move_file_safe(&sub_src, &sub_dest).is_ok() {
                next_subs.push(json!(sub_dest.to_string_lossy().into_owned()));
            } else {
                next_subs.push(json!(sub_str));
            }
        }
        job["subtitleFiles"] = json!(next_subs);
    }

    Ok(src_path.parent().map(Path::to_path_buf))
}

fn cleanup_empty_group_subfolder(old_dir: &Path, base_output_dir: &Path, target_dir: &Path) {
    if same_dir_path(old_dir, base_output_dir) || same_dir_path(old_dir, target_dir) {
        return;
    }
    if old_dir
        .parent()
        .is_some_and(|parent| same_dir_path(parent, base_output_dir))
    {
        let _ = fs::remove_dir(old_dir);
    }
}

fn update_pending_task_output_dirs(app: &App, ids: &[String], target_dir: &Path) {
    let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    if let Ok(mut sched) = app.scheduler.lock() {
        for task in sched.pending_tasks.values_mut() {
            if id_set.contains(task.job_id.as_str()) {
                task.params.output_dir = Some(target_dir.to_path_buf());
            }
        }
    }
}

pub(crate) fn apply_jobs_group_update(app: &Arc<App>, p: &Value) -> Result<Value, (u16, String)> {
    let Some(obj) = p.as_object() else {
        return Err((400, "Invalid group update payload.".into()));
    };
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let clear = obj.get("clear").and_then(Value::as_bool).unwrap_or(false);
    let move_files = obj.get("moveFiles").and_then(Value::as_bool).unwrap_or(false);

    let parsed_job_ids: Option<Vec<String>> = match obj.get("jobIds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => {
            if items.is_empty() {
                return Err((400, "jobIds must be a non-empty array of valid job IDs.".into()));
            }
            let mut out = Vec::with_capacity(items.len());
            let mut seen = HashSet::new();
            for item in items {
                let Some(id) = item.as_str().map(str::trim).filter(|s| valid_id(s)) else {
                    return Err((400, "jobIds contains an invalid job ID.".into()));
                };
                if seen.insert(id.to_owned()) {
                    out.push(id.to_owned());
                }
            }
            Some(out)
        }
        Some(_) => return Err((400, "jobIds must be an array of job IDs.".into())),
    };

    let raw_group_id = match obj.get("groupId") {
        None => None,
        Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if is_valid_group_id(trimmed) {
                Some(trimmed.to_owned())
            } else {
                return Err((400, "Invalid groupId format.".into()));
            }
        }
        Some(_) => return Err((400, "groupId must be a string or null.".into())),
    };
    let explicit_null_group_id = matches!(obj.get("groupId"), Some(Value::Null));

    let raw_group_title = match obj.get("groupTitle") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => sanitize_group_title(raw),
        Some(_) => return Err((400, "groupTitle must be a string or null.".into())),
    };

    let is_ungroup = action.as_deref() == Some("ungroup")
        || clear
        || (parsed_job_ids.is_some() && explicit_null_group_id && raw_group_title.is_none());

    if is_ungroup {
        let mut jobs = app.jobs.lock().unwrap();
        let target_ids: Vec<String> = if let Some(ids) = parsed_job_ids {
            ids.into_iter().filter(|id| jobs.contains_key(id)).collect()
        } else if let Some(gid) = raw_group_id.as_deref() {
            jobs.iter()
                .filter(|(_, j)| j["groupId"].as_str() == Some(gid))
                .map(|(id, _)| id.clone())
                .collect()
        } else {
            return Err((400, "Provide jobIds or groupId to ungroup.".into()));
        };
        if target_ids.is_empty() {
            return Err((404, "No matching jobs found.".into()));
        }
        let now_ts = now();
        let mut updated_ids = Vec::with_capacity(target_ids.len());
        for id in target_ids {
            if let Some(job) = jobs.get_mut(&id) {
                job["groupId"] = Value::Null;
                job["groupTitle"] = Value::Null;
                job["groupSource"] = Value::Null;
                job["groupIndex"] = Value::Null;
                job["updatedAt"] = json!(now_ts);
                persist(&app.job_dir, job)
                    .map_err(|_| (500, "Failed saving ungrouped job metadata.".into()))?;
                updated_ids.push(id);
            }
        }
        drop(jobs);
        app.notify_jobs();
        return Ok(json!({
            "ok": true,
            "action": "ungroup",
            "updatedCount": updated_ids.len(),
            "updatedIds": updated_ids
        }));
    }

    let is_rename = action.as_deref() == Some("rename")
        || (parsed_job_ids.is_none() && raw_group_id.is_some() && raw_group_title.is_some());

    if is_rename {
        let Some(gid) = raw_group_id else {
            return Err((400, "groupId is required to rename a group.".into()));
        };
        let Some(new_title) = raw_group_title else {
            return Err((400, "groupTitle cannot be empty.".into()));
        };
        let base_dir = app.output_dir();
        let target_dir = base_dir.join(sanitize_subfolder_name(&new_title));
        let mut jobs = app.jobs.lock().unwrap();
        let target_ids: Vec<String> = jobs
            .iter()
            .filter(|(_, j)| j["groupId"].as_str() == Some(gid.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        if target_ids.is_empty() {
            return Err((404, "Group not found.".into()));
        }
        let now_ts = now();
        let mut moved_count = 0usize;
        let mut move_warnings: Vec<String> = Vec::new();
        let mut old_dirs: Vec<PathBuf> = Vec::new();
        let mut reserved_in_target: HashSet<String> = HashSet::new();
        let mut queued_ids: Vec<String> = Vec::new();
        for id in &target_ids {
            if let Some(job) = jobs.get_mut(id) {
                job["groupTitle"] = json!(new_title);
                job["updatedAt"] = json!(now_ts);
                if move_files {
                    match job["status"].as_str() {
                        Some("completed") => {
                            match move_job_files_to_dir(
                                job,
                                &base_dir,
                                &target_dir,
                                &mut reserved_in_target,
                            ) {
                                Ok(Some(old_dir)) => {
                                    moved_count += 1;
                                    old_dirs.push(old_dir);
                                }
                                Ok(None) => {}
                                Err(err) => move_warnings.push(err),
                            }
                        }
                        Some("queued") => {
                            job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                            queued_ids.push(id.clone());
                        }
                        Some("paused") => {
                            job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                        }
                        _ => {}
                    }
                }
                persist(&app.job_dir, job)
                    .map_err(|_| (500, "Failed saving renamed group metadata.".into()))?;
            }
        }
        drop(jobs);
        if move_files {
            if !queued_ids.is_empty() {
                update_pending_task_output_dirs(app, &queued_ids, &target_dir);
            }
            for old_dir in old_dirs {
                cleanup_empty_group_subfolder(&old_dir, &base_dir, &target_dir);
            }
        }
        app.notify_jobs();
        return Ok(json!({
            "ok": true,
            "action": "rename",
            "groupId": gid,
            "groupTitle": new_title,
            "updatedCount": target_ids.len(),
            "updatedIds": target_ids,
            "movedCount": moved_count,
            "targetDir": if move_files { Some(target_dir.to_string_lossy().into_owned()) } else { None },
            "moveWarnings": move_warnings
        }));
    }

    let Some(ids) = parsed_job_ids else {
        return Err((400, "jobIds is required to assign jobs to a group.".into()));
    };
    let requested_source = normalize_group_source(obj.get("groupSource").and_then(Value::as_str));

    let mut jobs = app.jobs.lock().unwrap();
    let existing_ids: Vec<String> = ids.into_iter().filter(|id| jobs.contains_key(id)).collect();
    if existing_ids.is_empty() {
        return Err((404, "No matching jobs found.".into()));
    }

    let target_group_id = raw_group_id
        .unwrap_or_else(|| format!("grp-{}-{}", now_nanos(), std::process::id()));
    let existing_title = jobs
        .values()
        .find(|j| j["groupId"].as_str() == Some(target_group_id.as_str()))
        .and_then(|j| j["groupTitle"].as_str())
        .and_then(sanitize_group_title);
    let target_title = match (raw_group_title.clone(), existing_title) {
        (Some(title), _) => title,
        (None, Some(title)) => title,
        (None, None) => return Err((400, "groupTitle is required when creating a new group.".into())),
    };

    let base_dir = app.output_dir();
    let target_dir = base_dir.join(sanitize_subfolder_name(&target_title));
    let now_ts = now();
    let mut updated_ids = Vec::with_capacity(existing_ids.len());
    let mut moved_count = 0usize;
    let mut move_warnings: Vec<String> = Vec::new();
    let mut old_dirs: Vec<PathBuf> = Vec::new();
    let mut reserved_in_target: HashSet<String> = HashSet::new();
    let mut queued_ids: Vec<String> = Vec::new();

    for id in &existing_ids {
        if let Some(job) = jobs.get_mut(id) {
            let same_group = job["groupId"].as_str() == Some(target_group_id.as_str());
            job["groupId"] = json!(target_group_id);
            job["groupTitle"] = json!(target_title);
            if !same_group {
                let source = requested_source.unwrap_or("manual");
                job["groupSource"] = json!(source);
                job["groupIndex"] = Value::Null;
            } else if let Some(source) = requested_source {
                job["groupSource"] = json!(source);
            } else if job["groupSource"].as_str().is_none() {
                job["groupSource"] = json!("manual");
            }
            if move_files {
                match job["status"].as_str() {
                    Some("completed") => {
                        match move_job_files_to_dir(
                            job,
                            &base_dir,
                            &target_dir,
                            &mut reserved_in_target,
                        ) {
                            Ok(Some(old_dir)) => {
                                moved_count += 1;
                                old_dirs.push(old_dir);
                            }
                            Ok(None) => {}
                            Err(err) => move_warnings.push(err),
                        }
                    }
                    Some("queued") => {
                        job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                        queued_ids.push(id.clone());
                    }
                    Some("paused") => {
                        job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                    }
                    _ => {}
                }
            }
            job["updatedAt"] = json!(now_ts);
            persist(&app.job_dir, job)
                .map_err(|_| (500, "Failed saving group metadata.".into()))?;
            updated_ids.push(id.clone());
        }
    }
    if raw_group_title.is_some() {
        let updated_set: HashSet<&str> = updated_ids.iter().map(String::as_str).collect();
        let peer_ids: Vec<String> = jobs
            .iter()
            .filter(|(id, j)| {
                !updated_set.contains(id.as_str())
                    && j["groupId"].as_str() == Some(target_group_id.as_str())
            })
            .map(|(id, _)| id.clone())
            .collect();
        for peer_id in peer_ids {
            if let Some(job) = jobs.get_mut(&peer_id) {
                job["groupTitle"] = json!(target_title);
                if move_files {
                    match job["status"].as_str() {
                        Some("completed") => {
                            match move_job_files_to_dir(
                                job,
                                &base_dir,
                                &target_dir,
                                &mut reserved_in_target,
                            ) {
                                Ok(Some(old_dir)) => {
                                    moved_count += 1;
                                    old_dirs.push(old_dir);
                                }
                                Ok(None) => {}
                                Err(err) => move_warnings.push(err),
                            }
                        }
                        Some("queued") => {
                            job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                            queued_ids.push(peer_id.clone());
                        }
                        Some("paused") => {
                            job["outputDir"] = json!(target_dir.to_string_lossy().into_owned());
                        }
                        _ => {}
                    }
                }
                job["updatedAt"] = json!(now_ts);
                persist(&app.job_dir, job)
                    .map_err(|_| (500, "Failed syncing group title.".into()))?;
            }
        }
    }
    drop(jobs);
    if move_files {
        if !queued_ids.is_empty() {
            update_pending_task_output_dirs(app, &queued_ids, &target_dir);
        }
        for old_dir in old_dirs {
            cleanup_empty_group_subfolder(&old_dir, &base_dir, &target_dir);
        }
    }
    app.notify_jobs();
    Ok(json!({
        "ok": true,
        "action": "assign",
        "groupId": target_group_id,
        "groupTitle": target_title,
        "updatedCount": updated_ids.len(),
        "updatedIds": updated_ids,
        "movedCount": moved_count,
        "targetDir": if move_files { Some(target_dir.to_string_lossy().into_owned()) } else { None },
        "moveWarnings": move_warnings
    }))
}

pub(crate) fn move_job_to_top_inner(app: &Arc<App>, id: &str) -> Result<Value, (u16, String)> {
    {
        let jobs = app.jobs.lock().unwrap();
        let Some(job) = jobs.get(id) else {
            return Err((404, "Job tidak ditemukan.".into()));
        };
        if job["status"].as_str() != Some("queued") {
            return Err((
                409,
                "Only queued downloads can be moved to the top of the queue.".into(),
            ));
        }
    }
    let queue_order = {
        let mut sched = app.scheduler.lock().unwrap();
        if !sched.queue.move_to_front(id) {
            return Err((409, "Download is no longer waiting in the queue.".into()));
        }
        sched.queue.pending_job_ids()
    };
    app.notify_jobs();
    Ok(json!({
        "ok": true,
        "id": id,
        "queuePosition": 1,
        "queueOrder": queue_order
    }))
}

pub(crate) fn reorder_queue_inner(app: &Arc<App>, p: &Value) -> Result<Value, (u16, String)> {
    let raw_ids = p
        .get("jobIds")
        .or_else(|| p.get("order"))
        .and_then(Value::as_array)
        .ok_or_else(|| (400, "jobIds array is required.".to_owned()))?;
    if raw_ids.is_empty() {
        return Err((400, "jobIds must contain at least one job ID.".into()));
    }
    let mut ids = Vec::with_capacity(raw_ids.len());
    for item in raw_ids {
        let Some(id) = item.as_str().map(str::trim).filter(|s| valid_id(s)) else {
            return Err((400, "Invalid job ID in jobIds.".into()));
        };
        ids.push(id.to_owned());
    }
    let (changed, queue_order) = {
        let mut sched = app.scheduler.lock().unwrap();
        let changed = sched.queue.reorder_pending(&ids);
        let order = sched.queue.pending_job_ids();
        (changed, order)
    };
    if changed {
        app.notify_jobs();
    }
    Ok(json!({
        "ok": true,
        "changed": changed,
        "queueOrder": queue_order
    }))
}

fn resolve_completed_source_job(
    app: &App,
    id: &str,
) -> Result<(Value, PathBuf), (u16, String)> {
    let default_out = app.output_dir();
    let job = {
        let jobs = app.jobs.lock().unwrap();
        let Some(j) = jobs.get(id) else {
            return Err((404, "Job tidak ditemukan.".into()));
        };
        j.clone()
    };
    if job["status"].as_str() != Some("completed") {
        return Err((
            409,
            "Only completed downloads can be processed locally.".into(),
        ));
    }
    let Some(src_path) = job_output_path(&job, &default_out).filter(|p| p.is_file()) else {
        return Err((
            409,
            "Source media file is missing on disk.".into(),
        ));
    };
    Ok((job, src_path))
}

fn parse_optional_local_output_dir(
    p: &Value,
    fallback_dir: &Path,
) -> Result<PathBuf, (u16, String)> {
    match p.get("outputDir") {
        None | Some(Value::Null) => Ok(fallback_dir.to_path_buf()),
        Some(Value::String(raw)) if raw.trim().is_empty() => Ok(fallback_dir.to_path_buf()),
        Some(Value::String(raw)) => {
            let dir = validate_output_dir_override(raw).map_err(|msg| (400, msg))?;
            fs::create_dir_all(&dir)
                .map_err(|err| (400, format!("Cannot create or access outputDir folder: {err}")))?;
            Ok(dir)
        }
        Some(_) => Err((400, "outputDir must be a folder path string or null.".into())),
    }
}

fn persist_local_derived_job(
    app: &Arc<App>,
    src_job: &Value,
    dst_dir: &Path,
    file_name: &str,
    dst_path: &Path,
    size_bytes: u64,
    ext: &str,
    quality_label: &str,
    clip: Option<ClipRange>,
) -> Result<Value, (u16, String)> {
    let new_id = format!("{}-{}", now_nanos(), std::process::id());
    let now_ts = now();
    let base_stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let new_job = json!({
        "id": new_id,
        "schemaVersion": 1,
        "sourceType": "local",
        "outputFormat": ext,
        "status": "completed",
        "phase": "completed",
        "progress": 100,
        "downloadedBytes": size_bytes,
        "totalSegments": 0,
        "completedSegments": 0,
        "speedBytesPerSec": 0,
        "error": null,
        "route": "local",
        "egressIp": null,
        "fileName": file_name,
        "outputName": base_stem,
        "outputDir": dst_dir.to_string_lossy().into_owned(),
        "clipStartSeconds": clip.and_then(|c| c.start_seconds),
        "clipEndSeconds": clip.and_then(|c| c.end_seconds),
        "clipAccurate": clip.is_some_and(|c| c.accurate),
        "clipLabel": clip.and_then(|c| c.display_label()),
        "subtitleMode": "none",
        "subtitleLanguages": [],
        "subtitleFiles": [],
        "createdAt": now_ts,
        "updatedAt": now_ts,
        "startedAt": now_ts,
        "finishedAt": now_ts,
        "output": {
            "path": dst_path.to_string_lossy().into_owned(),
            "sizeBytes": size_bytes
        },
        "fileSize": size_bytes,
        "fileUrl": format!("/files/{new_id}"),
        "elapsedMs": 0,
        "qualityLabel": quality_label,
        "groupId": src_job["groupId"].clone(),
        "groupTitle": src_job["groupTitle"].clone(),
        "groupSource": src_job["groupSource"].clone(),
        "groupIndex": Value::Null,
        "derivedFromJobId": src_job["id"].clone()
    });
    persist(&app.job_dir, &new_job)
        .map_err(|_| (500, "Failed saving post-processed job metadata.".into()))?;
    app.jobs.lock().unwrap().insert(new_id.clone(), new_job.clone());
    release_job_reservation(app, &new_id);
    app.notify_jobs();
    let pub_j = public_job(&new_job, &app.output_dir());
    Ok(pub_j)
}

pub(crate) fn extract_audio_job_inner(
    app: &Arc<App>,
    id: &str,
    p: &Value,
) -> Result<Value, (u16, String)> {
    let ffmpeg = web::find_ffmpeg().ok_or_else(|| {
        (
            400,
            "FFmpeg is required to extract audio locally. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH."
                .to_owned(),
        )
    })?;
    let (src_job, src_path) = resolve_completed_source_job(app, id)?;
    let fmt = postprocess::LocalExtractFormat::parse(
        p.get("format").and_then(Value::as_str).unwrap_or("m4a"),
    )
    .map_err(|e| (400, e))?;
    let fallback_dir = src_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| app.output_dir());
    let dst_dir = parse_optional_local_output_dir(p, &fallback_dir)?;
    let default_stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let raw_name = p
        .get("outputName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_stem);
    let stem = sanitize_filename_stem(raw_name);
    let (file_name, _) = reserve_unique_file_name(app, &dst_dir, &stem, fmt.extension());
    let dst_path = dst_dir.join(&file_name);
    let size_bytes = postprocess::run_local_extract_audio(
        &ffmpeg,
        &src_path,
        &dst_path,
        fmt,
        Some(&stem),
    )
    .map_err(|e| (500, e))?;
    persist_local_derived_job(
        app,
        &src_job,
        &dst_dir,
        &file_name,
        &dst_path,
        size_bytes,
        fmt.extension(),
        fmt.label(),
        None,
    )
}

pub(crate) fn retrim_job_inner(
    app: &Arc<App>,
    id: &str,
    p: &Value,
) -> Result<Value, (u16, String)> {
    let ffmpeg = web::find_ffmpeg().ok_or_else(|| {
        (
            400,
            "FFmpeg is required for local re-trimming and GIF/WebP export. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH."
                .to_owned(),
        )
    })?;
    let (src_job, src_path) = resolve_completed_source_job(app, id)?;
    let fmt = postprocess::LocalClipFormat::parse(
        p.get("format").and_then(Value::as_str).unwrap_or("mp4"),
    )
    .map_err(|e| (400, e))?;
    let clip = parse_clip_range_from_payload(p)
        .map_err(|e| (400, e))?
        .unwrap_or_default();
    let fallback_dir = src_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| app.output_dir());
    let dst_dir = parse_optional_local_output_dir(p, &fallback_dir)?;
    let src_stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let default_stem = match clip.filename_token() {
        Some(tok) => format!("{src_stem} [{tok}]"),
        None => format!("{src_stem} [clip]"),
    };
    let raw_name = p
        .get("outputName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_stem);
    let stem = sanitize_filename_stem(raw_name);
    let (file_name, _) = reserve_unique_file_name(app, &dst_dir, &stem, fmt.extension());
    let dst_path = dst_dir.join(&file_name);
    let size_bytes = postprocess::run_local_retrim_clip(
        &ffmpeg,
        &src_path,
        &dst_path,
        &clip,
        fmt,
        Some(&stem),
    )
    .map_err(|e| (400, e))?;
    persist_local_derived_job(
        app,
        &src_job,
        &dst_dir,
        &file_name,
        &dst_path,
        size_bytes,
        fmt.extension(),
        fmt.label(),
        Some(clip),
    )
}

pub(crate) fn find_duplicate_jobs(app: &App, p: &Value) -> Result<Value, (u16, String)> {
    let urls: Vec<String> = if let Some(arr) = p.get("urls").and_then(Value::as_array) {
        if arr.len() > 500 {
            return Err((400, "Too many URLs to check at once (max 500).".into()));
        }
        arr.iter()
            .map(|v| v.as_str().unwrap_or("").trim().to_owned())
            .collect()
    } else if let Some(single) = p.get("url").and_then(Value::as_str) {
        vec![single.trim().to_owned()]
    } else {
        return Err((400, "urls array or url string is required.".into()));
    };

    let output_dir = app.output_dir();
    let jobs = app.jobs.lock().unwrap();
    let mut by_hash: HashMap<String, Vec<Value>> = HashMap::new();
    for job in jobs.values() {
        let status = job["status"].as_str().unwrap_or("");
        if matches!(status, "error" | "cancelled") {
            continue;
        }
        let hash = job["urlHash"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                job["sourceUrl"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(normalized_url_hash)
            });
        let Some(hash) = hash else {
            continue;
        };
        let available = status == "completed"
            && job_output_path(job, &output_dir).is_some_and(|path| path.is_file());
        by_hash.entry(hash).or_default().push(json!({
            "id": job["id"],
            "fileName": job["fileName"],
            "status": job["status"],
            "fileAvailable": available,
            "groupId": job["groupId"],
            "groupTitle": job["groupTitle"],
            "createdAt": job["createdAt"]
        }));
    }
    drop(jobs);

    for list in by_hash.values_mut() {
        list.sort_by_key(|m| std::cmp::Reverse(m["createdAt"].as_u64().unwrap_or(0)));
    }

    let mut duplicates = Vec::new();
    for (index, raw_url) in urls.iter().enumerate() {
        if raw_url.is_empty() || validate_url(raw_url).is_err() {
            continue;
        }
        let hash = normalized_url_hash(raw_url);
        if let Some(matches) = by_hash.get(&hash) {
            duplicates.push(json!({
                "index": index,
                "urlHash": hash,
                "matches": matches
            }));
        }
    }

    Ok(json!({ "duplicates": duplicates }))
}

pub(crate) fn delete_job_inner(a: &App, id: &str, delete_file: bool) -> Result<Value, (u16, String)> {
    let mut jobs = a.jobs.lock().unwrap();
    let Some(j) = jobs.get(id) else {
        return Err((404, "Job tidak ditemukan.".to_owned()));
    };
    if !matches!(
        j["status"].as_str(),
        Some("completed" | "error" | "cancelled" | "paused")
    ) {
        return Err((
            409,
            "Job yang masih berjalan tidak dapat dihapus.".to_owned(),
        ));
    }
    let should_delete_file = delete_file && j["status"] == "completed";
    if should_delete_file {
        let output_dir = a.output_dir();
        let output_path = job_output_path(j, &output_dir);
        if let Some(output_path) = output_path.filter(|path| path.is_file()) {
            if let Err(error) = a.platform.storage.delete_exported_file(&output_path) {
                return Err((500, error));
            }
        }
    }
    let res_key = j["reservationKey"].as_str().map(str::to_owned);
    jobs.remove(id);
    drop(jobs);
    if let Some((_, ctrl)) = a.controls.lock().unwrap().remove(id) {
        ctrl.cancel.store(true, Ordering::Relaxed);
    }
    if let Some(key) = res_key {
        a.reserved_outputs.lock().unwrap().remove(&key);
    }
    a.job_run_ids.lock().unwrap().remove(id);
    a.session_headers.lock().unwrap().remove(id);
    a.thumbnails.lock().unwrap().remove(id);
    cleanup_job_partial_dir(&a.data_dir, id);
    let _ = fs::remove_file(a.job_dir.join(format!("{id}.json")));
    a.notify_jobs();
    println!("[job {id}] history removed (file_deleted={should_delete_file})");
    Ok(json!({ "ok": true, "id": id, "fileDeleted": should_delete_file }))
}
pub(crate) fn resolve_completed_file(id: &str, a: &App) -> Result<PathBuf, (u16, &'static str)> {
    if !valid_id(id) {
        return Err((404, "File belum tersedia."));
    }
    let output_dir = a.output_dir();
    let jobs = a.jobs.lock().unwrap();
    let Some(j) = jobs.get(id) else {
        return Err((404, "Job tidak ditemukan."));
    };
    if j["status"] != "completed" {
        return Err((404, "File belum tersedia."));
    }
    let Some(path) = job_output_path(j, &output_dir) else {
        return Err((404, "File tidak ditemukan."));
    };
    if !path.is_file() {
        return Err((404, "File tidak ditemukan."));
    }
    Ok(path)
}

fn extract_video_thumbnail(path: &Path) -> Option<Vec<u8>> {
    let ffmpeg = web::find_ffmpeg().unwrap_or_else(|| PathBuf::from("ffmpeg"));
    for seek in ["1", "0"] {
        let mut command = std::process::Command::new(&ffmpeg);
        command
            .args([
                "-v",
                "error",
                "-ss",
                seek,
                "-i",
                &path.to_string_lossy(),
                "-frames:v",
                "1",
                "-vf",
                "scale=160:-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "mjpeg",
                "pipe:1",
            ])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        if let Ok(output) = command.output() {
            if output.status.success() && !output.stdout.is_empty() {
                return Some(output.stdout);
            }
        }
    }
    None
}

pub(crate) fn job_thumbnail_bytes(id: &str, a: &App) -> Result<Vec<u8>, (u16, &'static str)> {
    let path = resolve_completed_file(id, a)?;
    if OutputFormat::from_file_name(&path.to_string_lossy()).is_audio_only() {
        return Err((404, "Thumbnail unavailable for audio-only file."));
    }
    if let Some(cached) = a.thumbnails.lock().unwrap().get(id).cloned() {
        return Ok(cached);
    }
    let Some(generated) = extract_video_thumbnail(&path) else {
        return Err((404, "Thumbnail unavailable."));
    };
    a.thumbnails
        .lock()
        .unwrap()
        .insert(id.to_owned(), generated.clone());
    Ok(generated)
}

pub(crate) fn ip_check_inner(proxy: bool, app: &App) -> Result<Value, (u16, String)> {
    match request_client(app, proxy, 15).and_then(|c| {
        c.get("https://api.ipify.org")
            .send()
            .map_err(|e| network_error(&e))
            .and_then(|r| r.text().map_err(|e| network_error(&e)))
    }) {
        Ok(ip) => Ok(json!({
            "route": if proxy { "proxy" } else { "direct" },
            "egressIp": ip.trim()
        })),
        Err(e) => Err((502, e)),
    }
}

pub(crate) fn public_job(job: &Value, output_dir: &Path) -> Value {
    let mut v = job.clone();
    let has_source_url = job["sourceUrl"]
        .as_str()
        .is_some_and(|u| !u.trim().is_empty());
    let status = job["status"].as_str().unwrap_or("");
    let can_pause = matches!(
        status,
        "queued" | "downloading_playlist" | "downloading_segments" | "merging" | "remuxing"
    );
    let can_resume = has_source_url && status == "paused";
    let can_retry = has_source_url && matches!(status, "error" | "cancelled");
    if let Some(o) = v.as_object_mut() {
        o.remove("sourceUrl");
        o.remove("urlHash");
        o.remove("browserHeadersByOrigin");
        o.remove("reservationKey");
        o.remove("requiresBrowserSession");
    }
    let available = job["status"] == "completed"
        && job_output_path(job, output_dir).is_some_and(|p| p.is_file());
    v["fileAvailable"] = json!(available);
    v["canPause"] = json!(can_pause);
    v["canResume"] = json!(can_resume);
    v["canRetry"] = json!(can_retry);
    v
}
pub(crate) fn job_output_path(job: &Value, output_dir: &Path) -> Option<PathBuf> {
    let id = job["id"].as_str()?;
    let fallback = || {
        output_dir.join(format!(
            "{id}-{}",
            job["fileName"].as_str().unwrap_or("video.mp4")
        ))
    };
    let Some(path) = job["output"]["path"].as_str() else {
        return Some(fallback());
    };
    let candidate = PathBuf::from(path);
    if candidate.is_absolute() {
        Some(candidate)
    } else if candidate.components().count() > 1 {
        Some(candidate)
    } else {
        Some(fallback())
    }
}
fn persist(dir: &Path, job: &Value) -> std::io::Result<()> {
    let id = job["id"].as_str().unwrap_or("invalid");
    let mut snap = job.clone();
    snap["updatedAt"] = json!(now());
    let target = dir.join(format!("{id}.json"));
    let tmp = dir.join(format!("{id}.{}.tmp", std::process::id()));
    fs::write(&tmp, snap.to_string())?;
    match fs::rename(&tmp, &target) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows does not replace an existing destination with rename.
            if target.exists() {
                fs::remove_file(&target)?;
                fs::rename(&tmp, &target)
            } else {
                let _ = fs::remove_file(&tmp);
                Err(first)
            }
        }
    }
}
fn safe_name(s: &str) -> String {
    let stem = s.rsplit_once('.').map(|(a, _)| a).unwrap_or(s);
    let name: String = stem
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    if name.trim().is_empty() {
        "hls-video".into()
    } else {
        name.trim().into()
    }
}
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
fn format_rate(bytes: u64, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64().max(0.001);
    format!("{}/s", format_size((bytes as f64 / seconds) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{authorize_request, cors_headers, respond_result};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn event_hub_notifies_and_times_out() {
        let hub = Arc::new(EventHub::new());
        let seen = hub.current();
        assert_eq!(hub.wait_for_change(seen, Duration::from_millis(20)), None);

        let notifier = Arc::clone(&hub);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            notifier.notify();
        });
        let next = hub.wait_for_change(seen, Duration::from_secs(1));
        handle.join().unwrap();
        assert!(next.is_some_and(|seq| seq != seen));
    }

    #[test]
    fn generates_unique_hex_session_token() {
        let t1 = generate_session_token();
        let t2 = generate_session_token();
        assert_eq!(t1.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(t1, t2);
    }

    fn temp_engine_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "intclip-engine-{label}-{}-{}",
            std::process::id(),
            now_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_app(root: &Path, max_concurrent_jobs: usize) -> Arc<App> {
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();
        let settings = EngineSettings {
            output_dir: default_output_dir.clone(),
            custom_output_dir: None,
            max_concurrent_jobs,
            speed_limit_kbps: 0,
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
            proxy_url: None,
            group_subfolders: false,
            audio_subfolders: false,
            audio_subfolder_name: DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned(),
            embed_metadata: false,
        };
        Arc::new(load_app(data_dir, job_dir, default_output_dir, settings, &root.join("legacy")).unwrap())
    }

    #[test]
    fn settings_persist_and_validate_queue_and_speed_limit() {
        let root = temp_engine_dir("settings");
        let app = test_app(&root, 2);

        // Partial update changes only maxConcurrentJobs while preserving outputDir.
        let snap = apply_settings_update(&app, &json!({ "maxConcurrentJobs": 4 })).unwrap();
        assert_eq!(snap["maxConcurrentJobs"], 4);
        assert_eq!(snap["speedLimitKBps"], 0);
        assert_eq!(
            snap["outputDir"].as_str().unwrap(),
            app.default_output_dir.to_string_lossy()
        );

        // Partial update changes only speedLimitKBps while preserving maxConcurrentJobs.
        let snap = apply_settings_update(&app, &json!({ "speedLimitKBps": 1500 })).unwrap();
        assert_eq!(snap["maxConcurrentJobs"], 4);
        assert_eq!(snap["speedLimitKBps"], 1500);

        // Reject invalid bounds.
        assert_eq!(
            apply_settings_update(&app, &json!({ "maxConcurrentJobs": 0 })).unwrap_err().0,
            400
        );
        assert_eq!(
            apply_settings_update(&app, &json!({ "maxConcurrentJobs": 7 })).unwrap_err().0,
            400
        );
        assert_eq!(
            apply_settings_update(&app, &json!({ "speedLimitKBps": -1 })).unwrap_err().0,
            400
        );
        assert_eq!(
            apply_settings_update(&app, &json!({ "speedLimitKBps": 2_000_000 })).unwrap_err().0,
            400
        );

        // Reload from disk and verify persistence.
        let reloaded = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert_eq!(reloaded.max_concurrent_jobs, 4);
        assert_eq!(reloaded.speed_limit_kbps, 1500);

        // Backward compatibility with legacy {"outputDir": "..."} config.json.
        let legacy_dir = root.join("legacy-out");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            config_path(&app.data_dir),
            json!({ "outputDir": legacy_dir.to_string_lossy() }).to_string(),
        )
        .unwrap();
        let legacy = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert_eq!(legacy.output_dir, legacy_dir);
        assert_eq!(legacy.max_concurrent_jobs, DEFAULT_MAX_CONCURRENT_JOBS);
        assert_eq!(legacy.speed_limit_kbps, DEFAULT_SPEED_LIMIT_KBPS);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scheduler_enforces_fifo_slots_and_cancels_queued_jobs() {
        let root = temp_engine_dir("scheduler");
        let app = test_app(&root, 1);

        let mut launched = Vec::new();
        let make_task = |job_id: &str| {
            let job = json!({
                "id": job_id,
                "schemaVersion": 1,
                "sourceType": "hls",
                "status": "queued",
                "phase": "queued",
                "progress": 0,
                "fileName": format!("{job_id}.mp4"),
                "createdAt": now(),
                "updatedAt": now(),
                "sourceUrl": "https://example.test/media.m3u8"
            });
            persist(&app.job_dir, &job).unwrap();
            app.jobs.lock().unwrap().insert(job_id.to_owned(), job);
            let run_id = app.alloc_run_id();
            PendingTask {
                job_id: job_id.to_owned(),
                run_id,
                params: DownloadParams {
                    url: "https://example.test/media.m3u8".into(),
                    source_type: "hls".into(),
                    quality_id: None,
                    concurrency: 4,
                    use_proxy: false,
                    file_name: format!("{job_id}.mp4"),
                    output_dir: None,
                    browser_headers: HashMap::new(),
                    prior_elapsed_ms: 0,
                    clip: None,
                    subtitles: None,
                    audio_track_ids: Vec::new(),
                    embed_metadata: false,
                },
                control: RunControl::new(),
            }
        };

        let t1 = make_task("a1");
        let t2 = make_task("a2");
        let t3 = make_task("a3");
        let r1 = t1.run_id;

        for t in [t1, t2, t3] {
            let job_id = t.job_id.clone();
            let run_id = t.run_id;
            app.job_run_ids.lock().unwrap().insert(job_id.clone(), run_id);
            app.controls
                .lock()
                .unwrap()
                .insert(job_id.clone(), (run_id, t.control.clone()));
            let mut sched = app.scheduler.lock().unwrap();
            sched.pending_tasks.insert(run_id, t);
            sched.queue.enqueue(job_id, run_id);
        }

        dispatch_queued_with(&app, |task, _state| {
            launched.push((task.job_id, task.run_id));
        });
        assert_eq!(launched, vec![("a1".to_owned(), 1)]);
        assert_eq!(app.jobs.lock().unwrap()["a1"]["status"], "downloading_playlist");
        assert_eq!(app.jobs.lock().unwrap()["a2"]["status"], "queued");
        assert_eq!(app.jobs.lock().unwrap()["a3"]["status"], "queued");

        // Cancel queued job a2 before slot opens.
        {
            let mut sched = app.scheduler.lock().unwrap();
            for run_id in sched.queue.cancel_queued("a2") {
                sched.pending_tasks.remove(&run_id);
            }
        }
        app.jobs.lock().unwrap().get_mut("a2").unwrap()["status"] = json!("cancelled");

        // Finish a1 slot and dispatch next queued job (must be a3, skipping cancelled a2).
        {
            let mut sched = app.scheduler.lock().unwrap();
            sched.queue.finish(r1);
        }
        dispatch_queued_with(&app, |task, _state| {
            launched.push((task.job_id, task.run_id));
        });
        assert_eq!(launched, vec![("a1".to_owned(), 1), ("a3".to_owned(), 3)]);
        assert_eq!(app.jobs.lock().unwrap()["a3"]["status"], "downloading_playlist");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retry_across_restart_preserves_params_without_exposing_url_or_persisting_headers() {
        let root = temp_engine_dir("retry-restart");
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();

        let job_id = "12345-678";
        let secret_url = "https://example.test/private/stream.m3u8?token=abc";
        let persisted_job = json!({
            "id": job_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "error",
            "phase": "error",
            "progress": 33,
            "downloadedBytes": 2048,
            "fileName": "demo.mp4",
            "outputName": "demo",
            "createdAt": 1000,
            "updatedAt": 1000,
            "finishedAt": 1500,
            "error": "Network request failed.",
            "sourceUrl": secret_url,
            "selectedQualityId": "3",
            "concurrency": 12,
            "useProxy": true
        });
        persist(&job_dir, &persisted_job).unwrap();

        // Confirm on-disk JSON contains no browser headers.
        let disk_raw = fs::read_to_string(job_dir.join(format!("{job_id}.json"))).unwrap();
        assert!(!disk_raw.contains("browserHeadersByOrigin"));
        assert!(!disk_raw.to_ascii_lowercase().contains("authorization"));
        assert!(!disk_raw.to_ascii_lowercase().contains("cookie"));

        // Simulate engine restart by loading a brand-new App from disk.
        let settings = load_engine_config(&data_dir, &default_output_dir);
        let restarted = Arc::new(
            load_app(
                data_dir,
                job_dir,
                default_output_dir.clone(),
                settings,
                &root.join("legacy"),
            )
            .unwrap(),
        );

        let public = {
            let jobs = restarted.jobs.lock().unwrap();
            public_job(&jobs[job_id], &default_output_dir)
        };
        assert!(public.get("sourceUrl").is_none());
        assert!(public.get("browserHeadersByOrigin").is_none());
        assert_eq!(public["canRetry"], true);

        let (task, retried_public) = prepare_retry_task(&restarted, job_id).unwrap();
        assert_eq!(task.params.url, secret_url);
        assert_eq!(task.params.quality_id.as_deref(), Some("3"));
        assert_eq!(task.params.concurrency, 12);
        assert!(task.params.use_proxy);
        assert!(task.params.browser_headers.is_empty());
        assert_eq!(retried_public["status"], "queued");
        assert!(retried_public.get("sourceUrl").is_none());
        assert_eq!(retried_public["canRetry"], false);

        // Retrying a queued job must be rejected with 409.
        assert_eq!(prepare_retry_task(&restarted, job_id).err().unwrap().0, 409);

        // Retrying a completed job must also be rejected with 409.
        restarted.jobs.lock().unwrap().get_mut(job_id).unwrap()["status"] = json!("completed");
        assert_eq!(prepare_retry_task(&restarted, job_id).err().unwrap().0, 409);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_persist_and_validate_filename_template() {
        let root = temp_engine_dir("tpl-settings");
        let app = test_app(&root, 2);

        let snap = apply_settings_update(&app, &json!({ "filenameTemplate": "{title} [{quality}]" }))
            .unwrap();
        assert_eq!(snap["filenameTemplate"], "{title} [{quality}]");

        assert_eq!(
            apply_settings_update(&app, &json!({ "filenameTemplate": "../bad/{title}" }))
                .unwrap_err()
                .0,
            400
        );

        let reloaded = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert_eq!(reloaded.filename_template, "{title} [{quality}]");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reserve_unique_file_name_prevents_concurrent_batch_collisions() {
        let root = temp_engine_dir("reserve-uniq");
        let app = test_app(&root, 2);

        let (f1, k1) = reserve_unique_file_name(&app, &app.default_output_dir, "clip", "mp4");
        let (f2, k2) = reserve_unique_file_name(&app, &app.default_output_dir, "clip", "mp4");
        let (f3, _) = reserve_unique_file_name(&app, &app.default_output_dir, "clip", "mp4");
        assert_eq!(f1, "clip.mp4");
        assert_eq!(f2, "clip (1).mp4");
        assert_eq!(f3, "clip (2).mp4");

        // Releasing reservation frees clip (1).mp4 again.
        app.reserved_outputs.lock().unwrap().remove(&k2);
        let (f4, _) = reserve_unique_file_name(&app, &app.default_output_dir, "clip", "mp4");
        assert_eq!(f4, "clip (1).mp4");

        // Persisting f1 to disk prevents reuse even after reservation release.
        std::fs::write(app.default_output_dir.join(&f1), b"data").unwrap();
        app.reserved_outputs.lock().unwrap().remove(&k1);
        let (f5, _) = reserve_unique_file_name(&app, &app.default_output_dir, "clip", "mp4");
        assert_eq!(f5, "clip (3).mp4");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pause_and_resume_across_restart_preserves_checkpoint_and_hides_source_url() {
        let root = temp_engine_dir("pause-restart");
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();

        let job_id = "22345-678";
        let secret_url = "https://example.test/private/stream.m3u8?token=secret";
        let partial_dir = job_partial_dir(&data_dir, job_id);
        fs::create_dir_all(&partial_dir).unwrap();
        fs::write(partial_dir.join("checkpoint.json"), b"{\"schemaVersion\":1}").unwrap();
        fs::write(partial_dir.join("video-00000000.segment"), b"segment-data").unwrap();

        // Simulate a job that was actively downloading when the engine exited.
        let persisted_active = json!({
            "id": job_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "downloading_segments",
            "phase": "downloading_segments",
            "progress": 45,
            "downloadedBytes": 4096,
            "completedSegments": 2,
            "totalSegments": 4,
            "speedBytesPerSec": 1024,
            "elapsedMs": 3200,
            "fileName": "demo.mp4",
            "outputName": "demo",
            "reservationKey": reservation_key(&default_output_dir, "demo.mp4"),
            "requiresBrowserSession": false,
            "createdAt": 1000,
            "updatedAt": 1000,
            "sourceUrl": secret_url,
            "selectedQualityId": "3",
            "concurrency": 4,
            "useProxy": false
        });
        persist(&job_dir, &persisted_active).unwrap();

        let settings = load_engine_config(&data_dir, &default_output_dir);
        let restarted = Arc::new(
            load_app(
                data_dir.clone(),
                job_dir,
                default_output_dir.clone(),
                settings,
                &root.join("legacy"),
            )
            .unwrap(),
        );

        let public = {
            let jobs = restarted.jobs.lock().unwrap();
            public_job(&jobs[job_id], &default_output_dir)
        };
        assert_eq!(public["status"], "paused");
        assert_eq!(public["phase"], "paused");
        assert_eq!(public["progress"], 45);
        assert_eq!(public["completedSegments"], 2);
        assert_eq!(public["totalSegments"], 4);
        assert_eq!(public["speedBytesPerSec"], 0);
        assert_eq!(public["canResume"], true);
        assert_eq!(public["canPause"], false);
        assert!(public.get("sourceUrl").is_none());
        assert!(public.get("browserHeadersByOrigin").is_none());
        assert!(public.get("requiresBrowserSession").is_none());
        assert!(public.get("reservationKey").is_none());

        // File name reservation must survive restart so new jobs do not collide.
        let (other_name, _) =
            reserve_unique_file_name(&restarted, &default_output_dir, "demo", "mp4");
        assert_eq!(other_name, "demo (1).mp4");

        // Checkpoint folder still exists after restart.
        assert!(partial_dir.join("checkpoint.json").is_file());

        // Resume preserves fileName, progress, and prior_elapsed_ms.
        let (task, resumed_public) = prepare_resume_task(&restarted, job_id, &json!({})).unwrap();
        assert_eq!(task.params.url, secret_url);
        assert_eq!(task.params.file_name, "demo.mp4");
        assert_eq!(task.params.prior_elapsed_ms, 3200);
        assert_eq!(resumed_public["status"], "queued");
        assert_eq!(resumed_public["progress"], 45);
        assert_eq!(resumed_public["canPause"], true);
        assert_eq!(resumed_public["canResume"], false);
        assert!(resumed_public.get("sourceUrl").is_none());

        // Cannot resume a queued job.
        assert_eq!(
            prepare_resume_task(&restarted, job_id, &json!({})).err().unwrap().0,
            409
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_after_restart_rejects_browser_session_job_with_clear_error() {
        let root = temp_engine_dir("pause-headers");
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();

        let job_id = "32345-678";
        let persisted_job = json!({
            "id": job_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "paused",
            "phase": "paused",
            "progress": 50,
            "fileName": "protected.mp4",
            "outputName": "protected",
            "requiresBrowserSession": true,
            "createdAt": 1000,
            "updatedAt": 1000,
            "sourceUrl": "https://example.test/protected/stream.m3u8",
            "concurrency": 4,
            "useProxy": false
        });
        persist(&job_dir, &persisted_job).unwrap();

        let disk_raw = fs::read_to_string(job_dir.join(format!("{job_id}.json"))).unwrap();
        assert!(!disk_raw.contains("browserHeadersByOrigin"));
        assert!(!disk_raw.to_ascii_lowercase().contains("authorization"));
        assert!(!disk_raw.to_ascii_lowercase().contains("cookie"));

        let settings = load_engine_config(&data_dir, &default_output_dir);
        let restarted = Arc::new(
            load_app(
                data_dir,
                job_dir,
                default_output_dir,
                settings,
                &root.join("legacy"),
            )
            .unwrap(),
        );

        let (code, msg) = prepare_resume_task(&restarted, job_id, &json!({})).err().unwrap();
        assert_eq!(code, 409);
        assert!(msg.contains("memory only"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pause_frees_fifo_slot_and_dispatches_next_queued_job() {
        let root = temp_engine_dir("pause-fifo");
        let app = test_app(&root, 1);

        let mut launched = Vec::new();
        let make_task = |job_id: &str| {
            let job = json!({
                "id": job_id,
                "schemaVersion": 1,
                "sourceType": "hls",
                "status": "queued",
                "phase": "queued",
                "progress": 0,
                "fileName": format!("{job_id}.mp4"),
                "createdAt": now(),
                "updatedAt": now(),
                "sourceUrl": "https://example.test/media.m3u8"
            });
            persist(&app.job_dir, &job).unwrap();
            app.jobs.lock().unwrap().insert(job_id.to_owned(), job);
            let run_id = app.alloc_run_id();
            let task = PendingTask {
                job_id: job_id.to_owned(),
                run_id,
                params: DownloadParams {
                    url: "https://example.test/media.m3u8".into(),
                    source_type: "hls".into(),
                    quality_id: None,
                    concurrency: 4,
                    use_proxy: false,
                    file_name: format!("{job_id}.mp4"),
                    output_dir: None,
                    browser_headers: HashMap::new(),
                    prior_elapsed_ms: 0,
                    clip: None,
                    subtitles: None,
                    audio_track_ids: Vec::new(),
                    embed_metadata: false,
                },
                control: RunControl::new(),
            };
            let ctrl = task.control.clone();
            app.job_run_ids.lock().unwrap().insert(job_id.to_owned(), run_id);
            app.controls.lock().unwrap().insert(job_id.to_owned(), (run_id, ctrl.clone()));
            let mut sched = app.scheduler.lock().unwrap();
            sched.pending_tasks.insert(run_id, task);
            sched.queue.enqueue(job_id, run_id);
            (run_id, ctrl)
        };

        let (r1, c1) = make_task("a1");
        let (_r2, _c2) = make_task("a2");
        let (_r3, _c3) = make_task("a3");

        dispatch_queued_with(&app, |task, _state| {
            launched.push((task.job_id, task.run_id));
        });
        assert_eq!(launched, vec![("a1".to_owned(), r1)]);

        // Pause queued a2 before its slot opens.
        let paused_a2 = pause_job_state(&app, "a2").unwrap();
        assert_eq!(paused_a2["status"], "paused");

        // Pause active a1: flag is set and finishing its run dispatches a3 (skipping paused a2).
        let paused_a1 = pause_job_state(&app, "a1").unwrap();
        assert_eq!(paused_a1["status"], "paused");
        assert!(c1.pause.load(Ordering::Relaxed));
        app.scheduler.lock().unwrap().queue.finish(r1);

        dispatch_queued_with(&app, |task, _state| {
            launched.push((task.job_id, task.run_id));
        });
        assert_eq!(launched.len(), 2);
        assert_eq!(launched[1].0, "a3");
        assert_eq!(app.jobs.lock().unwrap()["a3"]["status"], "downloading_playlist");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn partial_dir_cleaned_on_cache_clear_and_respects_portable_layout() {
        let root = temp_engine_dir("partial-portable");
        let portable_data = root.join("portable").join("data");
        let job_dir = portable_data.join(".jobs");
        let downloads = root.join("portable").join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&downloads).unwrap();

        let settings = EngineSettings {
            output_dir: downloads.clone(),
            custom_output_dir: None,
            max_concurrent_jobs: 2,
            speed_limit_kbps: 0,
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
            proxy_url: None,
            group_subfolders: false,
            audio_subfolders: false,
            audio_subfolder_name: DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned(),
            embed_metadata: false,
        };
        let app = Arc::new(
            load_app(portable_data.clone(), job_dir, downloads, settings, &root.join("legacy"))
                .unwrap(),
        );

        let active_dir = job_partial_dir(&portable_data, "a1b2-1");
        let paused_dir = job_partial_dir(&portable_data, "b2c3-1");
        let orphan_dir = job_partial_dir(&portable_data, "c3d4-1");
        assert_eq!(active_dir, portable_data.join(".partial").join("a1b2-1"));

        fs::create_dir_all(&active_dir).unwrap();
        fs::create_dir_all(&paused_dir).unwrap();
        fs::create_dir_all(&orphan_dir).unwrap();
        fs::write(active_dir.join("seg.ts"), vec![1u8; 100]).unwrap();
        fs::write(paused_dir.join("seg.ts"), vec![2u8; 250]).unwrap();
        fs::write(orphan_dir.join("seg.ts"), vec![3u8; 150]).unwrap();

        {
            let mut jobs = app.jobs.lock().unwrap();
            jobs.insert(
                "a1b2-1".into(),
                json!({"id":"a1b2-1","status":"downloading_segments","progress":20}),
            );
            jobs.insert(
                "b2c3-1".into(),
                json!({"id":"b2c3-1","status":"paused","progress":50,"downloadedBytes":250,"completedSegments":2,"totalSegments":4}),
            );
        }

        let (bytes, count, active_count) = partial_cache_stats(&app);
        assert_eq!(bytes, 500);
        assert_eq!(count, 3);
        assert_eq!(active_count, 1);

        let res = clear_partial_cache(&app);
        assert_eq!(res["removedEntries"], 2);
        assert_eq!(res["freedBytes"], 400);
        assert_eq!(res["partialCacheBytes"], 100);
        assert_eq!(res["partialCacheCount"], 1);
        assert!(active_dir.exists(), "active job partial dir must not be deleted");
        assert!(!paused_dir.exists());
        assert!(!orphan_dir.exists());
        assert_eq!(app.jobs.lock().unwrap()["b2c3-1"]["progress"], 0);
        assert_eq!(app.jobs.lock().unwrap()["b2c3-1"]["downloadedBytes"], 0);

        cleanup_job_partial_dir(&portable_data, "a1b2-1");
        assert!(!active_dir.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clip_range_payload_validation_and_filename_token_rendering() {
        let valid = parse_clip_range_from_payload(&json!({
            "clipStartSeconds": 70.0,
            "clipEndSeconds": 165.0,
            "clipAccurate": true,
            "durationSecs": 300.0
        }))
        .unwrap()
        .unwrap();
        assert_eq!(valid.start_seconds, Some(70.0));
        assert_eq!(valid.end_seconds, Some(165.0));
        assert!(valid.accurate);
        assert_eq!(valid.filename_token().as_deref(), Some("01m10s-02m45s"));

        // Clamp end beyond durationSecs.
        let clamped = parse_clip_range_from_payload(&json!({
            "clipStartSeconds": 10.0,
            "clipEndSeconds": 999.0,
            "durationSecs": 120.0
        }))
        .unwrap()
        .unwrap();
        assert_eq!(clamped.end_seconds, Some(120.0));

        // Reject invalid ranges.
        assert!(parse_clip_range_from_payload(&json!({ "clipStartSeconds": -1 })).is_err());
        assert!(parse_clip_range_from_payload(&json!({ "clipStartSeconds": 50, "clipEndSeconds": 50 })).is_err());
        assert!(parse_clip_range_from_payload(&json!({ "clipStartSeconds": 200, "durationSecs": 120 })).is_err());
        assert!(parse_clip_range_from_payload(&json!({ "clipStartSeconds": "bad" })).is_err());

        // Filename template with {clip} token persists and validates.
        let root = temp_engine_dir("clip-tpl");
        let app = test_app(&root, 2);
        let snap = apply_settings_update(&app, &json!({ "filenameTemplate": "{title} [{clip}]" })).unwrap();
        assert_eq!(snap["filenameTemplate"], "{title} [{clip}]");
        let rendered = render_filename_template_with_clip(
            "{title} [{clip}]",
            "My Video",
            Some("1080p"),
            None,
            valid.filename_token().as_deref(),
        );
        assert_eq!(rendered, "My Video [01m10s-02m45s]");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retry_and_resume_preserve_clip_range_metadata() {
        let root = temp_engine_dir("clip-retry-resume");
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();

        let job_id = "44556-778";
        let persisted = json!({
            "id": job_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "paused",
            "phase": "paused",
            "progress": 50,
            "fileName": "demo [00m10s-00m30s].mp4",
            "outputName": "demo",
            "clipStartSeconds": 10.0,
            "clipEndSeconds": 30.0,
            "clipAccurate": true,
            "clipLabel": "00:10 – 00:30",
            "createdAt": 1000,
            "updatedAt": 1000,
            "sourceUrl": "https://example.test/vod/media.m3u8",
            "concurrency": 4,
            "useProxy": false
        });
        persist(&job_dir, &persisted).unwrap();

        let settings = load_engine_config(&data_dir, &default_output_dir);
        let restarted = Arc::new(
            load_app(data_dir, job_dir, default_output_dir, settings, &root.join("legacy")).unwrap(),
        );

        let (resume_task, _) = prepare_resume_task(&restarted, job_id, &json!({})).unwrap();
        assert_eq!(
            resume_task.params.clip,
            Some(ClipRange {
                start_seconds: Some(10.0),
                end_seconds: Some(30.0),
                accurate: true,
            })
        );

        restarted.jobs.lock().unwrap().get_mut(job_id).unwrap()["status"] = json!("error");
        let (retry_task, _) = prepare_retry_task(&restarted, job_id).unwrap();
        assert_eq!(
            retry_task.params.clip,
            Some(ClipRange {
                start_seconds: Some(10.0),
                end_seconds: Some(30.0),
                accurate: true,
            })
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn subtitle_payload_validation_audio_skip_and_retry_resume_preservation() {
        let parsed = parse_subtitle_options_from_payload(&json!({
            "subtitleMode": "embed-mp4",
            "subtitleLanguages": ["en", "id", "EN"]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.mode, SubtitleMode::EmbedMp4);
        assert_eq!(parsed.languages, vec!["en", "id"]);
        assert!(parsed.effective_for(OutputFormat::Mp4).is_some());
        assert!(parsed.effective_for(OutputFormat::M4a).is_none());
        assert!(parsed.effective_for(OutputFormat::Mp3).is_none());

        assert!(parse_subtitle_options_from_payload(&json!({
            "subtitleMode": "invalid-mode",
            "subtitleLanguages": ["en"]
        }))
        .is_err());

        let root = std::env::temp_dir().join(format!(
            "intclip-sub-meta-{}",
            now_nanos()
        ));
        let job_dir = root.join("jobs");
        let out_dir = root.join("out");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let job_id = "abcd-1234";
        let job = json!({
            "id": job_id,
            "sourceType": "hls",
            "status": "paused",
            "phase": "paused",
            "sourceUrl": "https://example.test/master.m3u8",
            "selectedQualityId": "1080p",
            "fileName": "video.mp4",
            "outputName": "video",
            "subtitleMode": "sidecar-srt",
            "subtitleLanguages": ["en", "id"],
            "subtitleLabel": "Sidecar SRT · en, id",
            "concurrency": 4,
            "useProxy": false,
            "elapsedMs": 100
        });
        persist(&job_dir, &job).unwrap();

        let app = load_app(
            root.clone(),
            job_dir,
            out_dir.clone(),
            EngineSettings {
                output_dir: out_dir,
                custom_output_dir: None,
                max_concurrent_jobs: 2,
                speed_limit_kbps: 0,
                filename_template: DEFAULT_FILENAME_TEMPLATE.into(),
                proxy_url: None,
                group_subfolders: false,
                audio_subfolders: false,
                audio_subfolder_name: DEFAULT_AUDIO_SUBFOLDER_NAME.to_owned(),
                embed_metadata: false,
            },
            &root,
        )
        .unwrap();
        let (resume_task, _) = prepare_resume_task(&app, job_id, &json!({})).unwrap();
        assert_eq!(
            resume_task.params.subtitles,
            Some(SubtitleOptions {
                mode: SubtitleMode::SidecarSrt,
                languages: vec!["en".into(), "id".into()],
            })
        );

        app.jobs.lock().unwrap().get_mut(job_id).unwrap()["status"] = json!("error");
        let (retry_task, _) = prepare_retry_task(&app, job_id).unwrap();
        assert_eq!(
            retry_task.params.subtitles,
            Some(SubtitleOptions {
                mode: SubtitleMode::SidecarSrt,
                languages: vec!["en".into(), "id".into()],
            })
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn playlist_endpoint_rejects_invalid_url_and_fails_closed_without_proxy() {
        let root = temp_engine_dir("playlist-validation");
        let app = test_app(&root, 2);
        let missing = resolve_playlist_request(&json!({}), &app).unwrap_err();
        assert!(missing.contains("HTTP/HTTPS"));

        let bad_scheme =
            resolve_playlist_request(&json!({ "url": "file:///C:/secret.txt" }), &app).unwrap_err();
        assert!(bad_scheme.contains("HTTP/HTTPS"));

        let creds =
            resolve_playlist_request(&json!({ "url": "https://user:pass@example.test/list" }), &app)
                .unwrap_err();
        assert!(creds.contains("kredensial"));

        let prev = std::env::var_os("HLS_PROXY_URL");
        unsafe { std::env::remove_var("HLS_PROXY_URL") };
        let proxy_err = resolve_playlist_request(&json!({
            "url": "https://www.youtube.com/playlist?list=PL123",
            "useProxy": true
        }), &app)
        .unwrap_err();
        if let Some(val) = prev {
            unsafe { std::env::set_var("HLS_PROXY_URL", val) };
        }
        assert!(proxy_err.contains("HLS_PROXY_URL"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn proxy_settings_reject_embedded_credentials_and_never_leak_secrets() {
        let root = temp_engine_dir("proxy-secrets");
        let app = test_app(&root, 2);

        let err = apply_settings_update(
            &app,
            &json!({ "proxyUrl": "http://alice:supersecret@127.0.0.1:8080" }),
        )
        .unwrap_err();
        assert_eq!(err.0, 400);
        assert!(err.1.contains("embedded credentials"));

        let snapshot =
            apply_settings_update(&app, &json!({ "proxyUrl": "socks5h://127.0.0.1:9050" }))
                .unwrap();
        assert_eq!(snapshot["proxyUrl"], "socks5h://127.0.0.1:9050");

        *app.proxy_auth.write().unwrap() = Some(ProxyAuth {
            username: "alice".into(),
            password: "supersecret".into(),
        });
        let snap_with_auth = app.settings_snapshot();
        assert_eq!(snap_with_auth["proxyAuthConfigured"], true);
        let serialized_snap = snap_with_auth.to_string();
        assert!(!serialized_snap.contains("alice"));
        assert!(!serialized_snap.contains("supersecret"));

        let disk_cfg = fs::read_to_string(config_path(&app.data_dir)).unwrap();
        assert!(disk_cfg.contains("socks5h://127.0.0.1:9050"));
        assert!(!disk_cfg.contains("alice"));
        assert!(!disk_cfg.contains("supersecret"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn proxy_precedence_prefers_env_over_settings_and_fails_closed_on_invalid() {
        let auth = ProxyAuth {
            username: "alice".into(),
            password: "secret".into(),
        };

        let (none_url, none_status) = resolve_proxy_with(None, None, Some(&auth)).unwrap();
        assert_eq!(none_url, None);
        assert_eq!(none_status.source, "unconfigured");
        assert!(!none_status.configured);

        let (settings_url, settings_status) =
            resolve_proxy_with(None, Some("http://127.0.0.1:8080"), Some(&auth)).unwrap();
        assert_eq!(
            settings_url.as_deref(),
            Some("http://alice:secret@127.0.0.1:8080/")
        );
        assert_eq!(settings_status.source, "settings");
        assert!(settings_status.configured);

        let (env_url, env_status) = resolve_proxy_with(
            Some("http://envuser:envpass@proxy.example:3128"),
            Some("http://127.0.0.1:8080"),
            Some(&auth),
        )
        .unwrap();
        assert_eq!(
            env_url.as_deref(),
            Some("http://envuser:envpass@proxy.example:3128")
        );
        assert_eq!(env_status.source, "env");
        assert_eq!(
            env_status.env_override.as_deref(),
            Some("http://proxy.example:3128")
        );

        assert!(validate_saved_proxy_url("ftp://127.0.0.1:8080").is_err());
        assert!(validate_saved_proxy_url("socks4://127.0.0.1:1080").is_err());
        assert!(validate_saved_proxy_url("socks5://127.0.0.1").is_err());
        assert!(resolve_proxy_with(Some("ftp://bad:21"), None, None).is_err());
    }

    #[test]
    fn proxy_auth_endpoint_requires_token_and_rejects_extension_origin() {
        let token = "tok-secret";
        let empty = vec![];
        let req_ext = "POST /proxy-auth HTTP/1.1\r\nOrigin: chrome-extension://abcdef\r\n\r\n";
        assert_eq!(
            authorize_request(req_ext, "POST", "/proxy-auth", token, false, &empty),
            Err((401, "Authentication required."))
        );
        let req_tok = "POST /proxy-auth HTTP/1.1\r\nX-IntClip-Token: tok-secret\r\n\r\n";
        assert_eq!(
            authorize_request(req_tok, "POST", "/proxy-auth", token, false, &empty),
            Ok(None)
        );
    }

    #[test]
    fn playlist_queue_respects_max_concurrent_and_collision_safe_filenames() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("intclip-playlist-dedup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut reserved = std::collections::HashSet::new();
        let first = unique_output_path(&dir, "Episode 1", "mp4", &reserved);
        reserved.insert(first.file_name().unwrap().to_string_lossy().to_ascii_lowercase());
        fs::write(&first, b"x").unwrap();
        let second = unique_output_path(&dir, "Episode 1", "mp4", &reserved);
        reserved.insert(second.file_name().unwrap().to_string_lossy().to_ascii_lowercase());
        fs::write(&second, b"y").unwrap();
        let third = unique_output_path(&dir, "Episode 1", "mp4", &reserved);

        assert_eq!(first.file_name().unwrap().to_string_lossy(), "Episode 1.mp4");
        assert_eq!(
            second.file_name().unwrap().to_string_lossy(),
            "Episode 1 (1).mp4"
        );
        assert_eq!(
            third.file_name().unwrap().to_string_lossy(),
            "Episode 1 (2).mp4"
        );
        let _ = fs::remove_dir_all(&dir);

        let mut queue = FifoQueue::new(2);
        for i in 1..=4u64 {
            queue.enqueue(format!("pl-job-{i}"), i);
        }
        let started1 = queue.next_dispatchable();
        let started2 = queue.next_dispatchable();
        let started3 = queue.next_dispatchable();
        assert_eq!(started1.as_ref().map(|(id, _)| id.as_str()), Some("pl-job-1"));
        assert_eq!(started2.as_ref().map(|(id, _)| id.as_str()), Some("pl-job-2"));
        assert!(started3.is_none(), "scheduler must cap active jobs at max_concurrent_jobs=2");
    }

    #[test]
    fn retry_failed_job_preserves_partial_checkpoint_and_progress() {
        let root = temp_engine_dir("retry-resume-partial");
        let app = test_app(&root, 2);

        let job_id = "99999-111";
        let partial_dir = job_partial_dir(&app.data_dir, job_id);
        fs::create_dir_all(&partial_dir).unwrap();
        fs::write(partial_dir.join("checkpoint.json"), b"{\"schemaVersion\":1}").unwrap();
        fs::write(partial_dir.join("video-00000000.segment"), b"segment-data").unwrap();

        let failed_job = json!({
            "id": job_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "error",
            "phase": "error",
            "progress": 45,
            "downloadedBytes": 500_000,
            "completedSegments": 45,
            "totalSegments": 100,
            "elapsedMs": 12_000,
            "fileName": "episode.mp4",
            "outputName": "episode",
            "createdAt": 1000,
            "updatedAt": 2000,
            "finishedAt": 2000,
            "error": "Segmen gagal setelah 7 percobaan: HTTP request failed (status 429).",
            "sourceUrl": "https://s11sg150.u9gbsaiobg.com/hls/abc/master.m3u8",
            "selectedQualityId": "6",
            "concurrency": 8,
            "useProxy": false
        });
        persist(&app.job_dir, &failed_job).unwrap();
        app.jobs.lock().unwrap().insert(job_id.into(), failed_job);

        // Default retry on a failed job preserves partial checkpoint and progress.
        let (task, retried) = prepare_retry_task(&app, job_id).unwrap();
        assert!(partial_dir.join("checkpoint.json").is_file());
        assert!(partial_dir.join("video-00000000.segment").is_file());
        assert_eq!(retried["status"], "queued");
        assert_eq!(retried["progress"], 45);
        assert_eq!(retried["downloadedBytes"], 500_000);
        assert_eq!(retried["completedSegments"], 45);
        assert_eq!(retried["totalSegments"], 100);
        assert_eq!(retried["fileName"], "episode.mp4");
        assert_eq!(task.params.prior_elapsed_ms, 12_000);

        // Explicit fresh=true retry wipes partial dir and resets progress to 0.
        app.jobs.lock().unwrap().get_mut(job_id).unwrap()["status"] = json!("error");
        release_job_reservation(&app, job_id);
        let (fresh_task, fresh_retried, resume_partial) =
            prepare_retry_task_with_options(&app, job_id, true, HashMap::new()).unwrap();
        assert!(!resume_partial);
        assert!(!partial_dir.exists());
        assert_eq!(fresh_retried["progress"], 0);
        assert_eq!(fresh_retried["downloadedBytes"], 0);
        assert_eq!(fresh_retried["completedSegments"], 0);
        assert_eq!(fresh_task.params.prior_elapsed_ms, 0);

        // Cancelled job retry always starts fresh even if stray partial files exist.
        fs::create_dir_all(&partial_dir).unwrap();
        fs::write(partial_dir.join("checkpoint.json"), b"{\"schemaVersion\":1}").unwrap();
        {
            let mut jobs = app.jobs.lock().unwrap();
            let job = jobs.get_mut(job_id).unwrap();
            job["status"] = json!("cancelled");
            job["progress"] = json!(30);
        }
        release_job_reservation(&app, job_id);
        let (cancel_task, cancel_retried, cancel_resumed) =
            prepare_retry_task_with_options(&app, job_id, false, HashMap::new()).unwrap();
        assert!(!cancel_resumed);
        assert!(!partial_dir.exists());
        assert_eq!(cancel_retried["progress"], 0);
        assert_eq!(cancel_task.params.prior_elapsed_ms, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn host_grouping_concurrency_budget_and_web_stagger() {
        assert_eq!(
            host_group_key("https://s11sg150.u9gbsaiobg.com/hls/a/master.m3u8"),
            "u9gbsaiobg.com"
        );
        assert_eq!(
            host_group_key("https://s12sg151.u9gbsaiobg.com/hls/b/master.m3u8"),
            "u9gbsaiobg.com"
        );
        assert_eq!(host_group_key("https://youtu.be/abc123"), "youtube.com");
        assert_eq!(
            host_group_key("https://www.youtube.com/watch?v=abc123"),
            "youtube.com"
        );
        assert_eq!(
            host_group_key("https://m.youtube.com/watch?v=xyz"),
            "youtube.com"
        );
        assert_eq!(host_group_key("https://cdn.example.co.id/stream.m3u8"), "example.co.id");
        assert_eq!(host_group_key("http://127.0.0.1:8080/media.m3u8"), "127.0.0.1");

        let root = temp_engine_dir("host-budget");
        let app = test_app(&root, 4);

        let (count1, lim1) = register_active_host(&app, 1, "u9gbsaiobg.com", 12);
        assert_eq!(count1, 1);
        assert_eq!(lim1.max_concurrency(), 12);

        let (count2, lim2) = register_active_host(&app, 2, "u9gbsaiobg.com", 8);
        assert_eq!(count2, 2);
        assert!(Arc::ptr_eq(&lim1, &lim2));
        assert_eq!(lim1.max_concurrency(), MULTI_JOB_SAME_HOST_CAP);

        unregister_active_host(&app, 2);
        assert_eq!(lim1.max_concurrency(), 12);
        unregister_active_host(&app, 1);

        assert_eq!(effective_web_concurrency(8, 1), 8);
        assert_eq!(effective_web_concurrency(8, 2), 4);
        assert_eq!(effective_web_concurrency(8, 4), 2);
        assert_eq!(effective_web_concurrency(4, 4), 1);

        let d1 = reserve_web_host_stagger_delay(&app, "youtube.com", Duration::from_millis(500));
        let d2 = reserve_web_host_stagger_delay(&app, "youtube.com", Duration::from_millis(500));
        let d3 = reserve_web_host_stagger_delay(&app, "youtube.com", Duration::from_millis(500));
        assert!(d1.is_zero());
        assert!(d2 >= Duration::from_millis(400) && d2 <= Duration::from_millis(550));
        assert!(d3 >= Duration::from_millis(900) && d3 <= Duration::from_millis(1050));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_hls_source_type_is_preserved_with_web_height_presets() {
        assert_eq!(
            resolve_download_source_type(Some("hls"), Some("web-h720")),
            "hls"
        );
        assert_eq!(
            resolve_download_source_type(Some("hls"), Some("web-h1080")),
            "hls"
        );
        assert_eq!(
            resolve_download_source_type(Some("web"), Some("web-h720")),
            "web"
        );
        assert_eq!(resolve_download_source_type(None, Some("web-h720")), "web");
        assert_eq!(resolve_download_source_type(None, Some("3")), "hls");
    }

    #[test]
    fn clear_partial_cache_resets_both_paused_and_error_job_progress() {
        let root = temp_engine_dir("clear-cache-error");
        let app = test_app(&root, 2);

        let err_id = "88888-222";
        let partial_dir = job_partial_dir(&app.data_dir, err_id);
        fs::create_dir_all(&partial_dir).unwrap();
        fs::write(partial_dir.join("checkpoint.json"), b"{\"schemaVersion\":1}").unwrap();

        let err_job = json!({
            "id": err_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "error",
            "phase": "error",
            "progress": 60,
            "downloadedBytes": 123_456,
            "completedSegments": 60,
            "totalSegments": 100,
            "elapsedMs": 9_000,
            "fileName": "clip.mp4",
            "outputName": "clip",
            "createdAt": 1000,
            "updatedAt": 2000,
            "error": "HTTP 429"
        });
        persist(&app.job_dir, &err_job).unwrap();
        app.jobs.lock().unwrap().insert(err_id.into(), err_job);

        let result = clear_partial_cache(&app);
        assert_eq!(result["removedEntries"], 1);
        assert!(!partial_dir.exists());

        let jobs = app.jobs.lock().unwrap();
        let updated = &jobs[err_id];
        assert_eq!(updated["status"], "error");
        assert_eq!(updated["progress"], 0);
        assert_eq!(updated["downloadedBytes"], 0);
        assert_eq!(updated["completedSegments"], 0);
        assert_eq!(updated["totalSegments"], 0);
        assert_eq!(updated["elapsedMs"], 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn direct_start_download_creates_job_with_direct_source_type() {
        let root = temp_engine_dir("direct-start");
        let app = test_app(&root, 2);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        let (mut server_stream, _) = listener.accept().unwrap();

        let payload = json!({
            "url": "https://cdn.example.com/clip.mp4?stream=1",
            "sourceType": "direct",
            "outputName": "clip"
        });
        respond_result(&mut server_stream, 202, start_download_inner(&payload, &app)).unwrap();
        drop(server_stream);

        let mut raw = String::new();
        client.read_to_string(&mut raw).unwrap();
        assert!(raw.starts_with("HTTP/1.1 202 "), "expected 202, got: {raw}");
        let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
        let parsed: Value = serde_json::from_str(body).unwrap();
        let job_id = parsed["id"].as_str().expect("response must include job id");
        assert!(parsed.get("thumbnail").is_none());

        let jobs = app.jobs.lock().unwrap();
        let job = &jobs[job_id];
        assert_eq!(job["sourceType"], "direct");
        assert_eq!(job["outputName"], "clip");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_hls_text_exposes_master_variant_urls_and_media_flag() {
        let root = temp_engine_dir("hls-variants");
        let app = test_app(&root, 2);
        let headers = HashMap::new();

        let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Default\",DEFAULT=YES,URI=\"audio/main.m3u8\"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English\",LANGUAGE=\"en\",URI=\"subs/en.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,AUDIO=\"aud\",SUBTITLES=\"subs\"
720p/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,AUDIO=\"aud\",SUBTITLES=\"subs\"
360p/index.m3u8
";
        let master_res = inspect_hls_text(
            master,
            "https://cdn.example.com/hls/master.m3u8",
            false,
            &headers,
            &app,
        )
        .unwrap();
        assert!(master_res.is_master);
        assert_eq!(
            master_res.variant_urls,
            vec![
                "https://cdn.example.com/hls/720p/index.m3u8",
                "https://cdn.example.com/hls/360p/index.m3u8",
                "https://cdn.example.com/hls/audio/main.m3u8",
                "https://cdn.example.com/hls/subs/en.m3u8",
            ]
        );

        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
        let media_res = inspect_hls_text(
            media,
            "https://cdn.example.com/hls/720p/index.m3u8",
            false,
            &headers,
            &app,
        )
        .unwrap();
        assert!(!media_res.is_master);
        assert!(media_res.variant_urls.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inspect_hls_text_includes_query_inherited_variant_urls_for_dedup() {
        let root = temp_engine_dir("hls-variants-query");
        let app = test_app(&root, 2);
        let headers = HashMap::new();

        let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"audio\",DEFAULT=NO,AUTOSELECT=YES,URI=\"/v/z1/data-909960.json\"
#EXT-X-STREAM-INF:BANDWIDTH=2654013,RESOLUTION=1280x582,AUDIO=\"audio\"
/v/z1/data-534629.json
";
        let res = inspect_hls_text(
            master,
            "https://e2e.majorplay.net/v/z1/config-979138.json?t=signed123&pm=browser",
            false,
            &headers,
            &app,
        )
        .unwrap();
        assert!(res.is_master);
        assert_eq!(
            res.variant_urls,
            vec![
                "https://e2e.majorplay.net/v/z1/data-534629.json",
                "https://e2e.majorplay.net/v/z1/data-534629.json?t=signed123&pm=browser",
                "https://e2e.majorplay.net/v/z1/data-909960.json",
                "https://e2e.majorplay.net/v/z1/data-909960.json?t=signed123&pm=browser",
            ]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn playlist_request_headers_preserves_browser_user_agent_and_falls_back_cleanly() {
        let mut exact_map = HeaderMap::new();
        exact_map.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 CustomEdge/131.0"),
        );
        exact_map.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://player.example.com/embed"),
        );
        exact_map.insert(
            reqwest::header::COOKIE,
            HeaderValue::from_static("sid=abc"),
        );
        let mut by_origin = HashMap::new();
        by_origin.insert("https://cdn.example.com".to_owned(), exact_map);

        let exact = playlist_request_headers("https://cdn.example.com/master.m3u8", &by_origin);
        assert_eq!(
            exact
                .get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("Mozilla/5.0 CustomEdge/131.0")
        );
        assert_eq!(
            exact
                .get(reqwest::header::REFERER)
                .and_then(|v| v.to_str().ok()),
            Some("https://player.example.com/embed")
        );
        assert_eq!(
            exact
                .get(reqwest::header::COOKIE)
                .and_then(|v| v.to_str().ok()),
            Some("sid=abc")
        );

        let cross_origin =
            playlist_request_headers("https://other.example.com/index.m3u8", &by_origin);
        assert_eq!(
            cross_origin
                .get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some("Mozilla/5.0 CustomEdge/131.0")
        );
        assert!(cross_origin.get(reqwest::header::COOKIE).is_none());
        assert!(cross_origin.get(reqwest::header::REFERER).is_none());

        let empty = playlist_request_headers("https://cdn.example.com/master.m3u8", &HashMap::new());
        assert_eq!(
            empty
                .get(reqwest::header::USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            Some(direct::DEFAULT_USER_AGENT)
        );
    }

    #[test]
    fn fetch_playlist_sends_browser_user_agent_without_overwriting() {
        let root = temp_engine_dir("fetch-playlist-ua");
        let app = test_app(&root, 2);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let url = format!("{origin}/master.m3u8");

        let server = std::thread::spawn(move || {
            let expected_uas = ["Mozilla/5.0 CustomBrowser/131.0", direct::DEFAULT_USER_AGENT];
            for expected_ua in expected_uas {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req_str = String::from_utf8_lossy(&raw);
                let actual_ua = req_str
                    .lines()
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("user-agent")
                            .then(|| val.trim().to_owned())
                    })
                    .unwrap_or_default();
                let (status, body) = if actual_ua == expected_ua {
                    ("200 OK", "#EXTM3U\n#EXT-X-ENDLIST\n")
                } else {
                    ("403 Forbidden", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let mut origin_headers = HeaderMap::new();
        origin_headers.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 CustomBrowser/131.0"),
        );
        let mut by_origin = HashMap::new();
        by_origin.insert(origin, origin_headers);

        let (text1, _) = fetch_playlist(&url, false, &by_origin, &app).unwrap();
        assert!(text1.contains("#EXTM3U"));

        let (text2, _) = fetch_playlist(&url, false, &HashMap::new(), &app).unwrap();
        assert!(text2.contains("#EXTM3U"));

        server.join().unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn qualities_routes_extensionless_hls_to_native_and_rejects_encrypted() {
        let root = temp_engine_dir("extensionless-hls-qualities");
        let app = test_app(&root, 2);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = stream.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let req_str = String::from_utf8_lossy(&raw);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = match path {
                    "/config-979138" => "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720\ndata-909960\n",
                    "/data-909960" => "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6.0,\nseg0.png\n#EXT-X-ENDLIST\n",
                    "/encrypted-playlist" => "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"enc.key\"\n#EXTINF:6.0,\nseg0.ts\n#EXT-X-ENDLIST\n",
                    _ => "",
                };
                let status = if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        // 1. Extensionless master playlist with sourceType="hls" routes to Native HLS and exposes variantUrls.
        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c1 = TcpStream::connect(l1.local_addr().unwrap()).unwrap();
        let (mut s1, _) = l1.accept().unwrap();
        respond_result(
            &mut s1,
            200,
            qualities_inner(
                &json!({
                    "url": format!("{origin}/config-979138"),
                    "sourceType": "hls"
                }),
                &app,
            ),
        )
        .unwrap();
        drop(s1);
        let mut raw1 = String::new();
        c1.read_to_string(&mut raw1).unwrap();
        assert!(raw1.starts_with("HTTP/1.1 200 "), "expected 200, got: {raw1}");
        let parsed1: Value = serde_json::from_str(raw1.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap();
        assert_eq!(parsed1["sourceType"], "hls");
        assert_eq!(parsed1["isMaster"], true);
        let variants: Vec<&str> = parsed1["variantUrls"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(variants.contains(&format!("{origin}/data-909960").as_str()));
        assert!(parsed1["qualities"][0]["label"]
            .as_str()
            .unwrap_or("")
            .contains("720p"));

        // 2. Extensionless encrypted playlist fails cleanly with UnsupportedEncryption (never falls back to yt-dlp).
        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c2 = TcpStream::connect(l2.local_addr().unwrap()).unwrap();
        let (mut s2, _) = l2.accept().unwrap();
        respond_result(
            &mut s2,
            200,
            qualities_inner(
                &json!({
                    "url": format!("{origin}/encrypted-playlist"),
                    "sourceType": "hls"
                }),
                &app,
            ),
        )
        .unwrap();
        drop(s2);
        let mut raw2 = String::new();
        c2.read_to_string(&mut raw2).unwrap();
        assert!(raw2.starts_with("HTTP/1.1 400 "), "expected 400, got: {raw2}");
        let parsed2: Value = serde_json::from_str(raw2.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap();
        assert!(parsed2["error"]
            .as_str()
            .unwrap_or("")
            .contains("terenkripsi"));

        server.join().unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn group_metadata_persists_mutates_via_patch_and_loads_legacy_jobs() {
        let root = temp_engine_dir("groups");
        let data_dir = root.join("data");
        let job_dir = data_dir.join(".jobs");
        let default_output_dir = root.join("downloads");
        fs::create_dir_all(&job_dir).unwrap();
        fs::create_dir_all(&default_output_dir).unwrap();

        // Legacy job without groupId/groupTitle/urlHash.
        let legacy_id = "11111-1";
        let media_path = default_output_dir.join("legacy.mp4");
        fs::write(&media_path, b"video-bytes").unwrap();
        let legacy_job = json!({
            "id": legacy_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "status": "completed",
            "phase": "completed",
            "progress": 100,
            "fileName": "legacy.mp4",
            "output": { "path": media_path.to_string_lossy(), "sizeBytes": 11 },
            "createdAt": 1000,
            "updatedAt": 1000,
            "sourceUrl": "https://example.test/legacy.m3u8"
        });
        persist(&job_dir, &legacy_job).unwrap();

        let j2_id = "22222-1";
        let j2 = json!({
            "id": j2_id,
            "schemaVersion": 1,
            "sourceType": "web",
            "status": "queued",
            "phase": "queued",
            "progress": 0,
            "fileName": "ep2.mp4",
            "createdAt": 2000,
            "updatedAt": 2000,
            "sourceUrl": "https://youtu.be/abc123"
        });
        persist(&job_dir, &j2).unwrap();

        let settings = load_engine_config(&data_dir, &default_output_dir);
        let app = Arc::new(
            load_app(
                data_dir.clone(),
                job_dir.clone(),
                default_output_dir.clone(),
                settings,
                &root.join("legacy"),
            )
            .unwrap(),
        );

        // Assign legacy_id to a new group.
        let assign_res = apply_jobs_group_update(
            &app,
            &json!({ "jobIds": [legacy_id], "groupTitle": "Season 1", "groupSource": "manual" }),
        )
        .unwrap();
        let gid = assign_res["groupId"].as_str().unwrap().to_owned();
        assert_eq!(assign_res["groupTitle"], "Season 1");
        assert_eq!(assign_res["updatedCount"], 1);

        // Add j2 to the existing group without repeating groupTitle.
        let add_res = apply_jobs_group_update(
            &app,
            &json!({ "jobIds": [j2_id], "groupId": gid }),
        )
        .unwrap();
        assert_eq!(add_res["groupTitle"], "Season 1");

        // Rename group across all members.
        let rename_res = apply_jobs_group_update(
            &app,
            &json!({ "action": "rename", "groupId": gid, "groupTitle": "Season 01 HD" }),
        )
        .unwrap();
        assert_eq!(rename_res["updatedCount"], 2);

        // Simulated restart verifies persistence + public_job privacy.
        let reloaded = load_app(
            data_dir.clone(),
            job_dir.clone(),
            default_output_dir.clone(),
            load_engine_config(&data_dir, &default_output_dir),
            &root.join("legacy"),
        )
        .unwrap();
        let pub_legacy = public_job(&reloaded.jobs.lock().unwrap()[legacy_id], &default_output_dir);
        assert_eq!(pub_legacy["groupId"], gid);
        assert_eq!(pub_legacy["groupTitle"], "Season 01 HD");
        assert_eq!(pub_legacy["groupSource"], "manual");
        assert!(pub_legacy.get("sourceUrl").is_none());
        assert!(pub_legacy.get("urlHash").is_none());

        // Non-destructive ungroup keeps media file on disk.
        let ungroup_res = apply_jobs_group_update(
            &app,
            &json!({ "action": "ungroup", "groupId": gid }),
        )
        .unwrap();
        assert_eq!(ungroup_res["updatedCount"], 2);
        assert!(media_path.is_file());
        let pub_after = public_job(&app.jobs.lock().unwrap()[legacy_id], &default_output_dir);
        assert!(pub_after["groupId"].is_null());
        assert!(pub_after["groupTitle"].is_null());

        assert!(
            cors_headers(Some("chrome-extension://abc"), true).contains("PATCH")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicate_detection_matches_normalized_urls_and_hides_source_url() {
        let root = temp_engine_dir("dedup");
        let app = test_app(&root, 2);

        let active_url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=track123";
        let legacy_url = "https://example.test/stream.m3u8?a=1&b=2";
        let failed_url = "https://example.test/failed.m3u8";

        app.jobs.lock().unwrap().insert(
            "j-active".into(),
            json!({
                "id": "j-active",
                "status": "completed",
                "fileName": "rick.mp4",
                "groupId": "grp-1",
                "groupTitle": "Music",
                "urlHash": normalized_url_hash(active_url),
                "sourceUrl": active_url,
                "createdAt": 2000
            }),
        );
        app.jobs.lock().unwrap().insert(
            "j-legacy".into(),
            json!({
                "id": "j-legacy",
                "status": "paused",
                "fileName": "stream.mp4",
                "sourceUrl": legacy_url,
                "createdAt": 1000
            }),
        );
        app.jobs.lock().unwrap().insert(
            "j-failed".into(),
            json!({
                "id": "j-failed",
                "status": "error",
                "fileName": "failed.mp4",
                "urlHash": normalized_url_hash(failed_url),
                "sourceUrl": failed_url,
                "createdAt": 3000
            }),
        );

        let res = find_duplicate_jobs(
            &app,
            &json!({
                "urls": [
                    "https://youtu.be/dQw4w9WgXcQ",
                    "https://example.test/stream.m3u8?b=2&utm_source=x&a=1",
                    failed_url,
                    "https://example.test/fresh.m3u8"
                ]
            }),
        )
        .unwrap();

        let serialized = res.to_string();
        assert!(!serialized.contains("sourceUrl"));
        assert!(!serialized.contains("dQw4w9WgXcQ"));
        assert!(!serialized.contains("example.test"));

        let dups = res["duplicates"].as_array().unwrap();
        assert_eq!(dups.len(), 2);
        assert_eq!(dups[0]["index"], 0);
        assert_eq!(dups[0]["matches"][0]["id"], "j-active");
        assert_eq!(dups[0]["matches"][0]["groupTitle"], "Music");
        assert_eq!(dups[1]["index"], 1);
        assert_eq!(dups[1]["matches"][0]["id"], "j-legacy");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn group_subfolder_sanitization_and_collision_safe_naming() {
        let root = temp_engine_dir("group-subfolders");
        let app = test_app(&root, 2);

        let snap = apply_settings_update(&app, &json!({ "groupSubfolders": true })).unwrap();
        assert_eq!(snap["groupSubfolders"], true);
        let reloaded = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert!(reloaded.group_subfolders);

        let safe_sub = sanitize_subfolder_name("../Bad:Group?/Name");
        assert_eq!(safe_sub, "_Bad_Group__Name");
        let sub_dir = app.output_dir().join(&safe_sub);
        fs::create_dir_all(&sub_dir).unwrap();

        let (f1, _) = reserve_unique_file_name(&app, &sub_dir, "lesson", "mp4");
        let (f2, _) = reserve_unique_file_name(&app, &sub_dir, "lesson", "mp4");
        assert_eq!(f1, "lesson.mp4");
        assert_eq!(f2, "lesson (1).mp4");

        // Portable-like custom outputDir also resolves subfolders cleanly.
        let portable_out = root.join("portable").join("downloads");
        fs::create_dir_all(&portable_out).unwrap();
        let snap2 = apply_settings_update(
            &app,
            &json!({ "outputDir": portable_out.to_string_lossy() }),
        )
        .unwrap();
        assert_eq!(snap2["outputDir"], portable_out.to_string_lossy().as_ref());
        let portable_sub = PathBuf::from(snap2["outputDir"].as_str().unwrap())
            .join(sanitize_subfolder_name("CON"));
        assert_eq!(portable_sub.file_name().unwrap(), "_CON");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn patch_group_move_files_organizes_completed_and_renames_subfolder() {
        let root = temp_engine_dir("move-files");
        let app = test_app(&root, 2);
        let out_dir = app.output_dir();

        let f1 = out_dir.join("song1.mp4");
        let s1 = out_dir.join("song1.en.srt");
        let f2 = out_dir.join("song2.mp4");
        fs::write(&f1, b"mp4-one").unwrap();
        fs::write(&s1, b"srt-one").unwrap();
        fs::write(&f2, b"mp4-two").unwrap();

        {
            let mut jobs = app.jobs.lock().unwrap();
            jobs.insert(
                "11111-1".into(),
                json!({
                    "id": "11111-1",
                    "schemaVersion": 1,
                    "sourceType": "web",
                    "status": "completed",
                    "phase": "completed",
                    "progress": 100,
                    "fileName": "song1.mp4",
                    "output": { "path": f1.to_string_lossy(), "sizeBytes": 7 },
                    "subtitleFiles": [s1.to_string_lossy()],
                    "createdAt": 1000,
                    "updatedAt": 1000
                }),
            );
            jobs.insert(
                "11111-2".into(),
                json!({
                    "id": "11111-2",
                    "schemaVersion": 1,
                    "sourceType": "web",
                    "status": "completed",
                    "phase": "completed",
                    "progress": 100,
                    "fileName": "song2.mp4",
                    "output": { "path": f2.to_string_lossy(), "sizeBytes": 7 },
                    "createdAt": 2000,
                    "updatedAt": 2000
                }),
            );
            jobs.insert(
                "11111-3".into(),
                json!({
                    "id": "11111-3",
                    "schemaVersion": 1,
                    "sourceType": "web",
                    "status": "queued",
                    "phase": "queued",
                    "progress": 0,
                    "fileName": "song3.mp4",
                    "createdAt": 3000,
                    "updatedAt": 3000
                }),
            );
        }

        let assign_res = apply_jobs_group_update(
            &app,
            &json!({
                "jobIds": ["11111-1", "11111-2", "11111-3"],
                "groupTitle": "Workout Mix",
                "groupSource": "manual",
                "moveFiles": true
            }),
        )
        .unwrap();
        let gid = assign_res["groupId"].as_str().unwrap().to_owned();
        assert_eq!(assign_res["movedCount"], 2);

        let mix_dir = out_dir.join("Workout Mix");
        assert!(!f1.exists());
        assert!(!s1.exists());
        assert!(!f2.exists());
        assert!(mix_dir.join("song1.mp4").is_file());
        assert!(mix_dir.join("song1.en.srt").is_file());
        assert!(mix_dir.join("song2.mp4").is_file());

        {
            let jobs = app.jobs.lock().unwrap();
            assert_eq!(
                jobs["11111-1"]["output"]["path"].as_str().unwrap(),
                mix_dir.join("song1.mp4").to_string_lossy().as_ref()
            );
            assert_eq!(
                jobs["11111-1"]["subtitleFiles"][0].as_str().unwrap(),
                mix_dir.join("song1.en.srt").to_string_lossy().as_ref()
            );
            assert_eq!(
                jobs["11111-3"]["outputDir"].as_str().unwrap(),
                mix_dir.to_string_lossy().as_ref()
            );
        }

        // Rename group with moveFiles=true moves files and removes empty old subfolder.
        let rename_res = apply_jobs_group_update(
            &app,
            &json!({
                "action": "rename",
                "groupId": gid,
                "groupTitle": "Workout 2027",
                "moveFiles": true
            }),
        )
        .unwrap();
        assert_eq!(rename_res["movedCount"], 2);
        let dir_2027 = out_dir.join("Workout 2027");
        assert!(!mix_dir.exists());
        assert!(dir_2027.join("song1.mp4").is_file());
        assert!(dir_2027.join("song1.en.srt").is_file());
        assert!(dir_2027.join("song2.mp4").is_file());

        // Re-applying same folder is a no-op (no duplicate "(1)" suffix).
        let noop_res = apply_jobs_group_update(
            &app,
            &json!({
                "action": "rename",
                "groupId": gid,
                "groupTitle": "Workout 2027",
                "moveFiles": true
            }),
        )
        .unwrap();
        assert_eq!(noop_res["movedCount"], 0);
        assert!(dir_2027.join("song1.mp4").is_file());
        assert!(!dir_2027.join("song1 (1).mp4").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn queue_move_top_and_reorder_update_dispatch_order_and_sse() {
        let root = temp_engine_dir("queue-priority");
        let app = test_app(&root, 1);

        let mut launched = Vec::new();
        let make_task = |job_id: &str| {
            let job = json!({
                "id": job_id,
                "schemaVersion": 1,
                "sourceType": "hls",
                "outputFormat": "mp4",
                "status": "queued",
                "phase": "queued",
                "progress": 0,
                "createdAt": 1000,
                "updatedAt": 1000,
                "fileName": format!("{job_id}.mp4"),
                "sourceUrl": format!("https://cdn.example.com/{job_id}.m3u8")
            });
            app.jobs.lock().unwrap().insert(job_id.to_owned(), job);
            let run_id = app.alloc_run_id();
            PendingTask {
                job_id: job_id.to_owned(),
                run_id,
                params: DownloadParams {
                    url: format!("https://cdn.example.com/{job_id}.m3u8"),
                    source_type: "hls".to_owned(),
                    quality_id: None,
                    concurrency: 4,
                    use_proxy: false,
                    file_name: format!("{job_id}.mp4"),
                    output_dir: None,
                    browser_headers: HashMap::new(),
                    prior_elapsed_ms: 0,
                    clip: None,
                    subtitles: None,
                    audio_track_ids: Vec::new(),
                    embed_metadata: false,
                },
                control: RunControl::new(),
            }
        };

        let mut tasks: HashMap<String, PendingTask> = HashMap::new();
        for id in ["10001-1", "10001-2", "10001-3", "10001-4"] {
            let task = make_task(id);
            let run_id = task.run_id;
            app.job_run_ids.lock().unwrap().insert(id.to_owned(), run_id);
            app.controls
                .lock()
                .unwrap()
                .insert(id.to_owned(), (run_id, task.control.clone()));
            let mut sched = app.scheduler.lock().unwrap();
            sched.pending_tasks.insert(run_id, task);
            sched.queue.enqueue(id, run_id);
        }

        // Dispatch 10001-1 into the single active slot; 10001-2, 10001-3, 10001-4 stay queued.
        dispatch_queued_with(&app, |task, _| {
            launched.push(task.job_id.clone());
            tasks.insert(task.job_id.clone(), task);
        });
        assert_eq!(launched, vec!["10001-1".to_owned()]);

        // Active job cannot be moved to top of queue.
        let err = move_job_to_top_inner(&app, "10001-1").unwrap_err();
        assert_eq!(err.0, 409);

        // Move 10001-4 to top and verify SSE sequence bumped + jobs_snapshot queuePosition updated.
        let seq_before = app.events.current();
        let top_res = move_job_to_top_inner(&app, "10001-4").unwrap();
        assert_eq!(top_res["queuePosition"], 1);
        assert_eq!(top_res["queueOrder"], json!(["10001-4", "10001-2", "10001-3"]));
        assert!(app.events.current() > seq_before);

        let snap = app.jobs_snapshot();
        let snap_jobs = snap["jobs"].as_array().unwrap();
        let pos_of = |id: &str| {
            snap_jobs
                .iter()
                .find(|j| j["id"] == id)
                .unwrap()["queuePosition"]
                .clone()
        };
        assert!(pos_of("10001-1").is_null());
        assert_eq!(pos_of("10001-4"), 1);
        assert_eq!(pos_of("10001-2"), 2);
        assert_eq!(pos_of("10001-3"), 3);

        // Reorder queue explicitly to ["10001-3", "10001-4", "10001-2"].
        let reorder_res = reorder_queue_inner(
            &app,
            &json!({ "jobIds": ["10001-3", "10001-4", "10001-2"] }),
        )
        .unwrap();
        assert_eq!(reorder_res["changed"], true);
        assert_eq!(reorder_res["queueOrder"], json!(["10001-3", "10001-4", "10001-2"]));

        // Finish 10001-1 -> 10001-3 dispatches next, then 10001-4, then 10001-2.
        for expected in ["10001-3", "10001-4", "10001-2"] {
            let (prev_id, prev_run) = {
                let t = tasks.values().next().unwrap();
                (t.job_id.clone(), t.run_id)
            };
            tasks.remove(&prev_id);
            {
                let mut sched = app.scheduler.lock().unwrap();
                sched.queue.finish(prev_run);
            }
            dispatch_queued_with(&app, |task, _| {
                launched.push(task.job_id.clone());
                tasks.insert(task.job_id.clone(), task);
            });
            assert_eq!(launched.last().unwrap(), expected);
        }
        assert_eq!(launched, vec!["10001-1", "10001-3", "10001-4", "10001-2"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_output_dir_override_and_audio_subfolder_routing() {
        let root = temp_engine_dir("output-routing");
        let app = test_app(&root, 2);
        let base_dir = app.output_dir();
        let explicit_dir = root.join("custom-override");

        // Default MP4 stays in base_dir.
        let (eff_mp4, rec_mp4) = resolve_job_output_dir(
            &base_dir,
            None,
            None,
            false,
            OutputFormat::Mp4,
            true,
            "Audio",
        );
        assert_eq!(eff_mp4, base_dir);
        assert_eq!(rec_mp4, None);

        // Audio-only routes into sanitized audio subfolder when enabled and no explicit override.
        let (eff_m4a, rec_m4a) = resolve_job_output_dir(
            &base_dir,
            None,
            None,
            false,
            OutputFormat::M4a,
            true,
            "Music:Clips?",
        );
        assert_eq!(eff_m4a, base_dir.join("Music_Clips_"));
        assert_eq!(rec_m4a, Some(base_dir.join("Music_Clips_")));

        // Combined audio subfolder + group subfolder.
        let (eff_combo, _) = resolve_job_output_dir(
            &base_dir,
            None,
            Some("Podcast Ep 1"),
            true,
            OutputFormat::Mp3,
            true,
            "Audio",
        );
        assert_eq!(eff_combo, base_dir.join("Audio").join("Podcast Ep 1"));

        // Explicit per-download outputDir override takes precedence over audio subfolder.
        let (eff_override, rec_override) = resolve_job_output_dir(
            &base_dir,
            Some(explicit_dir.clone()),
            None,
            false,
            OutputFormat::Mp3,
            true,
            "Audio",
        );
        assert_eq!(eff_override, explicit_dir);
        assert_eq!(rec_override, Some(explicit_dir));

        // Settings update persists audioSubfolders & audioSubfolderName.
        let snap = apply_settings_update(
            &app,
            &json!({ "audioSubfolders": true, "audioSubfolderName": "Music:Box" }),
        )
        .unwrap();
        assert_eq!(snap["audioSubfolders"], true);
        assert_eq!(snap["audioSubfolderName"], "Music_Box");
        let reloaded = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert!(reloaded.audio_subfolders);
        assert_eq!(reloaded.audio_subfolder_name, "Music_Box");

        // Invalid outputDir override is rejected.
        assert!(validate_output_dir_override("relative/folder").is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn embed_metadata_setting_persists_and_reports_skip_when_ffmpeg_missing() {
        let root = temp_engine_dir("embed-meta");
        let app = test_app(&root, 2);

        assert_eq!(app.settings_snapshot()["embedMetadata"], false);
        let snap = apply_settings_update(&app, &json!({ "embedMetadata": true })).unwrap();
        assert_eq!(snap["embedMetadata"], true);

        let reloaded = load_engine_config(&app.data_dir, &app.default_output_dir);
        assert!(reloaded.embed_metadata);

        let (eff_off, warn_off) = resolve_effective_embed_metadata(true, false);
        assert!(!eff_off);
        assert!(warn_off.is_some());

        let (eff_on, warn_on) = resolve_effective_embed_metadata(true, true);
        assert!(eff_on);
        assert!(warn_on.is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn local_extract_audio_and_retrim_endpoints_create_jobs_without_network() {
        let Some(ffmpeg) = web::find_ffmpeg() else {
            return;
        };
        let root = temp_engine_dir("local-postprocess");
        let app = test_app(&root, 2);
        let out_dir = app.output_dir();
        let src_mp4 = out_dir.join("sample-source.mp4");

        let fixture_status = std::process::Command::new(&ffmpeg)
            .args([
                "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                "testsrc=size=160x120:rate=15:duration=2", "-f", "lavfi", "-i",
                "sine=frequency=440:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-shortest",
            ])
            .arg(&src_mp4)
            .status()
            .unwrap();
        assert!(fixture_status.success());

        let src_id = "22222-1";
        let src_job = json!({
            "id": src_id,
            "schemaVersion": 1,
            "sourceType": "hls",
            "outputFormat": "mp4",
            "status": "completed",
            "phase": "completed",
            "progress": 100,
            "createdAt": 1000,
            "updatedAt": 1000,
            "fileName": "sample-source.mp4",
            "output": { "path": src_mp4.to_string_lossy(), "sizeBytes": fs::metadata(&src_mp4).unwrap().len() },
            "groupId": "grp-local",
            "groupTitle": "Local Group",
            "groupSource": "manual"
        });
        persist(&app.job_dir, &src_job).unwrap();
        app.jobs.lock().unwrap().insert(src_id.to_owned(), src_job);

        let seq_before = app.events.current();
        let m4a_job = extract_audio_job_inner(&app, src_id, &json!({ "format": "m4a" })).unwrap();
        assert_eq!(m4a_job["sourceType"], "local");
        assert_eq!(m4a_job["outputFormat"], "m4a");
        assert_eq!(m4a_job["fileAvailable"], true);
        assert_eq!(m4a_job["groupId"], "grp-local");
        assert!(Path::new(m4a_job["output"]["path"].as_str().unwrap()).is_file());
        assert!(app.events.current() > seq_before);

        let gif_job = retrim_job_inner(
            &app,
            src_id,
            &json!({
                "format": "gif",
                "clipStartSeconds": 0.2,
                "clipEndSeconds": 1.2
            }),
        )
        .unwrap();
        assert_eq!(gif_job["sourceType"], "local");
        assert_eq!(gif_job["outputFormat"], "gif");
        assert_eq!(gif_job["fileAvailable"], true);
        assert!(Path::new(gif_job["output"]["path"].as_str().unwrap()).is_file());

        // Missing source job returns 404.
        assert_eq!(
            extract_audio_job_inner(&app, "99999-missing", &json!({})).unwrap_err().0,
            404
        );

        let _ = fs::remove_dir_all(&root);
    }
}
