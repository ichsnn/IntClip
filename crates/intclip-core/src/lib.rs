use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub mod platform;
pub use platform::{
    BackgroundHost, BackgroundProgress, ExportedMedia, FilesystemMediaStorage,
    InMemorySecretStore, JobTerminalState, MediaCollection, MediaStorage, MuxerBackend,
    MuxerCapability, MuxerStatus, NoopBackgroundHost, NullMuxerBackend, PlatformServices,
    SecretCredential, SecretStore,
};

pub const JOB_SCHEMA_VERSION: u32 = 1;
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 2;
pub const MIN_MAX_CONCURRENT_JOBS: usize = 1;
pub const MAX_MAX_CONCURRENT_JOBS: usize = 6;
pub const DEFAULT_SPEED_LIMIT_KBPS: u64 = 0;
pub const MAX_SPEED_LIMIT_KBPS: u64 = 1_000_000;
pub const DEFAULT_FILENAME_TEMPLATE: &str = "{title}";
pub const DEFAULT_AUDIO_SUBFOLDER_NAME: &str = "Audio";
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

fn default_group_subfolders() -> bool {
    true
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

/// Validates and deduplicates requested audio track IDs or language codes.
pub fn normalize_audio_track_ids(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > 80
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return Err(format!("Invalid audio track identifier: {trimmed}."));
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_owned());
            if out.len() > 16 {
                return Err("Too many audio tracks selected (max 16).".to_owned());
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

fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
    )
}

pub fn sanitize_filename_stem(raw: &str) -> String {
    let stripped = strip_known_media_ext(raw.trim());
    let replaced: String = stripped
        .chars()
        .filter(|c| !is_invisible_format_char(*c))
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

/// Validates a download group identifier.
pub fn is_valid_group_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 80
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Sanitizes a human-readable group title, returning `None` if empty.
pub fn sanitize_group_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(120).collect();
    let final_title = truncated.trim();
    if final_title.is_empty() {
        None
    } else {
        Some(final_title.to_owned())
    }
}

/// Normalizes a group source label to one of the supported variants.
pub fn normalize_group_source(raw: Option<&str>) -> Option<&'static str> {
    let val = raw?.trim().to_ascii_lowercase();
    match val.as_str() {
        "playlist" => Some("playlist"),
        "batch" => Some("batch"),
        "manual" => Some("manual"),
        _ => None,
    }
}

/// Sanitizes a group title for safe use as a single subfolder component.
pub fn sanitize_subfolder_name(raw: &str) -> String {
    let replaced: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_matches('.').trim();
    let truncated: String = trimmed.chars().take(80).collect();
    let final_name = truncated.trim().trim_matches('.').trim();
    if final_name.is_empty() {
        "Group".into()
    } else if is_windows_reserved_name(final_name) {
        format!("_{final_name}")
    } else {
        final_name.into()
    }
}

/// Validates a per-download output folder override (`outputDir`).
pub fn validate_output_dir_override(raw: &str) -> Result<PathBuf, String> {
    if raw.chars().any(char::is_control) {
        return Err("Output folder path cannot contain control characters.".to_owned());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Output folder path cannot be empty.".to_owned());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("Output folder override must be an absolute path.".to_owned());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Output folder override cannot contain '..' segments.".to_owned());
    }
    Ok(path)
}

/// Computes lowercase hex-encoded SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn is_tracking_query_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_")
        || matches!(
            lower.as_str(),
            "fbclid"
                | "gclid"
                | "dclid"
                | "gbraid"
                | "wbraid"
                | "igshid"
                | "mc_cid"
                | "mc_eid"
                | "si"
                | "feature"
                | "pp"
        )
}

