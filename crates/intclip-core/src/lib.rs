use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const JOB_SCHEMA_VERSION: u32 = 1;
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 2;
pub const MIN_MAX_CONCURRENT_JOBS: usize = 1;
pub const MAX_MAX_CONCURRENT_JOBS: usize = 6;
pub const DEFAULT_SPEED_LIMIT_KBPS: u64 = 0;
pub const MAX_SPEED_LIMIT_KBPS: u64 = 1_000_000;
pub const DEFAULT_FILENAME_TEMPLATE: &str = "{title}";
pub const ALLOWED_FILENAME_TEMPLATES: &[&str] = &[
    "{title}",
    "{title} [{quality}]",
    "{title} - {quality}",
    "{title} ({date})",
    "{title} [{clip}]",
    "{title} [{quality}] [{clip}]",
];

fn default_max_concurrent_jobs() -> usize {
    DEFAULT_MAX_CONCURRENT_JOBS
}

fn default_filename_template() -> String {
    DEFAULT_FILENAME_TEMPLATE.to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    #[default]
    Mp4,
    M4a,
    Mp3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubtitleMode {
    #[default]
    None,
    SidecarSrt,
    SidecarVtt,
    EmbedMp4,
}

impl SubtitleMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SidecarSrt => "sidecar-srt",
            Self::SidecarVtt => "sidecar-vtt",
            Self::EmbedMp4 => "embed-mp4",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(Self::None),
            "sidecar-srt" => Ok(Self::SidecarSrt),
            "sidecar-vtt" => Ok(Self::SidecarVtt),
            "embed-mp4" => Ok(Self::EmbedMp4),
            other => Err(format!("Unsupported subtitle mode: {other}.")),
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const fn requires_ffmpeg(self) -> bool {
        matches!(self, Self::SidecarSrt | Self::EmbedMp4)
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::SidecarSrt => "Sidecar SRT",
            Self::SidecarVtt => "Sidecar VTT",
            Self::EmbedMp4 => "Embed MP4",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleOptions {
    pub mode: SubtitleMode,
    #[serde(default)]
    pub languages: Vec<String>,
}

impl SubtitleOptions {
    pub fn is_active(&self) -> bool {
        self.mode.is_active() && !self.languages.is_empty()
    }

    pub fn effective_for(&self, output_format: OutputFormat) -> Option<Self> {
        if output_format.is_audio_only() || !self.is_active() {
            None
        } else {
            Some(self.clone())
        }
    }

    pub fn display_label(&self) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        Some(format!("{} · {}", self.mode.display_name(), self.languages.join(", ")))
    }
}

pub fn normalize_subtitle_languages(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > 24
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!("Invalid subtitle language code: {trimmed}."));
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_owned());
            if out.len() > 16 {
                return Err("Too many subtitle languages selected (max 16).".to_owned());
            }
        }
    }
    Ok(out)
}

pub fn to_iso639_2_language(lang: &str) -> String {
    let primary = lang
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let mapped = match primary.as_str() {
        "en" => "eng",
        "id" => "ind",
        "ja" => "jpn",
        "ko" => "kor",
        "zh" => "zho",
        "es" => "spa",
        "fr" => "fra",
        "de" => "deu",
        "pt" => "por",
        "ru" => "rus",
        "ar" => "ara",
        "it" => "ita",
        "th" => "tha",
        "vi" => "vie",
        "hi" => "hin",
        "nl" => "nld",
        "pl" => "pol",
        "tr" => "tur",
        "sv" => "swe",
        "ms" => "msa",
        "fil" | "tl" => "tgl",
        other if other.len() == 3 && other.bytes().all(|b| b.is_ascii_lowercase()) => other,
        _ => "und",
    };
    mapped.to_owned()
}

impl OutputFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::M4a => "m4a",
            Self::Mp3 => "mp3",
        }
    }

    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::M4a => "audio/mp4",
            Self::Mp3 => "audio/mpeg",
        }
    }

    pub const fn is_audio_only(self) -> bool {
        matches!(self, Self::M4a | Self::Mp3)
    }

    pub fn from_quality_id(quality_id: Option<&str>) -> Self {
        match quality_id {
            Some("audio-m4a") => Self::M4a,
            Some("audio-mp3") => Self::Mp3,
            _ => Self::Mp4,
        }
    }

    pub fn from_file_name(file_name: &str) -> Self {
        let lower = file_name.trim().to_ascii_lowercase();
        if lower.ends_with(".m4a") {
            Self::M4a
        } else if lower.ends_with(".mp3") {
            Self::Mp3
        } else {
            Self::Mp4
        }
    }
}

pub fn is_valid_filename_template(template: &str) -> bool {
    ALLOWED_FILENAME_TEMPLATES.contains(&template.trim())
}

