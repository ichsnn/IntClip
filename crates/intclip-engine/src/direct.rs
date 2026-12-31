use intclip_core::ClipRange;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, RANGE, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const STREAM_BUFFER_SIZE: usize = 64 * 1024;
const MIN_PARALLEL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CHUNK_RETRIES: usize = 3;

#[derive(Debug, Clone)]
pub struct DirectInspect {
    pub resolved_url: String,
    pub title: Option<String>,
    #[allow(dead_code)]
    pub content_type: Option<String>,
    pub size_bytes: Option<u64>,
    pub accept_ranges: bool,
    pub quality_label: String,
}

#[derive(Debug, Clone)]
pub struct DirectProgress {
    pub phase: &'static str,
    pub progress: u8,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_sec: u64,
}

#[derive(Debug, Clone)]
pub struct DirectDownloadOutput {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub quality_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectDownloadError {
    Cancelled,
    Paused,
    Failed(String),
}

/// Returns the unspecified IPv4 or IPv6 bind address matching an explicit `ip=` query parameter,
/// preventing dual-stack IPv4/IPv6 mismatches on IP-bound signed stream URLs (e.g. `googlevideo.com`).
pub fn preferred_local_ip_for_url(url: &str) -> Option<IpAddr> {
    let parsed = reqwest::Url::parse(url).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k == "ip" {
            if v.parse::<Ipv6Addr>().is_ok() {
                return Some(IpAddr::V6(Ipv6Addr::UNSPECIFIED));
            }
            if v.parse::<Ipv4Addr>().is_ok() {
                return Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
            }
        }
    }
    None
}

/// Returns true if the URL path ends with a direct video container extension.
pub fn is_direct_media_url(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        let lower = u.path().to_ascii_lowercase();
        lower.ends_with(".mp4")
            || lower.ends_with(".webm")
            || lower.ends_with(".m4v")
            || lower.ends_with(".mov")
            || lower.ends_with(".mkv")
    })
}

/// Returns true if the MIME type corresponds to a direct video container.
pub fn is_direct_video_content_type(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        media_type.as_str(),
        "video/mp4"
            | "video/webm"
            | "video/quicktime"
            | "video/x-m4v"
            | "video/x-matroska"
            | "video/ogg"
    )
}

/// Parses the total byte length from an HTTP `Content-Range` header.
pub fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let trimmed = header_val.trim();
    let (_, total_part) = trimmed.rsplit_once('/')?;
    let total_str = total_part.trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn strip_direct_ext(name: &str) -> &str {
    const EXTS: &[&str] = &[".mp4", ".webm", ".m4v", ".mov", ".mkv"];
    let lower = name.to_ascii_lowercase();
    for ext in EXTS {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

fn is_generic_stem(stem: &str) -> bool {
    stem.chars().all(|c| c.is_ascii_digit())
        || matches!(
            stem.to_ascii_lowercase().as_str(),
            "video" | "videoplayback" | "get_video" | "stream" | "media" | "play" | "index"
        )
}

fn extract_xml_tag(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let end = start + body[start..].find(&close)?;
    let val = body[start..end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

fn extract_403_reason(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        return None;
    }
    let code = extract_xml_tag(trimmed, "Code");
    let message = extract_xml_tag(trimmed, "Message");
    let combined = match (code, message) {
        (Some(c), Some(m)) if c != m => format!("{c}: {m}"),
        (Some(c), _) => c,
        (None, Some(m)) => m,
        (None, None) => return None,
    };
    let clean: String = combined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn strip_referer_origin(headers: &HeaderMap) -> Option<HeaderMap> {
    if headers.contains_key("cookie") || headers.contains_key("authorization") {
        return None;
    }
    if !headers.contains_key("referer") && !headers.contains_key("origin") {
        return None;
    }
    let mut cloned = headers.clone();
    cloned.remove("referer");
    cloned.remove("origin");
    Some(cloned)
}

fn format_403_error(base_headers: &HeaderMap, mut resp: reqwest::blocking::Response) -> DirectDownloadError {
    let mut snippet = vec![0u8; 2048];
    let n = resp.read(&mut snippet).unwrap_or(0);
    let body = String::from_utf8_lossy(&snippet[..n]);
    let reason = extract_403_reason(&body);
    let has_session_auth =
        base_headers.contains_key("cookie") || base_headers.contains_key("authorization");
    let hint = if has_session_auth {
        "Stream link may have expired or require a fresh page reload."
    } else {
        "Enable 'Use browser session' in extension Settings, refresh the video page, and try again."
    };
    let msg = match reason {
        Some(r) => format!("HTTP 403 Forbidden ({r}). {hint}"),
        None => format!("HTTP 403 Forbidden. {hint}"),
    };
    DirectDownloadError::Failed(msg)
}

/// Extracts a human-readable title stem from the final path segment of a direct media URL.
pub fn extract_title_from_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let last_seg = parsed
        .path_segments()?
        .rev()
        .find(|s| !s.trim().is_empty())?;
    let decoded = percent_decode_utf8(last_seg);
    let stem = strip_direct_ext(decoded.trim()).trim();
    if stem.is_empty() || is_generic_stem(stem) {
        return None;
    }
    Some(stem.to_owned())
}

fn extract_filename_from_content_disposition(header_val: &str) -> Option<String> {
    let mut plain_name: Option<String> = None;
    for part in header_val.split(';') {
        let trimmed = part.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("filename*=")
            .and_then(|_| trimmed.split_once('=').map(|(_, v)| v.trim()))
        {
            let value = rest.trim_matches('"');
            let encoded = if let Some((_, after_lang)) = value.split_once("''") {
                after_lang
            } else {
                value
            };
            let decoded = percent_decode_utf8(encoded);
            let stem = strip_direct_ext(decoded.trim()).trim();
            if !stem.is_empty() && !is_generic_stem(stem) {
                return Some(stem.to_owned());
            }
        } else if lower.starts_with("filename=")
            && let Some((_, raw_val)) = trimmed.split_once('=')
        {
            let cleaned = raw_val.trim().trim_matches('"').trim();
            let decoded = percent_decode_utf8(cleaned);
            let stem = strip_direct_ext(decoded.trim()).trim();
            if !stem.is_empty() && !is_generic_stem(stem) {
                plain_name = Some(stem.to_owned());
            }
        }
    }
    plain_name
}

fn format_human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a quality label for a direct video stream from its content type and optional size.
pub fn format_direct_quality_label(content_type: Option<&str>, size_bytes: Option<u64>) -> String {
    let media_type = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let container = match media_type.as_str() {
        "video/mp4" | "video/x-m4v" => "MP4",
        "video/webm" => "WebM",
        "video/quicktime" => "MOV",
        "video/x-matroska" => "MKV",
        _ => "Video",
    };
    match size_bytes {
        Some(bytes) if bytes > 0 => format!("Direct {container} · {}", format_human_size(bytes)),
        _ => format!("Direct {container}"),
    }
}

fn build_origin_headers(url: &str, browser_headers: &HashMap<String, HeaderMap>) -> HeaderMap {
    let mut headers = reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            browser_headers
                .get(parsed.origin().ascii_serialization().as_str())
                .cloned()
        })
        .unwrap_or_default();
    if !headers.contains_key(USER_AGENT) {
        let fallback_ua = browser_headers
            .values()
            .find_map(|map| map.get(USER_AGENT).cloned())
            .unwrap_or_else(|| HeaderValue::from_static(DEFAULT_USER_AGENT));
        headers.insert(USER_AGENT, fallback_ua);
    }
    headers
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn is_segment_media_url(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        let lower = u.path().to_ascii_lowercase();
        [".m4s", ".m4f", ".ts", ".mts", ".m2ts", ".cmfv", ".cmfa", ".cmft", ".f4f"]
            .iter()
            .any(|ext| lower.ends_with(ext))
    })
}