/// Normalizes a media URL for local duplicate detection without leaking raw URLs.
pub fn normalize_url_for_dedup(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let Some((scheme_raw, rest)) = without_frag.split_once("://") else {
        return without_frag.to_owned();
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let (authority_raw, path_query) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority_raw
        .rsplit_once('@')
        .map_or(authority_raw, |(_, hp)| hp);
    let (host_lower, port_opt) = if host_port.starts_with('[') {
        if let Some(end_bracket) = host_port.find(']') {
            let h = host_port[..=end_bracket].to_ascii_lowercase();
            let p = host_port[end_bracket + 1..].strip_prefix(':');
            (h, p)
        } else {
            (host_port.to_ascii_lowercase(), None)
        }
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h.to_ascii_lowercase(), Some(p))
    } else {
        (host_port.to_ascii_lowercase(), None)
    };
    let keep_port = port_opt.filter(|p| {
        !p.is_empty() && !((scheme == "http" && *p == "80") || (scheme == "https" && *p == "443"))
    });
    let authority = match keep_port {
        Some(p) => format!("{host_lower}:{p}"),
        None => host_lower.clone(),
    };

    let (raw_path, raw_query) = match path_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_query, None),
    };
    let mut path = if raw_path.is_empty() {
        "/".to_owned()
    } else {
        raw_path.to_owned()
    };
    if path.len() > 1 {
        path = path.trim_end_matches('/').to_owned();
        if path.is_empty() {
            path = "/".to_owned();
        }
    }

    let mut params: Vec<(String, String)> = raw_query
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k.is_empty() || is_tracking_query_key(k) {
                None
            } else {
                Some((k.to_owned(), v.to_owned()))
            }
        })
        .collect();

    if host_lower == "youtu.be" && keep_port.is_none() {
        let seg = path.trim_start_matches('/');
        if !seg.is_empty() && !seg.contains('/') {
            return format!("https://youtube.com/watch?v={seg}");
        }
    }

    let is_youtube_host = matches!(
        host_lower.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
    ) && keep_port.is_none();

    if is_youtube_host {
        if path == "/watch" {
            if let Some((_, vid)) = params.iter().find(|(k, v)| k == "v" && !v.is_empty()) {
                return format!("https://youtube.com/watch?v={vid}");
            }
        }
        if let Some(rest_shorts) = path.strip_prefix("/shorts/") {
            if !rest_shorts.is_empty() && !rest_shorts.contains('/') {
                return format!("https://youtube.com/watch?v={rest_shorts}");
            }
        }
    }

    let final_authority = if is_youtube_host {
        "youtube.com"
    } else {
        authority.as_str()
    };

    params.sort();
    if params.is_empty() {
        format!("{scheme}://{final_authority}{path}")
    } else {
        let query_str: String = params
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        format!("{scheme}://{final_authority}{path}?{query_str}")
    }
}