fn strip_known_media_ext(raw: &str) -> &str {
    const EXTS: &[&str] = &[".mp4", ".m4a", ".mp3", ".webm", ".mkv", ".ts", ".m3u8"];
    let lower = raw.to_ascii_lowercase();
    for ext in EXTS {
        if lower.ends_with(ext) && raw.len() > ext.len() {
            return &raw[..raw.len() - ext.len()];
        }
    }
    raw
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn sanitize_filename_stem(raw: &str) -> String {
    let stripped = strip_known_media_ext(raw.trim());
    let replaced: String = stripped
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let collapsed = replaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim().trim_matches('.').trim();
    let truncated: String = trimmed.chars().take(100).collect();
    let final_stem = truncated.trim().trim_end_matches('.').trim();
    if final_stem.is_empty() {
        "hls-video".into()
    } else if is_windows_reserved_name(final_stem) {
        format!("_{final_stem}")
    } else {
        final_stem.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipRange {
    pub start_seconds: Option<f64>,
    pub end_seconds: Option<f64>,
    #[serde(default)]
    pub accurate: bool,
}

impl ClipRange {
    pub fn is_active(&self) -> bool {
        self.end_seconds.is_some() || self.start_seconds.is_some_and(|s| s > 0.0)
    }

    pub fn validate(&self, known_duration_seconds: Option<f64>) -> Result<Option<Self>, String> {
        let mut start = match self.start_seconds {
            Some(s) => {
                if !s.is_finite() || s < 0.0 {
                    return Err("Clip start time must be a non-negative number.".into());
                }
                Some(s)
            }
            None => None,
        };
        let mut end = match self.end_seconds {
            Some(e) => {
                if !e.is_finite() || e <= 0.0 {
                    return Err("Clip end time must be greater than 0.".into());
                }
                Some(e)
            }
            None => None,
        };
        if let (Some(s), Some(e)) = (start, end) {
            if s >= e {
                return Err("Clip start time must be less than end time.".into());
            }
        }
        if let Some(dur) = known_duration_seconds.filter(|d| d.is_finite() && *d > 0.0) {
            if start.is_some_and(|s| s >= dur) {
                return Err("Clip start time exceeds media duration.".into());
            }
            if let Some(e) = end {
                if e > dur {
                    end = Some(dur);
                }
            }
            if let (Some(s), Some(e)) = (start, end) {
                if s >= e {
                    return Err("Clip start time must be less than end time.".into());
                }
            }
        }
        if start == Some(0.0) && end.is_none() {
            start = None;
        }
        let normalized = Self {
            start_seconds: start,
            end_seconds: end,
            accurate: self.accurate,
        };
        if !normalized.is_active() {
            return Ok(None);
        }
        Ok(Some(normalized))
    }

    pub fn display_label(&self) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let start_label = format_timestamp_hms(self.start_seconds.unwrap_or(0.0));
        let end_label = self
            .end_seconds
            .map(format_timestamp_hms)
            .unwrap_or_else(|| "end".to_owned());
        Some(format!("{start_label} – {end_label}"))
    }

    pub fn filename_token(&self) -> Option<String> {
        format_clip_filename_token(self.start_seconds, self.end_seconds)
    }

    pub fn ytdlp_section(&self) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let start_s = format_ytdlp_timestamp(self.start_seconds.unwrap_or(0.0));
        let end_s = self
            .end_seconds
            .map(format_ytdlp_timestamp)
            .unwrap_or_else(|| "inf".to_owned());
        Some(format!("*{start_s}-{end_s}"))
    }
}

pub fn parse_timestamp_seconds(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Timestamp cannot be empty.".into());
    }
    if trimmed.starts_with('-') {
        return Err("Timestamp must be non-negative.".into());
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err("Invalid timestamp format. Use SS, MM:SS, or HH:MM:SS.".into());
    }
    let parse_sec = |s: &str| -> Result<f64, String> {
        let v = s
            .trim()
            .parse::<f64>()
            .map_err(|_| "Invalid timestamp number.".to_owned())?;
        if !v.is_finite() || v < 0.0 {
            return Err("Timestamp must be a non-negative number.".into());
        }
        Ok(v)
    };
    let parse_int = |s: &str| -> Result<u64, String> {
        let t = s.trim();
        if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
            return Err("Invalid timestamp component.".into());
        }
        t.parse::<u64>()
            .map_err(|_| "Invalid timestamp component.".to_owned())
    };
    match parts.len() {
        1 => parse_sec(parts[0]),
        2 => {
            let mins = parse_int(parts[0])?;
            let secs = parse_sec(parts[1])?;
            if secs >= 60.0 {
                return Err("Seconds must be less than 60 in MM:SS format.".into());
            }
            Ok((mins as f64) * 60.0 + secs)
        }
        3 => {
            let hours = parse_int(parts[0])?;
            let mins = parse_int(parts[1])?;
            let secs = parse_sec(parts[2])?;
            if mins >= 60 || secs >= 60.0 {
                return Err("Minutes and seconds must be less than 60 in HH:MM:SS format.".into());
            }
            Ok((hours as f64) * 3600.0 + (mins as f64) * 60.0 + secs)
        }
        _ => unreachable!(),
    }
}

fn split_hms_millis(seconds: f64) -> (u64, u64, u64, u64) {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_sec = total_ms / 1000;
    let s = total_sec % 60;
    let total_min = total_sec / 60;
    let m = total_min % 60;
    let h = total_min / 60;
    (h, m, s, ms)
}

fn format_ms_suffix(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let s = format!("{ms:03}");
    let trimmed = s.trim_end_matches('0');
    format!(".{trimmed}")
}

pub fn format_timestamp_hms(seconds: f64) -> String {
    let (h, m, s, ms) = split_hms_millis(seconds);
    let frac = format_ms_suffix(ms);
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}{frac}")
    } else {
        format!("{m:02}:{s:02}{frac}")
    }
}

pub fn format_ytdlp_timestamp(seconds: f64) -> String {
    let (h, m, s, ms) = split_hms_millis(seconds);
    let frac = format_ms_suffix(ms);
    format!("{h:02}:{m:02}:{s:02}{frac}")
}

fn format_clip_part_token(seconds: f64) -> String {
    let (h, m, s, _ms) = split_hms_millis(seconds);
    if h > 0 {
        format!("{h:02}h{m:02}m{s:02}s")
    } else {
        format!("{m:02}m{s:02}s")
    }
}