fn is_accepted_direct_media(url: &str, content_type: Option<&str>, size_bytes: Option<u64>) -> bool {
    if is_segment_media_url(url) {
        return false;
    }
    let has_large_size = size_bytes.is_some_and(|s| s >= 512 * 1024);
    if let Some(ct) = content_type {
        if is_direct_video_content_type(ct) {
            return true;
        }
        let media_type = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if (is_direct_media_url(url) || has_large_size)
            && (media_type.is_empty()
                || media_type == "application/octet-stream"
                || media_type == "binary/octet-stream")
        {
            return true;
        }
        return false;
    }
    is_direct_media_url(url) || has_large_size
}

/// Inspects a direct media URL using HEAD (falling back to GET Range: bytes=0-0).
pub fn inspect_direct_media(
    url: &str,
    client: &Client,
    browser_headers: &HashMap<String, HeaderMap>,
) -> Result<DirectInspect, String> {
    let headers = build_origin_headers(url, browser_headers);
    let mut res = client
        .head(url)
        .headers(headers.clone())
        .send()
        .ok();

    let needs_range_fallback = match &res {
        None => true,
        Some(r) => {
            let status = r.status();
            matches!(
                status,
                StatusCode::FORBIDDEN | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
            ) || (!status.is_success())
                || (r.headers().get("content-type").is_none()
                    && r.headers().get("content-length").is_none())
        }
    };

    if needs_range_fallback {
        let mut range_headers = headers.clone();
        range_headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
        let mut range_res = client
            .get(url)
            .headers(range_headers)
            .send()
            .map_err(|e| format!("Direct media request failed: {e}"))?;
        if range_res.status() == StatusCode::FORBIDDEN
            && let Some(mut stripped) = strip_referer_origin(&headers)
        {
            stripped.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
            if let Ok(retry_res) = client.get(url).headers(stripped).send() {
                range_res = retry_res;
            }
        }
        res = Some(range_res);
    }

    let response = res.ok_or_else(|| "Direct media request failed.".to_owned())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP request failed (status {}).", status.as_u16()));
    }

    let final_url = response.url().to_string();
    let resp_headers = response.headers();
    let content_type = header_str(resp_headers, "content-type").map(str::to_owned);
    let accept_ranges = status == StatusCode::PARTIAL_CONTENT
        || header_str(resp_headers, "accept-ranges")
            .is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));

    let size_bytes = header_str(resp_headers, "content-range")
        .and_then(parse_content_range_total)
        .or_else(|| {
            if status == StatusCode::OK {
                header_str(resp_headers, "content-length")
                    .and_then(|v| v.trim().parse::<u64>().ok())
            } else {
                None
            }
        });

    if !is_accepted_direct_media(&final_url, content_type.as_deref(), size_bytes)
        && !is_accepted_direct_media(url, content_type.as_deref(), size_bytes)
    {
        return Err("URL did not return a supported direct video content type.".to_owned());
    }

    let title = header_str(resp_headers, "content-disposition")
        .and_then(extract_filename_from_content_disposition)
        .or_else(|| extract_title_from_url(&final_url))
        .or_else(|| extract_title_from_url(url));

    let quality_label = format_direct_quality_label(content_type.as_deref(), size_bytes);

    Ok(DirectInspect {
        resolved_url: final_url,
        title,
        content_type,
        size_bytes,
        accept_ranges,
        quality_label,
    })
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn move_or_copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create output folder: {e}"))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| format!("Could not save output file: {e}"))?;
    let _ = fs::remove_file(src);
    Ok(())
}