/// Computes the SHA-256 hex hash of a normalized URL for duplicate detection.
pub fn normalized_url_hash(raw: &str) -> String {
    sha256_hex(normalize_url_for_dedup(raw).as_bytes())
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
    #[serde(default = "default_group_subfolders")]
    pub group_subfolders: bool,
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
            group_subfolders: true,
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

    pub fn pending_job_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (job_id, _) in &self.pending {
            if seen.insert(job_id.clone()) {
                out.push(job_id.clone());
            }
        }
        out
    }

    pub fn queue_position(&self, job_id: &str) -> Option<usize> {
        self.pending_job_ids().iter().position(|id| id == job_id)
    }

    pub fn move_to_front(&mut self, job_id: &str) -> bool {
        let mut front = Vec::new();
        let mut rest = Vec::new();
        for item in self.pending.drain(..) {
            if item.0 == job_id {
                front.push(item);
            } else {
                rest.push(item);
            }
        }
        let found = !front.is_empty();
        self.pending.extend(front);
        self.pending.extend(rest);
        found
    }

    pub fn reorder_pending(&mut self, ordered_job_ids: &[String]) -> bool {
        if self.pending.is_empty() || ordered_job_ids.is_empty() {
            return false;
        }
        let before: Vec<(String, u64)> = self.pending.iter().cloned().collect();
        let mut remaining: Vec<(String, u64)> = self.pending.drain(..).collect();
        let mut next = VecDeque::with_capacity(remaining.len());
        let mut seen = HashSet::new();
        for target_id in ordered_job_ids {
            let trimmed = target_id.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
                continue;
            }
            let mut rest = Vec::with_capacity(remaining.len());
            for item in remaining {
                if item.0 == trimmed {
                    next.push_back(item);
                } else {
                    rest.push(item);
                }
            }
            remaining = rest;
        }
        next.extend(remaining);
        let changed = next.iter().cloned().collect::<Vec<_>>() != before;
        self.pending = next;
        changed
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_index: Option<u64>,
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
            group_id: None,
            group_title: None,
            group_source: None,
            group_index: None,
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
        assert_eq!(
            sanitize_filename_stem("Asmongold's \u{200B}$100K\u{FEFF} AI Game Jam — Avoid\u{200E} These 6 Mistakes.mp4"),
            "Asmongold's $100K AI Game Jam — Avoid These 6 Mistakes"
        );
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
    fn normalize_url_for_dedup_and_hash_canonicalizes_youtube_tracking_and_ports() {
        let h_youtu_be = normalized_url_hash("https://youtu.be/dQw4w9WgXcQ?si=abc123");
        let h_watch = normalized_url_hash("https://www.youtube.com/watch?v=dQw4w9WgXcQ&si=xyz&feature=share");
        let h_mobile = normalized_url_hash("https://m.youtube.com/watch?v=dQw4w9WgXcQ&list=PL123#t=10");
        let h_shorts = normalized_url_hash("https://youtube.com/shorts/dQw4w9WgXcQ/");
        assert_eq!(h_youtu_be, h_watch);
        assert_eq!(h_watch, h_mobile);
        assert_eq!(h_mobile, h_shorts);

        // Different videos and playlists remain distinct.
        assert_ne!(
            normalized_url_hash("https://youtube.com/watch?v=other12345"),
            h_watch
        );
        assert_ne!(
            normalized_url_hash("https://www.youtube.com/playlist?list=PL1"),
            normalized_url_hash("https://www.youtube.com/playlist?list=PL2")
        );

        // General URLs: default ports, fragments, trailing slashes, tracking params, and query order.
        let g1 = normalize_url_for_dedup("HTTPS://Example.COM:443/video/stream.m3u8/?b=2&utm_source=x&a=1#frag");
        let g2 = normalize_url_for_dedup("https://example.com/video/stream.m3u8?a=1&b=2&fbclid=zzz");
        assert_eq!(g1, "https://example.com/video/stream.m3u8?a=1&b=2");
        assert_eq!(g1, g2);
        assert_eq!(normalized_url_hash(&g1), normalized_url_hash(&g2));

        // Non-tracking params stay distinct.
        assert_ne!(
            normalized_url_hash("https://cdn.example.com/play?id=1"),
            normalized_url_hash("https://cdn.example.com/play?id=2")
        );
    }

    #[test]
    fn sanitize_subfolder_name_handles_forbidden_chars_dots_traversal_and_reserved() {
        assert_eq!(sanitize_subfolder_name("../evil"), "_evil");
        assert_eq!(sanitize_subfolder_name(".."), "Group");
        assert_eq!(sanitize_subfolder_name("...   ..."), "Group");
        assert_eq!(sanitize_subfolder_name("CON"), "_CON");
        assert_eq!(sanitize_subfolder_name("a:b/c*d?e\"f<g>h|"), "a_b_c_d_e_f_g_h_");
        assert_eq!(sanitize_subfolder_name("Course 2.0"), "Course 2.0");
        let long = "x".repeat(120);
        assert_eq!(sanitize_subfolder_name(&long).chars().count(), 80);
    }

    #[test]
    fn group_id_title_and_source_validation() {
        assert!(is_valid_group_id("grp-123_abc"));
        assert!(!is_valid_group_id(""));
        assert!(!is_valid_group_id("bad/id"));
        assert!(!is_valid_group_id(&"a".repeat(81)));

        assert_eq!(
            sanitize_group_title("  My\n  Playlist\tTitle  ").as_deref(),
            Some("My Playlist Title")
        );
        assert_eq!(sanitize_group_title("   \n\t "), None);
        assert_eq!(
            sanitize_group_title(&"z".repeat(150)).map(|s| s.chars().count()),
            Some(120)
        );

        assert_eq!(normalize_group_source(Some(" Playlist ")), Some("playlist"));
        assert_eq!(normalize_group_source(Some("BATCH")), Some("batch"));
        assert_eq!(normalize_group_source(Some("manual")), Some("manual"));
        assert_eq!(normalize_group_source(Some("other")), None);
        assert_eq!(normalize_group_source(None), None);
    }

    #[test]
    fn fifo_queue_move_to_front_and_reorder_preserve_active_slots_and_single_run_per_job() {
        let mut q = FifoQueue::new(2);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);
        q.enqueue("j4", 4);
        q.enqueue("j1", 5);

        // Dispatch first active job (j1).
        assert_eq!(q.next_dispatchable(), Some(("j1".to_owned(), 1)));
        assert_eq!(q.active_count(), 1);

        // Moving j4 to front places it at position 0 ahead of j2, j3, and pending j1.
        assert!(q.move_to_front("j4"));
        assert!(!q.move_to_front("missing"));
        assert_eq!(
            q.pending_job_ids(),
            vec!["j4".to_owned(), "j2".to_owned(), "j3".to_owned(), "j1".to_owned()]
        );
        assert_eq!(q.queue_position("j4"), Some(0));
        assert_eq!(q.queue_position("j3"), Some(2));

        // Partial reorder with duplicates & unknown IDs preserves all pending items without duplication.
        assert!(q.reorder_pending(&[
            "unknown".into(),
            "j3".into(),
            "j2".into(),
            "j3".into(),
        ]));
        assert!(!q.reorder_pending(&["j3".into(), "j2".into()]));
        assert_eq!(
            q.pending_job_ids(),
            vec!["j3".to_owned(), "j2".to_owned(), "j4".to_owned(), "j1".to_owned()]
        );
        assert_eq!(q.queued_count(), 4);

        // Second slot dispatches j3; then max_concurrent=2 blocks further dispatch.
        assert_eq!(q.next_dispatchable(), Some(("j3".to_owned(), 3)));
        assert_eq!(q.next_dispatchable(), None);

        // Finish j3, then j1 (which was active) still isn't dispatched until j1 finishes; j2 goes first.
        q.finish(3);
        assert_eq!(q.next_dispatchable(), Some(("j2".to_owned(), 2)));
        q.finish(1);
        q.finish(2);
        assert_eq!(q.next_dispatchable(), Some(("j4".to_owned(), 4)));
        assert_eq!(q.next_dispatchable(), Some(("j1".to_owned(), 5)));
    }

    #[test]
    fn validate_output_dir_override_rejects_relative_parent_and_control_chars() {
        let valid = std::env::temp_dir().join("intclip-test");
        let valid_str = valid.to_string_lossy().into_owned();
        assert_eq!(validate_output_dir_override(&valid_str).unwrap(), valid);

        assert!(validate_output_dir_override("").is_err());
        assert!(validate_output_dir_override("   ").is_err());
        assert!(validate_output_dir_override("relative/path").is_err());
        assert!(validate_output_dir_override("bad\0path").is_err());
        assert!(validate_output_dir_override("bad\npath").is_err());
        let parent_dir = valid.join("..").join("escape");
        assert!(validate_output_dir_override(&parent_dir.to_string_lossy()).is_err());
    }

    #[test]
    fn normalize_audio_track_ids_validates_dedups_and_rejects_bad_chars() {
        let res = normalize_audio_track_ids(&[
            "  aud-0-en  ".into(),
            "".into(),
            "AUD-0-EN".into(),
            "251".into(),
            "ja:main_1.0".into(),
        ])
        .unwrap();
        assert_eq!(res, vec!["aud-0-en", "251", "ja:main_1.0"]);

        assert!(normalize_audio_track_ids(&["bad/id".into()]).is_err());
        assert!(normalize_audio_track_ids(&["x".repeat(81)]).is_err());
        let too_many: Vec<String> = (0..17).map(|i| format!("t-{i}")).collect();
        assert!(normalize_audio_track_ids(&too_many).is_err());
    }
}