pub fn format_clip_filename_token(start: Option<f64>, end: Option<f64>) -> Option<String> {
    let active = end.is_some() || start.is_some_and(|s| s > 0.0);
    if !active {
        return None;
    }
    let start_tok = format_clip_part_token(start.unwrap_or(0.0));
    let end_tok = end
        .map(format_clip_part_token)
        .unwrap_or_else(|| "end".to_owned());
    Some(format!("{start_tok}-{end_tok}"))
}

pub fn render_filename_template(
    template: &str,
    title: &str,
    quality: Option<&str>,
    date: Option<&str>,
) -> String {
    render_filename_template_with_clip(template, title, quality, date, None)
}

pub fn render_filename_template_with_clip(
    template: &str,
    title: &str,
    quality: Option<&str>,
    date: Option<&str>,
    clip: Option<&str>,
) -> String {
    let safe_tpl = if is_valid_filename_template(template) {
        template.trim()
    } else {
        DEFAULT_FILENAME_TEMPLATE
    };
    let clean_title = sanitize_filename_stem(title);
    let clean_quality = quality
        .map(|q| q.trim())
        .filter(|q| !q.is_empty())
        .unwrap_or("");
    let clean_date = date
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())
        .unwrap_or("");
    let clean_clip = clip
        .map(|c| c.trim())
        .filter(|c| !c.is_empty())
        .unwrap_or("");

    let mut rendered = safe_tpl
        .replace("{title}", &clean_title)
        .replace("{quality}", clean_quality)
        .replace("{date}", clean_date)
        .replace("{clip}", clean_clip);

    // Clean up empty token wrappers when optional metadata is unavailable.
    rendered = rendered
        .replace("[]", "")
        .replace("()", "")
        .replace("  ", " ");
    let mut trimmed = rendered.trim().to_owned();
    while trimmed.ends_with(" -") || trimmed.ends_with('-') {
        trimmed.pop();
        trimmed = trimmed.trim_end().to_owned();
    }
    sanitize_filename_stem(&trimmed)
}