fn trim_direct_with_ffmpeg(
    ffmpeg_path: &Path,
    src_part: &Path,
    output_path: &Path,
    clip: &ClipRange,
) -> Result<(), String> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create output folder: {e}"))?;
    }
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-y", "-hide_banner", "-loglevel", "error"]);
    if let Some(start) = clip.start_seconds.filter(|s| *s > 0.0) {
        cmd.args(["-ss", &format!("{start:.3}")]);
    }
    cmd.arg("-i").arg(src_part);
    if let Some(end) = clip.end_seconds {
        let start = clip.start_seconds.unwrap_or(0.0).max(0.0);
        let duration = (end - start).max(0.05);
        cmd.args(["-t", &format!("{duration:.3}")]);
    }
    if clip.accurate {
        cmd.args(["-c:v", "libx264", "-c:a", "aac"]);
    } else {
        cmd.args(["-c", "copy"]);
    }
    cmd.args(["-movflags", "+faststart"])
        .arg(output_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run FFmpeg for clip trimming: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "FFmpeg clip trimming failed.".to_owned()
        } else {
            format!("FFmpeg clip trimming failed: {stderr}")
        });
    }
    Ok(())
}

fn check_stop(cancel: &AtomicBool, pause: &AtomicBool) -> Result<(), DirectDownloadError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(DirectDownloadError::Cancelled);
    }
    if pause.load(Ordering::Relaxed) {
        return Err(DirectDownloadError::Paused);
    }
    Ok(())
}

