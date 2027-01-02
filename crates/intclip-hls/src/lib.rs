use intclip_core::{
    ClipRange, CoreError, OperationContext, OutputFormat, SourceAdapter, SubtitleMode,
    sha256_hex, to_iso639_2_language,
};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);
const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn unique_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{seq}", std::process::id())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quality {
    pub id: String,
    pub uri: String,
    pub label: String,
    pub bandwidth: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codecs: Option<String>,
    pub audio_group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles_group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioRendition {
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<String>,
    pub uri: Option<String>,
    pub is_default: bool,
    pub autoselect: bool,
}

impl AudioRendition {
    pub fn effective_lang(&self) -> String {
        if let Some(lang) = self.language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return lang.to_owned();
        }
        if let Some(name) = self.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let clean: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(24)
                .collect();
            if !clean.is_empty() {
                return clean.to_ascii_lowercase();
            }
        }
        "und".to_owned()
    }

    pub fn display_label(&self) -> String {
        let base = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.language.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or("Audio");
        match self.channels.as_deref().map(str::trim) {
            Some("6") if !base.contains("5.1") => format!("{base} (5.1)"),
            Some("8") if !base.contains("7.1") => format!("{base} (7.1)"),
            _ => base.to_owned(),
        }
    }

    pub fn track_id(&self, index: usize) -> String {
        let safe_lang: String = self
            .effective_lang()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(24)
            .collect();
        let lang_part = if safe_lang.is_empty() {
            "und"
        } else {
            safe_lang.as_str()
        };
        format!("aud-{index}-{lang_part}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleRendition {
    pub group_id: Option<String>,
    pub language: Option<String>,
    pub name: Option<String>,
    pub uri: Option<String>,
    pub is_default: bool,
    pub autoselect: bool,
    pub forced: bool,
}

impl SubtitleRendition {
    pub fn effective_lang(&self) -> String {
        if let Some(lang) = self.language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return lang.to_owned();
        }
        if let Some(name) = self.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let clean: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(24)
                .collect();
            if !clean.is_empty() {
                return clean.to_ascii_lowercase();
            }
        }
        "und".to_owned()
    }

    pub fn display_label(&self) -> String {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.language.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or("Subtitle")
            .to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaPlaylist {
    pub segments: Vec<MediaSegment>,
    pub init_segment: Option<String>,
    pub has_end_list: bool,
}

impl MediaPlaylist {
    pub fn total_duration_seconds(&self) -> Option<f64> {
        if self.segments.is_empty() {
            return None;
        }
        let mut total = 0.0f64;
        for seg in &self.segments {
            let d = seg.duration_seconds?;
            if !d.is_finite() || d <= 0.0 {
                return None;
            }
            total += d;
        }
        Some(total)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrunedTrack {
    pub kept_indices: Vec<usize>,
    pub first_kept_start_seconds: f64,
    pub total_duration_seconds: Option<f64>,
}

pub fn prune_media_segments(
    segments: &[MediaSegment],
    clip_start: Option<f64>,
    clip_end: Option<f64>,
) -> Result<PrunedTrack, HlsError> {
    if segments.is_empty() {
        return Err(HlsError::MissingSegmentUri);
    }
    let has_start = clip_start.is_some_and(|s| s > 0.0);
    let has_end = clip_end.is_some();

    let mut total_duration = 0.0f64;
    let mut all_durations_valid = true;
    for seg in segments {
        match seg.duration_seconds {
            Some(d) if d.is_finite() && d > 0.0 => total_duration += d,
            _ => {
                all_durations_valid = false;
                break;
            }
        }
    }
    let total_opt = all_durations_valid.then_some(total_duration);

    if !has_start && !has_end {
        return Ok(PrunedTrack {
            kept_indices: (0..segments.len()).collect(),
            first_kept_start_seconds: 0.0,
            total_duration_seconds: total_opt,
        });
    }

    if !all_durations_valid {
        // Without reliable EXTINF durations, keep all segments and let FFmpeg trim.
        return Ok(PrunedTrack {
            kept_indices: (0..segments.len()).collect(),
            first_kept_start_seconds: 0.0,
            total_duration_seconds: None,
        });
    }

    const EPS: f64 = 1e-6;
    if clip_start.is_some_and(|s| s >= total_duration - EPS) {
        return Err(HlsError::InvalidClipRange(
            "Clip start time exceeds media duration.".into(),
        ));
    }
    let start = clip_start.unwrap_or(0.0).max(0.0);
    let end = clip_end.map(|e| e.min(total_duration));
    if let Some(e) = end {
        if start >= e - EPS {
            return Err(HlsError::InvalidClipRange(
                "Clip start time must be less than end time.".into(),
            ));
        }
    }

    let mut cursor = 0.0f64;
    let mut kept_indices = Vec::new();
    let mut first_kept_start_seconds = 0.0f64;
    for (idx, seg) in segments.iter().enumerate() {
        let dur = seg.duration_seconds.unwrap();
        let seg_start = cursor;
        let seg_end = cursor + dur;
        cursor = seg_end;
        let after_start = seg_end > start + EPS;
        let before_end = end.is_none_or(|e| seg_start < e - EPS);
        if after_start && before_end {
            if kept_indices.is_empty() {
                first_kept_start_seconds = seg_start;
            }
            kept_indices.push(idx);
        }
    }
    if kept_indices.is_empty() {
        return Err(HlsError::InvalidClipRange(
            "Selected clip range does not overlap any media segments.".into(),
        ));
    }
    Ok(PrunedTrack {
        kept_indices,
        first_kept_start_seconds,
        total_duration_seconds: total_opt,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSegment {
    pub uri: String,
    pub duration_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPlan {
    pub selected_quality: Option<Quality>,
    pub default_audio_uri: Option<String>,
    pub media_playlist: Option<MediaPlaylist>,
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub playlist_url: String,
    pub output_dir: PathBuf,
    pub file_name: String,
    pub selected_quality_id: Option<String>,
    pub ffmpeg_path: Option<PathBuf>,
    pub speed_limit_kbps: u64,
    pub partial_dir: Option<PathBuf>,
    pub clip_start_seconds: Option<f64>,
    pub clip_end_seconds: Option<f64>,
    pub clip_accurate: bool,
    pub subtitle_mode: SubtitleMode,
    pub subtitle_languages: Vec<String>,
    pub audio_track_ids: Vec<String>,
    pub metadata_title: Option<String>,
    pub cover_art_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HlsCheckpoint {
    pub schema_version: u32,
    pub manifest_checksum: String,
    pub selected_quality_id: Option<String>,
    pub output_format: String,
    pub clip_start_seconds: Option<f64>,
    pub clip_end_seconds: Option<f64>,
    pub clip_accurate: bool,
    #[serde(default)]
    pub subtitle_mode: SubtitleMode,
    #[serde(default)]
    pub subtitle_languages: Vec<String>,
    #[serde(default)]
    pub audio_track_ids: Vec<String>,
    pub total_segments: usize,
    pub completed_indices: Vec<usize>,
    pub segment_sizes: BTreeMap<usize, u64>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub selected_quality_label: Option<String>,
    pub subtitle_files: Vec<PathBuf>,
    pub subtitle_languages: Vec<String>,
}

#[derive(Debug, Clone)]
struct SegmentTask {
    index: usize,
    url: String,
    fallback_query: Option<String>,
    playlist_origin: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct TrackFiles {
    name: String,
    audio_rendition: Option<AudioRendition>,
    init_path: Option<PathBuf>,
    segment_paths: Vec<PathBuf>,
    first_kept_start_seconds: f64,
    total_duration_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "playlistType", rename_all = "camelCase")]
pub enum Inspection {
    Master {
        qualities: Vec<Quality>,
        audio_renditions: Vec<AudioRendition>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        subtitle_renditions: Vec<SubtitleRendition>,
    },
    Media(MediaPlaylist),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HlsError {
    InvalidPlaylist,
    InvalidSourceUrl,
    UnsupportedEncryption,
    UnsupportedByteRange,
    UnsupportedLowLatencyParts,
    MissingVariantUri,
    MissingSegmentUri,
    MissingInitUri,
    MultipleInitSegments,
    UnknownQuality(String),
    NoSelectableQuality,
    InvalidClipRange(String),
    Network(String),
    Io(String),
    Ffmpeg(String),
    Cancelled,
    Paused,
    Core(CoreError),
}

impl HlsError {
    /// Stable user-facing error text shared with the Node engine contract.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidPlaylist => "Playlist M3U8 tidak valid.".into(),
            Self::InvalidSourceUrl => "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".into(),
            Self::UnsupportedEncryption => "HLS terenkripsi tidak didukung.".into(),
            Self::UnsupportedByteRange => "Playlist byte-range belum didukung.".into(),
            Self::UnsupportedLowLatencyParts => "Playlist low-latency HLS belum didukung.".into(),
            Self::MissingVariantUri => "URI variant tidak ditemukan.".into(),
            Self::MissingSegmentUri => "Segmen media tidak ditemukan.".into(),
            Self::MissingInitUri => "URI init segment tidak ditemukan.".into(),
            Self::MultipleInitSegments => "Playlist yang mengganti init segment di tengah stream belum didukung.".into(),
            Self::UnknownQuality(_) => "Selected quality is no longer available. Refresh the stream and choose again.".into(),
            Self::NoSelectableQuality => "This playlist has no selectable quality variants. Refresh the stream and choose source quality.".into(),
            Self::InvalidClipRange(message) | Self::Network(message) | Self::Io(message) | Self::Ffmpeg(message) => message.clone(),
            Self::Cancelled => "Download cancelled.".into(),
            Self::Paused => "Download paused.".into(),
            Self::Core(CoreError::ProxyUnavailable) => "Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.".into(),
            Self::Core(CoreError::InvalidConcurrency(value)) => format!("Invalid concurrency: {value}."),
            Self::Core(CoreError::InvalidTransition { .. }) => "Invalid job status transition.".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HlsPhase {
    DownloadingSegments,
    Merging,
    Remuxing,
}

const MAX_STANDARD_SEGMENT_ATTEMPTS: u32 = 3;
const MAX_RATE_LIMIT_SEGMENT_RETRIES: u32 = 6;
const MAX_RATE_LIMIT_PLAYLIST_RETRIES: u32 = 5;
const RATE_LIMIT_WAVE_WINDOW: Duration = Duration::from_millis(500);
const RATE_LIMIT_MIN_COOLDOWN: Duration = Duration::from_millis(200);
const RATE_LIMIT_MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
const RATE_LIMIT_RECOVERY_STEP_SUCCESSES: u32 = 12;
const RATE_LIMIT_RELEASE_PACING: Duration = Duration::from_millis(120);

#[derive(Debug)]
struct HostRateState {
    max_concurrency: usize,
    effective_limit: usize,
    in_flight: usize,
    cooldown_until: Instant,
    next_release_at: Instant,
    last_rate_limit_at: Option<Instant>,
    consecutive_rate_limits: u32,
    successes_since_rate_limit: u32,
}

/// Coordinates per-host in-flight segment concurrency and shared 429/503 cooldowns
/// across workers and concurrent HLS jobs targeting the same host.
#[derive(Debug)]
pub struct HostRateController {
    state: Mutex<HostRateState>,
}

struct HostPermitGuard {
    controller: Arc<HostRateController>,
}

impl Drop for HostPermitGuard {
    fn drop(&mut self) {
        let mut state = self.controller.state.lock().unwrap();
        state.in_flight = state.in_flight.saturating_sub(1);
    }
}

impl HostRateController {
    pub fn new(max_concurrency: usize) -> Self {
        let max_concurrency = max_concurrency.max(1);
        let now = Instant::now();
        Self {
            state: Mutex::new(HostRateState {
                max_concurrency,
                effective_limit: max_concurrency,
                in_flight: 0,
                cooldown_until: now,
                next_release_at: now,
                last_rate_limit_at: None,
                consecutive_rate_limits: 0,
                successes_since_rate_limit: 0,
            }),
        }
    }

    pub fn set_max_concurrency(&self, max_concurrency: usize) {
        let max_concurrency = max_concurrency.max(1);
        let mut state = self.state.lock().unwrap();
        state.max_concurrency = max_concurrency;
        if state.consecutive_rate_limits == 0 {
            state.effective_limit = max_concurrency;
        } else {
            state.effective_limit = state.effective_limit.min(max_concurrency).max(1);
        }
    }

    pub fn max_concurrency(&self) -> usize {
        self.state.lock().unwrap().max_concurrency
    }

    pub fn effective_limit(&self) -> usize {
        self.state.lock().unwrap().effective_limit
    }

    pub fn cooldown_remaining(&self) -> Duration {
        let state = self.state.lock().unwrap();
        state.cooldown_until.saturating_duration_since(Instant::now())
    }

    fn try_acquire(&self) -> Result<(), Duration> {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if now < state.cooldown_until {
            return Err(state.cooldown_until.saturating_duration_since(now));
        }
        if state.in_flight >= state.effective_limit {
            return Err(Duration::from_millis(25));
        }
        if state.consecutive_rate_limits > 0 && now < state.next_release_at {
            return Err(state.next_release_at.saturating_duration_since(now));
        }
        state.in_flight += 1;
        if state.consecutive_rate_limits > 0 {
            state.next_release_at = now + RATE_LIMIT_RELEASE_PACING;
        }
        Ok(())
    }

    async fn acquire(
        self: &Arc<Self>,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        aborted: &AtomicBool,
    ) -> Result<HostPermitGuard, String> {
        loop {
            if let Some(msg) = stop_message(cancelled, paused) {
                return Err(msg.into());
            }
            if aborted.load(Ordering::Relaxed) {
                return Err("download aborted".into());
            }
            match self.try_acquire() {
                Ok(()) => {
                    return Ok(HostPermitGuard {
                        controller: Arc::clone(self),
                    });
                }
                Err(wait) => {
                    let sleep_for = wait.min(Duration::from_millis(200));
                    tokio::select! {
                        msg = wait_for_stop_or_abort(cancelled, paused, aborted) => {
                            return Err(msg.into());
                        }
                        _ = tokio::time::sleep(sleep_for) => {}
                    }
                }
            }
        }
    }

    fn wait_cooldown_blocking(
        &self,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
    ) -> Result<(), HlsError> {
        loop {
            if let Some(err) = stop_error(cancelled, paused) {
                return Err(err);
            }
            let remaining = self.cooldown_remaining();
            if remaining.is_zero() {
                return Ok(());
            }
            std::thread::sleep(remaining.min(Duration::from_millis(50)));
        }
    }

    pub fn record_rate_limit(&self, retry_after: Option<Duration>) -> Duration {
        let jitter_ms = rate_limit_jitter_ms();
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        let in_same_wave = state
            .last_rate_limit_at
            .is_some_and(|prev| now.saturating_duration_since(prev) < RATE_LIMIT_WAVE_WINDOW)
            && state.cooldown_until > now;

        if in_same_wave {
            if let Some(ra) = retry_after {
                let candidate = now + ra.clamp(RATE_LIMIT_MIN_COOLDOWN, RATE_LIMIT_MAX_RETRY_AFTER);
                if candidate > state.cooldown_until {
                    state.cooldown_until = candidate;
                    state.next_release_at = candidate;
                }
            }
            return state.cooldown_until.saturating_duration_since(now);
        }

        state.last_rate_limit_at = Some(now);
        state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_add(1).min(8);
        state.successes_since_rate_limit = 0;
        if state.effective_limit > 1 {
            state.effective_limit = (state.effective_limit / 2).max(1);
        }

        let delay = match retry_after {
            Some(ra) => ra.clamp(RATE_LIMIT_MIN_COOLDOWN, RATE_LIMIT_MAX_RETRY_AFTER),
            None => {
                let shift = state.consecutive_rate_limits.saturating_sub(1).min(4);
                let base_ms = (1000u64 << shift).min(15_000);
                Duration::from_millis(base_ms.saturating_add(jitter_ms % 350))
            }
        };
        let target = now + delay;
        if target > state.cooldown_until {
            state.cooldown_until = target;
            state.next_release_at = target;
        }
        state.cooldown_until.saturating_duration_since(now)
    }

    pub fn record_success(&self) {
        let mut state = self.state.lock().unwrap();
        if state.effective_limit >= state.max_concurrency && state.consecutive_rate_limits == 0 {
            return;
        }
        state.successes_since_rate_limit = state.successes_since_rate_limit.saturating_add(1);
        if state.successes_since_rate_limit >= RATE_LIMIT_RECOVERY_STEP_SUCCESSES {
            state.successes_since_rate_limit = 0;
            if state.effective_limit < state.max_concurrency {
                state.effective_limit += 1;
            }
            if state.effective_limit >= state.max_concurrency {
                state.consecutive_rate_limits = state.consecutive_rate_limits.saturating_sub(1);
            }
        }
    }
}

fn rate_limit_jitter_ms() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    let seq = TEMP_NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    nanos.wrapping_add(seq.wrapping_mul(97))
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs).min(RATE_LIMIT_MAX_RETRY_AFTER));
    }
    if let Ok(secs_f) = raw.parse::<f64>() {
        if secs_f.is_finite() && secs_f >= 0.0 {
            return Some(Duration::from_secs_f64(secs_f.min(RATE_LIMIT_MAX_RETRY_AFTER.as_secs_f64())));
        }
    }
    None
}

fn is_rate_limit_status(status: reqwest::StatusCode, retry_after: Option<Duration>) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::SERVICE_UNAVAILABLE && retry_after.is_some())
}

fn extract_auth_reason(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("x-auth-reason")?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    let mut sanitized = String::with_capacity(raw.len().min(64));
    let mut prev_space = false;
    for ch in raw.chars() {
        if sanitized.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':') {
            sanitized.push(ch);
            prev_space = false;
        } else if ch.is_ascii_whitespace() && !prev_space && !sanitized.is_empty() {
            sanitized.push(' ');
            prev_space = true;
        }
    }
    let trimmed = sanitized.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn format_http_status_error(status: reqwest::StatusCode, auth_reason: Option<&str>) -> String {
    match auth_reason {
        Some(reason) => format!(
            "HTTP request failed (status {}, reason: {reason}).",
            status.as_u16()
        ),
        None => format!("HTTP request failed (status {}).", status.as_u16()),
    }
}

fn is_auth_rate_limit_reason(auth_reason: Option<&str>) -> bool {
    let Some(reason) = auth_reason else {
        return false;
    };
    let lower = reason.to_ascii_lowercase();
    if lower.contains("expired") || lower.contains("invalid") || lower.contains("missing") {
        return false;
    }
    [
        "rate",
        "limit",
        "burst",
        "throttl",
        "too_many",
        "too-many",
        "slow",
        "velocity",
        "flood",
        "busy",
        "rpm",
        "rps",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn is_rate_limit_response(
    status: reqwest::StatusCode,
    retry_after: Option<Duration>,
    auth_reason: Option<&str>,
) -> bool {
    is_rate_limit_status(status, retry_after)
        || (matches!(status.as_u16(), 401 | 403)
            && (retry_after.is_some() || is_auth_rate_limit_reason(auth_reason)))
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HlsAdapter;

impl HlsAdapter {
    /// Downloads a validated HLS playlist into an MP4 using the explicit operation route.
    /// Cancellation stops queued work and aborts active asynchronous segment requests promptly.
    pub fn download_to(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_with_bytes(
            request,
            context,
            cancelled,
            Arc::new(move |completed, total, _bytes| progress(completed, total)),
        )
    }

    /// Downloads while reporting completed segments and cumulative bytes received so far.
    pub fn download_to_with_bytes(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_with_browser_headers(
            request,
            context,
            cancelled,
            &HashMap::new(),
            progress,
        )
    }

    pub fn download_to_with_browser_headers(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        browser_headers: &HashMap<String, HeaderMap>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        let never_paused = AtomicBool::new(false);
        self.download_to_resumable(
            request,
            context,
            cancelled,
            &never_paused,
            browser_headers,
            progress,
        )
    }

    pub fn download_to_resumable(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        browser_headers: &HashMap<String, HeaderMap>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_resumable_with_phase(
            request,
            context,
            cancelled,
            paused,
            browser_headers,
            progress,
            Arc::new(|_, _| {}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_to_resumable_with_phase(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        browser_headers: &HashMap<String, HeaderMap>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
        on_phase: Arc<dyn Fn(HlsPhase, u8) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_resumable_with_phase_and_limiter(
            request,
            context,
            cancelled,
            paused,
            browser_headers,
            None,
            progress,
            on_phase,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn download_to_resumable_with_phase_and_limiter(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        browser_headers: &HashMap<String, HeaderMap>,
        host_limiter: Option<Arc<HostRateController>>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
        on_phase: Arc<dyn Fn(HlsPhase, u8) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        let clip_range = ClipRange {
            start_seconds: request.clip_start_seconds,
            end_seconds: request.clip_end_seconds,
            accurate: request.clip_accurate,
        }
        .validate(None)
        .map_err(HlsError::InvalidClipRange)?;
        if let Some(err) = stop_error(cancelled, paused) {
            return Err(err);
        }

        let host_limiter =
            host_limiter.unwrap_or_else(|| Arc::new(HostRateController::new(context.concurrency)));
        let parsed_url = validate_source_url(&request.playlist_url)?;
        let client = make_client(context)?;
        let async_client = make_async_client(context)?;
        let master_text = fetch_text_with_policy(
            &client,
            &request.playlist_url,
            browser_headers,
            None,
            &host_limiter,
            cancelled,
            paused,
        )?;
        if let Some(err) = stop_error(cancelled, paused) {
            return Err(err);
        }
        let master = parse_playlist(&master_text)?;
        let master_url = parsed_url;

        let output_format = OutputFormat::from_quality_id(request.selected_quality_id.as_deref());
        let is_audio_only = output_format.is_audio_only();

        let (mut quality, mut video_playlist_url, mut audio_candidates, mut subtitle_candidates) = match master {
            Inspection::Master {
                qualities,
                audio_renditions,
                subtitle_renditions,
            } => {
                let quality = if is_audio_only {
                    // Prefer a variant carrying a separate audio rendition so we can skip video segments.
                    qualities
                        .iter()
                        .find(|item| default_audio_for_quality(item, &audio_renditions).is_some())
                        .or_else(|| {
                            qualities
                                .iter()
                                .min_by_key(|item| item.bandwidth.unwrap_or(u64::MAX))
                        })
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                } else {
                    select_hls_quality_variant(&qualities, request.selected_quality_id.as_deref())?
                };
                let video = resolve_url(&master_url, &quality.uri)?;
                let mut selected_audio = select_audio_renditions(
                    &audio_renditions,
                    quality.audio_group_id.as_deref(),
                    &request.audio_track_ids,
                );
                if is_audio_only && selected_audio.len() > 1 {
                    selected_audio.truncate(1);
                }
                let audios = selected_audio
                    .into_iter()
                    .filter_map(|aud| {
                        let raw_uri = aud.uri.as_deref()?;
                        let resolved = resolve_url(&master_url, raw_uri).ok()?;
                        Some((aud, resolved))
                    })
                    .collect::<Vec<_>>();
                let subs = if !is_audio_only && request.subtitle_mode.is_active() && !request.subtitle_languages.is_empty() {
                    select_subtitle_renditions(
                        &subtitle_renditions,
                        quality.subtitles_group_id.as_deref(),
                        &request.subtitle_languages,
                    )
                    .into_iter()
                    .filter_map(|sub| {
                        let raw_uri = sub.uri.as_deref()?;
                        let resolved = resolve_url(&master_url, raw_uri).ok()?;
                        Some((sub, resolved))
                    })
                    .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                (Some(quality), video, audios, subs)
            }
            Inspection::Media(_) => {
                if !is_audio_only
                    && request
                        .selected_quality_id
                        .as_deref()
                        .is_some_and(|id| !is_media_playlist_compatible_quality_id(id))
                {
                    return Err(HlsError::NoSelectableQuality);
                }
                (None, request.playlist_url.clone(), Vec::new(), Vec::new())
            }
        };

        let mut inherited_query_used = false;
        let mut video_url = reqwest::Url::parse(&video_playlist_url)
            .map_err(|error| HlsError::Network(error.to_string()))?;
        let mut video_text = if video_playlist_url == request.playlist_url {
            master_text
        } else if is_audio_only && !audio_candidates.is_empty() {
            // Audio rendition already resolved separately; no need to fetch video playlist.
            String::new()
        } else {
            let (text, effective_url, used_inherited) = fetch_child_text_with_policy(
                &client,
                &video_playlist_url,
                &master_url,
                browser_headers,
                &host_limiter,
                cancelled,
                paused,
            )?;
            inherited_query_used |= used_inherited;
            video_playlist_url = effective_url;
            video_url = reqwest::Url::parse(&video_playlist_url)
                .map_err(|error| HlsError::Network(error.to_string()))?;
            text
        };
        if !video_text.is_empty() {
            if let Inspection::Master {
                qualities,
                audio_renditions,
                subtitle_renditions,
            } = parse_playlist(&video_text)?
            {
                let nested_quality = if is_audio_only {
                    qualities
                        .iter()
                        .find(|item| default_audio_for_quality(item, &audio_renditions).is_some())
                        .or_else(|| qualities.first())
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                } else {
                    qualities
                        .first()
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                };
                if let Some(selected) = quality
                    .as_mut()
                    .filter(|selected| selected.height.is_none() && nested_quality.height.is_some())
                {
                    selected.label = nested_quality.label.clone();
                    selected.width = nested_quality.width;
                    selected.height = nested_quality.height;
                }
                if audio_candidates.is_empty() {
                    let mut selected_audio = select_audio_renditions(
                        &audio_renditions,
                        nested_quality.audio_group_id.as_deref(),
                        &request.audio_track_ids,
                    );
                    if is_audio_only && selected_audio.len() > 1 {
                        selected_audio.truncate(1);
                    }
                    audio_candidates = selected_audio
                        .into_iter()
                        .filter_map(|aud| {
                            let raw_uri = aud.uri.as_deref()?;
                            let resolved = resolve_url(&video_url, raw_uri).ok()?;
                            Some((aud, resolved))
                        })
                        .collect();
                }
                if subtitle_candidates.is_empty()
                    && !is_audio_only
                    && request.subtitle_mode.is_active()
                    && !request.subtitle_languages.is_empty()
                {
                    subtitle_candidates = select_subtitle_renditions(
                        &subtitle_renditions,
                        nested_quality.subtitles_group_id.as_deref(),
                        &request.subtitle_languages,
                    )
                    .into_iter()
                    .filter_map(|sub| {
                        let raw_uri = sub.uri.as_deref()?;
                        let resolved = resolve_url(&video_url, raw_uri).ok()?;
                        Some((sub, resolved))
                    })
                    .collect();
                }
                let parent_url = video_url.clone();
                video_playlist_url = resolve_url(&video_url, &nested_quality.uri)?;
                video_url = reqwest::Url::parse(&video_playlist_url)
                    .map_err(|error| HlsError::Network(error.to_string()))?;
                if !(is_audio_only && !audio_candidates.is_empty()) {
                    let (text, effective_url, used_inherited) = fetch_child_text_with_policy(
                        &client,
                        &video_playlist_url,
                        &parent_url,
                        browser_headers,
                        &host_limiter,
                        cancelled,
                        paused,
                    )?;
                    inherited_query_used |= used_inherited;
                    video_playlist_url = effective_url;
                    video_url = reqwest::Url::parse(&video_playlist_url)
                        .map_err(|error| HlsError::Network(error.to_string()))?;
                    video_text = text;
                } else {
                    video_text.clear();
                }
            }
        }
        let video = if is_audio_only && !audio_candidates.is_empty() {
            None
        } else {
            let Inspection::Media(video_playlist) = parse_playlist(&video_text)? else {
                return Err(HlsError::InvalidPlaylist);
            };
            Some((video_playlist, video_url))
        };
        let mut audios = Vec::with_capacity(audio_candidates.len());
        for (rendition, audio_url) in audio_candidates {
            let (text, effective_audio_url, used_inherited) = fetch_child_text_with_policy(
                &client,
                &audio_url,
                &master_url,
                browser_headers,
                &host_limiter,
                cancelled,
                paused,
            )?;
            inherited_query_used |= used_inherited;
            let url = reqwest::Url::parse(&effective_audio_url)
                .map_err(|error| HlsError::Network(error.to_string()))?;
            match parse_playlist(&text)? {
                Inspection::Media(playlist) => audios.push((Some(rendition), playlist, url)),
                Inspection::Master { .. } => return Err(HlsError::InvalidPlaylist),
            }
        }

        if let Some(err) = stop_error(cancelled, paused) {
            return Err(err);
        }
        let use_persistent_partial = request.partial_dir.is_some();
        let work_dir = match request.partial_dir.clone() {
            Some(dir) => dir,
            None => {
                let nonce = unique_nonce();
                std::env::temp_dir().join(format!("intclip-{nonce}"))
            }
        };
        fs::create_dir_all(&work_dir).map_err(io_error)?;
        let quality_label = match output_format {
            OutputFormat::M4a => Some("Audio only (M4A)".into()),
            OutputFormat::Mp3 => Some("Audio only (MP3)".into()),
            OutputFormat::Mp4 => quality.as_ref().map(|item| item.label.clone()),
        };
        let result = self.download_tracks(
            &async_client,
            request,
            context,
            cancelled,
            paused,
            Arc::clone(&host_limiter),
            progress,
            on_phase,
            quality_label,
            video,
            audios,
            subtitle_candidates,
            output_format,
            clip_range,
            &work_dir,
            use_persistent_partial,
            inherited_query_used,
            browser_headers,
            &client,
        );
        if !use_persistent_partial {
            let _ = fs::remove_dir_all(&work_dir);
        } else {
            match &result {
                Ok(_) | Err(HlsError::Cancelled) => {
                    let _ = fs::remove_dir_all(&work_dir);
                }
                Err(_) => {
                    // Preserve completed segments and checkpoint.json for resume; clean temp/joined files.
                    cleanup_partial_scratch(&work_dir);
                }
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn download_tracks(
        &self,
        client: &reqwest::Client,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
        host_limiter: Arc<HostRateController>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
        on_phase: Arc<dyn Fn(HlsPhase, u8) + Send + Sync>,
        quality_label: Option<String>,
        video: Option<(MediaPlaylist, reqwest::Url)>,
        audios: Vec<(Option<AudioRendition>, MediaPlaylist, reqwest::Url)>,
        subtitle_candidates: Vec<(SubtitleRendition, String)>,
        output_format: OutputFormat,
        clip_range: Option<ClipRange>,
        work_dir: &Path,
        use_persistent_partial: bool,
        initial_use_inherited_query: bool,
        browser_headers: &HashMap<String, HeaderMap>,
        sync_client: &Client,
    ) -> Result<DownloadResult, HlsError> {
        let clip_start = clip_range.and_then(|c| c.start_seconds);
        let clip_end = clip_range.and_then(|c| c.end_seconds);
        let clip_accurate = clip_range.is_some_and(|c| c.accurate);
        let effective_sub_mode = if output_format.is_audio_only() {
            SubtitleMode::None
        } else {
            request.subtitle_mode
        };
        let effective_sub_langs = if effective_sub_mode.is_active() {
            request.subtitle_languages.as_slice()
        } else {
            &[]
        };

        let checksum = compute_manifest_checksum(
            output_format.extension(),
            request.selected_quality_id.as_deref(),
            clip_range,
            effective_sub_mode,
            effective_sub_langs,
            &request.audio_track_ids,
            video.as_ref(),
            &audios,
        );
        let subtitle_parent_url = video
            .as_ref()
            .map(|(_, u)| u.as_str())
            .or_else(|| audios.first().map(|(_, _, u)| u.as_str()))
            .unwrap_or(request.playlist_url.as_str())
            .to_owned();
        let mut tracks = Vec::new();
        let mut tasks = Vec::new();
        let track_inputs = video
            .into_iter()
            .map(|(pl, url)| ("video".to_owned(), None, pl, url))
            .chain(audios.into_iter().enumerate().map(|(idx, (rend, pl, url))| {
                let name = if idx == 0 {
                    "audio".to_owned()
                } else {
                    format!("audio-{idx}")
                };
                (name, rend, pl, url)
            }));
        for (name, audio_rendition, playlist, base_url) in track_inputs {
            let pruned = prune_media_segments(&playlist.segments, clip_start, clip_end)?;
            let playlist_origin = base_url.origin().ascii_serialization();
            let fallback_query = base_url.query().map(str::to_owned);
            let init_path = if let Some(uri) = playlist.init_segment {
                let path = work_dir.join(format!("{name}-init.segment"));
                let index = tasks.len();
                tasks.push(SegmentTask {
                    index,
                    url: resolve_url(&base_url, &uri)?,
                    fallback_query: fallback_query.clone(),
                    playlist_origin: playlist_origin.clone(),
                    path: path.clone(),
                });
                Some(path)
            } else {
                None
            };
            let mut segment_paths = Vec::new();
            for seg_idx in pruned.kept_indices {
                let segment = &playlist.segments[seg_idx];
                let path = work_dir.join(format!("{name}-{seg_idx:08}.segment"));
                let index = tasks.len();
                tasks.push(SegmentTask {
                    index,
                    url: resolve_url(&base_url, &segment.uri)?,
                    fallback_query: fallback_query.clone(),
                    playlist_origin: playlist_origin.clone(),
                    path: path.clone(),
                });
                segment_paths.push(path);
            }
            tracks.push(TrackFiles {
                name,
                audio_rendition,
                init_path,
                segment_paths,
                first_kept_start_seconds: pruned.first_kept_start_seconds,
                total_duration_seconds: pruned.total_duration_seconds,
            });
        }
        if tasks.is_empty() {
            return Err(HlsError::MissingSegmentUri);
        }

        let task_count = tasks.len();
        let mut completed_set: HashSet<usize> = HashSet::new();
        let mut segment_sizes: BTreeMap<usize, u64> = BTreeMap::new();
        let mut initial_bytes = 0u64;

        if use_persistent_partial {
            let loaded = load_checkpoint(work_dir);
            if let Some(cp) = loaded.filter(|cp| {
                cp.schema_version == 1
                    && cp.manifest_checksum == checksum
                    && cp.total_segments == task_count
            }) {
                for idx in cp.completed_indices {
                    if idx >= task_count {
                        continue;
                    }
                    let seg_path = &tasks[idx].path;
                    let expected_size = cp.segment_sizes.get(&idx).copied();
                    let valid = fs::metadata(seg_path)
                        .ok()
                        .filter(|m| m.is_file() && m.len() > 0)
                        .filter(|m| expected_size.is_none_or(|exp| m.len() == exp));
                    if let Some(meta) = valid {
                        let len = meta.len();
                        if completed_set.insert(idx) {
                            segment_sizes.insert(idx, len);
                            initial_bytes = initial_bytes.saturating_add(len);
                        }
                    } else {
                        let _ = fs::remove_file(seg_path);
                    }
                }
            } else {
                clear_stale_partial_files(work_dir);
            }
        }

        let initial_completed = completed_set.len();
        let mut sorted_completed: Vec<usize> = completed_set.iter().copied().collect();
        sorted_completed.sort_unstable();
        let checkpoint = Arc::new(Mutex::new(HlsCheckpoint {
            schema_version: 1,
            manifest_checksum: checksum,
            selected_quality_id: request.selected_quality_id.clone(),
            output_format: output_format.extension().to_owned(),
            clip_start_seconds: clip_start,
            clip_end_seconds: clip_end,
            clip_accurate,
            subtitle_mode: effective_sub_mode,
            subtitle_languages: effective_sub_langs.to_vec(),
            audio_track_ids: request.audio_track_ids.clone(),
            total_segments: task_count,
            completed_indices: sorted_completed,
            segment_sizes,
            updated_at_ms: now_ms(),
        }));
        if use_persistent_partial {
            let cp = checkpoint.lock().unwrap().clone();
            let _ = save_checkpoint(work_dir, &cp);
        }

        let pending_tasks: Vec<SegmentTask> = tasks
            .into_iter()
            .filter(|task| !completed_set.contains(&task.index))
            .collect();

        progress(initial_completed as u64, task_count as u64, initial_bytes);

        let queue = Arc::new(Mutex::new(VecDeque::from(pending_tasks)));
        let failure = Arc::new(Mutex::new(None::<String>));
        let aborted = Arc::new(AtomicBool::new(false));
        let completed = Arc::new(AtomicUsize::new(initial_completed));
        let downloaded_bytes = Arc::new(AtomicU64::new(initial_bytes));
        let transferred_bytes = Arc::new(AtomicU64::new(initial_bytes));
        let last_cp_save = Arc::new(Mutex::new(Instant::now()));
        let limiter = (request.speed_limit_kbps > 0).then(|| {
            Arc::new(TokenBucket::new(
                request.speed_limit_kbps.saturating_mul(1024),
            ))
        });
        let use_inherited_query = Arc::new(AtomicBool::new(initial_use_inherited_query));
        let worker_count = context.concurrency.min(task_count).max(1);
        if initial_completed < task_count {
            let runtime = Arc::new(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(worker_count)
                    .enable_all()
                    .build()
                    .map_err(|error| {
                        HlsError::Network(format!("Could not start async HTTP runtime: {error}"))
                    })?,
            );
            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    let client = client.clone();
                    let queue = Arc::clone(&queue);
                    let failure = Arc::clone(&failure);
                    let aborted = Arc::clone(&aborted);
                    let completed = Arc::clone(&completed);
                    let downloaded_bytes = Arc::clone(&downloaded_bytes);
                    let transferred_bytes = Arc::clone(&transferred_bytes);
                    let completed_for_transfer = Arc::clone(&completed);
                    let progress = Arc::clone(&progress);
                    let runtime = Arc::clone(&runtime);
                    let browser_headers = browser_headers.clone();
                    let limiter = limiter.clone();
                    let host_limiter = Arc::clone(&host_limiter);
                    let checkpoint = Arc::clone(&checkpoint);
                    let last_cp_save = Arc::clone(&last_cp_save);
                    let use_inherited_query = Arc::clone(&use_inherited_query);
                    scope.spawn(move || {
                        loop {
                            if stop_error(cancelled, paused).is_some()
                                || aborted.load(Ordering::Relaxed)
                                || failure.lock().unwrap().is_some()
                            {
                                break;
                            }
                            let task = queue.lock().unwrap().pop_front();
                            let Some(task) = task else {
                                break;
                            };
                            let transfer_callback: Arc<dyn Fn(u64) + Send + Sync> = Arc::new({
                                let progress = Arc::clone(&progress);
                                let completed = Arc::clone(&completed_for_transfer);
                                move |bytes| {
                                    progress(
                                        completed.load(Ordering::Relaxed) as u64,
                                        task_count as u64,
                                        bytes,
                                    )
                                }
                            });
                            let inherited_url = with_inherited_query_str(
                                &task.url,
                                task.fallback_query.as_deref(),
                            );
                            let already_inherited = use_inherited_query.load(Ordering::Relaxed);
                            let initial_url = if already_inherited {
                                inherited_url.as_deref().unwrap_or(&task.url)
                            } else {
                                &task.url
                            };
                            let can_fallback_query =
                                !already_inherited && inherited_url.is_some();
                            let mut segment_result = runtime.block_on(download_with_retry(
                                &client,
                                initial_url,
                                &task.path,
                                headers_for_hls_request(
                                    initial_url,
                                    Some(&task.playlist_origin),
                                    &browser_headers,
                                ),
                                can_fallback_query,
                                cancelled,
                                paused,
                                &aborted,
                                Arc::clone(&transferred_bytes),
                                Arc::clone(&transfer_callback),
                                limiter.clone(),
                                Arc::clone(&host_limiter),
                            ));
                            if let Err(ref err) = segment_result {
                                if !use_inherited_query.load(Ordering::Relaxed)
                                    && is_auth_rejection_message(err)
                                {
                                    if let Some(retry_url) = inherited_url.as_deref() {
                                        let retry_res = runtime.block_on(download_with_retry(
                                            &client,
                                            retry_url,
                                            &task.path,
                                            headers_for_hls_request(
                                                retry_url,
                                                Some(&task.playlist_origin),
                                                &browser_headers,
                                            ),
                                            false,
                                            cancelled,
                                            paused,
                                            &aborted,
                                            Arc::clone(&transferred_bytes),
                                            transfer_callback,
                                            limiter.clone(),
                                            Arc::clone(&host_limiter),
                                        ));
                                        if retry_res.is_ok() {
                                            use_inherited_query.store(true, Ordering::Relaxed);
                                        }
                                        segment_result = retry_res;
                                    }
                                }
                            }
                            match segment_result {
                                Ok(bytes) => {
                                    downloaded_bytes.fetch_add(bytes, Ordering::Relaxed);
                                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                                    if use_persistent_partial {
                                        let mut cp = checkpoint.lock().unwrap();
                                        if !cp.completed_indices.contains(&task.index) {
                                            cp.completed_indices.push(task.index);
                                            cp.completed_indices.sort_unstable();
                                        }
                                        cp.segment_sizes.insert(task.index, bytes);
                                        cp.updated_at_ms = now_ms();
                                        let should_save = {
                                            let mut last = last_cp_save.lock().unwrap();
                                            if done == task_count
                                                || last.elapsed() >= Duration::from_millis(250)
                                            {
                                                *last = Instant::now();
                                                true
                                            } else {
                                                false
                                            }
                                        };
                                        let snapshot = should_save.then(|| cp.clone());
                                        drop(cp);
                                        if let Some(snap) = snapshot {
                                            let _ = save_checkpoint(work_dir, &snap);
                                        }
                                    }
                                    progress(
                                        done as u64,
                                        task_count as u64,
                                        transferred_bytes.load(Ordering::Relaxed),
                                    );
                                }
                                Err(error) => {
                                    if stop_error(cancelled, paused).is_none()
                                        && error != "download cancelled"
                                        && error != "download paused"
                                        && error != "download aborted"
                                    {
                                        aborted.store(true, Ordering::Relaxed);
                                        let mut slot = failure.lock().unwrap();
                                        if slot.is_none() {
                                            *slot = Some(error);
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                    });
                }
            });
        }
        if use_persistent_partial && !cancelled.load(Ordering::Relaxed) {
            let cp = checkpoint.lock().unwrap().clone();
            let _ = save_checkpoint(work_dir, &cp);
        }
        if let Some(err) = stop_error(cancelled, paused) {
            return Err(err);
        }
        if let Some(error) = failure.lock().unwrap().clone() {
            return Err(HlsError::Network(error));
        }
        if completed.load(Ordering::Relaxed) != task_count {
            return Err(HlsError::Network("segment download ended early".into()));
        }

        let mut joined = Vec::new();
        let mut probe_buf = vec![0u8; SEGMENT_PROBE_BUF_SIZE];
        let mut copy_buf = vec![0u8; SEGMENT_COPY_BUF_SIZE];
        let total_merge_segments: usize = tracks.iter().map(|t| t.segment_paths.len()).sum();
        let mut merged_segments = 0usize;
        let mut last_merge_pct = 90u8;
        let mut last_merge_emit = Instant::now();
        on_phase(HlsPhase::Merging, 90);
        for track in &tracks {
            if let Some(err) = stop_error(cancelled, paused) {
                return Err(err);
            }
            let path = work_dir.join(format!("joined-{}.media", track.name));
            let file = File::create(&path).map_err(io_error)?;
            let mut output = BufWriter::with_capacity(SEGMENT_COPY_BUF_SIZE, file);
            let expect_fmp4 = track.init_path.is_some();
            let mut track_format = if expect_fmp4 {
                SegmentFormat::Fmp4
            } else {
                SegmentFormat::Other
            };
            if let Some(init) = &track.init_path {
                append_normalized_segment(init, &mut output, &mut probe_buf, &mut copy_buf, true)?;
            }
            for segment in &track.segment_paths {
                if let Some(err) = stop_error(cancelled, paused) {
                    return Err(err);
                }
                let seg_fmt = append_normalized_segment(
                    segment,
                    &mut output,
                    &mut probe_buf,
                    &mut copy_buf,
                    expect_fmp4,
                )?;
                if !expect_fmp4 {
                    if seg_fmt == SegmentFormat::MpegTs {
                        track_format = SegmentFormat::MpegTs;
                    } else if track_format == SegmentFormat::Other && seg_fmt == SegmentFormat::Fmp4
                    {
                        track_format = SegmentFormat::Fmp4;
                    }
                }
                merged_segments += 1;
                if total_merge_segments > 0 {
                    let pct = (90 + (merged_segments * 5 / total_merge_segments)).min(95) as u8;
                    if pct > last_merge_pct
                        || merged_segments == total_merge_segments
                        || last_merge_emit.elapsed() >= Duration::from_millis(200)
                    {
                        last_merge_pct = pct;
                        last_merge_emit = Instant::now();
                        on_phase(HlsPhase::Merging, pct);
                    }
                }
            }
            output.flush().map_err(io_error)?;
            joined.push((
                track.name.clone(),
                track.audio_rendition.clone(),
                path,
                track_format,
                track.first_kept_start_seconds,
                track.total_duration_seconds,
            ));
        }
        if let Some(err) = stop_error(cancelled, paused) {
            return Err(err);
        }

        fs::create_dir_all(&request.output_dir).map_err(io_error)?;
        let ext = output_format.extension();
        let file_name = safe_file_name(&request.file_name, output_format);
        let output_path = request.output_dir.join(&file_name);
        // Keep FFmpeg's staging file on the output volume so the final rename works
        // even when the system temp directory and downloads folder are on different drives.
        let nonce = unique_nonce();
        let temporary_output = request
            .output_dir
            .join(format!(".{file_name}.{nonce}.tmp.{ext}"));
        let ffmpeg = std::env::var_os("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
        let ffmpeg = request.ffmpeg_path.as_deref().unwrap_or(Path::new(&ffmpeg));
        let mut command = Command::new(ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command.args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-progress",
            "pipe:1",
            "-y",
        ]);
        let effective_start = clip_start.unwrap_or(0.0).max(0.0);
        let known_total_duration = joined
            .iter()
            .filter_map(|(_, _, _, _, _, dur)| *dur)
            .reduce(f64::min);
        let effective_end = clip_end.map(|e| match known_total_duration {
            Some(total) => e.min(total),
            None => e,
        });
        let clip_duration = effective_end.map(|e| (e - effective_start).max(0.001));
        let expected_duration_secs = if clip_range.is_some() {
            clip_duration.or(effective_end)
        } else {
            known_total_duration
        };
        let common_first_start = joined.first().map(|(_, _, _, _, s, _)| *s).unwrap_or(0.0);
        let shared_segment_origin = joined
            .iter()
            .all(|(_, _, _, _, s, _)| (*s - common_first_start).abs() <= 0.001);
        let use_output_seek = clip_range.is_some()
            && (clip_accurate || output_format == OutputFormat::Mp3)
            && shared_segment_origin;

        // Fetch & merge requested HLS WebVTT subtitle tracks (skipped for audio-only outputs).
        let mut prepared_subs: Vec<(String, String, PathBuf)> = Vec::new();
        if effective_sub_mode.is_active() && !subtitle_candidates.is_empty() {
            let sub_shift_start = if effective_sub_mode == SubtitleMode::EmbedMp4 && use_output_seek {
                common_first_start
            } else {
                effective_start
            };
            let sub_clip_end = if effective_sub_mode == SubtitleMode::EmbedMp4 && use_output_seek {
                None
            } else {
                effective_end
            };
            for (sub_idx, (rendition, sub_playlist_url)) in subtitle_candidates.iter().enumerate() {
                if let Some(err) = stop_error(cancelled, paused) {
                    return Err(err);
                }
                let sub_base_initial = reqwest::Url::parse(sub_playlist_url)
                    .map_err(|error| HlsError::Network(error.to_string()))?;
                let sub_origin = sub_base_initial.origin().ascii_serialization();
                let mut effective_sub_url = sub_playlist_url.clone();
                let sub_text = match fetch_text_with_policy(
                    sync_client,
                    sub_playlist_url,
                    browser_headers,
                    Some(sub_origin.as_str()),
                    &host_limiter,
                    cancelled,
                    paused,
                ) {
                    Ok(text) => text,
                    Err(err) if is_auth_rejection_error(&err) => {
                        if let Some(retry_url) =
                            with_inherited_query(sub_playlist_url, &subtitle_parent_url)
                        {
                            let text = fetch_text_with_policy(
                                sync_client,
                                &retry_url,
                                browser_headers,
                                Some(sub_origin.as_str()),
                                &host_limiter,
                                cancelled,
                                paused,
                            )?;
                            effective_sub_url = retry_url;
                            text
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                };
                let sub_base = reqwest::Url::parse(&effective_sub_url)
                    .map_err(|error| HlsError::Network(error.to_string()))?;
                let Inspection::Media(sub_media) = parse_playlist(&sub_text)? else {
                    continue;
                };
                if sub_media.segments.is_empty() {
                    continue;
                }
                let sub_kept = prune_media_segments(&sub_media.segments, clip_start, clip_end)
                    .map(|p| p.kept_indices)
                    .unwrap_or_else(|_| (0..sub_media.segments.len()).collect());
                let mut seg_texts = Vec::with_capacity(sub_kept.len());
                for seg_idx in sub_kept {
                    if let Some(err) = stop_error(cancelled, paused) {
                        return Err(err);
                    }
                    let seg_url = resolve_url(&sub_base, &sub_media.segments[seg_idx].uri)?;
                    let raw_bytes = match fetch_bytes_with_policy(
                        sync_client,
                        &seg_url,
                        browser_headers,
                        Some(sub_origin.as_str()),
                        &host_limiter,
                        cancelled,
                        paused,
                    ) {
                        Ok(bytes) => bytes,
                        Err(err) if is_auth_rejection_error(&err) => {
                            if let Some(retry_url) =
                                with_inherited_query(&seg_url, &effective_sub_url)
                            {
                                fetch_bytes_with_policy(
                                    sync_client,
                                    &retry_url,
                                    browser_headers,
                                    Some(sub_origin.as_str()),
                                    &host_limiter,
                                    cancelled,
                                    paused,
                                )?
                            } else {
                                return Err(err);
                            }
                        }
                        Err(err) => return Err(err),
                    };
                    seg_texts.push(String::from_utf8_lossy(&raw_bytes).into_owned());
                }
                let seg_refs: Vec<&str> = seg_texts.iter().map(String::as_str).collect();
                let merged = merge_webvtt_segments(&seg_refs, sub_shift_start, sub_clip_end);
                let lang = rendition.effective_lang();
                let safe_lang: String = lang
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                let safe_lang = if safe_lang.is_empty() { "und".to_owned() } else { safe_lang };
                let vtt_path = work_dir.join(format!("sub-{sub_idx}-{safe_lang}.vtt"));
                fs::write(&vtt_path, merged.as_bytes()).map_err(io_error)?;
                prepared_subs.push((safe_lang, rendition.display_label(), vtt_path));
            }
        }

        for (_, _, path, track_format, first_kept_start, _) in &joined {
            if clip_range.is_some() && !use_output_seek {
                let rel_start = (effective_start - *first_kept_start).max(0.0);
                if rel_start > 0.001 {
                    command.arg("-ss").arg(format!("{rel_start:.3}"));
                }
            }
            if *track_format == SegmentFormat::MpegTs {
                command.args(["-f", "mpegts"]);
            }
            command.arg("-i").arg(path);
        }
        let embed_subs = effective_sub_mode == SubtitleMode::EmbedMp4
            && output_format == OutputFormat::Mp4
            && !prepared_subs.is_empty();
        let sub_input_base = joined.len();
        if embed_subs {
            for (_, _, vtt_path) in &prepared_subs {
                command.arg("-i").arg(vtt_path);
            }
        }
        let cover_art_input = request
            .cover_art_path
            .as_deref()
            .filter(|p| p.is_file());
        let cover_input_idx = if let Some(cover_path) = cover_art_input {
            let idx = joined.len() + if embed_subs { prepared_subs.len() } else { 0 };
            command.arg("-i").arg(cover_path);
            Some(idx)
        } else {
            None
        };
        let audio_inputs: Vec<(usize, Option<&AudioRendition>)> = joined
            .iter()
            .enumerate()
            .filter(|(_, (name, _, _, _, _, _))| name.starts_with("audio"))
            .map(|(idx, (_, rend, _, _, _, _))| (idx, rend.as_ref()))
            .collect();
        let has_video_input = joined.iter().any(|(name, _, _, _, _, _)| name == "video");
        let has_separate_audio = has_video_input && !audio_inputs.is_empty();
        if use_output_seek {
            let rel_start = (effective_start - common_first_start).max(0.0);
            if rel_start > 0.001 {
                command.arg("-ss").arg(format!("{rel_start:.3}"));
            }
            if let Some(e) = effective_end {
                let rel_end = (e - common_first_start).max(rel_start + 0.001);
                command.arg("-to").arg(format!("{rel_end:.3}"));
            }
        }
        match output_format {
            OutputFormat::Mp4 => {
                command.args(["-map", "0:V:0?"]);
                if has_separate_audio {
                    for (input_idx, _) in &audio_inputs {
                        command.args(["-map", &format!("{input_idx}:a:0?")]);
                    }
                } else {
                    command.args(["-map", "0:a:0?"]);
                }
                if embed_subs {
                    for i in 0..prepared_subs.len() {
                        command.args(["-map", &format!("{}:0", sub_input_base + i)]);
                    }
                }
                if let Some(c_idx) = cover_input_idx {
                    command.args(["-map", &format!("{c_idx}:v:0")]);
                }
                if clip_range.is_some() && clip_accurate {
                    command.args([
                        "-c:v:0",
                        "libx264",
                        "-preset",
                        "veryfast",
                        "-crf",
                        "20",
                        "-pix_fmt",
                        "yuv420p",
                        "-c:a",
                        "aac",
                        "-b:a",
                        "192k",
                        "-movflags",
                        "+faststart",
                    ]);
                } else if clip_range.is_some() {
                    command.args(["-c", "copy", "-avoid_negative_ts", "make_zero", "-movflags", "+faststart"]);
                } else {
                    command.args(["-c", "copy", "-movflags", "+faststart"]);
                }
                if has_separate_audio {
                    for (k, (_, rend)) in audio_inputs.iter().enumerate() {
                        if let Some(r) = rend {
                            let iso = to_iso639_2_language(&r.effective_lang());
                            let label = r.display_label();
                            command.args([format!("-metadata:s:a:{k}"), format!("language={iso}")]);
                            command.args([format!("-metadata:s:a:{k}"), format!("title={label}")]);
                        }
                        command.args([
                            format!("-disposition:a:{k}"),
                            if k == 0 { "default".to_owned() } else { "0".to_owned() },
                        ]);
                    }
                }
                if embed_subs {
                    command.args(["-c:s", "mov_text"]);
                    for (k, (lang, label, _)) in prepared_subs.iter().enumerate() {
                        let iso = to_iso639_2_language(lang);
                        command.args([format!("-metadata:s:s:{k}"), format!("language={iso}")]);
                        command.args([format!("-metadata:s:s:{k}"), format!("title={label}")]);
                    }
                }
                if cover_input_idx.is_some() {
                    command.args(["-c:v:1", "mjpeg", "-disposition:v:1", "attached_pic"]);
                }
            }
            OutputFormat::M4a => {
                let audio_map = if let Some((first_idx, _)) = audio_inputs.first() {
                    format!("{first_idx}:a:0")
                } else {
                    "0:a:0".to_owned()
                };
                if cover_input_idx.is_none() {
                    command.arg("-vn");
                }
                command.args(["-map", &audio_map]);
                if let Some(c_idx) = cover_input_idx {
                    command.args(["-map", &format!("{c_idx}:v:0")]);
                }
                if clip_range.is_some() && clip_accurate {
                    command.args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]);
                } else if clip_range.is_some() {
                    command.args(["-c:a", "copy", "-avoid_negative_ts", "make_zero", "-movflags", "+faststart"]);
                } else {
                    command.args(["-c:a", "copy", "-movflags", "+faststart"]);
                }
                if cover_input_idx.is_some() {
                    command.args(["-c:v:0", "mjpeg", "-disposition:v:0", "attached_pic"]);
                }
            }
            OutputFormat::Mp3 => {
                let audio_map = if let Some((first_idx, _)) = audio_inputs.first() {
                    format!("{first_idx}:a:0")
                } else {
                    "0:a:0".to_owned()
                };
                if cover_input_idx.is_none() {
                    command.arg("-vn");
                }
                command.args(["-map", &audio_map]);
                if let Some(c_idx) = cover_input_idx {
                    command.args(["-map", &format!("{c_idx}:v:0")]);
                }
                command.args(["-c:a", "libmp3lame", "-q:a", "2"]);
                if cover_input_idx.is_some() {
                    command.args(["-c:v:0", "mjpeg", "-disposition:v:0", "attached_pic"]);
                }
            }
        }
        if let Some(title) = request.metadata_title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            command.args(["-metadata".to_owned(), format!("title={title}")]);
        }
        if clip_range.is_some() && !use_output_seek {
            if let Some(dur) = clip_duration {
                command.arg("-to").arg(format!("{dur:.3}"));
            }
        }
        command.arg(&temporary_output);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        on_phase(HlsPhase::Remuxing, 95);
        let output_result = (|| {
            let mut child = command
                .spawn()
                .map_err(|error| HlsError::Ffmpeg(ffmpeg_start_message(error)))?;
            let stderr_handle = child.stderr.take().map(|stderr| {
                std::thread::spawn(move || {
                    let mut buf = String::new();
                    let _ = stderr.take(64 * 1024).read_to_string(&mut buf);
                    buf
                })
            });
            let stdout_handle = child.stdout.take().map(|stdout| {
                let on_phase = Arc::clone(&on_phase);
                std::thread::spawn(move || {
                    let mut last_pct = 95u8;
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if trimmed == "progress=end" {
                            if last_pct < 99 {
                                last_pct = 99;
                                on_phase(HlsPhase::Remuxing, 99);
                            }
                        } else if let Some(us) = parse_ffmpeg_progress_micros(trimmed) {
                            if let Some(total) = expected_duration_secs.filter(|d| *d > 0.0) {
                                let ratio = (us as f64 / 1_000_000.0 / total).clamp(0.0, 1.0);
                                let pct = (95.0 + ratio * 4.0).round().clamp(95.0, 99.0) as u8;
                                if pct > last_pct {
                                    last_pct = pct;
                                    on_phase(HlsPhase::Remuxing, pct);
                                }
                            }
                        }
                    }
                })
            });
            let status = loop {
                if let Some(err) = stop_error(cancelled, paused) {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(err);
                }
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(h) = stdout_handle {
                            let _ = h.join();
                        }
                        if let Some(h) = stderr_handle {
                            let _ = h.join();
                        }
                        return Err(io_error(error));
                    }
                }
            };
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            let stderr = stderr_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            if !status.success() {
                let detail = if !stderr.trim().is_empty() {
                    tail_chars(&stderr, 1200)
                } else {
                    format!("exit code {:?}", status.code())
                };
                return Err(HlsError::Ffmpeg(format!("FFmpeg gagal: {detail}")));
            }
            if let Some(err) = stop_error(cancelled, paused) {
                return Err(err);
            }
            fs::rename(&temporary_output, &output_path).map_err(io_error)?;
            Ok(())
        })();
        if let Err(error) = output_result {
            let _ = fs::remove_file(&temporary_output);
            return Err(error);
        }
        let size_bytes = fs::metadata(&output_path).map_err(io_error)?.len();
        let mut subtitle_files = Vec::new();
        let mut subtitle_languages = Vec::new();
        if !prepared_subs.is_empty() {
            let output_stem = output_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| file_name.clone());
            match effective_sub_mode {
                SubtitleMode::SidecarVtt => {
                    for (lang, _label, vtt_path) in &prepared_subs {
                        let target = request
                            .output_dir
                            .join(format!("{output_stem}.{lang}.vtt"));
                        let tmp = request
                            .output_dir
                            .join(format!(".{output_stem}.{lang}.{nonce}.tmp.vtt"));
                        fs::copy(vtt_path, &tmp).map_err(io_error)?;
                        if let Err(err) = fs::rename(&tmp, &target) {
                            let _ = fs::remove_file(&tmp);
                            return Err(io_error(err));
                        }
                        subtitle_files.push(target);
                        subtitle_languages.push(lang.clone());
                    }
                }
                SubtitleMode::SidecarSrt => {
                    for (lang, _label, vtt_path) in &prepared_subs {
                        let target = request
                            .output_dir
                            .join(format!("{output_stem}.{lang}.srt"));
                        let tmp = request
                            .output_dir
                            .join(format!(".{output_stem}.{lang}.{nonce}.tmp.srt"));
                        let mut conv = Command::new(ffmpeg);
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            conv.creation_flags(0x08000000);
                        }
                        let conv_res = conv
                            .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
                            .arg(vtt_path)
                            .args(["-f", "srt"])
                            .arg(&tmp)
                            .output()
                            .map_err(|error| HlsError::Ffmpeg(ffmpeg_start_message(error)))?;
                        if !conv_res.status.success() {
                            let _ = fs::remove_file(&tmp);
                            let stderr = String::from_utf8_lossy(&conv_res.stderr);
                            return Err(HlsError::Ffmpeg(format!(
                                "FFmpeg subtitle conversion failed: {}",
                                tail_chars(stderr.trim(), 500)
                            )));
                        }
                        if let Err(err) = fs::rename(&tmp, &target) {
                            let _ = fs::remove_file(&tmp);
                            return Err(io_error(err));
                        }
                        subtitle_files.push(target);
                        subtitle_languages.push(lang.clone());
                    }
                }
                SubtitleMode::EmbedMp4 => {
                    subtitle_languages = prepared_subs.iter().map(|(lang, _, _)| lang.clone()).collect();
                }
                SubtitleMode::None => {}
            }
        }
        progress(
            task_count as u64,
            task_count as u64,
            transferred_bytes.load(Ordering::Relaxed),
        );
        Ok(DownloadResult {
            path: output_path,
            size_bytes,
            downloaded_bytes: downloaded_bytes.load(Ordering::Relaxed),
            selected_quality_label: quality_label,
            subtitle_files,
            subtitle_languages,
        })
    }
    pub fn preview_with_ffmpeg(
        &self,
        playlist: &str,
        context: &OperationContext,
        ffmpeg_path: Option<&Path>,
    ) -> Result<Option<String>, HlsError> {
        self.preview_with_ffmpeg_and_headers(playlist, context, ffmpeg_path, &HashMap::new())
    }
    pub fn preview_with_ffmpeg_and_headers(
        &self,
        playlist: &str,
        context: &OperationContext,
        ffmpeg_path: Option<&Path>,
        browser_headers: &HashMap<String, HeaderMap>,
    ) -> Result<Option<String>, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        let client = make_client(context)?;
        let master_url = validate_source_url(playlist)?;
        let text = fetch_text(&client, playlist, browser_headers, None)?;
        let mut media_text = text;
        let mut media_url = master_url;
        for _ in 0..2 {
            let Inspection::Master { qualities, .. } = parse_playlist(&media_text)? else {
                break;
            };
            let quality = qualities.first().ok_or(HlsError::MissingVariantUri)?;
            let parent_origin = media_url.origin().ascii_serialization();
            let url = resolve_url(&media_url, &quality.uri)?;
            let (fetched_text, effective_url) = match fetch_text(
                &client,
                &url,
                browser_headers,
                Some(parent_origin.as_str()),
            ) {
                Ok(text) => (text, url),
                Err(err) if is_auth_rejection_error(&err) => {
                    if let Some(retry_url) = with_inherited_query(&url, media_url.as_str()) {
                        let text = fetch_text(
                            &client,
                            &retry_url,
                            browser_headers,
                            Some(parent_origin.as_str()),
                        )?;
                        (text, retry_url)
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            media_url = reqwest::Url::parse(&effective_url)
                .map_err(|error| HlsError::Network(error.to_string()))?;
            media_text = fetched_text;
        }
        let Inspection::Media(media) = parse_playlist(&media_text)? else {
            return Err(HlsError::InvalidPlaylist);
        };
        let media_origin = media_url.origin().ascii_serialization();
        let segment = media.segments.first().ok_or(HlsError::MissingSegmentUri)?;
        let seg_url = resolve_url(&media_url, &segment.uri)?;
        let mut sample = match fetch_bytes(
            &client,
            &seg_url,
            browser_headers,
            Some(media_origin.as_str()),
        ) {
            Ok(bytes) => bytes,
            Err(err) if is_auth_rejection_error(&err) => {
                if let Some(retry_url) = with_inherited_query(&seg_url, media_url.as_str()) {
                    fetch_bytes(
                        &client,
                        &retry_url,
                        browser_headers,
                        Some(media_origin.as_str()),
                    )?
                } else {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        };
        let is_fmp4 = media.init_segment.is_some();
        let (sample_offset, sample_format) =
            detect_segment_payload_offset(&sample, sample.len() as u64, is_fmp4);
        if sample_offset > 0 {
            sample = sample.split_off(sample_offset);
        }
        if let Some(init_uri) = media.init_segment {
            let init_url = resolve_url(&media_url, &init_uri)?;
            let mut init = match fetch_bytes(
                &client,
                &init_url,
                browser_headers,
                Some(media_origin.as_str()),
            ) {
                Ok(bytes) => bytes,
                Err(err) if is_auth_rejection_error(&err) => {
                    if let Some(retry_url) = with_inherited_query(&init_url, media_url.as_str()) {
                        fetch_bytes(
                            &client,
                            &retry_url,
                            browser_headers,
                            Some(media_origin.as_str()),
                        )?
                    } else {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            };
            let (init_offset, _) = detect_segment_payload_offset(&init, init.len() as u64, true);
            if init_offset > 0 {
                init = init.split_off(init_offset);
            }
            let mut combined = init;
            combined.append(&mut sample);
            sample = combined;
        }
        let nonce = unique_nonce();
        let work_dir = std::env::temp_dir().join(format!("intclip-preview-{nonce}"));
        fs::create_dir_all(&work_dir).map_err(io_error)?;
        let sample_path = work_dir.join(if is_fmp4 { "sample.mp4" } else { "sample.ts" });
        let result = (|| {
            fs::write(&sample_path, sample).map_err(io_error)?;
            let seek = segment
                .duration_seconds
                .map(|duration| duration.min(2.0).max(0.0) / 2.0)
                .unwrap_or(1.0);
            let fallback_ffmpeg =
                std::env::var_os("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
            let ffmpeg = ffmpeg_path.unwrap_or_else(|| Path::new(&fallback_ffmpeg));
            let mut command = Command::new(ffmpeg);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            command.args(["-hide_banner", "-loglevel", "error"]);
            if !is_fmp4 && sample_format == SegmentFormat::MpegTs {
                command.args(["-f", "mpegts"]);
            }
            let output = command
                .arg("-i")
                .arg(&sample_path)
                .arg("-ss")
                .arg(seek.to_string())
                .args([
                    "-frames:v",
                    "1",
                    "-an",
                    "-vf",
                    "scale=480:-2,format=yuvj420p",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "mjpeg",
                    "pipe:1",
                ])
                .output()
                .map_err(|error| {
                    HlsError::Ffmpeg(format!(
                        "Tidak dapat membuat thumbnail video: {}",
                        ffmpeg_start_message(error)
                    ))
                })?;
            if !output.status.success() || output.stdout.is_empty() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = if stderr.is_empty() {
                    "frame tidak tersedia"
                } else {
                    stderr.trim()
                };
                return Err(HlsError::Ffmpeg(format!(
                    "Tidak dapat membuat thumbnail video: {}",
                    tail_chars(detail, 500)
                )));
            }
            Ok(Some(format!(
                "data:image/jpeg;base64,{}",
                base64_encode(&output.stdout)
            )))
        })();
        let _ = fs::remove_dir_all(&work_dir);
        result
    }
}

const SEGMENT_PROBE_SCAN_LIMIT: usize = 512 * 1024;
const SEGMENT_PROBE_BUF_SIZE: usize = SEGMENT_PROBE_SCAN_LIMIT + 188 * 5;
const SEGMENT_COPY_BUF_SIZE: usize = 4 * 1024 * 1024;

fn parse_ffmpeg_progress_micros(line: &str) -> Option<u64> {
    let raw = line
        .strip_prefix("out_time_us=")
        .or_else(|| line.strip_prefix("out_time_ms="))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "N/A" {
        return None;
    }
    trimmed.parse::<i64>().ok().filter(|v| *v >= 0).map(|v| v as u64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentFormat {
    MpegTs,
    Fmp4,
    Other,
}

fn is_valid_ts_packet_header(slice: &[u8]) -> bool {
    slice.len() >= 4
        && slice[0] == 0x47
        && (slice[1] & 0x80) == 0
        && (slice[3] & 0x30) != 0
}

fn is_m2ts_at_zero(data: &[u8]) -> bool {
    data.len() >= 192 * 3
        && is_valid_ts_packet_header(&data[4..])
        && is_valid_ts_packet_header(&data[196..])
        && is_valid_ts_packet_header(&data[388..])
}

fn matches_mpegts_at(data: &[u8], offset: usize, min_packets: usize) -> bool {
    let mut matched = 0usize;
    for i in 0..5 {
        let pos = offset + i * 188;
        if pos + 4 > data.len() {
            break;
        }
        if !is_valid_ts_packet_header(&data[pos..]) {
            return false;
        }
        matched += 1;
    }
    matched >= min_packets
}

fn has_known_image_magic(data: &[u8]) -> bool {
    data.starts_with(b"BM")
        || data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || data.starts_with(&[0xFF, 0xD8, 0xFF])
        || (data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP")
        || data.starts_with(&[0x00, 0x00, 0x01, 0x00])
}

fn iso_bmff_box_type_at(data: &[u8], offset: usize, total_len: u64) -> Option<[u8; 4]> {
    if offset + 8 > data.len() {
        return None;
    }
    let size32 = u32::from_be_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]);
    let box_type = [
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ];
    let box_size = if size32 == 0 {
        total_len.checked_sub(offset as u64)?
    } else if size32 == 1 {
        if offset + 16 > data.len() {
            return None;
        }
        let size64 = u64::from_be_bytes([
            data[offset + 8],
            data[offset + 9],
            data[offset + 10],
            data[offset + 11],
            data[offset + 12],
            data[offset + 13],
            data[offset + 14],
            data[offset + 15],
        ]);
        if size64 < 16 {
            return None;
        }
        size64
    } else if size32 >= 8 {
        size32 as u64
    } else {
        return None;
    };
    if (offset as u64).checked_add(box_size)? > total_len {
        return None;
    }
    Some(box_type)
}

fn is_iso_bmff_box_at(data: &[u8], offset: usize, total_len: u64) -> bool {
    let Some(box_type) = iso_bmff_box_type_at(data, offset, total_len) else {
        return false;
    };
    matches!(
        &box_type,
        b"ftyp"
            | b"styp"
            | b"moof"
            | b"moov"
            | b"sidx"
            | b"emsg"
            | b"prft"
            | b"free"
            | b"skip"
            | b"mdat"
            | b"uuid"
    )
}

fn is_top_level_iso_bmff_box_at(data: &[u8], offset: usize, total_len: u64) -> bool {
    let Some(box_type) = iso_bmff_box_type_at(data, offset, total_len) else {
        return false;
    };
    matches!(
        &box_type,
        b"ftyp" | b"styp" | b"moof" | b"moov" | b"sidx" | b"emsg" | b"prft"
    )
}

fn is_packed_audio_at_zero(data: &[u8]) -> bool {
    if data.len() >= 10
        && &data[0..3] == b"ID3"
        && data[3] < 0xFF
        && data[4] < 0xFF
        && (data[6] & 0x80) == 0
        && (data[7] & 0x80) == 0
        && (data[8] & 0x80) == 0
        && (data[9] & 0x80) == 0
    {
        return true;
    }
    if data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xF6) == 0xF0 {
        return true;
    }
    if data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xE0) == 0xE0 && (data[1] & 0x06) != 0 {
        return true;
    }
    data.len() >= 2 && data[0] == 0x0B && data[1] == 0x77
}

fn detect_segment_payload_offset(
    data: &[u8],
    total_len: u64,
    expect_fmp4: bool,
) -> (usize, SegmentFormat) {
    if expect_fmp4 {
        if is_iso_bmff_box_at(data, 0, total_len) {
            return (0, SegmentFormat::Fmp4);
        }
        if has_known_image_magic(data) {
            let scan_end = data.len().min(SEGMENT_PROBE_SCAN_LIMIT).saturating_sub(8);
            for off in 1..scan_end {
                if is_top_level_iso_bmff_box_at(data, off, total_len) {
                    return (off, SegmentFormat::Fmp4);
                }
            }
        }
        return (0, SegmentFormat::Fmp4);
    }

    if matches_mpegts_at(data, 0, 3)
        || (data.len() >= 188
            && data.len() < 564
            && is_valid_ts_packet_header(data)
            && (data.len() < 376 || is_valid_ts_packet_header(&data[188..])))
    {
        return (0, SegmentFormat::MpegTs);
    }
    if is_m2ts_at_zero(data) {
        return (0, SegmentFormat::MpegTs);
    }
    if is_iso_bmff_box_at(data, 0, total_len) {
        return (0, SegmentFormat::Fmp4);
    }
    if is_packed_audio_at_zero(data) {
        return (0, SegmentFormat::Other);
    }

    let is_image = has_known_image_magic(data);
    let scan_end = data.len().min(SEGMENT_PROBE_SCAN_LIMIT);
    for offset in 1..scan_end {
        if data[offset] != 0x47 {
            continue;
        }
        if matches_mpegts_at(data, offset, 3) {
            return (offset, SegmentFormat::MpegTs);
        }
        if is_image
            && matches_mpegts_at(data, offset, 2)
            && total_len.saturating_sub(offset as u64) % 188 == 0
        {
            return (offset, SegmentFormat::MpegTs);
        }
    }

    if is_image {
        let bmff_scan_end = scan_end.saturating_sub(8);
        for off in 1..bmff_scan_end {
            if is_top_level_iso_bmff_box_at(data, off, total_len) {
                return (off, SegmentFormat::Fmp4);
            }
        }
    }

    (0, SegmentFormat::Other)
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0usize;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn append_normalized_segment(
    path: &Path,
    output: &mut BufWriter<File>,
    probe_buf: &mut [u8],
    copy_buf: &mut [u8],
    expect_fmp4: bool,
) -> Result<SegmentFormat, HlsError> {
    let mut file = File::open(path).map_err(io_error)?;
    let total_len = file.metadata().map_err(io_error)?.len();
    let n = read_up_to(&mut file, probe_buf).map_err(io_error)?;
    let (offset, format) = detect_segment_payload_offset(&probe_buf[..n], total_len, expect_fmp4);
    output.write_all(&probe_buf[offset..n]).map_err(io_error)?;
    loop {
        let read = file.read(copy_buf).map_err(io_error)?;
        if read == 0 {
            break;
        }
        output.write_all(&copy_buf[..read]).map_err(io_error)?;
    }
    Ok(format)
}

fn make_client(context: &OperationContext) -> Result<Client, HlsError> {
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(60))
        .no_proxy()
        .user_agent(DEFAULT_USER_AGENT);
    if context.routing.route == intclip_core::NetworkRoute::Proxy {
        let proxy_url = context
            .routing
            .proxy_url
            .as_deref()
            .ok_or(HlsError::Core(CoreError::ProxyUnavailable))?;
        let proxy = make_proxy(proxy_url)?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|error| HlsError::Network(error.to_string()))
}

fn make_async_client(context: &OperationContext) -> Result<reqwest::Client, HlsError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .no_proxy()
        .user_agent(DEFAULT_USER_AGENT);
    if context.routing.route == intclip_core::NetworkRoute::Proxy {
        let proxy_url = context
            .routing
            .proxy_url
            .as_deref()
            .ok_or(HlsError::Core(CoreError::ProxyUnavailable))?;
        let proxy = make_proxy(proxy_url)?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|error| HlsError::Network(error.to_string()))
}

fn make_proxy(proxy_url: &str) -> Result<reqwest::Proxy, HlsError> {
    let parsed = reqwest::Url::parse(proxy_url)
        .map_err(|_| HlsError::Network("Proxy URL tidak valid.".into()))?;
    if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
        return Err(HlsError::Network(
            "Skema proxy harus http, https, socks5, atau socks5h.".into(),
        ));
    }
    reqwest::Proxy::all(proxy_url)
        .map_err(|_| HlsError::Network("Invalid proxy configuration.".into()))
}

#[cfg(test)]
fn headers_for_url(url: &str, headers: &HashMap<String, HeaderMap>) -> HeaderMap {
    headers_for_hls_request(url, None, headers)
}

fn headers_for_hls_request(
    url: &str,
    playlist_origin: Option<&str>,
    headers: &HashMap<String, HeaderMap>,
) -> HeaderMap {
    let mut map = reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            headers
                .get(parsed.origin().ascii_serialization().as_str())
                .cloned()
        })
        .unwrap_or_default();
    if let Some(playlist_headers) = playlist_origin.and_then(|origin| headers.get(origin)) {
        // Propagate only non-credential headers across CDN segment origins; never copy Cookie or Authorization.
        for name in [REFERER, ORIGIN, USER_AGENT] {
            if !map.contains_key(&name) {
                if let Some(value) = playlist_headers.get(&name) {
                    map.insert(name, value.clone());
                }
            }
        }
    }
    if !map.contains_key(USER_AGENT) {
        let fallback_ua = headers
            .values()
            .find_map(|origin_headers| origin_headers.get(USER_AGENT).cloned())
            .unwrap_or_else(|| HeaderValue::from_static(DEFAULT_USER_AGENT));
        map.insert(USER_AGENT, fallback_ua);
    }
    map
}

fn with_inherited_query_str(url: &str, parent_query: Option<&str>) -> Option<String> {
    let parent_query = parent_query.filter(|q| !q.is_empty())?;
    let mut parsed = reqwest::Url::parse(url).ok()?;
    if parsed.query().is_some() {
        return None;
    }
    parsed.set_query(Some(parent_query));
    Some(parsed.into())
}

fn with_inherited_query(url: &str, parent_url: &str) -> Option<String> {
    let parent = reqwest::Url::parse(parent_url).ok()?;
    with_inherited_query_str(url, parent.query())
}

fn is_auth_rejection_message(message: &str) -> bool {
    message.contains("status 401") || message.contains("status 403")
}

fn is_auth_rejection_error(error: &HlsError) -> bool {
    matches!(error, HlsError::Network(message) if is_auth_rejection_message(message))
}

fn fetch_text(
    client: &Client,
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
    playlist_origin: Option<&str>,
) -> Result<String, HlsError> {
    let response = client
        .get(url)
        .headers(headers_for_hls_request(url, playlist_origin, browser_headers))
        .send()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?;
    let status = response.status();
    if !status.is_success() {
        let auth_reason = extract_auth_reason(response.headers());
        return Err(HlsError::Network(format_http_status_error(
            status,
            auth_reason.as_deref(),
        )));
    }
    response
        .text()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))
}

fn fetch_text_with_policy(
    client: &Client,
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
    playlist_origin: Option<&str>,
    host_limiter: &HostRateController,
    cancelled: &AtomicBool,
    paused: &AtomicBool,
) -> Result<String, HlsError> {
    let mut rate_limit_retries = 0u32;
    loop {
        host_limiter.wait_cooldown_blocking(cancelled, paused)?;
        let response = client
            .get(url)
            .headers(headers_for_hls_request(url, playlist_origin, browser_headers))
            .send()
            .map_err(|error| HlsError::Network(normalize_network_error(error)))?;
        let status = response.status();
        let retry_after = parse_retry_after(response.headers());
        let auth_reason = extract_auth_reason(response.headers());
        if is_rate_limit_response(status, retry_after, auth_reason.as_deref()) {
            host_limiter.record_rate_limit(retry_after);
            rate_limit_retries += 1;
            if rate_limit_retries <= MAX_RATE_LIMIT_PLAYLIST_RETRIES {
                continue;
            }
            return Err(HlsError::Network(format_http_status_error(
                status,
                auth_reason.as_deref(),
            )));
        }
        if !status.is_success() {
            return Err(HlsError::Network(format_http_status_error(
                status,
                auth_reason.as_deref(),
            )));
        }
        host_limiter.record_success();
        return response
            .text()
            .map_err(|error| HlsError::Network(normalize_network_error(error)));
    }
}

fn fetch_child_text_with_policy(
    client: &Client,
    url: &str,
    parent_url: &reqwest::Url,
    browser_headers: &HashMap<String, HeaderMap>,
    host_limiter: &HostRateController,
    cancelled: &AtomicBool,
    paused: &AtomicBool,
) -> Result<(String, String, bool), HlsError> {
    let parent_origin = parent_url.origin().ascii_serialization();
    match fetch_text_with_policy(
        client,
        url,
        browser_headers,
        Some(parent_origin.as_str()),
        host_limiter,
        cancelled,
        paused,
    ) {
        Ok(text) => Ok((text, url.to_owned(), false)),
        Err(err) if is_auth_rejection_error(&err) => {
            if let Some(retry_url) = with_inherited_query(url, parent_url.as_str()) {
                let text = fetch_text_with_policy(
                    client,
                    &retry_url,
                    browser_headers,
                    Some(parent_origin.as_str()),
                    host_limiter,
                    cancelled,
                    paused,
                )?;
                return Ok((text, retry_url, true));
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

fn fetch_bytes_with_policy(
    client: &Client,
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
    playlist_origin: Option<&str>,
    host_limiter: &HostRateController,
    cancelled: &AtomicBool,
    paused: &AtomicBool,
) -> Result<Vec<u8>, HlsError> {
    let mut rate_limit_retries = 0u32;
    loop {
        host_limiter.wait_cooldown_blocking(cancelled, paused)?;
        let response = client
            .get(url)
            .headers(headers_for_hls_request(url, playlist_origin, browser_headers))
            .send()
            .map_err(|error| HlsError::Network(normalize_network_error(error)))?;
        let status = response.status();
        let retry_after = parse_retry_after(response.headers());
        let auth_reason = extract_auth_reason(response.headers());
        if is_rate_limit_response(status, retry_after, auth_reason.as_deref()) {
            host_limiter.record_rate_limit(retry_after);
            rate_limit_retries += 1;
            if rate_limit_retries <= MAX_RATE_LIMIT_PLAYLIST_RETRIES {
                continue;
            }
            return Err(HlsError::Network(format_http_status_error(
                status,
                auth_reason.as_deref(),
            )));
        }
        if !status.is_success() {
            return Err(HlsError::Network(format_http_status_error(
                status,
                auth_reason.as_deref(),
            )));
        }
        host_limiter.record_success();
        return response
            .bytes()
            .map(|bytes| bytes.to_vec())
            .map_err(|error| HlsError::Network(normalize_network_error(error)));
    }
}

fn fetch_bytes(
    client: &Client,
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
    playlist_origin: Option<&str>,
) -> Result<Vec<u8>, HlsError> {
    let response = client
        .get(url)
        .headers(headers_for_hls_request(url, playlist_origin, browser_headers))
        .send()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?;
    let status = response.status();
    if !status.is_success() {
        let auth_reason = extract_auth_reason(response.headers());
        return Err(HlsError::Network(format_http_status_error(
            status,
            auth_reason.as_deref(),
        )));
    }
    response
        .bytes()
        .map(|bytes| bytes.to_vec())
        .map_err(|error| HlsError::Network(normalize_network_error(error)))
}

fn normalize_network_error(error: reqwest::Error) -> String {
    if let Some(status) = error.status() {
        format!("HTTP request failed (status {}).", status.as_u16())
    } else if error.is_timeout() {
        "Request timed out.".into()
    } else {
        "Network request failed.".into()
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        encoded.push(TABLE[(a >> 2) as usize] as char);
        encoded.push(TABLE[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            TABLE[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            TABLE[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

struct TokenBucket {
    bytes_per_sec: f64,
    max_burst_bytes: f64,
    state: Mutex<BucketState>,
}

impl TokenBucket {
    fn new(bytes_per_sec: u64) -> Self {
        let rate = bytes_per_sec.max(1) as f64;
        let max_burst_bytes = rate.max(16.0 * 1024.0);
        let initial_tokens = (rate * 0.25).min(32.0 * 1024.0);
        Self {
            bytes_per_sec: rate,
            max_burst_bytes,
            state: Mutex::new(BucketState {
                tokens: initial_tokens,
                last_refill: Instant::now(),
            }),
        }
    }

    fn reserve(&self, bytes: usize) -> Duration {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        let elapsed = now.duration_since(state.last_refill).as_secs_f64();
        state.last_refill = now;
        state.tokens = (state.tokens + elapsed * self.bytes_per_sec).min(self.max_burst_bytes);
        state.tokens -= bytes as f64;
        if state.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((-state.tokens) / self.bytes_per_sec)
        }
    }

    async fn acquire(
        &self,
        bytes: usize,
        cancelled: &AtomicBool,
        paused: &AtomicBool,
    ) -> Result<(), String> {
        if let Some(msg) = stop_message(cancelled, paused) {
            return Err(msg.to_owned());
        }
        let wait = self.reserve(bytes);
        if wait.is_zero() {
            return Ok(());
        }
        tokio::select! {
            msg = wait_for_stop(cancelled, paused) => Err(msg.to_owned()),
            _ = tokio::time::sleep(wait) => {
                if let Some(msg) = stop_message(cancelled, paused) {
                    Err(msg.to_owned())
                } else {
                    Ok(())
                }
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn stop_error(cancelled: &AtomicBool, paused: &AtomicBool) -> Option<HlsError> {
    if cancelled.load(Ordering::Relaxed) {
        Some(HlsError::Cancelled)
    } else if paused.load(Ordering::Relaxed) {
        Some(HlsError::Paused)
    } else {
        None
    }
}

fn stop_message(cancelled: &AtomicBool, paused: &AtomicBool) -> Option<&'static str> {
    if cancelled.load(Ordering::Relaxed) {
        Some("download cancelled")
    } else if paused.load(Ordering::Relaxed) {
        Some("download paused")
    } else {
        None
    }
}

fn checkpoint_path(work_dir: &Path) -> PathBuf {
    work_dir.join("checkpoint.json")
}

fn load_checkpoint(work_dir: &Path) -> Option<HlsCheckpoint> {
    let raw = fs::read(checkpoint_path(work_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn save_checkpoint(work_dir: &Path, checkpoint: &HlsCheckpoint) -> io::Result<()> {
    let target = checkpoint_path(work_dir);
    let tmp = work_dir.join("checkpoint.json.tmp");
    let bytes = serde_json::to_vec(checkpoint)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    fs::write(&tmp, bytes)?;
    replace_file_atomic(&tmp, &target)
}

fn replace_file_atomic(tmp: &Path, target: &Path) -> io::Result<()> {
    match fs::rename(tmp, target) {
        Ok(()) => Ok(()),
        Err(first) => {
            if target.exists() {
                fs::remove_file(target)?;
                fs::rename(tmp, target)
            } else {
                let _ = fs::remove_file(tmp);
                Err(first)
            }
        }
    }
}

fn cleanup_partial_scratch(work_dir: &Path) {
    let Ok(entries) = fs::read_dir(work_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".tmp") || (name.starts_with("joined-") && name.ends_with(".media")) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn clear_stale_partial_files(work_dir: &Path) {
    let Ok(entries) = fs::read_dir(work_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".segment")
            || name.ends_with(".tmp")
            || name.ends_with(".media")
            || name == "checkpoint.json"
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn compute_manifest_checksum(
    output_format: &str,
    selected_quality_id: Option<&str>,
    clip_range: Option<ClipRange>,
    subtitle_mode: SubtitleMode,
    subtitle_languages: &[String],
    audio_track_ids: &[String],
    video: Option<&(MediaPlaylist, reqwest::Url)>,
    audios: &[(Option<AudioRendition>, MediaPlaylist, reqwest::Url)],
) -> String {
    let mut material = String::new();
    material.push_str("v1|fmt=");
    material.push_str(output_format);
    material.push_str("|q=");
    material.push_str(selected_quality_id.unwrap_or(""));
    material.push_str("|cs=");
    if let Some(s) = clip_range.and_then(|c| c.start_seconds) {
        material.push_str(&format!("{s:.3}"));
    }
    material.push_str("|ce=");
    if let Some(e) = clip_range.and_then(|c| c.end_seconds) {
        material.push_str(&format!("{e:.3}"));
    }
    material.push_str(if clip_range.is_some_and(|c| c.accurate) {
        "|ca=1"
    } else {
        "|ca=0"
    });
    material.push_str("|sm=");
    material.push_str(subtitle_mode.as_str());
    if !subtitle_languages.is_empty() {
        material.push_str("|sl=");
        material.push_str(&subtitle_languages.join(","));
    }
    if !audio_track_ids.is_empty() {
        material.push_str("|at=");
        material.push_str(&audio_track_ids.join(","));
    }
    let track_iter = video
        .into_iter()
        .map(|(pl, _)| ("video".to_owned(), pl))
        .chain(audios.iter().enumerate().map(|(idx, (_, pl, _))| {
            let name = if idx == 0 {
                "audio".to_owned()
            } else {
                format!("audio-{idx}")
            };
            (name, pl)
        }));
    for (name, playlist) in track_iter {
        material.push_str("|track=");
        material.push_str(&name);
        material.push_str("|init=");
        material.push_str(playlist.init_segment.as_deref().unwrap_or(""));
        material.push_str(&format!("|n={}", playlist.segments.len()));
        for seg in &playlist.segments {
            material.push('|');
            material.push_str(&seg.uri);
            material.push('@');
            if let Some(d) = seg.duration_seconds {
                material.push_str(&format!("{d:.6}"));
            }
        }
    }
    sha256_hex(material.as_bytes())
}

enum SegmentAttemptError {
    Stopped(String),
    RateLimited {
        message: String,
        retry_after: Option<Duration>,
    },
    Standard(String),
}

#[allow(clippy::too_many_arguments)]
async fn download_with_retry(
    client: &reqwest::Client,
    url: &str,
    path: &Path,
    headers: HeaderMap,
    fast_fail_auth: bool,
    cancelled: &AtomicBool,
    paused: &AtomicBool,
    aborted: &AtomicBool,
    transferred_bytes: Arc<AtomicU64>,
    transfer_progress: Arc<dyn Fn(u64) + Send + Sync>,
    limiter: Option<Arc<TokenBucket>>,
    host_limiter: Arc<HostRateController>,
) -> Result<u64, String> {
    let tmp_path = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("seg")
    ));
    let mut standard_failures = 0u32;
    let mut rate_limit_failures = 0u32;
    let mut total_attempts = 0u32;

    let last_error = loop {
        if let Some(msg) = stop_message(cancelled, paused) {
            return Err(msg.into());
        }
        if aborted.load(Ordering::Relaxed) {
            return Err("download aborted".into());
        }

        let permit = host_limiter.acquire(cancelled, paused, aborted).await?;
        total_attempts += 1;
        let result: Result<u64, SegmentAttemptError> = async {
            let send = client.get(url).headers(headers.clone()).send();
            tokio::pin!(send);
            let response = tokio::select! {
                msg = wait_for_stop_or_abort(cancelled, paused, aborted) => {
                    return Err(SegmentAttemptError::Stopped(msg.to_owned()));
                }
                result = &mut send => result.map_err(|e| SegmentAttemptError::Standard(normalize_network_error(e)))?,
            };
            let status = response.status();
            let retry_after = parse_retry_after(response.headers());
            if !status.is_success() {
                let auth_reason = extract_auth_reason(response.headers());
                let message = format_http_status_error(status, auth_reason.as_deref());
                if is_rate_limit_response(status, retry_after, auth_reason.as_deref()) {
                    return Err(SegmentAttemptError::RateLimited {
                        message,
                        retry_after,
                    });
                }
                if fast_fail_auth && matches!(status.as_u16(), 401 | 403) {
                    return Err(SegmentAttemptError::Stopped(message));
                }
                return Err(SegmentAttemptError::Standard(message));
            }
            let mut response = response;
            let mut file = File::create(&tmp_path)
                .map_err(|error| SegmentAttemptError::Standard(error.to_string()))?;
            let mut downloaded = 0u64;
            loop {
                let next_chunk = response.chunk();
                tokio::pin!(next_chunk);
                let chunk = tokio::select! {
                    msg = wait_for_stop_or_abort(cancelled, paused, aborted) => {
                        return Err(SegmentAttemptError::Stopped(msg.to_owned()));
                    }
                    result = &mut next_chunk => {
                        result.map_err(|e| SegmentAttemptError::Standard(normalize_network_error(e)))?
                    }
                };
                let Some(chunk) = chunk else { break };
                file.write_all(&chunk)
                    .map_err(|error| SegmentAttemptError::Standard(error.to_string()))?;
                downloaded += chunk.len() as u64;
                let total_received = transferred_bytes
                    .fetch_add(chunk.len() as u64, Ordering::Relaxed)
                    + chunk.len() as u64;
                transfer_progress(total_received);
                if let Some(limiter) = limiter.as_deref() {
                    limiter
                        .acquire(chunk.len(), cancelled, paused)
                        .await
                        .map_err(SegmentAttemptError::Stopped)?;
                }
            }
            if downloaded == 0 {
                return Err(SegmentAttemptError::Standard("Segmen kosong.".to_owned()));
            }
            file.flush()
                .map_err(|error| SegmentAttemptError::Standard(error.to_string()))?;
            drop(file);
            replace_file_atomic(&tmp_path, path)
                .map_err(|error| SegmentAttemptError::Standard(error.to_string()))?;
            Ok(downloaded)
        }
        .await;
        drop(permit);

        match result {
            Ok(bytes) => {
                host_limiter.record_success();
                return Ok(bytes);
            }
            Err(SegmentAttemptError::Stopped(msg)) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(msg);
            }
            Err(SegmentAttemptError::RateLimited {
                message,
                retry_after,
            }) => {
                let _ = fs::remove_file(&tmp_path);
                if let Some(msg) = stop_message(cancelled, paused) {
                    return Err(msg.into());
                }
                if aborted.load(Ordering::Relaxed) {
                    return Err("download aborted".into());
                }
                rate_limit_failures += 1;
                host_limiter.record_rate_limit(retry_after);
                if rate_limit_failures <= MAX_RATE_LIMIT_SEGMENT_RETRIES {
                    continue;
                }
                break message;
            }
            Err(SegmentAttemptError::Standard(error)) => {
                let _ = fs::remove_file(&tmp_path);
                if let Some(msg) = stop_message(cancelled, paused) {
                    return Err(msg.into());
                }
                if aborted.load(Ordering::Relaxed) {
                    return Err("download aborted".into());
                }
                if error == "download cancelled"
                    || error == "download paused"
                    || error == "download aborted"
                {
                    return Err(error);
                }
                standard_failures += 1;
                if standard_failures < MAX_STANDARD_SEGMENT_ATTEMPTS {
                    let backoff = Duration::from_millis(150 * u64::from(standard_failures));
                    tokio::select! {
                        msg = wait_for_stop_or_abort(cancelled, paused, aborted) => {
                            return Err(msg.into());
                        }
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    continue;
                }
                break error;
            }
        }
    };
    Err(format!(
        "Segmen gagal setelah {total_attempts} percobaan: {last_error}"
    ))
}

async fn wait_for_stop(cancelled: &AtomicBool, paused: &AtomicBool) -> &'static str {
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return "download cancelled";
        }
        if paused.load(Ordering::Relaxed) {
            return "download paused";
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_for_stop_or_abort(
    cancelled: &AtomicBool,
    paused: &AtomicBool,
    aborted: &AtomicBool,
) -> &'static str {
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return "download cancelled";
        }
        if paused.load(Ordering::Relaxed) {
            return "download paused";
        }
        if aborted.load(Ordering::Relaxed) {
            return "download aborted";
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn resolve_url(base: &reqwest::Url, reference: &str) -> Result<String, HlsError> {
    let url = base
        .join(reference)
        .map_err(|error| HlsError::Network(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(HlsError::InvalidPlaylist);
    }
    Ok(url.to_string())
}

fn validate_source_url(source: &str) -> Result<reqwest::Url, HlsError> {
    let url = reqwest::Url::parse(source).map_err(|_| HlsError::InvalidSourceUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(HlsError::InvalidSourceUrl);
    }
    Ok(url)
}

fn safe_file_name(file_name: &str, format: OutputFormat) -> String {
    let ext = format.extension();
    let suffix = format!(".{ext}");
    let cleaned: String = file_name
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        format!("download{suffix}")
    } else if trimmed.to_ascii_lowercase().ends_with(&suffix) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}{suffix}")
    }
}

fn io_error(error: io::Error) -> HlsError {
    HlsError::Io(error.to_string())
}

fn ffmpeg_start_message(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        "FFmpeg tidak ditemukan di PATH.".into()
    } else {
        error.to_string()
    }
}

fn is_media_playlist_compatible_quality_id(id: &str) -> bool {
    id == "source" || id == "web-best" || parse_max_height_preset(id).is_some()
}

fn parse_max_height_preset(id: &str) -> Option<u32> {
    let raw = id.strip_prefix("web-h")?;
    let h = raw.parse::<u32>().ok()?;
    (144..=8640).contains(&h).then_some(h)
}

fn select_hls_quality_variant(
    qualities: &[Quality],
    selected_id: Option<&str>,
) -> Result<Quality, HlsError> {
    match selected_id {
        None | Some("web-best") => qualities
            .iter()
            .max_by_key(|item| item.bandwidth.unwrap_or(0))
            .cloned()
            .ok_or(HlsError::MissingVariantUri),
        Some(id) => {
            if let Some(max_h) = parse_max_height_preset(id) {
                let under_cap = qualities
                    .iter()
                    .filter(|item| item.height.is_some_and(|h| h <= max_h))
                    .max_by_key(|item| (item.height.unwrap_or(0), item.bandwidth.unwrap_or(0)));
                if let Some(found) = under_cap {
                    return Ok(found.clone());
                }
                let smallest_known = qualities
                    .iter()
                    .filter(|item| item.height.is_some())
                    .min_by_key(|item| (item.height.unwrap_or(u32::MAX), item.bandwidth.unwrap_or(0)));
                if let Some(found) = smallest_known {
                    return Ok(found.clone());
                }
                return qualities
                    .iter()
                    .max_by_key(|item| item.bandwidth.unwrap_or(0))
                    .cloned()
                    .ok_or(HlsError::MissingVariantUri);
            }
            qualities
                .iter()
                .find(|item| item.id == id)
                .cloned()
                .ok_or_else(|| HlsError::UnknownQuality(id.to_owned()))
        }
    }
}

fn tail_chars(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(limit)..].iter().collect()
}

impl SourceAdapter for HlsAdapter {
    type Inspection = Inspection;
    type Preview = Option<String>;
    type DownloadPlan = DownloadPlan;
    type Error = HlsError;

    fn source_type(&self) -> &'static str {
        "hls"
    }

    fn inspect(&self, playlist: &str, context: &OperationContext) -> Result<Inspection, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        parse_playlist(playlist)
    }

    fn preview(
        &self,
        playlist: &str,
        context: &OperationContext,
    ) -> Result<Option<String>, HlsError> {
        self.preview_with_ffmpeg(playlist, context, None)
    }

    fn download(
        &self,
        playlist: &str,
        selected_quality_id: Option<&str>,
        context: &OperationContext,
    ) -> Result<DownloadPlan, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        match parse_playlist(playlist)? {
            Inspection::Media(media_playlist) => {
                if selected_quality_id.is_some_and(|id| !is_media_playlist_compatible_quality_id(id)) {
                    return Err(HlsError::NoSelectableQuality);
                }
                Ok(DownloadPlan {
                    selected_quality: None,
                    default_audio_uri: None,
                    media_playlist: Some(media_playlist),
                })
            }
            Inspection::Master {
                qualities,
                audio_renditions,
                ..
            } => {
                let selected_quality = if qualities.is_empty() {
                    None
                } else {
                    Some(select_hls_quality_variant(&qualities, selected_quality_id)?)
                };
                Ok(DownloadPlan {
                    default_audio_uri: selected_quality
                        .as_ref()
                        .and_then(|quality| default_audio_for_quality(quality, &audio_renditions)),
                    selected_quality,
                    media_playlist: None,
                })
            }
        }
    }
}

fn parse_playlist(playlist: &str) -> Result<Inspection, HlsError> {
    let lines: Vec<&str> = playlist
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.first().copied() != Some("#EXTM3U") {
        return Err(HlsError::InvalidPlaylist);
    }
    if lines.iter().any(|line| {
        let upper = line.to_ascii_uppercase();
        upper.starts_with("#EXT-X-KEY:") && !upper.contains("METHOD=NONE")
    }) {
        return Err(HlsError::UnsupportedEncryption);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-SESSION-KEY:"))
    {
        return Err(HlsError::UnsupportedEncryption);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-BYTERANGE"))
    {
        return Err(HlsError::UnsupportedByteRange);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-PART:"))
    {
        return Err(HlsError::UnsupportedLowLatencyParts);
    }

    let mut qualities = Vec::new();
    let mut audio_renditions = Vec::new();
    let mut subtitle_renditions = Vec::new();
    let mut pending_variant: Option<(String, String)> = None;
    let mut pending_duration = None;
    let mut init_segment = None;
    let mut init_segment_seen = false;
    let mut segments = Vec::new();
    let mut has_end_list = false;

    for (line_index, line) in lines.iter().copied().enumerate().skip(1) {
        if line.starts_with("#EXT-X-MEDIA:") {
            let attrs = parse_attributes(line.trim_start_matches("#EXT-X-MEDIA:"));
            match attrs.get("TYPE").map(String::as_str) {
                Some("AUDIO") => {
                    audio_renditions.push(AudioRendition {
                        group_id: attrs.get("GROUP-ID").cloned(),
                        language: attrs.get("LANGUAGE").filter(|v| !v.is_empty()).cloned(),
                        name: attrs.get("NAME").filter(|v| !v.is_empty()).cloned(),
                        channels: attrs.get("CHANNELS").filter(|v| !v.is_empty()).cloned(),
                        uri: attrs.get("URI").filter(|uri| !uri.is_empty()).cloned(),
                        is_default: attrs.get("DEFAULT").is_some_and(|value| value == "YES"),
                        autoselect: attrs.get("AUTOSELECT").is_some_and(|value| value == "YES"),
                    });
                }
                Some("SUBTITLES") => {
                    subtitle_renditions.push(SubtitleRendition {
                        group_id: attrs.get("GROUP-ID").cloned(),
                        language: attrs.get("LANGUAGE").filter(|v| !v.is_empty()).cloned(),
                        name: attrs.get("NAME").filter(|v| !v.is_empty()).cloned(),
                        uri: attrs.get("URI").filter(|uri| !uri.is_empty()).cloned(),
                        is_default: attrs.get("DEFAULT").is_some_and(|value| value == "YES"),
                        autoselect: attrs.get("AUTOSELECT").is_some_and(|value| value == "YES"),
                        forced: attrs.get("FORCED").is_some_and(|value| value == "YES"),
                    });
                }
                _ => {}
            }
        } else if line.starts_with("#EXT-X-STREAM-INF:") {
            if pending_variant.is_some() {
                return Err(HlsError::MissingVariantUri);
            }
            pending_variant = Some((
                line.trim_start_matches("#EXT-X-STREAM-INF:").to_owned(),
                line_index.to_string(),
            ));
        } else if pending_variant.is_some() && !line.starts_with('#') {
            let (attrs_text, variant_id) = pending_variant.take().expect("pending variant checked");
            let attrs = parse_attributes(&attrs_text);
            let bandwidth = attrs
                .get("BANDWIDTH")
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .or_else(|| {
                    attrs
                        .get("AVERAGE-BANDWIDTH")
                        .and_then(|value| value.parse().ok())
                });
            let (width, height) = attrs
                .get("RESOLUTION")
                .and_then(|value| {
                    value
                        .to_ascii_lowercase()
                        .split_once('x')
                        .map(|(w, h)| (w.parse().ok(), h.parse().ok()))
                })
                .unwrap_or((None, None));
            let label = match (height, bandwidth) {
                (Some(height), Some(bandwidth)) => {
                    format!("{height}p · ~{:.1} Mbps", bandwidth as f64 / 1_000_000.0)
                }
                (Some(height), None) => format!("{height}p"),
                (None, Some(bandwidth)) => format!("{:.1} Mbps", bandwidth as f64 / 1_000_000.0),
                (None, None) => "Source quality".into(),
            };
            qualities.push(Quality {
                id: variant_id,
                uri: line.to_owned(),
                label,
                bandwidth,
                width,
                height,
                codecs: attrs.get("CODECS").cloned(),
                audio_group_id: attrs.get("AUDIO").cloned(),
                subtitles_group_id: attrs.get("SUBTITLES").cloned(),
            });
        } else if pending_variant.is_some() {
            // EXT-X-STREAM-INF applies to the next non-comment URI.
            continue;
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            pending_duration = value
                .split(',')
                .next()
                .and_then(|duration| duration.parse().ok());
        } else if let Some(value) = line.strip_prefix("#EXT-X-MAP:") {
            if init_segment_seen {
                return Err(HlsError::MultipleInitSegments);
            }
            init_segment_seen = true;
            let attrs = parse_attributes(value);
            init_segment = Some(
                attrs
                    .get("URI")
                    .filter(|uri| !uri.is_empty())
                    .cloned()
                    .ok_or(HlsError::MissingInitUri)?,
            );
            if attrs.contains_key("BYTERANGE") {
                return Err(HlsError::UnsupportedByteRange);
            }
        } else if line == "#EXT-X-ENDLIST" {
            has_end_list = true;
        } else if !line.starts_with('#') {
            segments.push(MediaSegment {
                uri: line.to_owned(),
                duration_seconds: pending_duration.take(),
            });
        }
    }
    if pending_variant.is_some() {
        return Err(HlsError::MissingVariantUri);
    }
    if !qualities.is_empty() {
        qualities.sort_by(|a, b| {
            let a_pixels = u64::from(a.width.unwrap_or(0)) * u64::from(a.height.unwrap_or(0));
            let b_pixels = u64::from(b.width.unwrap_or(0)) * u64::from(b.height.unwrap_or(0));
            b.bandwidth
                .unwrap_or(0)
                .cmp(&a.bandwidth.unwrap_or(0))
                .then_with(|| b_pixels.cmp(&a_pixels))
        });
        return Ok(Inspection::Master {
            qualities,
            audio_renditions,
            subtitle_renditions,
        });
    }
    if segments.is_empty() {
        return Err(HlsError::MissingSegmentUri);
    }
    Ok(Inspection::Media(MediaPlaylist {
        segments,
        init_segment,
        has_end_list,
    }))
}

fn default_audio_for_quality(quality: &Quality, renditions: &[AudioRendition]) -> Option<String> {
    let group = quality.audio_group_id.as_ref()?;
    let mut selected: Option<&AudioRendition> = None;
    for rendition in renditions
        .iter()
        .filter(|rendition| rendition.group_id.as_ref() == Some(group) && rendition.uri.is_some())
    {
        let replace = selected.is_none_or(|current| {
            rendition.is_default
                || (!current.is_default && rendition.autoselect && !current.autoselect)
        });
        if replace {
            selected = Some(rendition);
        }
    }
    selected.and_then(|rendition| rendition.uri.clone())
}

pub fn select_audio_renditions(
    renditions: &[AudioRendition],
    preferred_group: Option<&str>,
    requested_ids: &[String],
) -> Vec<AudioRendition> {
    let group_matches: Vec<(usize, &AudioRendition)> = if let Some(group) = preferred_group {
        let filtered: Vec<(usize, &AudioRendition)> = renditions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.uri.is_some() && r.group_id.as_deref() == Some(group))
            .collect();
        if filtered.is_empty() {
            renditions.iter().enumerate().filter(|(_, r)| r.uri.is_some()).collect()
        } else {
            filtered
        }
    } else {
        renditions.iter().enumerate().filter(|(_, r)| r.uri.is_some()).collect()
    };
    if group_matches.is_empty() {
        return Vec::new();
    }

    let default_pick = || -> Vec<AudioRendition> {
        let mut selected: Option<&AudioRendition> = None;
        for (_, r) in &group_matches {
            let replace = selected.is_none_or(|cur| {
                r.is_default || (!cur.is_default && r.autoselect && !cur.autoselect)
            });
            if replace {
                selected = Some(*r);
            }
        }
        selected.into_iter().cloned().collect()
    };

    if requested_ids.is_empty() {
        return default_pick();
    }

    let mut out = Vec::new();
    let mut seen_indices = HashSet::new();
    for raw in requested_ids {
        let want = raw.trim().to_ascii_lowercase();
        if want.is_empty() {
            continue;
        }
        let matched = group_matches
            .iter()
            .find(|(idx, r)| r.track_id(*idx).to_ascii_lowercase() == want)
            .or_else(|| {
                group_matches
                    .iter()
                    .find(|(_, r)| r.effective_lang().to_ascii_lowercase() == want)
            });
        if let Some((idx, r)) = matched {
            if seen_indices.insert(*idx) {
                out.push((*r).clone());
            }
        }
    }

    if out.is_empty() {
        default_pick()
    } else {
        out
    }
}

fn parse_attributes(input: &str) -> std::collections::BTreeMap<String, String> {
    let mut attrs = std::collections::BTreeMap::new();
    let mut part = String::new();
    let mut quoted = false;
    let mut fields = Vec::new();
    for ch in input.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                part.push(ch);
            }
            ',' if !quoted => {
                fields.push(std::mem::take(&mut part));
            }
            _ => part.push(ch),
        }
    }
    if !part.is_empty() {
        fields.push(part);
    }
    for field in fields {
        if let Some((key, value)) = field.split_once('=') {
            attrs.insert(
                key.trim().to_ascii_uppercase(),
                value.trim().trim_matches('"').to_owned(),
            );
        }
    }
    attrs
}

pub fn select_subtitle_renditions(
    renditions: &[SubtitleRendition],
    preferred_group: Option<&str>,
    requested_langs: &[String],
) -> Vec<SubtitleRendition> {
    let mut selected = Vec::new();
    let mut seen_langs = HashSet::new();
    for raw_lang in requested_langs {
        let want = raw_lang.trim().to_ascii_lowercase();
        if want.is_empty() || !seen_langs.insert(want.clone()) {
            continue;
        }
        let matching = |r: &&SubtitleRendition| {
            r.uri.is_some() && r.effective_lang().to_ascii_lowercase() == want
        };
        let found = preferred_group
            .and_then(|group| {
                renditions
                    .iter()
                    .find(|r| matching(r) && r.group_id.as_deref() == Some(group))
            })
            .or_else(|| renditions.iter().find(matching));
        if let Some(sub) = found {
            selected.push(sub.clone());
        }
    }
    selected
}

fn parse_vtt_timestamp(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    let (h, m, s) = match parts.as_slice() {
        [mm, ss] => (0u64, mm.parse::<u64>().ok()?, ss.parse::<f64>().ok()?),
        [hh, mm, ss] => (
            hh.parse::<u64>().ok()?,
            mm.parse::<u64>().ok()?,
            ss.parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    if !s.is_finite() || s < 0.0 || s >= 60.0 || m >= 60 {
        return None;
    }
    Some((h * 3600 + m * 60) as f64 + s)
}

fn format_vtt_timestamp(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

pub fn merge_webvtt_segments(
    segments: &[&str],
    shift_start_secs: f64,
    clip_end_secs: Option<f64>,
) -> String {
    let shift = shift_start_secs.max(0.0);
    let mut seen_cues: HashSet<(u64, u64, String)> = HashSet::new();
    let mut out = String::from("WEBVTT\n\n");

    for raw in segments {
        let cleaned = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
        let blocks: Vec<&str> = cleaned.split("\n\n").collect();
        for block in blocks {
            let lines: Vec<&str> = block
                .lines()
                .map(str::trim_end)
                .filter(|l| !l.trim().is_empty())
                .collect();
            if lines.is_empty() {
                continue;
            }
            let first = lines[0].trim();
            if first.starts_with("WEBVTT")
                || first.starts_with("NOTE")
                || first.starts_with("STYLE")
                || first.starts_with("REGION")
            {
                continue;
            }
            // Strip any leading X-TIMESTAMP-MAP lines inside a block.
            let mut idx = 0usize;
            while idx < lines.len() && lines[idx].trim().starts_with("X-TIMESTAMP-MAP") {
                idx += 1;
            }
            if idx >= lines.len() {
                continue;
            }
            let ts_idx = if lines[idx].contains("-->") {
                idx
            } else if idx + 1 < lines.len() && lines[idx + 1].contains("-->") {
                idx + 1
            } else {
                continue;
            };
            let ts_line = lines[ts_idx].trim();
            let Some((left, right)) = ts_line.split_once("-->") else {
                continue;
            };
            let mut right_parts = right.trim().split_whitespace();
            let Some(end_token) = right_parts.next() else {
                continue;
            };
            let settings: Vec<&str> = right_parts.collect();
            let (Some(mut start), Some(mut end)) =
                (parse_vtt_timestamp(left), parse_vtt_timestamp(end_token))
            else {
                continue;
            };
            if end <= start {
                continue;
            }
            let payload_lines = &lines[ts_idx + 1..];
            if payload_lines.is_empty() {
                continue;
            }
            let payload = payload_lines.join("\n");
            let start_ms = (start * 1000.0).round() as u64;
            let end_ms = (end * 1000.0).round() as u64;
            if !seen_cues.insert((start_ms, end_ms, payload.clone())) {
                continue;
            }
            if shift > 0.0 || clip_end_secs.is_some() {
                if end <= shift {
                    continue;
                }
                if let Some(limit) = clip_end_secs {
                    if start >= limit {
                        continue;
                    }
                    end = end.min(limit);
                }
                start = (start - shift).max(0.0);
                end = (end - shift).max(0.0);
                if end <= start {
                    continue;
                }
            }
            out.push_str(&format_vtt_timestamp(start));
            out.push_str(" --> ");
            out.push_str(&format_vtt_timestamp(end));
            if !settings.is_empty() {
                out.push(' ');
                out.push_str(&settings.join(" "));
            }
            out.push('\n');
            out.push_str(&payload);
            out.push_str("\n\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use intclip_core::{NetworkRoute, RoutingConfig};

    fn context() -> OperationContext {
        OperationContext {
            routing: RoutingConfig {
                route: NetworkRoute::Direct,
                proxy_url: None,
            },
            concurrency: 8,
        }
    }

    #[test]
    fn parses_master_variants_and_separate_default_audio() {
        let input = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let Inspection::Master {
            qualities,
            audio_renditions,
            ..
        } = HlsAdapter.inspect(input, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(qualities[0].label, "720p · ~1.8 Mbps");
        assert_eq!(qualities[0].id, "3");
        assert_eq!(qualities[0].codecs.as_deref(), Some("avc1,mp4a"));
        assert_eq!(qualities[0].audio_group_id.as_deref(), Some("aud"));
        assert_eq!(audio_renditions.len(), 2);
    }

    #[test]
    fn zero_bandwidth_falls_back_to_average_bandwidth_like_node() {
        let input = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=0,AVERAGE-BANDWIDTH=950000,RESOLUTION=640X360\nlow.m3u8\n";
        let Inspection::Master { qualities, .. } = HlsAdapter.inspect(input, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(qualities[0].bandwidth, Some(950_000));
        assert_eq!(qualities[0].label, "360p · ~0.9 Mbps");
    }

    #[test]
    fn parses_fmp4_init_segment_and_media_segments() {
        let input = include_str!("../../../fixtures/hls/media-fmp4.m3u8");
        let Inspection::Media(media) = HlsAdapter.inspect(input, &context()).unwrap() else {
            panic!("expected media playlist");
        };
        assert_eq!(media.init_segment.as_deref(), Some("init.mp4"));
        assert_eq!(media.segments.len(), 2);
        assert_eq!(media.segments[0].duration_seconds, Some(4.5));
        assert!(media.has_end_list);
    }

    #[test]
    fn rust_parsing_matches_the_shared_node_parity_fixture() {
        let expected: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/hls/parity.json")).unwrap();
        let master = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let Inspection::Master { qualities, .. } = HlsAdapter.inspect(master, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        let plan = HlsAdapter.download(master, None, &context()).unwrap();
        let actual = serde_json::json!({
            "qualities": qualities.iter().map(|quality| serde_json::json!({
                "id": quality.id,
                "label": quality.label,
                "bandwidth": quality.bandwidth,
                "width": quality.width,
                "height": quality.height,
            })).collect::<Vec<_>>(),
            "selectedId": plan.selected_quality.as_ref().map(|quality| &quality.id),
            "defaultAudioUri": plan.default_audio_uri,
        });
        assert_eq!(actual, expected["master"]);

        let media_text = include_str!("../../../fixtures/hls/media-fmp4.m3u8");
        let Inspection::Media(media) = HlsAdapter.inspect(media_text, &context()).unwrap() else {
            panic!("expected media playlist");
        };
        let actual = serde_json::json!({
            "container": if media.init_segment.is_some() { "mp4" } else { "ts" },
            "initSegment": media.init_segment,
            "segments": media.segments.iter().map(|segment| &segment.uri).collect::<Vec<_>>(),
            "hasEndList": media.has_end_list,
        });
        assert_eq!(actual, expected["media"]);

        for case in expected["errors"].as_array().unwrap() {
            let playlist = case["playlist"].as_str().unwrap();
            let error = HlsAdapter.inspect(playlist, &context()).unwrap_err();
            assert_eq!(error.message(), case["message"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn rejects_encryption_and_byte_ranges() {
        let encrypted = include_str!("../../../fixtures/hls/encrypted.m3u8");
        assert_eq!(
            HlsAdapter.inspect(encrypted, &context()),
            Err(HlsError::UnsupportedEncryption)
        );
        let ranged = include_str!("../../../fixtures/hls/byterange.m3u8");
        assert_eq!(
            HlsAdapter.inspect(ranged, &context()),
            Err(HlsError::UnsupportedByteRange)
        );
    }

    #[test]
    fn rejects_unsupported_low_latency_and_init_byte_ranges() {
        let low_latency = "#EXTM3U\n#EXT-X-PART:DURATION=0.2,URI=\"part.m4s\"\n";
        assert_eq!(
            HlsAdapter.inspect(low_latency, &context()),
            Err(HlsError::UnsupportedLowLatencyParts)
        );
        let session_key =
            "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:2,\na.ts\n";
        assert_eq!(
            HlsAdapter.inspect(session_key, &context()),
            Err(HlsError::UnsupportedEncryption)
        );
        assert_eq!(
            HlsAdapter.inspect(
                "#EXTM3U\n#ext-x-key:method=AES-128\n#EXTINF:2,\na.ts",
                &context()
            ),
            Err(HlsError::UnsupportedEncryption)
        );
        let map_range =
            "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"100@0\"\n#EXTINF:2,\na.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(map_range, &context()),
            Err(HlsError::UnsupportedByteRange)
        );
        assert_eq!(
            HlsAdapter.inspect(
                "#EXTM3U\n#EXT-X-MAP:URI=\"\"\n#EXTINF:2,\na.m4s\n",
                &context()
            ),
            Err(HlsError::MissingInitUri)
        );
    }

    #[test]
    fn playlist_inspection_serializes_with_the_documented_discriminator() {
        let inspection = HlsAdapter
            .inspect(
                "#EXTM3U\n#EXTINF:2,\nsegment.ts\n#EXT-X-ENDLIST\n",
                &context(),
            )
            .unwrap();
        let value = serde_json::to_value(inspection).unwrap();
        assert_eq!(value["playlistType"], "media");
        assert_eq!(value["hasEndList"], true);
        assert_eq!(value["segments"][0]["durationSeconds"], 2.0);
        assert_eq!(value["segments"][0]["uri"], "segment.ts");
    }

    #[test]
    fn rejects_missing_or_replaced_init_segments() {
        let missing = "#EXTM3U\n#EXT-X-MAP:\n#EXTINF:2,\nsegment.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(missing, &context()),
            Err(HlsError::MissingInitUri)
        );
        let replaced = "#EXTM3U\n#EXT-X-MAP:URI=\"init1.mp4\"\n#EXT-X-MAP:URI=\"init2.mp4\"\n#EXTINF:2,\nsegment.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(replaced, &context()),
            Err(HlsError::MultipleInitSegments)
        );
    }

    #[test]
    fn selected_proxy_is_never_silently_downgraded() {
        let ctx = OperationContext {
            routing: RoutingConfig {
                route: NetworkRoute::Proxy,
                proxy_url: None,
            },
            concurrency: 8,
        };
        assert_eq!(
            HlsAdapter.inspect("#EXTM3U\n#EXTINF:2,\na.ts", &ctx),
            Err(HlsError::Core(CoreError::ProxyUnavailable))
        );
    }

    #[test]
    fn download_operation_selects_quality_and_rejects_unknown_ids() {
        let master = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let plan = HlsAdapter.download(master, None, &context()).unwrap();
        assert_eq!(
            plan.selected_quality
                .as_ref()
                .map(|quality| quality.id.as_str()),
            Some("3")
        );
        assert_eq!(plan.default_audio_uri.as_deref(), Some("audio.m3u8"));
        assert_eq!(
            HlsAdapter.download(master, Some("missing"), &context()),
            Err(HlsError::UnknownQuality("missing".into()))
        );
        let empty_audio_uri = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\"\nvariant.m3u8\n";
        assert_eq!(
            HlsAdapter
                .download(empty_audio_uri, None, &context())
                .unwrap()
                .default_audio_uri,
            None
        );
    }

    #[test]
    fn missing_variant_uri_and_non_source_quality_selection_match_node_errors() {
        assert_eq!(
            HlsAdapter.inspect("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n", &context()),
            Err(HlsError::MissingVariantUri)
        );
        let media = "#EXTM3U\n#EXTINF:2,\nsegment.ts\n";
        assert_eq!(
            HlsAdapter.download(media, Some("720p"), &context()),
            Err(HlsError::NoSelectableQuality)
        );
        assert!(
            HlsAdapter
                .download(media, Some("source"), &context())
                .is_ok()
        );
        let comments_between =
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n# comment\nvariant.m3u8\n";
        assert!(matches!(
            HlsAdapter.inspect(comments_between, &context()),
            Ok(Inspection::Master { .. })
        ));
        assert_eq!(
            HlsAdapter.inspect("# comment\n#EXTM3U\n#EXTINF:2,\na.ts", &context()),
            Err(HlsError::InvalidPlaylist)
        );
    }

    #[test]
    fn source_url_rejects_credentials_and_non_http_schemes_before_requests() {
        for url in [
            "https://user:secret@example.test/media.m3u8",
            "ftp://example.test/media.m3u8",
        ] {
            let request = DownloadRequest {
                playlist_url: url.into(),
                output_dir: PathBuf::from("unused"),
                file_name: "clip".into(),
                selected_quality_id: None,
                ffmpeg_path: None,
                speed_limit_kbps: 0,
                partial_dir: None,
                clip_start_seconds: None,
                clip_end_seconds: None,
                clip_accurate: false,
                subtitle_mode: SubtitleMode::None,
                subtitle_languages: Vec::new(),
                audio_track_ids: Vec::new(),
                metadata_title: None,
                cover_art_path: None,
            };
            assert_eq!(
                HlsAdapter.download_to(
                    &request,
                    &context(),
                    &AtomicBool::new(false),
                    Arc::new(|_, _| {})
                ),
                Err(HlsError::InvalidSourceUrl)
            );
        }
    }

    #[test]
    fn hls_errors_expose_stable_node_compatible_messages() {
        assert_eq!(
            HlsError::InvalidPlaylist.message(),
            "Playlist M3U8 tidak valid."
        );
        assert_eq!(
            HlsError::UnsupportedEncryption.message(),
            "HLS terenkripsi tidak didukung."
        );
        assert_eq!(
            HlsError::UnsupportedLowLatencyParts.message(),
            "Playlist low-latency HLS belum didukung."
        );
        assert_eq!(
            HlsError::MissingSegmentUri.message(),
            "Segmen media tidak ditemukan."
        );
        assert_eq!(
            HlsError::NoSelectableQuality.message(),
            "This playlist has no selectable quality variants. Refresh the stream and choose source quality."
        );
    }

    #[test]
    fn proxy_scheme_errors_match_node_validation() {
        assert_eq!(
            make_proxy("ftp://proxy.example:8080").err().unwrap(),
            HlsError::Network("Skema proxy harus http, https, socks5, atau socks5h.".into())
        );
        assert_eq!(
            make_proxy("not a url").err().unwrap(),
            HlsError::Network("Proxy URL tidak valid.".into())
        );
    }

    #[test]
    fn token_bucket_throttles_and_cancels_promptly() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();

        // Pacing check: 10 KiB/s starts with 2560 initial tokens; requesting 4560 bytes
        // requires ~200ms wait.
        let bucket = TokenBucket::new(10 * 1024);
        let cancelled = AtomicBool::new(false);
        let paused = AtomicBool::new(false);
        let start = Instant::now();
        rt.block_on(bucket.acquire(4560, &cancelled, &paused)).unwrap();
        assert!(start.elapsed() >= Duration::from_millis(120));

        // Cancellation check: requesting 100 KiB at 1 KiB/s would wait ~100s,
        // but setting cancelled must abort promptly.
        let slow_bucket = Arc::new(TokenBucket::new(1024));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel_flag);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            cancel_trigger.store(true, Ordering::Relaxed);
        });
        let cancel_start = Instant::now();
        let res = rt.block_on(slow_bucket.acquire(100 * 1024, &cancel_flag, &paused));
        assert_eq!(res, Err("download cancelled".to_owned()));
        assert!(cancel_start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn sha256_hex_matches_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn prune_media_segments_selects_only_overlapping_indices() {
        let segs = vec![
            MediaSegment { uri: "0.ts".into(), duration_seconds: Some(2.0) },
            MediaSegment { uri: "1.ts".into(), duration_seconds: Some(2.0) },
            MediaSegment { uri: "2.ts".into(), duration_seconds: Some(2.0) },
            MediaSegment { uri: "3.ts".into(), duration_seconds: Some(2.0) },
        ];

        // Full range when no clip specified.
        let full = prune_media_segments(&segs, None, None).unwrap();
        assert_eq!(full.kept_indices, vec![0, 1, 2, 3]);
        assert_eq!(full.first_kept_start_seconds, 0.0);
        assert_eq!(full.total_duration_seconds, Some(8.0));

        // Middle range [2.5, 5.5] overlaps segs 1 ([2,4]) and 2 ([4,6]).
        let mid = prune_media_segments(&segs, Some(2.5), Some(5.5)).unwrap();
        assert_eq!(mid.kept_indices, vec![1, 2]);
        assert_eq!(mid.first_kept_start_seconds, 2.0);

        // Exact boundary [2.0, 6.0] keeps segs 1 and 2 only.
        let exact = prune_media_segments(&segs, Some(2.0), Some(6.0)).unwrap();
        assert_eq!(exact.kept_indices, vec![1, 2]);
        assert_eq!(exact.first_kept_start_seconds, 2.0);

        // Start-only [4.5, None] keeps segs 2 and 3.
        let tail = prune_media_segments(&segs, Some(4.5), None).unwrap();
        assert_eq!(tail.kept_indices, vec![2, 3]);
        assert_eq!(tail.first_kept_start_seconds, 4.0);

        // End-only [None, 3.0] keeps segs 0 and 1.
        let head = prune_media_segments(&segs, None, Some(3.0)).unwrap();
        assert_eq!(head.kept_indices, vec![0, 1]);
        assert_eq!(head.first_kept_start_seconds, 0.0);

        // End beyond duration clamps safely.
        let clamped = prune_media_segments(&segs, Some(6.0), Some(99.0)).unwrap();
        assert_eq!(clamped.kept_indices, vec![3]);
        assert_eq!(clamped.first_kept_start_seconds, 6.0);

        // Start beyond duration rejects cleanly.
        assert!(matches!(
            prune_media_segments(&segs, Some(8.0), None),
            Err(HlsError::InvalidClipRange(_))
        ));

        // Missing EXTINF duration falls back safely to keeping all segments.
        let no_dur = vec![
            MediaSegment { uri: "0.ts".into(), duration_seconds: None },
            MediaSegment { uri: "1.ts".into(), duration_seconds: Some(2.0) },
        ];
        let fallback = prune_media_segments(&no_dur, Some(1.0), Some(2.0)).unwrap();
        assert_eq!(fallback.kept_indices, vec![0, 1]);
        assert_eq!(fallback.first_kept_start_seconds, 0.0);
        assert_eq!(fallback.total_duration_seconds, None);
    }

    #[test]
    fn manifest_checksum_changes_with_clip_range_and_accurate_flag() {
        let base_url = reqwest::Url::parse("https://example.test/media.m3u8").unwrap();
        let track = (
            MediaPlaylist {
                segments: vec![MediaSegment { uri: "0.ts".into(), duration_seconds: Some(2.0) }],
                init_segment: None,
                has_end_list: true,
            },
            base_url,
        );
        let c_none = compute_manifest_checksum("mp4", None, None, SubtitleMode::None, &[], &[], Some(&track), &[]);
        let c_fast = compute_manifest_checksum(
            "mp4",
            None,
            Some(ClipRange { start_seconds: Some(0.5), end_seconds: Some(1.5), accurate: false }),
            SubtitleMode::None,
            &[],
            &[],
            Some(&track),
            &[],
        );
        let c_acc = compute_manifest_checksum(
            "mp4",
            None,
            Some(ClipRange { start_seconds: Some(0.5), end_seconds: Some(1.5), accurate: true }),
            SubtitleMode::None,
            &[],
            &[],
            Some(&track),
            &[],
        );
        let c_sub = compute_manifest_checksum(
            "mp4",
            None,
            None,
            SubtitleMode::EmbedMp4,
            &["en".into()],
            &[],
            Some(&track),
            &[],
        );
        assert_ne!(c_none, c_fast);
        assert_ne!(c_fast, c_acc);
        assert_ne!(c_none, c_sub);
    }

    #[test]
    fn parses_master_subtitle_renditions_and_group_selection() {
        let m3u8 = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE=\"en\",URI=\"sub-en.m3u8\"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Indonesian\",DEFAULT=NO,AUTOSELECT=YES,FORCED=YES,LANGUAGE=\"id\",URI=\"sub-id.m3u8\"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"other\",NAME=\"English Alt\",LANGUAGE=\"en\",URI=\"sub-en-alt.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,SUBTITLES=\"subs\"
video.m3u8
";
        let Inspection::Master {
            qualities,
            subtitle_renditions,
            ..
        } = HlsAdapter.inspect(m3u8, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(qualities[0].subtitles_group_id.as_deref(), Some("subs"));
        assert_eq!(subtitle_renditions.len(), 3);
        assert!(subtitle_renditions[0].is_default);
        assert!(subtitle_renditions[1].forced);

        let chosen = select_subtitle_renditions(
            &subtitle_renditions,
            qualities[0].subtitles_group_id.as_deref(),
            &["en".into(), "id".into(), "EN".into()],
        );
        assert_eq!(chosen.len(), 2);
        assert_eq!(chosen[0].uri.as_deref(), Some("sub-en.m3u8"));
        assert_eq!(chosen[1].uri.as_deref(), Some("sub-id.m3u8"));
    }

    #[test]
    fn merge_webvtt_segments_deduplicates_headers_and_cues_and_shifts_clips() {
        let seg1 = "\u{feff}WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\nNOTE ignore me\n\n00:00:00.000 --> 00:00:02.000\nHello world\n\n00:00:02.000 --> 00:00:04.000\nOverlap line\n";
        let seg2 = "WEBVTT\n\n00:00:02.000 --> 00:00:04.000\nOverlap line\n\n00:04.000 --> 00:06.000 align:center\nSecond line\n";
        let merged = merge_webvtt_segments(&[seg1, seg2], 0.0, None);
        assert_eq!(merged.matches("WEBVTT").count(), 1);
        assert!(!merged.contains("X-TIMESTAMP-MAP"));
        assert!(!merged.contains("NOTE ignore me"));
        assert_eq!(merged.matches("Overlap line").count(), 1);
        assert!(merged.contains("00:00:04.000 --> 00:00:06.000 align:center\nSecond line"));

        let clipped = merge_webvtt_segments(&[seg1, seg2], 1.5, Some(5.0));
        assert!(clipped.contains("00:00:00.000 --> 00:00:00.500\nHello world"));
        assert!(clipped.contains("00:00:00.500 --> 00:00:02.500\nOverlap line"));
        assert!(clipped.contains("00:00:02.500 --> 00:00:03.500 align:center\nSecond line"));
    }

    fn make_ts_packets(count: usize) -> Vec<u8> {
        let mut out = vec![0u8; count * 188];
        for i in 0..count {
            let base = i * 188;
            out[base] = 0x47;
            out[base + 1] = 0x40;
            out[base + 2] = 0x11;
            out[base + 3] = 0x10 | ((i as u8) & 0x0F);
        }
        out
    }

    fn make_ftyp_box() -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&24u32.to_be_bytes());
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(b"isom");
        out.extend_from_slice(&512u32.to_be_bytes());
        out.extend_from_slice(b"isommp41");
        out
    }

    #[test]
    fn detect_segment_payload_offset_strips_image_disguised_mpegts_and_fmp4() {
        let ts = make_ts_packets(4);
        let mut bmp = b"BM".to_vec();
        bmp.resize(54, 0);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(64, 1);
        let mut gif = b"GIF89a".to_vec();
        gif.resize(32, 2);
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpeg.resize(48, 3);
        let mut webp = b"RIFF\x20\x00\x00\x00WEBP".to_vec();
        webp.resize(40, 4);
        let arbitrary = vec![0xAA; 17];

        for prefix in [bmp.as_slice(), png.as_slice(), gif.as_slice(), jpeg.as_slice(), webp.as_slice(), arbitrary.as_slice()] {
            let mut disguised = prefix.to_vec();
            disguised.extend_from_slice(&ts);
            let res = detect_segment_payload_offset(&disguised, disguised.len() as u64, false);
            assert_eq!(res, (prefix.len(), SegmentFormat::MpegTs));
        }

        // 2-packet BMP-disguised MPEG-TS (exact 188-byte remainder)
        let mut two_pkt = bmp.clone();
        two_pkt.extend_from_slice(&make_ts_packets(2));
        assert_eq!(
            detect_segment_payload_offset(&two_pkt, two_pkt.len() as u64, false),
            (bmp.len(), SegmentFormat::MpegTs)
        );

        // BMP prefix before fMP4 ftyp box
        let mut disguised_fmp4 = bmp.clone();
        disguised_fmp4.extend_from_slice(&make_ftyp_box());
        assert_eq!(
            detect_segment_payload_offset(&disguised_fmp4, disguised_fmp4.len() as u64, true),
            (bmp.len(), SegmentFormat::Fmp4)
        );
        assert_eq!(
            detect_segment_payload_offset(&disguised_fmp4, disguised_fmp4.len() as u64, false),
            (bmp.len(), SegmentFormat::Fmp4)
        );
    }

    #[test]
    fn detect_segment_payload_offset_preserves_valid_ts_m2ts_fmp4_and_packed_audio() {
        let ts = make_ts_packets(4);
        assert_eq!(
            detect_segment_payload_offset(&ts, ts.len() as u64, false),
            (0, SegmentFormat::MpegTs)
        );

        let mut m2ts = vec![0u8; 192 * 3];
        for i in 0..3 {
            let base = i * 192 + 4;
            m2ts[base] = 0x47;
            m2ts[base + 1] = 0x40;
            m2ts[base + 2] = 0x11;
            m2ts[base + 3] = 0x10;
        }
        assert_eq!(
            detect_segment_payload_offset(&m2ts, m2ts.len() as u64, false),
            (0, SegmentFormat::MpegTs)
        );

        let fmp4 = make_ftyp_box();
        assert_eq!(
            detect_segment_payload_offset(&fmp4, fmp4.len() as u64, true),
            (0, SegmentFormat::Fmp4)
        );
        assert_eq!(
            detect_segment_payload_offset(&fmp4, fmp4.len() as u64, false),
            (0, SegmentFormat::Fmp4)
        );

        let id3 = b"ID3\x04\x00\x00\x00\x00\x00\x10extra-audio-bytes";
        assert_eq!(
            detect_segment_payload_offset(id3, id3.len() as u64, false),
            (0, SegmentFormat::Other)
        );

        let adts = &[0xFF, 0xF1, 0x50, 0x80, 0x02, 0x1F, 0xFC, 0x00];
        assert_eq!(
            detect_segment_payload_offset(adts, adts.len() as u64, false),
            (0, SegmentFormat::Other)
        );

        let mp3 = &[0xFF, 0xFB, 0x90, 0x64, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(
            detect_segment_payload_offset(mp3, mp3.len() as u64, false),
            (0, SegmentFormat::Other)
        );
    }

    #[test]
    fn parse_ffmpeg_progress_micros_handles_valid_and_na_values() {
        assert_eq!(parse_ffmpeg_progress_micros("out_time_us=1250000"), Some(1_250_000));
        assert_eq!(parse_ffmpeg_progress_micros("out_time_ms=2500000"), Some(2_500_000));
        assert_eq!(parse_ffmpeg_progress_micros("out_time_us=N/A"), None);
        assert_eq!(parse_ffmpeg_progress_micros("out_time_us=-50"), None);
        assert_eq!(parse_ffmpeg_progress_micros("frame=120"), None);
    }

    #[test]
    fn host_rate_controller_deduplicates_wave_halves_concurrency_and_recovers() {
        let controller = HostRateController::new(8);
        assert_eq!(controller.max_concurrency(), 8);
        assert_eq!(controller.effective_limit(), 8);

        // Multiple workers reporting 429 in the same wave halve concurrency only once (8 -> 4).
        let delay1 = controller.record_rate_limit(Some(Duration::from_secs(2)));
        assert!(delay1 >= Duration::from_millis(1900));
        assert_eq!(controller.effective_limit(), 4);
        let delay2 = controller.record_rate_limit(Some(Duration::from_secs(1)));
        assert!(delay2 >= Duration::from_millis(1800));
        assert_eq!(controller.effective_limit(), 4);

        // 12 consecutive successes step effective_limit back up (4 -> 5).
        for _ in 0..RATE_LIMIT_RECOVERY_STEP_SUCCESSES {
            controller.record_success();
        }
        assert_eq!(controller.effective_limit(), 5);

        // Retry-After header parsing handles integer, float, clamping, and invalid values.
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "5".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(5)));
        headers.insert(reqwest::header::RETRY_AFTER, "999".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(RATE_LIMIT_MAX_RETRY_AFTER));
        headers.insert(reqwest::header::RETRY_AFTER, "invalid".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), None);
    }

    #[test]
    fn hls_quality_selector_handles_batch_height_presets_and_media_playlists() {
        let master = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n360p.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720\n720p.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\n1080p.m3u8\n";
        let ctx = context();

        let plan_720 = HlsAdapter.download(master, Some("web-h720"), &ctx).unwrap();
        assert_eq!(plan_720.selected_quality.as_ref().unwrap().height, Some(720));

        let plan_1080 = HlsAdapter.download(master, Some("web-h1080"), &ctx).unwrap();
        assert_eq!(plan_1080.selected_quality.as_ref().unwrap().height, Some(1080));

        // Height cap below lowest variant falls back to lowest available variant cleanly.
        let plan_240 = HlsAdapter.download(master, Some("web-h240"), &ctx).unwrap();
        assert_eq!(plan_240.selected_quality.as_ref().unwrap().height, Some(360));

        // Single media playlist accepts shared batch presets (web-h720 / web-best) cleanly.
        let media = "#EXTM3U\n#EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
        assert!(HlsAdapter.download(media, Some("web-h720"), &ctx).is_ok());
        assert!(HlsAdapter.download(media, Some("web-best"), &ctx).is_ok());
        assert_eq!(
            HlsAdapter.download(media, Some("99"), &ctx),
            Err(HlsError::NoSelectableQuality)
        );
    }

    #[test]
    fn headers_for_url_preserves_origin_headers_and_only_shares_user_agent_cross_origin() {
        let mut origin_map = HeaderMap::new();
        origin_map.insert(USER_AGENT, HeaderValue::from_static("Mozilla/5.0 CustomEdge/131.0"));
        origin_map.insert(
            reqwest::header::REFERER,
            HeaderValue::from_static("https://player.example.com/"),
        );
        origin_map.insert(reqwest::header::COOKIE, HeaderValue::from_static("sid=xyz"));

        let mut by_origin = HashMap::new();
        by_origin.insert("https://cdn1.example.com".to_owned(), origin_map);

        let exact = headers_for_url("https://cdn1.example.com/seg-1.ts", &by_origin);
        assert_eq!(
            exact.get(USER_AGENT).and_then(|v| v.to_str().ok()),
            Some("Mozilla/5.0 CustomEdge/131.0")
        );
        assert_eq!(
            exact
                .get(reqwest::header::REFERER)
                .and_then(|v| v.to_str().ok()),
            Some("https://player.example.com/")
        );
        assert_eq!(
            exact
                .get(reqwest::header::COOKIE)
                .and_then(|v| v.to_str().ok()),
            Some("sid=xyz")
        );

        let cross = headers_for_url("https://cdn2.example.com/seg-1.ts", &by_origin);
        assert_eq!(
            cross.get(USER_AGENT).and_then(|v| v.to_str().ok()),
            Some("Mozilla/5.0 CustomEdge/131.0")
        );
        assert!(cross.get(reqwest::header::COOKIE).is_none());
        assert!(cross.get(reqwest::header::REFERER).is_none());

        let empty = headers_for_url("https://cdn1.example.com/seg-1.ts", &HashMap::new());
        assert_eq!(
            empty.get(USER_AGENT).and_then(|v| v.to_str().ok()),
            Some(DEFAULT_USER_AGENT)
        );
    }

    #[test]
    fn fetch_text_sends_browser_user_agent_and_defaults_to_browser_ua() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let url = format!("{origin}/index.m3u8");

        let server = std::thread::spawn(move || {
            let expected_uas = ["Mozilla/5.0 CustomEdge/131.0", DEFAULT_USER_AGENT];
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
                assert!(
                    !actual_ua.contains("IntClip Rust Engine"),
                    "unexpected default engine UA: {actual_ua}"
                );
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

        let client = make_client(&context()).unwrap();
        let mut origin_headers = HeaderMap::new();
        origin_headers.insert(
            USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 CustomEdge/131.0"),
        );
        let mut by_origin = HashMap::new();
        by_origin.insert(origin, origin_headers);

        let text1 = fetch_text(&client, &url, &by_origin, None).unwrap();
        assert!(text1.contains("#EXTM3U"));

        let text2 = fetch_text(&client, &url, &HashMap::new(), None).unwrap();
        assert!(text2.contains("#EXTM3U"));

        server.join().unwrap();
    }

    #[test]
    fn headers_for_hls_request_propagates_non_credential_headers_from_playlist_origin_only() {
        let mut playlist_headers = HeaderMap::new();
        playlist_headers.insert(REFERER, HeaderValue::from_static("https://z4.idlixku.com/"));
        playlist_headers.insert(ORIGIN, HeaderValue::from_static("https://z4.idlixku.com"));
        playlist_headers.insert(
            USER_AGENT,
            HeaderValue::from_static("Mozilla/5.0 CustomBrowser/158.0"),
        );
        playlist_headers.insert(
            reqwest::header::COOKIE,
            HeaderValue::from_static("session=secret"),
        );
        playlist_headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer topsecret"),
        );
        let mut by_origin = HashMap::new();
        by_origin.insert("https://e2e.majorplay.net".to_owned(), playlist_headers);

        let segment_headers = headers_for_hls_request(
            "https://g1.aspireheightsacademy.digital/v/z1/photo-1.jpg",
            Some("https://e2e.majorplay.net"),
            &by_origin,
        );
        assert_eq!(
            segment_headers.get(REFERER).and_then(|v| v.to_str().ok()),
            Some("https://z4.idlixku.com/")
        );
        assert_eq!(
            segment_headers.get(ORIGIN).and_then(|v| v.to_str().ok()),
            Some("https://z4.idlixku.com")
        );
        assert_eq!(
            segment_headers.get(USER_AGENT).and_then(|v| v.to_str().ok()),
            Some("Mozilla/5.0 CustomBrowser/158.0")
        );
        assert!(segment_headers.get(reqwest::header::COOKIE).is_none());
        assert!(segment_headers.get(reqwest::header::AUTHORIZATION).is_none());
    }

    #[test]
    fn with_inherited_query_preserves_existing_query_and_appends_parent_query_when_missing() {
        let parent = "https://e2e.majorplay.net/v/z1/config.json?t=abc123&pm=browser";
        assert_eq!(
            with_inherited_query("https://g1.cdn.example/v/z1/photo-1.jpg", parent).as_deref(),
            Some("https://g1.cdn.example/v/z1/photo-1.jpg?t=abc123&pm=browser")
        );
        assert_eq!(
            with_inherited_query(
                "https://g1.cdn.example/v/z1/photo-1.jpg?t=already_signed",
                parent
            ),
            None
        );
        assert_eq!(
            with_inherited_query(
                "https://g1.cdn.example/v/z1/photo-1.jpg",
                "https://e2e.majorplay.net/v/z1/config.json"
            ),
            None
        );
    }

    #[test]
    fn extract_auth_reason_and_format_status_error_handles_header_and_rate_limit_detection() {
        let mut hdrs = HeaderMap::new();
        hdrs.insert("x-auth-reason", HeaderValue::from_static("  rate_limited!@# \t "));
        let reason = extract_auth_reason(&hdrs);
        assert_eq!(reason.as_deref(), Some("rate_limited"));
        assert_eq!(
            format_http_status_error(reqwest::StatusCode::UNAUTHORIZED, reason.as_deref()),
            "HTTP request failed (status 401, reason: rate_limited)."
        );
        assert_eq!(
            format_http_status_error(reqwest::StatusCode::NOT_FOUND, None),
            "HTTP request failed (status 404)."
        );

        let long_reason = "a".repeat(80);
        let mut long_hdrs = HeaderMap::new();
        long_hdrs.insert("x-auth-reason", HeaderValue::from_str(&long_reason).unwrap());
        assert_eq!(extract_auth_reason(&long_hdrs).unwrap().len(), 64);

        assert!(is_rate_limit_response(
            reqwest::StatusCode::UNAUTHORIZED,
            None,
            Some("rate_limited")
        ));
        assert!(is_rate_limit_response(
            reqwest::StatusCode::UNAUTHORIZED,
            Some(Duration::from_secs(2)),
            None
        ));
        assert!(!is_rate_limit_response(
            reqwest::StatusCode::UNAUTHORIZED,
            None,
            Some("token_expired")
        ));
        assert!(!is_rate_limit_response(
            reqwest::StatusCode::UNAUTHORIZED,
            None,
            Some("missing_token")
        ));
    }

    #[test]
    fn parses_master_audio_renditions_with_metadata_and_selects_multiple_tracks() {
        let master = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",CHANNELS=\"2\",DEFAULT=YES,AUTOSELECT=YES,URI=\"aud_en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Japanese\",LANGUAGE=\"ja\",CHANNELS=\"6\",DEFAULT=NO,AUTOSELECT=YES,URI=\"aud_ja.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Spanish\",LANGUAGE=\"es\",DEFAULT=NO,AUTOSELECT=NO,URI=\"aud_es.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=1280x720,AUDIO=\"aud\"
video.m3u8
";
        let Inspection::Master {
            qualities,
            audio_renditions,
            ..
        } = parse_playlist(master).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(audio_renditions.len(), 3);
        assert_eq!(audio_renditions[0].display_label(), "English");
        assert_eq!(audio_renditions[1].display_label(), "Japanese (5.1)");
        assert_eq!(audio_renditions[0].track_id(0), "aud-0-en");
        assert_eq!(audio_renditions[1].track_id(1), "aud-1-ja");

        let default_only = select_audio_renditions(
            &audio_renditions,
            qualities[0].audio_group_id.as_deref(),
            &[],
        );
        assert_eq!(default_only.len(), 1);
        assert_eq!(default_only[0].effective_lang(), "en");

        let multi = select_audio_renditions(
            &audio_renditions,
            qualities[0].audio_group_id.as_deref(),
            &["aud-1-ja".into(), "en".into(), "aud-1-ja".into()],
        );
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].effective_lang(), "ja");
        assert_eq!(multi[1].effective_lang(), "en");
    }
}