pub fn unique_output_path(
    dir: &Path,
    stem: &str,
    ext: &str,
    reserved_lower: &HashSet<String>,
) -> PathBuf {
    let safe_stem = sanitize_filename_stem(stem);
    let safe_ext = ext.trim().trim_start_matches('.');
    let first = format!("{safe_stem}.{safe_ext}");
    if !reserved_lower.contains(&first.to_ascii_lowercase()) && !dir.join(&first).exists() {
        return dir.join(first);
    }
    for index in 1..=10_000u32 {
        let candidate = format!("{safe_stem} ({index}).{safe_ext}");
        if !reserved_lower.contains(&candidate.to_ascii_lowercase())
            && !dir.join(&candidate).exists()
        {
            return dir.join(candidate);
        }
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    dir.join(format!("{safe_stem} ({nonce}).{safe_ext}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    DownloadingPlaylist,
    DownloadingSegments,
    Merging,
    Remuxing,
    Paused,
    Completed,
    Error,
    Cancelled,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Error | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::DownloadingPlaylist
                | Self::DownloadingSegments
                | Self::Merging
                | Self::Remuxing
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::DownloadingPlaylist => "downloading_playlist",
            Self::DownloadingSegments => "downloading_segments",
            Self::Merging => "merging",
            Self::Remuxing => "remuxing",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkRoute {
    Direct,
    Proxy,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RoutingConfig {
    pub route: NetworkRoute,
    /// In-memory only. Do not serialize this value or include it in job metadata.
    pub proxy_url: Option<String>,
}

impl RoutingConfig {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.route == NetworkRoute::Proxy && self.proxy_url.as_deref().is_none_or(str::is_empty)
        {
            return Err(CoreError::ProxyUnavailable);
        }
        Ok(())
    }
}

impl std::fmt::Debug for RoutingConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoutingConfig")
            .field("route", &self.route)
            .field("proxy_url", &self.proxy_url.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub concurrency: usize,
    pub output_dir: Option<String>,
    pub route: NetworkRoute,
    #[serde(default = "default_max_concurrent_jobs")]
    pub max_concurrent_jobs: usize,
    #[serde(default)]
    pub speed_limit_kbps: u64,
    #[serde(default = "default_filename_template")]
    pub filename_template: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            concurrency: 8,
            output_dir: None,
            route: NetworkRoute::Direct,
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_JOBS,
            speed_limit_kbps: DEFAULT_SPEED_LIMIT_KBPS,
            filename_template: DEFAULT_FILENAME_TEMPLATE.to_owned(),
        }
    }
}

/// Deterministic FIFO scheduler enforcing max concurrent active runs
/// while preventing overlapping runs for the same job ID.
#[derive(Debug, Clone)]
pub struct FifoQueue {
    max_concurrent: usize,
    active_runs: HashMap<u64, String>,
    pending: VecDeque<(String, u64)>,
}

impl FifoQueue {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS),
            active_runs: HashMap::new(),
            pending: VecDeque::new(),
        }
    }

    pub fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    pub fn set_max_concurrent(&mut self, max_concurrent: usize) {
        self.max_concurrent = max_concurrent.clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS);
    }

    pub fn enqueue(&mut self, job_id: impl Into<String>, run_id: u64) {
        self.pending.push_back((job_id.into(), run_id));
    }

    pub fn next_dispatchable(&mut self) -> Option<(String, u64)> {
        if self.active_runs.len() >= self.max_concurrent {
            return None;
        }
        let pos = self
            .pending
            .iter()
            .position(|(job_id, _)| !self.is_active_job(job_id))?;
        let (job_id, run_id) = self.pending.remove(pos)?;
        self.active_runs.insert(run_id, job_id.clone());
        Some((job_id, run_id))
    }

    pub fn finish(&mut self, run_id: u64) -> Option<String> {
        self.active_runs.remove(&run_id)
    }

    pub fn cancel_queued(&mut self, job_id: &str) -> Vec<u64> {
        let mut removed = Vec::new();
        self.pending.retain(|(id, run_id)| {
            if id == job_id {
                removed.push(*run_id);
                false
            } else {
                true
            }
        });
        removed
    }

    pub fn active_count(&self) -> usize {
        self.active_runs.len()
    }

    pub fn queued_count(&self) -> usize {
        self.pending.len()
    }

    pub fn is_active_job(&self, job_id: &str) -> bool {
        self.active_runs.values().any(|active_id| active_id == job_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationContext {
    pub routing: RoutingConfig,
    pub concurrency: usize,
}

/// A source-specific implementation behind the shared engine job contract.
pub trait SourceAdapter {
    type Inspection;
    type Preview;
    type DownloadPlan;
    type Error;

    fn source_type(&self) -> &'static str;
    fn inspect(
        &self,
        source: &str,
        context: &OperationContext,
    ) -> Result<Self::Inspection, Self::Error>;
    fn preview(
        &self,
        source: &str,
        context: &OperationContext,
    ) -> Result<Self::Preview, Self::Error>;
    fn download(
        &self,
        source: &str,
        selected_option: Option<&str>,
        context: &OperationContext,
    ) -> Result<Self::DownloadPlan, Self::Error>;
}

impl OperationContext {
    pub fn validate(&self) -> Result<(), CoreError> {
        self.routing.validate()?;
        if !(1..=32).contains(&self.concurrency) {
            return Err(CoreError::InvalidConcurrency(self.concurrency));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputReference {
    pub path: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub schema_version: u32,
    pub id: String,
    pub source_type: String,
    pub status: JobStatus,
    pub phase: String,
    pub progress: u8,
    pub file_name: String,
    #[serde(rename = "createdAt")]
    pub created_at_ms: u64,
    #[serde(rename = "updatedAt")]
    pub updated_at_ms: u64,
    #[serde(rename = "startedAt")]
    pub started_at_ms: Option<u64>,
    #[serde(rename = "finishedAt")]
    pub finished_at_ms: Option<u64>,
    pub speed_bytes_per_sec: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub downloaded_bytes: u64,
    pub error: Option<String>,
    pub output: Option<OutputReference>,
    pub completed_segments: Option<u64>,
    pub total_segments: Option<u64>,
}

impl Job {
    pub fn new(
        id: impl Into<String>,
        source_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        let now = now_ms();
        Self {
            schema_version: JOB_SCHEMA_VERSION,
            id: id.into(),
            source_type: source_type.into(),
            status: JobStatus::Queued,
            phase: "queued".into(),
            progress: 0,
            file_name: file_name.into(),
            created_at_ms: now,
            updated_at_ms: now,
            started_at_ms: None,
            finished_at_ms: None,
            speed_bytes_per_sec: None,
            elapsed_ms: None,
            downloaded_bytes: 0,
            error: None,
            output: None,
            completed_segments: None,
            total_segments: None,
        }
    }

    pub fn transition(&mut self, next: JobStatus) -> Result<(), CoreError> {
        let prev = self.status;
        let allowed = matches!(
            (prev, next),
            (
                JobStatus::Queued,
                JobStatus::DownloadingPlaylist
                    | JobStatus::Paused
                    | JobStatus::Cancelled
                    | JobStatus::Error
            ) | (
                JobStatus::DownloadingPlaylist,
                JobStatus::DownloadingSegments
                    | JobStatus::Paused
                    | JobStatus::Cancelled
                    | JobStatus::Error
            ) | (
                JobStatus::DownloadingSegments,
                JobStatus::Merging
                    | JobStatus::Paused
                    | JobStatus::Cancelled
                    | JobStatus::Error
            ) | (
                JobStatus::Merging,
                JobStatus::Remuxing
                    | JobStatus::Paused
                    | JobStatus::Cancelled
                    | JobStatus::Error
            ) | (
                JobStatus::Remuxing,
                JobStatus::Completed
                    | JobStatus::Paused
                    | JobStatus::Cancelled
                    | JobStatus::Error
            ) | (
                JobStatus::Paused,
                JobStatus::Queued | JobStatus::Cancelled | JobStatus::Error
            )
        );
        if !allowed {
            return Err(CoreError::InvalidTransition {
                from: prev,
                to: next,
            });
        }
        self.status = next;
        self.phase = next.as_str().to_owned();
        let now = now_ms();
        self.updated_at_ms = now;
        if self.started_at_ms.is_none()
            && !matches!(next, JobStatus::Cancelled | JobStatus::Paused | JobStatus::Queued)
        {
            self.started_at_ms = Some(now);
        }
        if next == JobStatus::Paused || (prev == JobStatus::Paused && next == JobStatus::Queued) {
            self.speed_bytes_per_sec = None;
            self.error = None;
        }
        if next.is_terminal() {
            self.finished_at_ms = Some(now);
        }
        if next == JobStatus::Completed {
            self.progress = 100;
        }
        Ok(())
    }

    pub fn requeue(&mut self) -> Result<(), CoreError> {
        if !matches!(self.status, JobStatus::Error | JobStatus::Cancelled) {
            return Err(CoreError::InvalidTransition {
                from: self.status,
                to: JobStatus::Queued,
            });
        }
        self.status = JobStatus::Queued;
        self.phase = JobStatus::Queued.as_str().to_owned();
        self.progress = 0;
        self.started_at_ms = None;
        self.finished_at_ms = None;
        self.speed_bytes_per_sec = None;
        self.elapsed_ms = None;
        self.downloaded_bytes = 0;
        self.error = None;
        self.output = None;
        self.completed_segments = None;
        self.total_segments = None;
        self.updated_at_ms = now_ms();
        Ok(())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    ProxyUnavailable,
    InvalidConcurrency(usize),
    InvalidTransition { from: JobStatus, to: JobStatus },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_transitions_follow_common_lifecycle() {
        let mut job = Job::new("job-1", "hls", "clip.mp4");
        job.transition(JobStatus::DownloadingPlaylist).unwrap();
        job.transition(JobStatus::DownloadingSegments).unwrap();
        job.transition(JobStatus::Merging).unwrap();
        job.transition(JobStatus::Remuxing).unwrap();
        job.transition(JobStatus::Completed).unwrap();
        assert_eq!(job.progress, 100);
        assert!(job.finished_at_ms.is_some());
    }

    #[test]
    fn lifecycle_rejects_invalid_transition() {
        let mut job = Job::new("job-1", "hls", "clip.mp4");
        assert!(matches!(
            job.transition(JobStatus::Completed),
            Err(CoreError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn proxy_selection_fails_closed_without_configuration() {
        let config = RoutingConfig {
            route: NetworkRoute::Proxy,
            proxy_url: None,
        };
        assert_eq!(config.validate(), Err(CoreError::ProxyUnavailable));
    }

    #[test]
    fn job_serializes_with_the_documented_camel_case_contract() {
        let job = Job::new("job-1", "hls", "clip.mp4");
        let value = serde_json::to_value(job).unwrap();
        assert_eq!(value["schemaVersion"], JOB_SCHEMA_VERSION);
        assert_eq!(value["sourceType"], "hls");
        assert_eq!(value["status"], "queued");
        assert_eq!(value["fileName"], "clip.mp4");
        assert!(value.get("createdAt").is_some());
        assert!(value.get("updatedAt").is_some());
        assert_eq!(value["startedAt"], serde_json::Value::Null);
        assert_eq!(value["finishedAt"], serde_json::Value::Null);
        assert!(value.get("createdAtMs").is_none());
        assert!(value.get("created_at_ms").is_none());
        assert_eq!(value["output"], serde_json::Value::Null);
    }

    #[test]
    fn fifo_queue_enforces_order_and_releases_slots_on_finish() {
        let mut q = FifoQueue::new(2);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 2)));
        assert_eq!(q.next_dispatchable(), None);
        assert_eq!(q.active_count(), 2);
        assert_eq!(q.queued_count(), 1);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.active_count(), 2);
        assert_eq!(q.queued_count(), 0);
    }

    #[test]
    fn fifo_queue_cancel_queued_removes_job_without_blocking_others() {
        let mut q = FifoQueue::new(1);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.cancel_queued("j2"), vec![2]);
        assert_eq!(q.queued_count(), 1);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.queued_count(), 0);
    }

    #[test]
    fn fifo_queue_prevents_overlapping_runs_for_same_job_id() {
        let mut q = FifoQueue::new(2);
        q.enqueue("j1", 1);
        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));

        // Rapid retry of j1 while run 1 is still unwinding must wait, while j2 may run.
        q.enqueue("j1", 2);
        q.enqueue("j2", 3);
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 3)));
        assert_eq!(q.next_dispatchable(), None);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 2)));
    }

    #[test]
    fn fifo_queue_dynamic_limit_increase_allows_immediate_dispatch() {
        let mut q = FifoQueue::new(1);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.next_dispatchable(), None);

        q.set_max_concurrent(3);
        assert_eq!(q.max_concurrent(), 3);
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 2)));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.next_dispatchable(), None);

        // Bounds clamped to 1..=6.
        q.set_max_concurrent(0);
        assert_eq!(q.max_concurrent(), MIN_MAX_CONCURRENT_JOBS);
        q.set_max_concurrent(99);
        assert_eq!(q.max_concurrent(), MAX_MAX_CONCURRENT_JOBS);
    }

    #[test]
    fn job_requeue_resets_failed_and_cancelled_jobs_only() {
        let mut failed = Job::new("j-fail", "hls", "clip.mp4");
        failed.transition(JobStatus::DownloadingPlaylist).unwrap();
        failed.error = Some("network failed".into());
        failed.downloaded_bytes = 4096;
        failed.transition(JobStatus::Error).unwrap();
        failed.requeue().unwrap();
        assert_eq!(failed.status, JobStatus::Queued);
        assert_eq!(failed.phase, "queued");
        assert_eq!(failed.progress, 0);
        assert_eq!(failed.downloaded_bytes, 0);
        assert!(failed.started_at_ms.is_none());
        assert!(failed.finished_at_ms.is_none());
        assert!(failed.error.is_none());

        let mut cancelled = Job::new("j-cancel", "hls", "clip.mp4");
        cancelled.transition(JobStatus::Cancelled).unwrap();
        cancelled.requeue().unwrap();
        assert_eq!(cancelled.status, JobStatus::Queued);

        let mut queued = Job::new("j-queued", "hls", "clip.mp4");
        assert!(matches!(
            queued.requeue(),
            Err(CoreError::InvalidTransition {
                from: JobStatus::Queued,
                to: JobStatus::Queued
            })
        ));

        let mut completed = Job::new("j-done", "hls", "clip.mp4");
        completed.transition(JobStatus::DownloadingPlaylist).unwrap();
        completed.transition(JobStatus::DownloadingSegments).unwrap();
        completed.transition(JobStatus::Merging).unwrap();
        completed.transition(JobStatus::Remuxing).unwrap();
        completed.transition(JobStatus::Completed).unwrap();
        assert!(matches!(
            completed.requeue(),
            Err(CoreError::InvalidTransition {
                from: JobStatus::Completed,
                to: JobStatus::Queued
            })
        ));
    }

    #[test]
    fn sanitize_filename_stem_handles_forbidden_chars_dots_exts_and_reserved() {
        assert_eq!(sanitize_filename_stem("My:Video*?\"<>|.mp4"), "My_Video______");
        assert_eq!(sanitize_filename_stem("Part 1.5"), "Part 1.5");
        assert_eq!(sanitize_filename_stem("track.m4a"), "track");
        assert_eq!(sanitize_filename_stem("song.mp3"), "song");
        assert_eq!(sanitize_filename_stem("  spaced   out...  "), "spaced out");
        assert_eq!(sanitize_filename_stem("CON"), "_CON");
        assert_eq!(sanitize_filename_stem("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename_stem("   "), "hls-video");
        let long = "a".repeat(140);
        assert_eq!(sanitize_filename_stem(&long).chars().count(), 100);
    }

    #[test]
    fn render_filename_template_formats_and_cleans_missing_tokens() {
        assert_eq!(
            render_filename_template("{title}", "Demo Video", Some("1080p"), Some("2026-12-20")),
            "Demo Video"
        );
        assert_eq!(
            render_filename_template(
                "{title} [{quality}]",
                "Demo Video",
                Some("1080p"),
                Some("2026-12-20")
            ),
            "Demo Video [1080p]"
        );
        assert_eq!(
            render_filename_template("{title} [{quality}]", "Demo Video", None, None),
            "Demo Video"
        );
        assert_eq!(
            render_filename_template("{title} - {quality}", "Demo Video", None, None),
            "Demo Video"
        );
        assert_eq!(
            render_filename_template("{title} - {quality}", "Demo Video", Some("M4A"), None),
            "Demo Video - M4A"
        );
        assert_eq!(
            render_filename_template("{title} ({date})", "Demo Video", None, Some("2026-12-20")),
            "Demo Video (2026-12-20)"
        );
        // Invalid template falls back safely to {title}.
        assert_eq!(
            render_filename_template("../../{title}", "Demo Video", Some("720p"), None),
            "Demo Video"
        );
    }

    #[test]
    fn unique_output_path_deduplicates_disk_and_reserved_collisions() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("intclip-core-uniq-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();

        let empty = HashSet::new();
        let p0 = unique_output_path(&dir, "video", "mp4", &empty);
        assert_eq!(p0.file_name().unwrap(), "video.mp4");

        std::fs::write(&p0, b"x").unwrap();
        let p1 = unique_output_path(&dir, "video", "mp4", &empty);
        assert_eq!(p1.file_name().unwrap(), "video (1).mp4");

        // Case-insensitive reservation prevents concurrent batch collision.
        let mut reserved = HashSet::new();
        reserved.insert("video (1).mp4".into());
        let p2 = unique_output_path(&dir, "video", "mp4", &reserved);
        assert_eq!(p2.file_name().unwrap(), "video (2).mp4");

        // Different extension does not collide.
        let pa = unique_output_path(&dir, "video", "m4a", &empty);
        assert_eq!(pa.file_name().unwrap(), "video.m4a");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_format_maps_quality_ids_and_extensions() {
        assert_eq!(OutputFormat::from_quality_id(Some("audio-m4a")), OutputFormat::M4a);
        assert_eq!(OutputFormat::from_quality_id(Some("audio-mp3")), OutputFormat::Mp3);
        assert_eq!(OutputFormat::from_quality_id(Some("web-h1080")), OutputFormat::Mp4);
        assert_eq!(OutputFormat::from_quality_id(None), OutputFormat::Mp4);
        assert!(OutputFormat::M4a.is_audio_only());
        assert!(OutputFormat::Mp3.is_audio_only());
        assert!(!OutputFormat::Mp4.is_audio_only());
        assert_eq!(OutputFormat::M4a.content_type(), "audio/mp4");
        assert_eq!(OutputFormat::Mp3.content_type(), "audio/mpeg");
        assert_eq!(OutputFormat::Mp4.content_type(), "video/mp4");
        assert_eq!(OutputFormat::from_file_name("Clip.M4A"), OutputFormat::M4a);
        assert_eq!(OutputFormat::from_file_name("Song.mp3"), OutputFormat::Mp3);
        assert_eq!(OutputFormat::from_file_name("Movie.mp4"), OutputFormat::Mp4);
    }

    #[test]
    fn job_pause_and_resume_transitions_preserve_progress() {
        let mut q = Job::new("j-queued", "hls", "clip.mp4");
        assert!(q.status.is_active());
        assert!(!q.status.is_terminal());
        q.transition(JobStatus::Paused).unwrap();
        assert_eq!(q.status, JobStatus::Paused);
        assert_eq!(q.phase, "paused");
        assert!(!q.status.is_active());
        assert!(!q.status.is_terminal());
        assert!(q.started_at_ms.is_none());
        assert!(q.finished_at_ms.is_none());

        let mut pl = Job::new("j-pl", "hls", "clip.mp4");
        pl.transition(JobStatus::DownloadingPlaylist).unwrap();
        pl.transition(JobStatus::Paused).unwrap();
        assert_eq!(pl.status, JobStatus::Paused);
        assert!(pl.finished_at_ms.is_none());

        let mut seg = Job::new("j-seg", "hls", "clip.mp4");
        seg.transition(JobStatus::DownloadingPlaylist).unwrap();
        seg.transition(JobStatus::DownloadingSegments).unwrap();
        seg.progress = 50;
        seg.downloaded_bytes = 2048;
        seg.completed_segments = Some(2);
        seg.total_segments = Some(4);
        seg.speed_bytes_per_sec = Some(1024);
        seg.error = Some("transient".into());
        seg.transition(JobStatus::Paused).unwrap();
        assert_eq!(seg.status, JobStatus::Paused);
        assert_eq!(seg.progress, 50);
        assert_eq!(seg.downloaded_bytes, 2048);
        assert_eq!(seg.completed_segments, Some(2));
        assert_eq!(seg.total_segments, Some(4));
        assert!(seg.speed_bytes_per_sec.is_none());
        assert!(seg.error.is_none());
        assert!(seg.finished_at_ms.is_none());

        // Resume back to queued preserves progress and clears speed/error.
        seg.speed_bytes_per_sec = Some(512);
        seg.error = Some("stale".into());
        seg.transition(JobStatus::Queued).unwrap();
        assert_eq!(seg.status, JobStatus::Queued);
        assert_eq!(seg.progress, 50);
        assert_eq!(seg.downloaded_bytes, 2048);
        assert_eq!(seg.completed_segments, Some(2));
        assert_eq!(seg.total_segments, Some(4));
        assert!(seg.speed_bytes_per_sec.is_none());
        assert!(seg.error.is_none());

        // Paused -> Cancelled is valid and terminal.
        let mut cancel_paused = Job::new("j-cp", "hls", "clip.mp4");
        cancel_paused.transition(JobStatus::Paused).unwrap();
        cancel_paused.transition(JobStatus::Cancelled).unwrap();
        assert_eq!(cancel_paused.status, JobStatus::Cancelled);
        assert!(cancel_paused.finished_at_ms.is_some());

        // Reject invalid pause/resume transitions.
        let mut done = Job::new("j-done", "hls", "clip.mp4");
        done.transition(JobStatus::DownloadingPlaylist).unwrap();
        done.transition(JobStatus::DownloadingSegments).unwrap();
        done.transition(JobStatus::Merging).unwrap();
        done.transition(JobStatus::Remuxing).unwrap();
        done.transition(JobStatus::Completed).unwrap();
        assert!(matches!(
            done.transition(JobStatus::Paused),
            Err(CoreError::InvalidTransition { .. })
        ));

        let mut err = Job::new("j-err", "hls", "clip.mp4");
        err.transition(JobStatus::Error).unwrap();
        assert!(matches!(
            err.transition(JobStatus::Paused),
            Err(CoreError::InvalidTransition { .. })
        ));

        assert!(matches!(
            cancel_paused.transition(JobStatus::Paused),
            Err(CoreError::InvalidTransition { .. })
        ));

        let mut paused = Job::new("j-p", "hls", "clip.mp4");
        paused.transition(JobStatus::Paused).unwrap();
        assert!(matches!(
            paused.transition(JobStatus::Completed),
            Err(CoreError::InvalidTransition { .. })
        ));
        assert!(matches!(
            paused.transition(JobStatus::DownloadingSegments),
            Err(CoreError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn fifo_queue_releases_slot_on_pause_and_requeues_on_resume() {
        let mut q = FifoQueue::new(1);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.next_dispatchable(), None);

        // Pausing active j1 releases its slot so j2 dispatches next.
        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 2)));

        // Pausing queued j3 removes it without blocking others.
        assert_eq!(q.cancel_queued("j3"), vec![3]);
        assert_eq!(q.queued_count(), 0);

        // Re-enqueue j1 on resume; cannot overlap j2 while max_concurrent == 1.
        q.enqueue("j1", 4);
        assert_eq!(q.next_dispatchable(), None);

        // Prevent overlapping runs for the same job ID even when capacity > 1.
        q.set_max_concurrent(2);
        q.enqueue("j2", 5);
        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 4)));
        assert_eq!(q.next_dispatchable(), None);

        // Once j2's earlier run finishes, its newer run may dispatch.
        assert_eq!(q.finish(2), Some("j2".into()));
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 5)));
    }

    #[test]
    fn parse_and_format_clip_timestamps() {
        assert_eq!(parse_timestamp_seconds("90"), Ok(90.0));
        assert_eq!(parse_timestamp_seconds("12.5"), Ok(12.5));
        assert_eq!(parse_timestamp_seconds("01:10"), Ok(70.0));
        assert_eq!(parse_timestamp_seconds("1:05.5"), Ok(65.5));
        assert_eq!(parse_timestamp_seconds("01:02:03.25"), Ok(3723.25));

        for bad in ["", "-5", "01:75", "1:60:00", "1:2:3:4", "abc", "NaN"] {
            assert!(parse_timestamp_seconds(bad).is_err(), "expected error for {bad:?}");
        }

        assert_eq!(format_timestamp_hms(70.0), "01:10");
        assert_eq!(format_timestamp_hms(3723.25), "01:02:03.25");
        assert_eq!(format_ytdlp_timestamp(70.0), "00:01:10");
        assert_eq!(format_ytdlp_timestamp(12.5), "00:00:12.5");
        assert_eq!(format_clip_filename_token(Some(70.0), Some(165.0)).as_deref(), Some("01m10s-02m45s"));
        assert_eq!(format_clip_filename_token(Some(3723.0), Some(3900.0)).as_deref(), Some("01h02m03s-01h05m00s"));
        assert_eq!(format_clip_filename_token(Some(70.0), None).as_deref(), Some("01m10s-end"));
        assert_eq!(format_clip_filename_token(None, Some(165.0)).as_deref(), Some("00m00s-02m45s"));
        assert_eq!(format_clip_filename_token(Some(0.0), None), None);
        assert_eq!(format_clip_filename_token(None, None), None);
    }

    #[test]
    fn clip_range_validation_and_ytdlp_section() {
        let none_range = ClipRange { start_seconds: Some(0.0), end_seconds: None, accurate: false };
        assert_eq!(none_range.validate(Some(120.0)), Ok(None));

        let valid = ClipRange { start_seconds: Some(70.0), end_seconds: Some(165.0), accurate: true };
        let validated = valid.validate(Some(300.0)).unwrap().unwrap();
        assert_eq!(validated.display_label().as_deref(), Some("01:10 – 02:45"));
        assert_eq!(validated.filename_token().as_deref(), Some("01m10s-02m45s"));
        assert_eq!(validated.ytdlp_section().as_deref(), Some("*00:01:10-00:02:45"));

        // Clamp end beyond known duration.
        let clamped = ClipRange { start_seconds: Some(10.0), end_seconds: Some(500.0), accurate: false }
            .validate(Some(120.0))
            .unwrap()
            .unwrap();
        assert_eq!(clamped.end_seconds, Some(120.0));

        // Reject start >= end, negative start, and start >= duration.
        assert!(ClipRange { start_seconds: Some(50.0), end_seconds: Some(50.0), accurate: false }.validate(None).is_err());
        assert!(ClipRange { start_seconds: Some(-1.0), end_seconds: Some(10.0), accurate: false }.validate(None).is_err());
        assert!(ClipRange { start_seconds: Some(120.0), end_seconds: None, accurate: false }.validate(Some(120.0)).is_err());
        assert!(ClipRange { start_seconds: Some(150.0), end_seconds: Some(200.0), accurate: false }.validate(Some(120.0)).is_err());

        // Start-only and end-only ytdlp sections.
        assert_eq!(
            ClipRange { start_seconds: Some(70.0), end_seconds: None, accurate: false }.ytdlp_section().as_deref(),
            Some("*00:01:10-inf")
        );
        assert_eq!(
            ClipRange { start_seconds: None, end_seconds: Some(165.0), accurate: false }.ytdlp_section().as_deref(),
            Some("*00:00:00-00:02:45")
        );
    }

    #[test]
    fn render_filename_template_with_clip_formats_and_cleans_missing_token() {
        assert_eq!(
            render_filename_template_with_clip("{title} [{clip}]", "Demo", Some("1080p"), None, Some("01m10s-02m45s")),
            "Demo [01m10s-02m45s]"
        );
        assert_eq!(
            render_filename_template_with_clip("{title} [{clip}]", "Demo", Some("1080p"), None, None),
            "Demo"
        );
        assert_eq!(
            render_filename_template_with_clip("{title} [{quality}] [{clip}]", "Demo", Some("720p"), None, Some("00m10s-00m30s")),
            "Demo [720p] [00m10s-00m30s]"
        );
        assert_eq!(
            render_filename_template_with_clip("{title} [{quality}] [{clip}]", "Demo", None, None, None),
            "Demo"
        );
    }

    #[test]
    fn subtitle_mode_and_options_validation_and_audio_skip() {
        assert_eq!(SubtitleMode::parse("none"), Ok(SubtitleMode::None));
        assert_eq!(SubtitleMode::parse("sidecar-srt"), Ok(SubtitleMode::SidecarSrt));
        assert_eq!(SubtitleMode::parse("sidecar-vtt"), Ok(SubtitleMode::SidecarVtt));
        assert_eq!(SubtitleMode::parse("embed-mp4"), Ok(SubtitleMode::EmbedMp4));
        assert!(SubtitleMode::parse("burn-in").is_err());

        assert!(!SubtitleMode::None.requires_ffmpeg());
        assert!(!SubtitleMode::SidecarVtt.requires_ffmpeg());
        assert!(SubtitleMode::SidecarSrt.requires_ffmpeg());
        assert!(SubtitleMode::EmbedMp4.requires_ffmpeg());

        let langs = normalize_subtitle_languages(&[
            " en ".into(),
            "EN".into(),
            "id-ID".into(),
            "".into(),
        ])
        .unwrap();
        assert_eq!(langs, vec!["en", "id-ID"]);
        assert!(normalize_subtitle_languages(&["bad/lang".into()]).is_err());

        let opts = SubtitleOptions {
            mode: SubtitleMode::EmbedMp4,
            languages: langs,
        };
        assert!(opts.is_active());
        assert_eq!(opts.display_label().as_deref(), Some("Embed MP4 · en, id-ID"));
        assert!(opts.effective_for(OutputFormat::Mp4).is_some());
        assert!(opts.effective_for(OutputFormat::M4a).is_none());
        assert!(opts.effective_for(OutputFormat::Mp3).is_none());
    }

    #[test]
    fn to_iso639_2_maps_common_bcp47_and_fallbacks() {
        assert_eq!(to_iso639_2_language("en"), "eng");
        assert_eq!(to_iso639_2_language("en-US"), "eng");
        assert_eq!(to_iso639_2_language("id_ID"), "ind");
        assert_eq!(to_iso639_2_language("ja"), "jpn");
        assert_eq!(to_iso639_2_language("fil"), "tgl");
        assert_eq!(to_iso639_2_language("tl-PH"), "tgl");
        assert_eq!(to_iso639_2_language("eng"), "eng");
        assert_eq!(to_iso639_2_language("xx"), "und");
        assert_eq!(to_iso639_2_language(""), "und");
    }
}