fn throttle_if_needed(
    session_bytes: u64,
    started: Instant,
    speed_limit_kbps: u64,
    cancel: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), DirectDownloadError> {
    if speed_limit_kbps == 0 || session_bytes == 0 {
        return Ok(());
    }
    let limit_bps = (speed_limit_kbps as f64) * 1024.0;
    let target_secs = (session_bytes as f64) / limit_bps;
    loop {
        check_stop(cancel, pause)?;
        let elapsed = started.elapsed().as_secs_f64();
        if elapsed >= target_secs {
            return Ok(());
        }
        let remaining_ms = ((target_secs - elapsed) * 1000.0).ceil() as u64;
        thread::sleep(Duration::from_millis(remaining_ms.min(100).max(1)));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DirectCheckpoint {
    total_bytes: u64,
    chunk_size: u64,
    completed_chunks: Vec<usize>,
}

fn choose_chunk_size(url: &str, total_bytes: u64) -> u64 {
    let is_googlevideo = reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .is_some_and(|h| h == "googlevideo.com" || h.ends_with(".googlevideo.com"));
    if is_googlevideo || total_bytes <= 128 * 1024 * 1024 {
        2 * 1024 * 1024
    } else if total_bytes <= 1024 * 1024 * 1024 {
        4 * 1024 * 1024
    } else {
        8 * 1024 * 1024
    }
}

fn sleep_interruptible(
    duration: Duration,
    cancel: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), DirectDownloadError> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        check_stop(cancel, pause)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    Ok(())
}

fn save_checkpoint(path: &Path, checkpoint: &DirectCheckpoint) -> Result<(), DirectDownloadError> {
    let raw = serde_json::to_vec(checkpoint)
        .map_err(|e| DirectDownloadError::Failed(format!("Could not encode checkpoint: {e}")))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &raw)
        .map_err(|e| DirectDownloadError::Failed(format!("Could not write checkpoint: {e}")))?;
    if fs::rename(&tmp, path).is_err() {
        fs::write(path, &raw)
            .map_err(|e| DirectDownloadError::Failed(format!("Could not save checkpoint: {e}")))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

/// Downloads a direct video URL into `output_path` using parallel bounded HTTP Range chunks
/// when supported, or a resumable single-stream `.part` file otherwise.
#[allow(clippy::too_many_arguments)]
pub fn download_direct<F>(
    url: &str,
    output_path: &Path,
    partial_dir: &Path,
    client: &Client,
    browser_headers: &HashMap<String, HeaderMap>,
    concurrency: usize,
    speed_limit_kbps: u64,
    clip: Option<&ClipRange>,
    ffmpeg_path: Option<&Path>,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    on_progress: F,
) -> Result<DirectDownloadOutput, DirectDownloadError>
where
    F: Fn(DirectProgress) + Send + Sync,
{
    download_direct_with_options(
        url,
        output_path,
        partial_dir,
        client,
        browser_headers,
        concurrency,
        speed_limit_kbps,
        clip,
        ffmpeg_path,
        cancel,
        pause,
        MIN_PARALLEL_BYTES,
        None,
        &on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_direct_with_options<F>(
    url: &str,
    output_path: &Path,
    partial_dir: &Path,
    client: &Client,
    browser_headers: &HashMap<String, HeaderMap>,
    concurrency: usize,
    speed_limit_kbps: u64,
    clip: Option<&ClipRange>,
    ffmpeg_path: Option<&Path>,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    parallel_threshold: u64,
    chunk_size_override: Option<u64>,
    on_progress: &F,
) -> Result<DirectDownloadOutput, DirectDownloadError>
where
    F: Fn(DirectProgress) + Send + Sync,
{
    check_stop(cancel, pause)?;
    fs::create_dir_all(partial_dir)
        .map_err(|e| DirectDownloadError::Failed(format!("Could not create partial dir: {e}")))?;
    let active_clip = clip.filter(|c| c.is_active());
    if active_clip.is_some() && ffmpeg_path.is_none() {
        return Err(DirectDownloadError::Failed(
            "FFmpeg is required for clip trimming.".to_owned(),
        ));
    }

    if concurrency > 1
        && let Ok(info) = inspect_direct_media(url, client, browser_headers)
        && info.accept_ranges
        && let Some(total_bytes) = info.size_bytes
        && total_bytes >= parallel_threshold
    {
        match download_parallel_ranges(
            url,
            output_path,
            partial_dir,
            client,
            browser_headers,
            concurrency,
            total_bytes,
            info.content_type.as_deref(),
            speed_limit_kbps,
            active_clip,
            ffmpeg_path,
            cancel,
            pause,
            chunk_size_override,
            on_progress,
        ) {
            Ok(out) => return Ok(out),
            Err(DirectDownloadError::Failed(msg)) if msg == "__RANGE_UNSUPPORTED__" => {
                // Fall back to single-stream download below.
            }
            Err(err) => return Err(err),
        }
    }

    download_single_stream(
        url,
        output_path,
        partial_dir,
        client,
        browser_headers,
        speed_limit_kbps,
        active_clip,
        ffmpeg_path,
        cancel,
        pause,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn download_parallel_ranges<F>(
    url: &str,
    output_path: &Path,
    partial_dir: &Path,
    client: &Client,
    browser_headers: &HashMap<String, HeaderMap>,
    concurrency: usize,
    total_bytes: u64,
    content_type: Option<&str>,
    speed_limit_kbps: u64,
    active_clip: Option<&ClipRange>,
    ffmpeg_path: Option<&Path>,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    chunk_size_override: Option<u64>,
    on_progress: &F,
) -> Result<DirectDownloadOutput, DirectDownloadError>
where
    F: Fn(DirectProgress) + Send + Sync,
{
    let part_path = partial_dir.join("direct.part");
    let ckpt_path = partial_dir.join("direct-checkpoint.json");
    let chunk_size = chunk_size_override
        .unwrap_or_else(|| choose_chunk_size(url, total_bytes))
        .max(1);
    let num_chunks = total_bytes.div_ceil(chunk_size) as usize;

    let mut checkpoint = fs::read(&ckpt_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<DirectCheckpoint>(&raw).ok())
        .filter(|c| {
            c.total_bytes == total_bytes
                && c.chunk_size == chunk_size
                && fs::metadata(&part_path).is_ok_and(|m| m.len() == total_bytes)
        });

    let file = if checkpoint.is_some() {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part_path)
            .map_err(|e| DirectDownloadError::Failed(format!("Could not open partial file: {e}")))?
    } else {
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .map_err(|e| DirectDownloadError::Failed(format!("Could not create partial file: {e}")))?;
        f.set_len(total_bytes)
            .map_err(|e| DirectDownloadError::Failed(format!("Could not preallocate file: {e}")))?;
        let fresh = DirectCheckpoint {
            total_bytes,
            chunk_size,
            completed_chunks: Vec::new(),
        };
        save_checkpoint(&ckpt_path, &fresh)?;
        checkpoint = Some(fresh);
        f
    };

    let ckpt_data = checkpoint.unwrap();
    let done_set: HashSet<usize> = ckpt_data
        .completed_chunks
        .iter()
        .copied()
        .filter(|&idx| idx < num_chunks)
        .collect();

    let mut initial_done_bytes = 0u64;
    let mut pending = VecDeque::new();
    for idx in 0..num_chunks {
        let start = (idx as u64) * chunk_size;
        let len = (start + chunk_size).min(total_bytes) - start;
        if done_set.contains(&idx) {
            initial_done_bytes = initial_done_bytes.saturating_add(len);
        } else {
            pending.push_back(idx);
        }
    }

    let max_dl_progress: u8 = if active_clip.is_some() { 90 } else { 95 };
    let base_headers = build_origin_headers(url, browser_headers);
    let shared_file = Mutex::new(file);
    let ckpt_mutex = Mutex::new(ckpt_data);
    let queue = Mutex::new(pending);
    let downloaded_bytes = AtomicU64::new(initial_done_bytes);
    let session_bytes = AtomicU64::new(0);
    let started = Instant::now();
    let last_emit = Mutex::new(Instant::now() - Duration::from_millis(200));
    let abort = AtomicBool::new(false);
    let range_unsupported = AtomicBool::new(false);
    let first_error: Mutex<Option<DirectDownloadError>> = Mutex::new(None);

    let emit_progress = |force: bool| {
        let now = Instant::now();
        if !force {
            let mut last = last_emit.lock().unwrap();
            if now.duration_since(*last) < Duration::from_millis(100) {
                return;
            }
            *last = now;
        }
        let done = downloaded_bytes.load(Ordering::Relaxed).min(total_bytes);
        let sess = session_bytes.load(Ordering::Relaxed);
        let elapsed = started.elapsed().as_secs_f64().max(0.25);
        let progress = ((done.saturating_mul(max_dl_progress as u64)) / total_bytes)
            .min(max_dl_progress as u64) as u8;
        on_progress(DirectProgress {
            phase: "downloading_segments",
            progress,
            downloaded_bytes: done,
            total_bytes,
            speed_bytes_per_sec: (sess as f64 / elapsed) as u64,
        });
    };

    if initial_done_bytes > 0 {
        emit_progress(true);
    }

    let worker_count = concurrency.clamp(1, 16).min(num_chunks.max(1));
    thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let mut buf = vec![0u8; STREAM_BUFFER_SIZE];
                loop {
                    if abort.load(Ordering::Relaxed)
                        || cancel.load(Ordering::Relaxed)
                        || pause.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    let next_idx = {
                        let mut q = queue.lock().unwrap();
                        q.pop_front()
                    };
                    let Some(chunk_idx) = next_idx else {
                        break;
                    };

                    let chunk_start = (chunk_idx as u64) * chunk_size;
                    let chunk_end = (chunk_start + chunk_size).min(total_bytes) - 1;
                    let expected_len = chunk_end - chunk_start + 1;
                    let mut written_in_chunk = 0u64;
                    let mut attempt = 0usize;
                    let mut active_headers = base_headers.clone();
                    let mut tried_stripped = false;

                    let chunk_res: Result<(), DirectDownloadError> = loop {
                        if let Err(err) = check_stop(cancel, pause) {
                            break Err(err);
                        }
                        if abort.load(Ordering::Relaxed) {
                            break Ok(());
                        }
                        let req_start = chunk_start + written_in_chunk;
                        let mut req_headers = active_headers.clone();
                        if let Ok(hv) = HeaderValue::from_str(&format!("bytes={req_start}-{chunk_end}")) {
                            req_headers.insert(RANGE, hv);
                        }

                        let resp_res = client.get(url).headers(req_headers).send();
                        let mut resp = match resp_res {
                            Ok(r) => r,
                            Err(e) => {
                                attempt += 1;
                                if attempt < MAX_CHUNK_RETRIES {
                                    let _ = sleep_interruptible(
                                        Duration::from_secs(attempt as u64),
                                        cancel,
                                        pause,
                                    );
                                    continue;
                                }
                                break Err(DirectDownloadError::Failed(format!(
                                    "Direct chunk download failed: {e}"
                                )));
                            }
                        };

                        let status = resp.status();
                        if status == StatusCode::FORBIDDEN {
                            if !tried_stripped && let Some(stripped) = strip_referer_origin(&active_headers) {
                                active_headers = stripped;
                                tried_stripped = true;
                                continue;
                            }
                            break Err(format_403_error(&active_headers, resp));
                        }

                        if status == StatusCode::OK && expected_len < total_bytes {
                            range_unsupported.store(true, Ordering::Relaxed);
                            abort.store(true, Ordering::Relaxed);
                            break Err(DirectDownloadError::Failed("__RANGE_UNSUPPORTED__".to_owned()));
                        }

                        if status != StatusCode::PARTIAL_CONTENT
                            && !(status.is_success() && req_start == 0 && expected_len == total_bytes)
                        {
                            let code = status.as_u16();
                            if (code == 429 || code >= 500) && attempt + 1 < MAX_CHUNK_RETRIES {
                                attempt += 1;
                                let _ = sleep_interruptible(
                                    Duration::from_secs(attempt as u64),
                                    cancel,
                                    pause,
                                );
                                continue;
                            }
                            break Err(DirectDownloadError::Failed(format!(
                                "HTTP request failed (status {code})."
                            )));
                        }

                        let mut stream_err: Option<DirectDownloadError> = None;
                        while written_in_chunk < expected_len {
                            if let Err(err) = check_stop(cancel, pause) {
                                stream_err = Some(err);
                                break;
                            }
                            if abort.load(Ordering::Relaxed) {
                                break;
                            }
                            let max_read = ((expected_len - written_in_chunk) as usize)
                                .min(buf.len());
                            match resp.read(&mut buf[..max_read]) {
                                Ok(0) => break,
                                Ok(n) => {
                                    if let Err(err) = check_stop(cancel, pause) {
                                        stream_err = Some(err);
                                        break;
                                    }
                                    {
                                        let mut f = shared_file.lock().unwrap();
                                        if let Err(e) = f
                                            .seek(SeekFrom::Start(chunk_start + written_in_chunk))
                                            .and_then(|_| f.write_all(&buf[..n]))
                                        {
                                            stream_err = Some(DirectDownloadError::Failed(
                                                format!("Disk write error: {e}"),
                                            ));
                                            break;
                                        }
                                    }
                                    written_in_chunk = written_in_chunk.saturating_add(n as u64);
                                    downloaded_bytes.fetch_add(n as u64, Ordering::Relaxed);
                                    let sess = session_bytes
                                        .fetch_add(n as u64, Ordering::Relaxed)
                                        .saturating_add(n as u64);
                                    if let Err(err) = throttle_if_needed(
                                        sess,
                                        started,
                                        speed_limit_kbps,
                                        cancel,
                                        pause,
                                    ) {
                                        stream_err = Some(err);
                                        break;
                                    }
                                    emit_progress(false);
                                }
                                Err(e) => {
                                    if cancel.load(Ordering::Relaxed) {
                                        stream_err = Some(DirectDownloadError::Cancelled);
                                    } else if pause.load(Ordering::Relaxed) {
                                        stream_err = Some(DirectDownloadError::Paused);
                                    } else {
                                        stream_err = Some(DirectDownloadError::Failed(format!(
                                            "Stream read error: {e}"
                                        )));
                                    }
                                    break;
                                }
                            }
                        }

                        if let Some(err) = stream_err {
                            if matches!(err, DirectDownloadError::Cancelled | DirectDownloadError::Paused) {
                                break Err(err);
                            }
                            attempt += 1;
                            if attempt < MAX_CHUNK_RETRIES {
                                let _ = sleep_interruptible(
                                    Duration::from_secs(attempt as u64),
                                    cancel,
                                    pause,
                                );
                                continue;
                            }
                            break Err(err);
                        }

                        if written_in_chunk >= expected_len {
                            break Ok(());
                        }

                        attempt += 1;
                        if attempt < MAX_CHUNK_RETRIES {
                            let _ = sleep_interruptible(
                                Duration::from_secs(attempt as u64),
                                cancel,
                                pause,
                            );
                            continue;
                        }
                        break Err(DirectDownloadError::Failed(
                            "Server closed connection before completing chunk.".to_owned(),
                        ));
                    };

                    match chunk_res {
                        Ok(()) => {
                            if abort.load(Ordering::Relaxed) {
                                break;
                            }
                            let mut ckpt = ckpt_mutex.lock().unwrap();
                            if !ckpt.completed_chunks.contains(&chunk_idx) {
                                ckpt.completed_chunks.push(chunk_idx);
                                if let Err(err) = save_checkpoint(&ckpt_path, &ckpt) {
                                    let mut first = first_error.lock().unwrap();
                                    if first.is_none() {
                                        *first = Some(err);
                                    }
                                    abort.store(true, Ordering::Relaxed);
                                    break;
                                }
                            }
                        }
                        Err(err) => {
                            let mut first = first_error.lock().unwrap();
                            if first.is_none() {
                                *first = Some(err);
                            }
                            abort.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Ok(mut f) = shared_file.into_inner() {
        let _ = f.flush();
    }

    if range_unsupported.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&ckpt_path);
        return Err(DirectDownloadError::Failed("__RANGE_UNSUPPORTED__".to_owned()));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DirectDownloadError::Cancelled);
    }
    if pause.load(Ordering::Relaxed) {
        return Err(DirectDownloadError::Paused);
    }
    if let Some(err) = first_error.into_inner().unwrap() {
        return Err(err);
    }

    let _ = fs::remove_file(&ckpt_path);
    let total_downloaded = downloaded_bytes.load(Ordering::Relaxed).min(total_bytes);
    emit_progress(true);

    finalize_direct_output(
        &part_path,
        output_path,
        total_downloaded,
        total_bytes,
        content_type,
        active_clip,
        ffmpeg_path,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_direct_output<F>(
    part_path: &Path,
    output_path: &Path,
    downloaded: u64,
    total_bytes: u64,
    content_type: Option<&str>,
    active_clip: Option<&ClipRange>,
    ffmpeg_path: Option<&Path>,
    on_progress: &F,
) -> Result<DirectDownloadOutput, DirectDownloadError>
where
    F: Fn(DirectProgress),
{
    if let Some(clip_range) = active_clip {
        let ffmpeg = ffmpeg_path.ok_or_else(|| {
            DirectDownloadError::Failed("FFmpeg is required for clip trimming.".to_owned())
        })?;
        on_progress(DirectProgress {
            phase: "remuxing",
            progress: 95,
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.max(downloaded),
            speed_bytes_per_sec: 0,
        });
        trim_direct_with_ffmpeg(ffmpeg, part_path, output_path, clip_range)
            .map_err(DirectDownloadError::Failed)?;
        let _ = fs::remove_file(part_path);
    } else {
        move_or_copy_file(part_path, output_path).map_err(DirectDownloadError::Failed)?;
    }

    let final_size = fs::metadata(output_path)
        .map(|m| m.len())
        .unwrap_or(downloaded);
    let quality_label = format_direct_quality_label(content_type, Some(final_size));

    Ok(DirectDownloadOutput {
        path: output_path.to_path_buf(),
        size_bytes: final_size,
        downloaded_bytes: downloaded,
        quality_label,
    })
}

#[allow(clippy::too_many_arguments)]
fn download_single_stream<F>(
    url: &str,
    output_path: &Path,
    partial_dir: &Path,
    client: &Client,
    browser_headers: &HashMap<String, HeaderMap>,
    speed_limit_kbps: u64,
    active_clip: Option<&ClipRange>,
    ffmpeg_path: Option<&Path>,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    on_progress: &F,
) -> Result<DirectDownloadOutput, DirectDownloadError>
where
    F: Fn(DirectProgress),
{
    let part_path = partial_dir.join("direct.part");

    let mut existing_bytes = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    let mut base_headers = build_origin_headers(url, browser_headers);

    let mut retried_fresh = false;
    let mut tried_stripped = false;
    let (mut response, mut file, mut downloaded, mut total_bytes, already_complete) = loop {
        check_stop(cancel, pause)?;
        let mut req_headers = base_headers.clone();
        if existing_bytes > 0 {
            let range_val = format!("bytes={existing_bytes}-");
            if let Ok(hv) = HeaderValue::from_str(&range_val) {
                req_headers.insert(RANGE, hv);
            }
        }
        let resp = client
            .get(url)
            .headers(req_headers)
            .send()
            .map_err(|e| DirectDownloadError::Failed(format!("Direct download failed: {e}")))?;
        let status = resp.status();

        if status == StatusCode::RANGE_NOT_SATISFIABLE && existing_bytes > 0 && !retried_fresh {
            let remote_total = header_str(resp.headers(), "content-range")
                .and_then(parse_content_range_total);
            if remote_total == Some(existing_bytes) {
                let f = OpenOptions::new()
                    .read(true)
                    .append(true)
                    .open(&part_path)
                    .map_err(|e| DirectDownloadError::Failed(format!("Could not open partial file: {e}")))?;
                break (resp, f, existing_bytes, existing_bytes, true);
            }
            let _ = fs::remove_file(&part_path);
            existing_bytes = 0;
            retried_fresh = true;
            continue;
        }

        if status == StatusCode::PARTIAL_CONTENT && existing_bytes > 0 {
            let content_len = resp.content_length().unwrap_or(0);
            let total = header_str(resp.headers(), "content-range")
                .and_then(parse_content_range_total)
                .unwrap_or_else(|| existing_bytes.saturating_add(content_len));
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&part_path)
                .map_err(|e| DirectDownloadError::Failed(format!("Could not append partial file: {e}")))?;
            break (resp, f, existing_bytes, total, false);
        }

        if status.is_success() {
            let total = resp.content_length().unwrap_or(0);
            let f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .map_err(|e| DirectDownloadError::Failed(format!("Could not create partial file: {e}")))?;
            break (resp, f, 0_u64, total, false);
        }

        if status == StatusCode::FORBIDDEN {
            if !tried_stripped && let Some(stripped) = strip_referer_origin(&base_headers) {
                base_headers = stripped;
                tried_stripped = true;
                continue;
            }
            return Err(format_403_error(&base_headers, resp));
        }

        return Err(DirectDownloadError::Failed(format!(
            "HTTP request failed (status {}).",
            status.as_u16()
        )));
    };

    let content_type = header_str(response.headers(), "content-type").map(str::to_owned);
    let max_dl_progress: u8 = if active_clip.is_some() { 90 } else { 95 };
    let started = Instant::now();
    let mut session_bytes = 0_u64;

    if !already_complete {
        let mut buf = vec![0u8; STREAM_BUFFER_SIZE];
        loop {
            check_stop(cancel, pause)?;
            let n = response.read(&mut buf).map_err(|e| {
                if cancel.load(Ordering::Relaxed) {
                    DirectDownloadError::Cancelled
                } else if pause.load(Ordering::Relaxed) {
                    DirectDownloadError::Paused
                } else {
                    DirectDownloadError::Failed(format!("Stream read error: {e}"))
                }
            })?;
            if n == 0 {
                break;
            }
            if let Err(err) = check_stop(cancel, pause) {
                let _ = file.flush();
                return Err(err);
            }
            file.write_all(&buf[..n])
                .map_err(|e| DirectDownloadError::Failed(format!("Disk write error: {e}")))?;
            downloaded = downloaded.saturating_add(n as u64);
            session_bytes = session_bytes.saturating_add(n as u64);
            if total_bytes > 0 && downloaded > total_bytes {
                total_bytes = downloaded;
            }
            throttle_if_needed(session_bytes, started, speed_limit_kbps, cancel, pause)?;
            let elapsed_secs = started.elapsed().as_secs_f64().max(0.25);
            let progress = if total_bytes > 0 {
                ((downloaded.saturating_mul(max_dl_progress as u64)) / total_bytes)
                    .min(max_dl_progress as u64) as u8
            } else {
                0
            };
            on_progress(DirectProgress {
                phase: "downloading_segments",
                progress,
                downloaded_bytes: downloaded,
                total_bytes,
                speed_bytes_per_sec: (session_bytes as f64 / elapsed_secs) as u64,
            });
        }
    }

    file.flush()
        .map_err(|e| DirectDownloadError::Failed(format!("Disk flush error: {e}")))?;
    drop(file);
    check_stop(cancel, pause)?;

    finalize_direct_output(
        &part_path,
        output_path,
        downloaded,
        total_bytes,
        content_type.as_deref(),
        active_clip,
        ffmpeg_path,
        on_progress,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn extract_title_from_url_ignores_numeric_ids() {
        assert_eq!(
            extract_title_from_url("https://storage.googleapis.com/bucket/127163675"),
            None
        );
    }

    #[test]
    fn extracts_xml_reason_from_403_body_and_ignores_html() {
        let xml = "<?xml version='1.0' encoding='UTF-8'?><Error><Code>ExpiredToken</Code><Message>The provided token has expired.</Message></Error>";
        assert_eq!(
            extract_403_reason(xml).as_deref(),
            Some("ExpiredToken: The provided token has expired.")
        );
        assert_eq!(extract_403_reason("<html><body>403</body></html>"), None);
    }

    #[test]
    fn detects_preferred_ip_family_from_url_query() {
        assert_eq!(
            preferred_local_ip_for_url("https://rr3.googlevideo.com/videoplayback?ip=103.147.9.122&id=1"),
            Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        );
        assert_eq!(
            preferred_local_ip_for_url("https://rr3.googlevideo.com/videoplayback?ip=2404%3A8000%3A%3A1"),
            Some(IpAddr::V6(Ipv6Addr::UNSPECIFIED))
        );
        assert_eq!(
            preferred_local_ip_for_url("https://cdn.example.com/clip.mp4?stream=1"),
            None
        );
    }

    #[test]
    fn detects_direct_media_urls_and_rejects_hls_or_html() {
        let sample = "https://3652634755.tapecontent.net/radosgw/abc/supjav.com%40stars-949-ub.mp4?stream=1";
        assert!(is_direct_media_url(sample));
        assert!(is_direct_media_url("https://cdn.example.com/clip.webm#t=5"));
        assert!(is_direct_media_url("https://cdn.example.com/video.MOV"));
        assert!(!is_direct_media_url("https://cdn.example.com/master.m3u8?token=1"));
        assert!(!is_direct_media_url("https://cdn.example.com/seg-19-v1.m4s"));
        assert!(!is_accepted_direct_media(
            "https://cdn.example.com/seg-19-v1.m4s",
            Some("video/mp4"),
            Some(2 * 1024 * 1024)
        ));
        assert!(is_accepted_direct_media(
            "https://cdn.example.com/stream/12345",
            Some("application/octet-stream"),
            Some(1024 * 1024)
        ));
        assert!(!is_direct_media_url("https://example.com/watch?v=123"));
    }

    #[test]
    fn extracts_percent_decoded_title_from_url() {
        let sample = "https://3652634755.tapecontent.net/radosgw/abc/supjav.com%40stars-949-ub.mp4?stream=1";
        assert_eq!(
            extract_title_from_url(sample).as_deref(),
            Some("supjav.com@stars-949-ub")
        );
        assert_eq!(extract_title_from_url("https://cdn.example.com/stream.mp4"), None);
    }

    #[test]
    fn parses_content_range_totals() {
        assert_eq!(parse_content_range_total("bytes 0-0/1048576"), Some(1048576));
        assert_eq!(parse_content_range_total("bytes */2048"), Some(2048));
        assert_eq!(parse_content_range_total("bytes 0-10/*"), None);
    }

    fn spawn_mock_media_server_with_options(
        payload: Vec<u8>,
        reject_head: bool,
        support_ranges: bool,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://127.0.0.1:{}/supjav.com%40stars-949-ub.mp4?stream=1", addr.port());
        let handle = thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req_text = String::from_utf8_lossy(&req_buf[..n]);
                let mut lines = req_text.lines();
                let request_line = lines.next().unwrap_or("");
                let mut range_bounds: Option<(usize, Option<usize>)> = None;
                for line in lines {
                    let lower = line.to_ascii_lowercase();
                    if let Some(val) = lower.strip_prefix("range:")
                        && let Some(start_str) = val.trim().strip_prefix("bytes=")
                        && let Some((s, e)) = start_str.split_once('-')
                        && let Ok(start) = s.trim().parse::<usize>()
                    {
                        let end = e.trim().parse::<usize>().ok();
                        range_bounds = Some((start, end));
                    }
                }
                let accept_hdr = if support_ranges { "Accept-Ranges: bytes\r\n" } else { "" };
                if request_line.starts_with("HEAD ") {
                    if reject_head {
                        let _ = stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\n{accept_hdr}Connection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                    }
                } else if support_ranges && let Some((start, req_end)) = range_bounds {
                    let max_end = payload.len().saturating_sub(1);
                    let end = req_end.map_or(max_end, |e| e.min(max_end));
                    let slice = if start <= end && start < payload.len() {
                        &payload[start..=end]
                    } else {
                        &[]
                    };
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        payload.len(),
                        slice.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(slice);
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\n{accept_hdr}Connection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&payload);
                }
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        (url, handle)
    }

    fn spawn_mock_media_server(
        payload: Vec<u8>,
        reject_head: bool,
    ) -> (String, thread::JoinHandle<()>) {
        spawn_mock_media_server_with_options(payload, reject_head, true)
    }

    #[test]
    fn inspect_direct_media_supports_head_and_range_fallback() {
        let payload = vec![b'A'; 4096];
        let (url_head, _h1) = spawn_mock_media_server(payload.clone(), false);
        let (url_range, _h2) = spawn_mock_media_server(payload, true);
        let client = Client::builder().no_proxy().build().unwrap();
        let headers = HashMap::new();

        let info_head = inspect_direct_media(&url_head, &client, &headers).unwrap();
        assert_eq!(info_head.size_bytes, Some(4096));
        assert!(info_head.accept_ranges);
        assert_eq!(info_head.title.as_deref(), Some("supjav.com@stars-949-ub"));

        let info_range = inspect_direct_media(&url_range, &client, &headers).unwrap();
        assert_eq!(info_range.size_bytes, Some(4096));
        assert!(info_range.accept_ranges);
        assert_eq!(info_range.title.as_deref(), Some("supjav.com@stars-949-ub"));
    }

    #[test]
    fn download_direct_full_and_pause_resume() {
        let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
        let (url, _h) = spawn_mock_media_server(payload.clone(), false);
        let client = Client::builder().no_proxy().build().unwrap();
        let headers = HashMap::new();

        let tmp = std::env::temp_dir().join(format!("intclip-direct-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let partial_full = tmp.join("partial-full");
        let out_full = tmp.join("full.mp4");
        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);

        let res = download_direct(
            &url,
            &out_full,
            &partial_full,
            &client,
            &headers,
            1,
            0,
            None,
            None,
            &cancel,
            &pause,
            |_| {},
        )
        .unwrap();
        assert_eq!(res.size_bytes, payload.len() as u64);
        assert_eq!(fs::read(&out_full).unwrap(), payload);

        // Pause mid-stream and resume via Range
        let partial_res = tmp.join("partial-resume");
        let out_res = tmp.join("resumed.mp4");
        let pause_flag = AtomicBool::new(false);
        let paused_err = download_direct(
            &url,
            &out_res,
            &partial_res,
            &client,
            &headers,
            1,
            0,
            None,
            None,
            &cancel,
            &pause_flag,
            |p| {
                if p.downloaded_bytes >= 65536 {
                    pause_flag.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert_eq!(paused_err, DirectDownloadError::Paused);
        assert!(partial_res.join("direct.part").exists());

        pause_flag.store(false, Ordering::Relaxed);
        let resumed = download_direct(
            &url,
            &out_res,
            &partial_res,
            &client,
            &headers,
            1,
            0,
            None,
            None,
            &cancel,
            &pause_flag,
            |_| {},
        )
        .unwrap();
        assert_eq!(resumed.size_bytes, payload.len() as u64);
        assert_eq!(fs::read(&out_res).unwrap(), payload);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn download_direct_parallel_range_chunks_and_resume() {
        let payload: Vec<u8> = (0..(256 * 1024)).map(|i| ((i * 7 + 13) % 251) as u8).collect();
        let (url, _h) = spawn_mock_media_server(payload.clone(), false);
        let client = Client::builder().no_proxy().build().unwrap();
        let headers = HashMap::new();

        let tmp = std::env::temp_dir().join(format!("intclip-direct-par-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let partial_dir = tmp.join("partial");
        let out_file = tmp.join("parallel.mp4");
        let cancel = AtomicBool::new(false);
        let pause_flag = AtomicBool::new(false);

        let paused_err = download_direct_with_options(
            &url,
            &out_file,
            &partial_dir,
            &client,
            &headers,
            4,
            256,
            None,
            None,
            &cancel,
            &pause_flag,
            64 * 1024,
            Some(32 * 1024),
            &|p| {
                if p.downloaded_bytes >= 64 * 1024 {
                    pause_flag.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert_eq!(paused_err, DirectDownloadError::Paused);
        let ckpt_path = partial_dir.join("direct-checkpoint.json");
        assert!(ckpt_path.exists());

        pause_flag.store(false, Ordering::Relaxed);
        let resumed = download_direct_with_options(
            &url,
            &out_file,
            &partial_dir,
            &client,
            &headers,
            4,
            0,
            None,
            None,
            &cancel,
            &pause_flag,
            64 * 1024,
            Some(32 * 1024),
            &|_| {},
        )
        .unwrap();
        assert_eq!(resumed.size_bytes, payload.len() as u64);
        assert!(!ckpt_path.exists());
        assert_eq!(fs::read(&out_file).unwrap(), payload);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn download_direct_falls_back_to_single_stream_when_ranges_unsupported() {
        let payload: Vec<u8> = (0..(128 * 1024)).map(|i| ((i * 3 + 5) % 251) as u8).collect();
        let (url, _h) = spawn_mock_media_server_with_options(payload.clone(), false, false);
        let client = Client::builder().no_proxy().build().unwrap();
        let headers = HashMap::new();

        let tmp = std::env::temp_dir().join(format!("intclip-direct-fb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let partial_dir = tmp.join("partial");
        let out_file = tmp.join("fallback.mp4");
        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);

        let res = download_direct_with_options(
            &url,
            &out_file,
            &partial_dir,
            &client,
            &headers,
            4,
            0,
            None,
            None,
            &cancel,
            &pause,
            64 * 1024,
            Some(32 * 1024),
            &|_| {},
        )
        .unwrap();
        assert_eq!(res.size_bytes, payload.len() as u64);
        assert_eq!(fs::read(&out_file).unwrap(), payload);

        let _ = fs::remove_dir_all(&tmp);
    }
}
