use intclip_core::{ClipRange, OutputFormat, SubtitleMode, SubtitleOptions};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_THUMBNAIL_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_PLAYLIST_LIMIT: usize = 100;
pub const MAX_PLAYLIST_LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistEntry {
    pub index: u64,
    pub title: String,
    pub url: String,
    pub duration_secs: Option<f64>,
    pub thumbnail_url: Option<String>,
    pub unavailable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistInspect {
    pub title: Option<String>,
    pub extractor: Option<String>,
    pub total_count: Option<u64>,
    pub offset: usize,
    pub limit: usize,
    pub next_offset: usize,
    pub has_more: bool,
    pub skipped_count: usize,
    pub entries: Vec<PlaylistEntry>,
}

pub struct WebInspect {
    pub title: Option<String>,
    pub thumbnail: Option<String>,
    pub extractor: Option<String>,
    pub duration_secs: Option<f64>,
    pub qualities: Vec<Value>,
    pub selected_id: String,
    pub subtitles: Vec<Value>,
    pub audio_tracks: Vec<Value>,
}

pub struct HtmlExtraction {
    pub m3u8_url: String,
    pub title: Option<String>,
    pub poster_url: Option<String>,
}

pub struct WebProgress {
    pub phase: &'static str,
    pub progress: u8,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bytes_per_sec: u64,
}

pub struct WebDownloadOutput {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub quality_label: String,
    pub subtitle_files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebDownloadError {
    Cancelled,
    Paused,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {
    Env,
    Managed,
    Path,
    Missing,
}

impl ToolSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Managed => "managed",
            Self::Path => "path",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    pub path: PathBuf,
    pub source: ToolSource,
}

pub fn find_ytdlp() -> Option<PathBuf> {
    resolve_tool_with(
        std::env::var_os("YTDLP_PATH").as_deref(),
        std::env::var_os("INTCLIP_DATA_DIR").as_deref().map(Path::new),
        std::env::current_exe().ok().as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
        &["yt-dlp.exe", "yt-dlp"],
        false,
    )
    .map(|tool| tool.path)
}

pub fn resolve_ffmpeg() -> Option<ResolvedTool> {
    resolve_tool_with(
        std::env::var_os("FFMPEG_PATH").as_deref(),
        std::env::var_os("INTCLIP_DATA_DIR").as_deref().map(Path::new),
        std::env::current_exe().ok().as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
        &["ffmpeg.exe", "ffmpeg"],
        true,
    )
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    resolve_ffmpeg().map(|tool| tool.path)
}

#[allow(dead_code)]
pub fn ffmpeg_source() -> ToolSource {
    resolve_ffmpeg().map_or(ToolSource::Missing, |tool| tool.source)
}

#[allow(dead_code)]
pub fn resolve_ffprobe() -> Option<ResolvedTool> {
    resolve_tool_with(
        std::env::var_os("FFPROBE_PATH").as_deref(),
        std::env::var_os("INTCLIP_DATA_DIR").as_deref().map(Path::new),
        std::env::current_exe().ok().as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
        &["ffprobe.exe", "ffprobe"],
        true,
    )
}

#[allow(dead_code)]
pub fn find_ffprobe() -> Option<PathBuf> {
    resolve_ffprobe().map(|tool| tool.path)
}

fn resolve_tool_with(
    env_override: Option<&std::ffi::OsStr>,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    names: &[&str],
    check_bin_subdir: bool,
) -> Option<ResolvedTool> {
    if let Some(value) = env_override {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(ResolvedTool {
                path,
                source: ToolSource::Env,
            });
        }
    }
    for base in [data_dir, exe_dir].into_iter().flatten() {
        if check_bin_subdir {
            let bin_dir = base.join("bin");
            for name in names {
                let candidate = bin_dir.join(name);
                if candidate.is_file() {
                    return Some(ResolvedTool {
                        path: candidate,
                        source: ToolSource::Managed,
                    });
                }
            }
        }
        for name in names {
            let candidate = base.join(name);
            if candidate.is_file() {
                return Some(ResolvedTool {
                    path: candidate,
                    source: ToolSource::Managed,
                });
            }
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(ResolvedTool {
                        path: candidate,
                        source: ToolSource::Path,
                    });
                }
            }
        }
    }
    None
}

pub fn is_m3u8_url(url: &str) -> bool {
    reqwest::Url::parse(url).ok().is_some_and(|u| {
        u.path()
            .to_ascii_lowercase()
            .ends_with(".m3u8")
    })
}

pub fn is_hls_body(body: &str) -> bool {
    body.trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("#EXTM3U")
}

pub fn inspect_ytdlp(
    url: &str,
    use_proxy: bool,
    proxy_url: Option<&str>,
    client: &Client,
) -> Result<WebInspect, String> {
    let bin = find_ytdlp().ok_or_else(|| {
        "yt-dlp is not installed. Install it (e.g. winget install yt-dlp.yt-dlp) to fetch YouTube and other websites.".to_owned()
    })?;
    let mut cmd = Command::new(&bin);
    cmd.args([
        "--no-playlist",
        "--dump-single-json",
        "--skip-download",
        "--no-warnings",
        "--no-color",
    ]);
    apply_proxy_arg(&mut cmd, use_proxy, proxy_url)?;
    cmd.arg("--").arg(url);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_ytdlp_env(&mut cmd);
    hide_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(clean_ytdlp_error(&stderr));
    }
    let meta: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "yt-dlp returned unreadable video metadata.".to_owned())?;

    let title = meta["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let extractor = meta["extractor_key"]
        .as_str()
        .or_else(|| meta["extractor"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let duration_secs = meta["duration"].as_f64().filter(|d| d.is_finite() && *d > 0.0);

    let thumb_url = meta["thumbnail"].as_str().filter(|s| s.starts_with("http"));
    let thumbnail = thumb_url.and_then(|t| fetch_thumbnail_data_url(client, t));

    let (qualities, selected_id) = build_quality_options(&meta);
    let subtitles = extract_ytdlp_subtitles(&meta);
    let audio_tracks = extract_ytdlp_audio_tracks(&meta);

    Ok(WebInspect {
        title,
        thumbnail,
        extractor,
        duration_secs,
        qualities,
        selected_id,
        subtitles,
        audio_tracks,
    })
}

pub fn build_ytdlp_playlist_args(
    url: &str,
    offset: usize,
    limit: usize,
    use_proxy: bool,
    proxy_url: Option<&str>,
) -> Result<Vec<String>, String> {
    let clamped = limit.clamp(1, MAX_PLAYLIST_LIMIT);
    let start = offset.saturating_add(1);
    let end = offset.saturating_add(clamped).saturating_add(1);
    let mut args = vec![
        "--flat-playlist".to_owned(),
        "--dump-single-json".to_owned(),
        "--skip-download".to_owned(),
        "--no-warnings".to_owned(),
        "--no-color".to_owned(),
        "--playlist-start".to_owned(),
        start.to_string(),
        "--playlist-end".to_owned(),
        end.to_string(),
    ];
    if use_proxy {
        let proxy = proxy_url
            .filter(|s| !s.is_empty())
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        args.push("--proxy".to_owned());
        args.push(proxy.to_owned());
    } else {
        args.push("--proxy".to_owned());
        args.push(String::new());
    }
    args.push("--".to_owned());
    args.push(url.to_owned());
    Ok(args)
}

fn is_unavailable_playlist_title(title: &str) -> bool {
    matches!(
        title.trim().to_ascii_lowercase().as_str(),
        "[deleted video]" | "[private video]" | "[unavailable video]"
    )
}

fn has_non_empty_str(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn is_youtube_unavailable_entry(entry: &Value, root_extractor: Option<&str>) -> bool {
    let extractor = entry["ie_key"]
        .as_str()
        .or_else(|| entry["extractor"].as_str())
        .or(root_extractor)
        .unwrap_or("");
    if !extractor.to_ascii_lowercase().starts_with("youtube") {
        return false;
    }
    if entry["availability"]
        .as_str()
        .is_some_and(|a| matches!(a.trim().to_ascii_lowercase().as_str(), "private" | "needs_auth"))
    {
        return true;
    }
    let no_title = !has_non_empty_str(&entry["title"]);
    let no_duration = entry["duration"]
        .as_f64()
        .is_none_or(|d| !d.is_finite() || d <= 0.0);
    let no_views = entry["view_count"].is_null();
    let no_author = !has_non_empty_str(&entry["channel"])
        && !has_non_empty_str(&entry["uploader"])
        && !has_non_empty_str(&entry["channel_id"])
        && !has_non_empty_str(&entry["uploader_id"]);
    no_title && no_duration && no_views && no_author
}

fn validate_http_no_credentials(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(trimmed.to_owned())
}

fn resolve_entry_url(entry: &Value, root_extractor: Option<&str>) -> Option<String> {
    if let Some(webpage) = entry["webpage_url"].as_str() {
        if let Some(valid) = validate_http_no_credentials(webpage) {
            return Some(valid);
        }
    }
    if let Some(raw_url) = entry["url"].as_str() {
        if let Some(valid) = validate_http_no_credentials(raw_url) {
            return Some(valid);
        }
    }
    let extractor = entry["ie_key"]
        .as_str()
        .or_else(|| entry["extractor"].as_str())
        .or(root_extractor)
        .unwrap_or("");
    if extractor.to_ascii_lowercase().starts_with("youtube") {
        let candidate_id = entry["url"]
            .as_str()
            .filter(|s| !s.contains("://") && !s.trim().is_empty())
            .or_else(|| entry["id"].as_str().filter(|s| !s.trim().is_empty()));
        if let Some(id) = candidate_id {
            let clean_id = id.trim();
            if clean_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Some(format!("https://www.youtube.com/watch?v={clean_id}"));
            }
        }
    }
    None
}

fn pick_entry_thumbnail(entry: &Value) -> Option<String> {
    if let Some(thumb) = entry["thumbnail"].as_str() {
        if let Some(valid) = validate_http_no_credentials(thumb) {
            return Some(valid);
        }
    }
    let thumbs = entry["thumbnails"].as_array()?;
    let mut fallback: Option<String> = None;
    for t in thumbs {
        let Some(raw) = t["url"].as_str() else {
            continue;
        };
        let Some(valid) = validate_http_no_credentials(raw) else {
            continue;
        };
        let width = t["width"].as_u64();
        if width.is_some_and(|w| (160..=480).contains(&w)) {
            return Some(valid);
        }
        fallback = Some(valid);
    }
    fallback
}

pub fn parse_ytdlp_playlist_json(
    meta: &Value,
    offset: usize,
    limit: usize,
) -> Result<PlaylistInspect, String> {
    let clamped = limit.clamp(1, MAX_PLAYLIST_LIMIT);
    let title = meta["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let extractor = meta["extractor_key"]
        .as_str()
        .or_else(|| meta["extractor"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let total_count = meta["playlist_count"].as_u64();

    if let Some(arr) = meta["entries"].as_array() {
        let raw_len = arr.len();
        // build_ytdlp_playlist_args requests `limit + 1` lookahead entries. If yt-dlp returned
        // fewer than `clamped` entries, we reached the real end even when playlist_count includes
        // deleted/private videos omitted by the site.
        let has_more = raw_len > clamped
            || (raw_len == clamped
                && total_count.is_some_and(|t| ((offset + clamped) as u64) < t));
        let page = &arr[..raw_len.min(clamped)];
        let mut skipped_count = 0usize;
        let mut entries = Vec::new();
        for (i, entry) in page.iter().enumerate() {
            if entry.is_null() {
                skipped_count += 1;
                continue;
            }
            let entry_title = entry["title"].as_str().unwrap_or("").trim();
            if !entry_title.is_empty() && is_unavailable_playlist_title(entry_title) {
                skipped_count += 1;
                continue;
            }
            let Some(entry_url) = resolve_entry_url(entry, extractor.as_deref()) else {
                skipped_count += 1;
                continue;
            };
            let index = entry["playlist_index"]
                .as_u64()
                .unwrap_or((offset + i + 1) as u64);
            let unavailable = is_youtube_unavailable_entry(entry, extractor.as_deref());
            let final_title = if entry_title.is_empty() {
                format!("Video {index}")
            } else {
                entry_title.to_owned()
            };
            let duration_secs = entry["duration"]
                .as_f64()
                .filter(|d| d.is_finite() && *d > 0.0);
            let thumbnail_url = if unavailable {
                None
            } else {
                pick_entry_thumbnail(entry)
            };
            entries.push(PlaylistEntry {
                index,
                title: final_title,
                url: entry_url,
                duration_secs,
                thumbnail_url,
                unavailable,
            });
        }
        return Ok(PlaylistInspect {
            title,
            extractor,
            total_count,
            offset,
            limit: clamped,
            next_offset: offset + page.len(),
            has_more,
            skipped_count,
            entries,
        });
    }

    let root_title = title.clone().unwrap_or_default();
    if !root_title.is_empty() && is_unavailable_playlist_title(&root_title) {
        return Err("No playable playlist entries found at this URL.".to_owned());
    }
    let Some(single_url) = resolve_entry_url(meta, extractor.as_deref()) else {
        return Err("No playable playlist entries found at this URL.".to_owned());
    };
    let duration_secs = meta["duration"]
        .as_f64()
        .filter(|d| d.is_finite() && *d > 0.0);
    let thumbnail_url = pick_entry_thumbnail(meta);
    let entry_title = if root_title.is_empty() {
        "Video 1".to_owned()
    } else {
        root_title
    };
    Ok(PlaylistInspect {
        title,
        extractor,
        total_count: Some(1),
        offset,
        limit: clamped,
        next_offset: offset + 1,
        has_more: false,
        skipped_count: 0,
        entries: vec![PlaylistEntry {
            index: 1,
            title: entry_title,
            url: single_url,
            duration_secs,
            thumbnail_url,
            unavailable: false,
        }],
    })
}

pub fn inspect_ytdlp_playlist(
    url: &str,
    offset: usize,
    limit: usize,
    use_proxy: bool,
    proxy_url: Option<&str>,
) -> Result<PlaylistInspect, String> {
    let bin = find_ytdlp().ok_or_else(|| {
        "yt-dlp is not installed. Open Settings -> Engine & Tools to install yt-dlp for playlist inspection.".to_owned()
    })?;
    let args = build_ytdlp_playlist_args(url, offset, limit, use_proxy, proxy_url)?;
    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_ytdlp_env(&mut cmd);
    hide_window(&mut cmd);

    let output = cmd
        .output()
        .map_err(|e| format!("Could not run yt-dlp: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(clean_ytdlp_error(&stderr));
    }
    let meta: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "yt-dlp returned unreadable playlist metadata.".to_owned())?;
    parse_ytdlp_playlist_json(&meta, offset, limit)
}

pub fn extract_ytdlp_subtitles(meta: &Value) -> Vec<Value> {
    let mut manual = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(obj) = meta["subtitles"].as_object() {
        for (lang, tracks) in obj {
            let lang = lang.trim();
            if lang.is_empty() || lang.eq_ignore_ascii_case("live_chat") {
                continue;
            }
            let key = lang.to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let name = tracks
                .as_array()
                .and_then(|arr| arr.iter().find_map(|t| t["name"].as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(lang);
            manual.push((
                lang.to_owned(),
                json!({
                    "lang": lang,
                    "label": name,
                    "source": "manual",
                    "isDefault": false,
                    "forced": false
                }),
            ));
        }
    }
    manual.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

    let mut auto = Vec::new();
    if let Some(obj) = meta["automatic_captions"].as_object() {
        for (lang, tracks) in obj {
            let lang = lang.trim();
            if lang.is_empty() || lang.eq_ignore_ascii_case("live_chat") {
                continue;
            }
            let key = lang.to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            let name = tracks
                .as_array()
                .and_then(|arr| arr.iter().find_map(|t| t["name"].as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(lang);
            auto.push((
                lang.to_owned(),
                json!({
                    "lang": lang,
                    "label": name,
                    "source": "auto",
                    "isDefault": false,
                    "forced": false
                }),
            ));
        }
    }
    const PRIORITY: &[&str] = &["en", "en-orig", "id", "ja", "ko", "zh-hans", "zh-hant", "es", "fr", "de", "pt", "ru"];
    auto.sort_by(|a, b| {
        let rank = |s: &str| {
            let lc = s.to_ascii_lowercase();
            PRIORITY.iter().position(|p| *p == lc).unwrap_or(usize::MAX)
        };
        rank(&a.0)
            .cmp(&rank(&b.0))
            .then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
    });
    auto.truncate(30);

    let mut out: Vec<Value> = manual.into_iter().map(|(_, v)| v).collect();
    out.extend(auto.into_iter().map(|(_, v)| v));
    out
}

fn collect_sidecar_subtitles(out_path: &Path) -> Vec<PathBuf> {
    let (Some(parent), Some(stem)) = (out_path.parent(), out_path.file_stem()) else {
        return Vec::new();
    };
    let prefix = format!("{}.", stem.to_string_lossy());
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if name.starts_with(&prefix) && (lower.ends_with(".vtt") || lower.ends_with(".srt")) {
            found.push(path);
        }
    }
    found.sort();
    found
}

pub fn extract_ytdlp_audio_tracks(meta: &Value) -> Vec<Value> {
    let Some(formats) = meta["formats"].as_array() else {
        return Vec::new();
    };
    #[derive(Clone)]
    struct Cand {
        id: String,
        lang: String,
        label: String,
        abr: u64,
        ext: String,
        is_default: bool,
        is_m4a: bool,
    }
    let mut by_key: std::collections::HashMap<String, Cand> = std::collections::HashMap::new();
    for fmt in formats {
        let vcodec = fmt["vcodec"].as_str().unwrap_or("none");
        let acodec = fmt["acodec"].as_str().unwrap_or("none");
        if vcodec != "none" || acodec == "none" {
            continue;
        }
        let Some(id) = fmt["format_id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let lang = fmt["language"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("und")
            .to_owned();
        let note = fmt["format_note"]
            .as_str()
            .or_else(|| fmt["format"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        let ext = fmt["ext"].as_str().unwrap_or("m4a").to_owned();
        let abr = fmt["abr"]
            .as_f64()
            .or_else(|| fmt["tbr"].as_f64())
            .unwrap_or(0.0)
            .round() as u64;
        let is_default = fmt["language_preference"].as_i64().unwrap_or(0) > 0
            || note.to_ascii_lowercase().contains("original")
            || note.to_ascii_lowercase().contains("default");
        let label = if !note.is_empty() && lang != "und" && !note.to_ascii_lowercase().contains(&lang.to_ascii_lowercase()) {
            format!("{lang} · {note}")
        } else if !note.is_empty() {
            note.to_owned()
        } else if lang != "und" {
            lang.clone()
        } else {
            format!("Audio ({ext})")
        };
        let key = format!("{}:{}", lang.to_ascii_lowercase(), note.to_ascii_lowercase());
        let is_m4a = ext.eq_ignore_ascii_case("m4a");
        let cand = Cand {
            id: id.to_owned(),
            lang,
            label,
            abr,
            ext,
            is_default,
            is_m4a,
        };
        let replace = by_key.get(&key).is_none_or(|cur| {
            (cand.is_m4a && !cur.is_m4a && cand.abr + 16 >= cur.abr)
                || cand.abr > cur.abr
        });
        if replace {
            by_key.insert(key, cand);
        }
    }
    let mut items: Vec<Cand> = by_key.into_values().collect();
    items.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.lang.to_ascii_lowercase().cmp(&b.lang.to_ascii_lowercase()))
            .then_with(|| b.abr.cmp(&a.abr))
    });
    items
        .into_iter()
        .map(|c| {
            json!({
                "id": c.id,
                "lang": c.lang,
                "label": c.label,
                "bitrateKbps": c.abr,
                "ext": c.ext,
                "isDefault": c.is_default,
                "source": "ytdlp"
            })
        })
        .collect()
}

pub fn format_selector_for_audio(
    quality_id: Option<&str>,
    audio_track_ids: &[String],
) -> (String, bool) {
    let clean_ids: Vec<&str> = audio_track_ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if clean_ids.is_empty() {
        return (format_selector_for(quality_id), false);
    }
    let output_format = OutputFormat::from_quality_id(quality_id);
    if output_format.is_audio_only() {
        return (format!("{}/bestaudio/best", clean_ids[0]), false);
    }
    let video_part = match quality_id {
        Some(id) if id.starts_with("web-h") => {
            if let Ok(h) = id[5..].parse::<u32>() {
                if (144..=8640).contains(&h) {
                    format!("bestvideo[height<={h}][ext=mp4]/bestvideo[height<={h}]")
                } else {
                    "bestvideo[ext=mp4]/bestvideo".to_owned()
                }
            } else {
                "bestvideo[ext=mp4]/bestvideo".to_owned()
            }
        }
        _ => "bestvideo[ext=mp4]/bestvideo".to_owned(),
    };
    let joined_audio = clean_ids.join("+");
    let multistream = clean_ids.len() > 1;
    (
        format!("{video_part}+{joined_audio}/best"),
        multistream,
    )
}

pub fn quality_label_for(quality_id: Option<&str>) -> String {
    match quality_id {
        Some("audio-m4a") => "Audio only (M4A)".to_owned(),
        Some("audio-mp3") => "Audio only (MP3)".to_owned(),
        Some(id) if id.starts_with("web-h") => format!("{}p", &id[5..]),
        _ => "Best available".to_owned(),
    }
}

pub fn format_selector_for(quality_id: Option<&str>) -> String {
    match quality_id {
        Some("audio-m4a") => return "bestaudio[ext=m4a]/bestaudio/best".to_owned(),
        Some("audio-mp3") => return "bestaudio/best".to_owned(),
        _ => {}
    }
    if let Some(id) = quality_id {
        if let Some(raw_h) = id.strip_prefix("web-h") {
            if let Ok(h) = raw_h.parse::<u32>() {
                if (144..=8640).contains(&h) {
                    return format!(
                        "bestvideo[height<={h}][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<={h}]+bestaudio/best[height<={h}]/best"
                    );
                }
            }
        }
    }
    "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best".to_owned()
}

fn ffmpeg_location_dir(ffmpeg: Option<&Path>) -> Option<&Path> {
    ffmpeg
        .and_then(Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty())
}

fn escape_ytdlp_template_literal(raw: &str) -> String {
    raw.replace('%', "%%")
}

fn ytdlp_output_target(out_path: &Path, output_format: OutputFormat) -> PathBuf {
    let escaped = escape_ytdlp_template_literal(&out_path.to_string_lossy());
    let escaped_path = PathBuf::from(escaped);
    if output_format.is_audio_only() {
        escaped_path.with_extension("%(ext)s")
    } else {
        escaped_path
    }
}

fn ytdlp_relative_output_target(out_path: &Path, output_format: OutputFormat) -> Option<(PathBuf, std::ffi::OsString)> {
    let parent = out_path.parent().filter(|p| !p.as_os_str().is_empty())?.to_path_buf();
    let rel = if output_format.is_audio_only() {
        let stem = escape_ytdlp_template_literal(&out_path.file_stem()?.to_string_lossy());
        format!("{stem}.%(ext)s")
    } else {
        escape_ytdlp_template_literal(&out_path.file_name()?.to_string_lossy())
    };
    let safe_rel = if rel.starts_with('-') {
        format!("./{rel}")
    } else {
        rel
    };
    Some((parent, std::ffi::OsString::from(safe_rel)))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build_ytdlp_download_args(
    url: &str,
    out_path: &Path,
    selector: &str,
    output_format: OutputFormat,
    concurrency: usize,
    ffmpeg_path: Option<&Path>,
    speed_limit_kbps: u64,
    use_proxy: bool,
    proxy_url: Option<&str>,
    partial_dir: Option<&Path>,
    clip: Option<&ClipRange>,
    subtitles: Option<&SubtitleOptions>,
) -> Result<Vec<std::ffi::OsString>, String> {
    build_ytdlp_download_args_ext(
        url,
        out_path,
        selector,
        output_format,
        concurrency,
        ffmpeg_path,
        speed_limit_kbps,
        use_proxy,
        proxy_url,
        partial_dir,
        clip,
        subtitles,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_ytdlp_download_args_ext(
    url: &str,
    out_path: &Path,
    selector: &str,
    output_format: OutputFormat,
    concurrency: usize,
    ffmpeg_path: Option<&Path>,
    speed_limit_kbps: u64,
    use_proxy: bool,
    proxy_url: Option<&str>,
    partial_dir: Option<&Path>,
    clip: Option<&ClipRange>,
    subtitles: Option<&SubtitleOptions>,
    audio_multistreams: bool,
    embed_metadata: bool,
) -> Result<Vec<std::ffi::OsString>, String> {
    let fragments = concurrency.clamp(1, 16).to_string();
    let mut args: Vec<std::ffi::OsString> = [
        "--newline",
        "--progress",
        "--no-playlist",
    ]
    .into_iter()
    .map(std::ffi::OsString::from)
    .collect();
    if partial_dir.is_some() {
        args.push("--continue".into());
    } else {
        args.push("--no-part".into());
    }
    args.push("--no-mtime".into());
    args.push("--no-warnings".into());
    args.push("--no-color".into());
    match output_format {
        OutputFormat::Mp4 => {
            args.push("--merge-output-format".into());
            args.push("mp4".into());
        }
        OutputFormat::M4a => {
            args.push("-x".into());
            args.push("--audio-format".into());
            args.push("m4a".into());
            args.push("--audio-quality".into());
            args.push("0".into());
        }
        OutputFormat::Mp3 => {
            args.push("-x".into());
            args.push("--audio-format".into());
            args.push("mp3".into());
            args.push("--audio-quality".into());
            args.push("0".into());
        }
    }
    args.push("--concurrent-fragments".into());
    args.push(fragments.into());
    args.push("--retries".into());
    args.push("5".into());
    args.push("--fragment-retries".into());
    args.push("6".into());
    args.push("--extractor-retries".into());
    args.push("3".into());
    args.push("--retry-sleep".into());
    args.push("http:exp=1:15".into());
    args.push("--retry-sleep".into());
    args.push("fragment:exp=1:15".into());
    if speed_limit_kbps > 0 {
        args.push("--limit-rate".into());
        args.push(format!("{speed_limit_kbps}K").into());
    }
    if let Some(dir) = ffmpeg_location_dir(ffmpeg_path) {
        args.push("--ffmpeg-location".into());
        args.push(dir.as_os_str().to_owned());
    }
    if let Some(clip) = clip.filter(|c| c.is_active()) {
        if let Some(section) = clip.ytdlp_section() {
            args.push("--download-sections".into());
            args.push(section.into());
        }
        if clip.accurate {
            args.push("--force-keyframes-at-cuts".into());
        }
    }
    if let Some(subs) = subtitles.and_then(|s| s.effective_for(output_format)) {
        args.push("--write-subs".into());
        args.push("--write-auto-subs".into());
        args.push("--sub-langs".into());
        args.push(subs.languages.join(",").into());
        match subs.mode {
            SubtitleMode::SidecarVtt => {
                args.push("--sub-format".into());
                args.push("vtt/best".into());
                if ffmpeg_path.is_some() {
                    args.push("--convert-subs".into());
                    args.push("vtt".into());
                }
            }
            SubtitleMode::SidecarSrt => {
                args.push("--sub-format".into());
                args.push("srt/vtt/best".into());
                args.push("--convert-subs".into());
                args.push("srt".into());
            }
            SubtitleMode::EmbedMp4 => {
                args.push("--embed-subs".into());
                args.push("--sub-format".into());
                args.push("vtt/srt/best".into());
            }
            SubtitleMode::None => {}
        }
    }
    if audio_multistreams && !output_format.is_audio_only() {
        args.push("--audio-multistreams".into());
    }
    if embed_metadata && ffmpeg_path.is_some() {
        args.push("--embed-metadata".into());
        args.push("--embed-thumbnail".into());
        if output_format == OutputFormat::Mp4 {
            args.push("--embed-chapters".into());
        }
    }
    if use_proxy {
        let proxy = proxy_url
            .filter(|s| !s.is_empty())
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        args.push("--proxy".into());
        args.push(proxy.into());
    } else {
        args.push("--proxy".into());
        args.push(std::ffi::OsString::new());
    }
    args.push("-f".into());
    args.push(selector.into());
    if let Some(pdir) = partial_dir {
        if let Some((home_dir, rel_target)) = ytdlp_relative_output_target(out_path, output_format) {
            let mut home_arg = std::ffi::OsString::from("home:");
            home_arg.push(home_dir.as_os_str());
            let mut temp_arg = std::ffi::OsString::from("temp:");
            temp_arg.push(pdir.as_os_str());
            args.push("-P".into());
            args.push(home_arg);
            args.push("-P".into());
            args.push(temp_arg);
            args.push("-o".into());
            args.push(rel_target);
        } else {
            let mut temp_arg = std::ffi::OsString::from("temp:");
            temp_arg.push(pdir.as_os_str());
            args.push("-P".into());
            args.push(temp_arg);
            args.push("-o".into());
            args.push(ytdlp_output_target(out_path, output_format).as_os_str().to_owned());
        }
    } else {
        args.push("-o".into());
        args.push(ytdlp_output_target(out_path, output_format).as_os_str().to_owned());
    }
    args.push("--".into());
    args.push(url.into());
    Ok(args)
}

const MAX_YTDLP_TRANSIENT_ATTEMPTS: usize = 3;

pub fn is_ffmpeg_section_http_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("ffmpeg exited with code 3436169992")
        || lower.contains("ffmpeg exited with code -858797304")
        || lower.contains("ffmpeg exited with code 3436169993")
        || lower.contains("ffmpeg exited with code 3436169996")
        || lower.contains("ffmpeg exited with code 3436169997")
        || (lower.contains("ffmpeg")
            && (lower.contains("403 forbidden") || lower.contains("http error 403")))
}

pub fn is_ytdlp_path_errno22_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("errno 22")
        || lower.contains("invalid argument")
        || lower.contains("file name too long")
        || lower.contains("errno 36")
        || lower.contains("unable to open for writing")
}

fn move_file_replace(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create destination folder: {e}"))?;
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
        if std::fs::rename(src, dst).is_ok() {
            return Ok(());
        }
    }
    std::fs::copy(src, dst).map_err(|e| format!("Could not move downloaded file: {e}"))?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

fn relocate_staged_ytdlp_output(
    staged: &Path,
    final_out: &Path,
    move_subtitles: bool,
) -> Result<(), String> {
    move_file_replace(staged, final_out)?;
    if move_subtitles {
        if let (Some(final_parent), Some(final_stem)) = (final_out.parent(), final_out.file_stem())
        {
            let staged_stem = staged.file_stem().map(|s| s.to_string_lossy().into_owned());
            for sub in collect_sidecar_subtitles(staged) {
                if let (Some(sub_name), Some(st_stem)) =
                    (sub.file_name().and_then(|n| n.to_str()), staged_stem.as_deref())
                {
                    let prefix = format!("{st_stem}.");
                    if let Some(suffix) = sub_name.strip_prefix(&prefix) {
                        let mut dst_name = final_stem.to_os_string();
                        dst_name.push(".");
                        dst_name.push(suffix);
                        let _ = move_file_replace(&sub, &final_parent.join(dst_name));
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn is_retryable_ytdlp_error(error: &str) -> bool {
    if is_ffmpeg_section_http_error(error) {
        return true;
    }
    let lower = error.to_ascii_lowercase();
    if lower.contains("http error 429") || lower.contains("too many requests") {
        return true;
    }
    if lower.contains("http error 403") {
        let permanent = lower.contains("sign in")
            || lower.contains("private video")
            || lower.contains("members-only")
            || lower.contains("members only")
            || lower.contains("cookies")
            || lower.contains("age-restricted")
            || lower.contains("not available in your country")
            || lower.contains("login required")
            || lower.contains("premium");
        return !permanent;
    }
    false
}

fn sleep_interruptible(
    duration: Duration,
    cancel: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), WebDownloadError> {
    let deadline = std::time::Instant::now() + duration;
    while std::time::Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(WebDownloadError::Cancelled);
        }
        if pause.load(Ordering::Relaxed) {
            return Err(WebDownloadError::Paused);
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    Ok(())
}

fn build_local_trim_ffmpeg_args(
    src: &Path,
    dst: &Path,
    clip: &ClipRange,
    output_format: OutputFormat,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = ["-y", "-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();
    if let Some(start) = clip.start_seconds.filter(|s| *s > 0.0) {
        args.push("-ss".into());
        args.push(format!("{start:.3}").into());
    }
    args.push("-i".into());
    args.push(src.as_os_str().to_owned());
    if let Some(end) = clip.end_seconds {
        let start = clip.start_seconds.unwrap_or(0.0).max(0.0);
        let duration = (end - start).max(0.05);
        args.push("-t".into());
        args.push(format!("{duration:.3}").into());
    }
    match output_format {
        OutputFormat::Mp4 => {
            if clip.accurate {
                args.push("-c:v".into());
                args.push("libx264".into());
                args.push("-c:a".into());
                args.push("aac".into());
            } else {
                args.push("-c".into());
                args.push("copy".into());
            }
            args.push("-movflags".into());
            args.push("+faststart".into());
        }
        OutputFormat::M4a => {
            args.push("-vn".into());
            args.push("-c:a".into());
            args.push(if clip.accurate { "aac" } else { "copy" }.into());
        }
        OutputFormat::Mp3 => {
            args.push("-vn".into());
            if clip.accurate {
                args.push("-c:a".into());
                args.push("libmp3lame".into());
                args.push("-q:a".into());
                args.push("2".into());
            } else {
                args.push("-c:a".into());
                args.push("copy".into());
            }
        }
    }
    args.push(dst.as_os_str().to_owned());
    args
}

fn trim_local_media_with_ffmpeg(
    ffmpeg_path: &Path,
    src: &Path,
    dst: &Path,
    clip: &ClipRange,
    output_format: OutputFormat,
) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create output folder: {e}"))?;
    }
    let args = build_local_trim_ffmpeg_args(src, dst, clip, output_format);
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(&args)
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

fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let mut killer = Command::new("taskkill");
        killer
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut killer);
        let _ = killer.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[allow(clippy::too_many_arguments)]
pub fn download_ytdlp(
    url: &str,
    out_path: &Path,
    quality_id: Option<&str>,
    concurrency: usize,
    speed_limit_kbps: u64,
    use_proxy: bool,
    proxy_url: Option<&str>,
    partial_dir: Option<&Path>,
    clip: Option<&ClipRange>,
    subtitles: Option<&SubtitleOptions>,
    audio_track_ids: &[String],
    embed_metadata: bool,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<AtomicBool>,
    on_progress: impl Fn(WebProgress) + Send + Sync + 'static,
) -> Result<WebDownloadOutput, WebDownloadError> {
    let bin = find_ytdlp().ok_or_else(|| {
        WebDownloadError::Failed(
            "yt-dlp is not installed. Install it (e.g. winget install yt-dlp.yt-dlp) to download from YouTube and other websites.".to_owned(),
        )
    })?;
    if let Some(pdir) = partial_dir {
        std::fs::create_dir_all(pdir)
            .map_err(|e| WebDownloadError::Failed(format!("Could not create partial download folder: {e}")))?;
    }
    if cancel.load(Ordering::Relaxed) {
        if let Some(pdir) = partial_dir {
            let _ = std::fs::remove_dir_all(pdir);
        }
        return Err(WebDownloadError::Cancelled);
    }
    if pause.load(Ordering::Relaxed) {
        return Err(WebDownloadError::Paused);
    }
    let (selector, audio_multistreams) = format_selector_for_audio(quality_id, audio_track_ids);
    let label = quality_label_for(quality_id);
    let output_format = OutputFormat::from_quality_id(quality_id);
    let ffmpeg = find_ffmpeg();
    if clip.is_some_and(ClipRange::is_active) && ffmpeg.is_none() {
        return Err(WebDownloadError::Failed(
            "FFmpeg is required for clip trimming. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH.".to_owned(),
        ));
    }
    let effective_subs = subtitles.and_then(|s| s.effective_for(output_format));
    if effective_subs.as_ref().is_some_and(|s| s.mode.requires_ffmpeg()) && ffmpeg.is_none() {
        return Err(WebDownloadError::Failed(
            "FFmpeg is required for SRT conversion or embedding subtitles into MP4. Open Settings -> Engine & Tools to install FFmpeg, or add it to PATH.".to_owned(),
        ));
    }

    let on_progress = Arc::new(on_progress);
    let last_bytes = Arc::new(Mutex::new(0u64));
    let active_clip = clip.filter(|c| c.is_active());
    let mut fallback_local_trim = false;
    let mut fallback_safe_filename = false;
    let full_temp_path = if let Some(pdir) = partial_dir {
        pdir.join(format!("clip-full.{}", output_format.extension()))
    } else {
        out_path.with_extension(format!("clipfull.{}", output_format.extension()))
    };
    let safe_temp_path = if let Some(pdir) = partial_dir {
        pdir.join(format!("download.{}", output_format.extension()))
    } else {
        out_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!(
                ".intclip-dl-{}.{}",
                std::process::id(),
                output_format.extension()
            ))
    };

    for attempt in 0..MAX_YTDLP_TRANSIENT_ATTEMPTS {
        let attempt_concurrency = if attempt == 0 {
            concurrency
        } else {
            (concurrency / 2).max(1)
        };
        let effective_out = if fallback_local_trim {
            full_temp_path.as_path()
        } else if fallback_safe_filename {
            safe_temp_path.as_path()
        } else {
            out_path
        };
        let effective_clip = if fallback_local_trim {
            None
        } else {
            active_clip
        };
        let args = build_ytdlp_download_args_ext(
            url,
            effective_out,
            &selector,
            output_format,
            attempt_concurrency,
            ffmpeg.as_deref(),
            speed_limit_kbps,
            use_proxy,
            proxy_url,
            partial_dir,
            effective_clip,
            effective_subs.as_ref(),
            audio_multistreams,
            embed_metadata,
        )
        .map_err(WebDownloadError::Failed)?;

        let mut cmd = Command::new(&bin);
        cmd.args(&args);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_ytdlp_env(&mut cmd);
        hide_window(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| WebDownloadError::Failed(format!("Could not start yt-dlp: {e}")))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let stdout_handle = stdout.map(|out| {
            let cb = Arc::clone(&on_progress);
            let bytes_ref = Arc::clone(&last_bytes);
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(mut progress) = parse_progress_line(&line) {
                        if progress.downloaded_bytes > 0 {
                            *bytes_ref.lock().unwrap() = progress.downloaded_bytes;
                        } else {
                            progress.downloaded_bytes = *bytes_ref.lock().unwrap();
                        }
                        cb(progress);
                    }
                }
            })
        });

        let stderr_handle = stderr.map(|err| {
            thread::spawn(move || {
                let mut buf = String::new();
                let mut reader = BufReader::new(err);
                let _ = reader.read_to_string(&mut buf);
                buf
            })
        });

        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                kill_process_tree(&mut child);
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                let _ = std::fs::remove_file(out_path);
                let _ = std::fs::remove_file(&full_temp_path);
                let _ = std::fs::remove_file(&safe_temp_path);
                if let Some(pdir) = partial_dir {
                    let _ = std::fs::remove_dir_all(pdir);
                }
                return Err(WebDownloadError::Cancelled);
            }
            if pause.load(Ordering::Relaxed) {
                kill_process_tree(&mut child);
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                // Keep partial_dir and .part files intact for cross-restart resume.
                return Err(WebDownloadError::Paused);
            }
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => thread::sleep(Duration::from_millis(120)),
                Err(e) => {
                    kill_process_tree(&mut child);
                    return Err(WebDownloadError::Failed(format!("Failed waiting for yt-dlp: {e}")));
                }
            }
        };

        if let Some(h) = stdout_handle {
            let _ = h.join();
        }
        let stderr_text = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(out_path);
            let _ = std::fs::remove_file(&full_temp_path);
            let _ = std::fs::remove_file(&safe_temp_path);
            if let Some(pdir) = partial_dir {
                let _ = std::fs::remove_dir_all(pdir);
            }
            return Err(WebDownloadError::Cancelled);
        }
        if pause.load(Ordering::Relaxed) {
            return Err(WebDownloadError::Paused);
        }

        if status.success() {
            break;
        }

        let _ = std::fs::remove_file(effective_out);
        let cleaned = clean_ytdlp_error(&stderr_text);
        if !fallback_local_trim && active_clip.is_some() && is_ffmpeg_section_http_error(&stderr_text)
        {
            fallback_local_trim = true;
            continue;
        }
        if !fallback_local_trim
            && !fallback_safe_filename
            && is_ytdlp_path_errno22_error(&stderr_text)
        {
            fallback_safe_filename = true;
            continue;
        }
        if attempt + 1 < MAX_YTDLP_TRANSIENT_ATTEMPTS && is_retryable_ytdlp_error(&cleaned) {
            let backoff = Duration::from_secs(if attempt == 0 { 2 } else { 5 });
            if let Err(stop_err) = sleep_interruptible(backoff, cancel, pause) {
                if stop_err == WebDownloadError::Cancelled {
                    let _ = std::fs::remove_file(out_path);
                    let _ = std::fs::remove_file(&full_temp_path);
                    let _ = std::fs::remove_file(&safe_temp_path);
                    if let Some(pdir) = partial_dir {
                        let _ = std::fs::remove_dir_all(pdir);
                    }
                }
                return Err(stop_err);
            }
            continue;
        }
        return Err(WebDownloadError::Failed(cleaned));
    }

    let has_sidecar_subs = effective_subs
        .as_ref()
        .is_some_and(|s| matches!(s.mode, SubtitleMode::SidecarVtt | SubtitleMode::SidecarSrt));

    if fallback_local_trim
        && let Some(clip_range) = active_clip
    {
        let ffmpeg_bin = ffmpeg.as_deref().ok_or_else(|| {
            WebDownloadError::Failed("FFmpeg is required for clip trimming.".to_owned())
        })?;
        on_progress(WebProgress {
            phase: "remuxing",
            progress: 95,
            downloaded_bytes: *last_bytes.lock().unwrap(),
            total_bytes: 0,
            speed_bytes_per_sec: 0,
        });
        trim_local_media_with_ffmpeg(
            ffmpeg_bin,
            &full_temp_path,
            out_path,
            clip_range,
            output_format,
        )
        .map_err(WebDownloadError::Failed)?;
        let _ = std::fs::remove_file(&full_temp_path);
    } else if fallback_safe_filename {
        relocate_staged_ytdlp_output(&safe_temp_path, out_path, has_sidecar_subs)
            .map_err(WebDownloadError::Failed)?;
    }

    let size_bytes = std::fs::metadata(out_path)
        .map(|m| m.len())
        .map_err(|_| WebDownloadError::Failed("yt-dlp finished, but output file was not found.".to_owned()))?;
    if let Some(pdir) = partial_dir {
        let _ = std::fs::remove_dir_all(pdir);
    }
    let downloaded_bytes = (*last_bytes.lock().unwrap()).max(size_bytes);
    let subtitle_files = if has_sidecar_subs {
        collect_sidecar_subtitles(out_path)
    } else {
        Vec::new()
    };

    Ok(WebDownloadOutput {
        path: out_path.to_path_buf(),
        size_bytes,
        downloaded_bytes,
        quality_label: label,
        subtitle_files,
    })
}

pub fn extract_hls_from_html(html: &str, base_url: &str) -> Option<HtmlExtraction> {
    let base = reqwest::Url::parse(base_url).ok();
    let title = extract_meta_content(html, "og:title")
        .or_else(|| extract_tag_text(html, "title"));
    let poster_url = extract_meta_content(html, "og:image").and_then(|raw| {
        if raw.starts_with("http://") || raw.starts_with("https://") {
            Some(raw)
        } else {
            base.as_ref()?.join(&raw).ok().map(|u| u.to_string())
        }
    });

    // Unescape common JSON-escaped slashes so inline script configs match cleanly.
    let normalized = html.replace("\\/", "/");
    let m3u8_url = find_first_m3u8(&normalized)?;
    Some(HtmlExtraction {
        m3u8_url,
        title,
        poster_url,
    })
}

pub fn fetch_thumbnail_data_url(client: &Client, url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let res = client.get(url).send().ok()?;
    if !res.status().is_success() {
        return None;
    }
    let content_type = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .split(';')
        .next()
        .unwrap_or("image/jpeg")
        .trim()
        .to_ascii_lowercase();
    let mime = match content_type.as_str() {
        "image/jpeg" | "image/jpg" => "image/jpeg",
        "image/png" => "image/png",
        "image/webp" => "image/webp",
        "image/gif" => "image/gif",
        _ => "image/jpeg",
    };
    let mut bytes = Vec::new();
    let mut take = res.take((MAX_THUMBNAIL_BYTES + 1) as u64);
    take.read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_THUMBNAIL_BYTES {
        return None;
    }
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

fn apply_proxy_arg(
    cmd: &mut Command,
    use_proxy: bool,
    proxy_url: Option<&str>,
) -> Result<(), String> {
    if use_proxy {
        let proxy = proxy_url
            .filter(|s| !s.is_empty())
            .ok_or("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.")?;
        cmd.arg("--proxy").arg(proxy);
    } else {
        cmd.arg("--proxy").arg("");
    }
    Ok(())
}

fn configure_ytdlp_env(cmd: &mut Command) {
    cmd.env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8:replace");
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

fn build_quality_options(meta: &Value) -> (Vec<Value>, String) {
    let mut by_height: BTreeMap<u64, (f64, u64)> = BTreeMap::new();
    if let Some(formats) = meta["formats"].as_array() {
        for f in formats {
            let vcodec = f["vcodec"].as_str().unwrap_or("none");
            if vcodec == "none" {
                continue;
            }
            let Some(height) = f["height"].as_u64() else {
                continue;
            };
            if height < 144 {
                continue;
            }
            let fps = f["fps"].as_f64().unwrap_or(0.0);
            let size = f["filesize"]
                .as_u64()
                .or_else(|| f["filesize_approx"].as_u64())
                .unwrap_or(0);
            let entry = by_height.entry(height).or_insert((fps, size));
            if fps > entry.0 {
                entry.0 = fps;
            }
            if size > entry.1 {
                entry.1 = size;
            }
        }
    }

    let mut qualities = Vec::new();
    qualities.push(json!({
        "id": "web-best",
        "label": "Best available",
        "bandwidth": 0,
        "width": 0,
        "height": 0
    }));

    for (height, (fps, size)) in by_height.into_iter().rev() {
        let mut label = if fps > 45.0 {
            format!("{height}p{}", fps.round() as u64)
        } else {
            format!("{height}p")
        };
        if size > 0 {
            let mb = size as f64 / (1024.0 * 1024.0);
            if mb >= 1024.0 {
                label.push_str(&format!(" · ~{:.1} GB", mb / 1024.0));
            } else if mb >= 1.0 {
                label.push_str(&format!(" · ~{:.0} MB", mb));
            }
        }
        qualities.push(json!({
            "id": format!("web-h{height}"),
            "label": label,
            "bandwidth": 0,
            "width": 0,
            "height": height
        }));
    }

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

    let selected = "web-best".to_owned();
    (qualities, selected)
}

fn clean_ytdlp_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .rev()
        .find(|l| l.starts_with("ERROR:"))
        .or_else(|| stderr.lines().map(str::trim).filter(|l| !l.is_empty()).last());
    match line {
        Some(msg) => {
            let cleaned = msg.trim_start_matches("ERROR:").trim();
            let lower = cleaned.to_ascii_lowercase();
            if lower.contains("ffmpeg exited with code 3436169992")
                || lower.contains("ffmpeg exited with code -858797304")
            {
                "FFmpeg received HTTP 403 Forbidden while fetching the clip section (code 3436169992)."
                    .to_owned()
            } else {
                cleaned.to_owned()
            }
        }
        None => "yt-dlp could not extract video information from this URL.".to_owned(),
    }
}

fn parse_progress_line(line: &str) -> Option<WebProgress> {
    let trimmed = line.trim();
    if trimmed.starts_with("[ExtractAudio]") {
        return Some(WebProgress {
            phase: "remuxing",
            progress: 95,
            downloaded_bytes: 0,
            total_bytes: 0,
            speed_bytes_per_sec: 0,
        });
    }
    if trimmed.starts_with("[Merger]") || trimmed.starts_with("[VideoRemuxer]") {
        return Some(WebProgress {
            phase: "merging",
            progress: 95,
            downloaded_bytes: 0,
            total_bytes: 0,
            speed_bytes_per_sec: 0,
        });
    }
    if !trimmed.starts_with("[download]") {
        return None;
    }
    let rest = trimmed.trim_start_matches("[download]").trim();
    let pct_pos = rest.find('%')?;
    let pct_str = rest[..pct_pos].trim().split_whitespace().last()?;
    let pct: f64 = pct_str.parse().ok()?;
    let progress = (pct.clamp(0.0, 100.0) * 0.92).round() as u8;

    let mut total_bytes = 0u64;
    if let Some(of_pos) = rest.find(" of ") {
        let after_of = rest[of_pos + 4..].trim_start().trim_start_matches('~');
        if let Some(tok) = after_of.split_whitespace().next() {
            total_bytes = parse_size_token(tok).unwrap_or(0);
        }
    }
    let downloaded_bytes = if total_bytes > 0 {
        ((total_bytes as f64) * (pct.clamp(0.0, 100.0) / 100.0)) as u64
    } else {
        0
    };

    let mut speed_bytes_per_sec = 0u64;
    if let Some(at_pos) = rest.find(" at ") {
        let after_at = rest[at_pos + 4..].trim_start();
        if let Some(tok) = after_at.split_whitespace().next() {
            let speed_tok = tok.trim_end_matches("/s");
            speed_bytes_per_sec = parse_size_token(speed_tok).unwrap_or(0);
        }
    }

    Some(WebProgress {
        phase: "downloading_segments",
        progress,
        downloaded_bytes,
        total_bytes,
        speed_bytes_per_sec,
    })
}

fn parse_size_token(token: &str) -> Option<u64> {
    let split = token
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(token.len());
    let num: f64 = token[..split].parse().ok()?;
    let unit = token[split..].trim();
    let mult = match unit {
        "B" | "" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "KB" | "kB" => 1_000.0,
        "MB" => 1_000_000.0,
        "GB" => 1_000_000_000.0,
        "TB" => 1_000_000_000_000.0,
        _ => return None,
    };
    Some((num * mult).max(0.0) as u64)
}

fn find_first_m3u8(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(".m3u8") {
        let hit = search_from + rel;
        let prefix = &text[..hit];
        let start = prefix
            .rfind(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ' ' | '\n' | '\r' | '\t' | '(' | ')' | ',' | ';'))
            .map(|i| i + 1)
            .unwrap_or(0);
        let tail = &text[hit + 5..];
        let end_rel = tail
            .find(|c: char| matches!(c, '"' | '\'' | '<' | '>' | ' ' | '\n' | '\r' | '\t' | ')' | ',' | ';' | '\\'))
            .unwrap_or(tail.len());
        let candidate = &text[start..hit + 5 + end_rel];
        if candidate.starts_with("http://") || candidate.starts_with("https://") {
            if reqwest::Url::parse(candidate).is_ok() {
                return Some(candidate.to_owned());
            }
        }
        search_from = hit + 5;
    }
    None
}

fn extract_meta_content(html: &str, property: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let needle = property.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find("<meta") {
        let start = from + rel;
        let end = lower[start..].find('>')? + start + 1;
        let tag = &html[start..end];
        let tag_lower = &lower[start..end];
        if tag_lower.contains(&needle) {
            if let Some(value) = extract_attr(tag, tag_lower, "content") {
                let decoded = decode_basic_entities(value.trim());
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
        from = end;
    }
    None
}

fn extract_attr<'a>(tag: &'a str, tag_lower: &str, attr: &str) -> Option<&'a str> {
    let key = format!("{attr}=");
    let pos = tag_lower.find(&key)?;
    let rest = tag[pos + key.len()..].trim_start();
    let first = rest.as_bytes().first()?;
    if *first == b'"' || *first == b'\'' {
        let quote = *first as char;
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        Some(&inner[..end])
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn extract_tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = lower.find(&open)?;
    let gt = lower[start..].find('>')? + start + 1;
    let end = lower[gt..].find(&close)? + gt;
    let text = decode_basic_entities(html[gt..end].trim());
    if text.is_empty() { None } else { Some(text) }
}

fn decode_basic_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ytdlp_progress_line() {
        let line = "[download]  42.5% of  100.00MiB at    5.00MiB/s ETA 00:11";
        let p = parse_progress_line(line).unwrap();
        assert_eq!(p.phase, "downloading_segments");
        assert_eq!(p.progress, 39);
        assert_eq!(p.total_bytes, 100 * 1024 * 1024);
        assert_eq!(p.speed_bytes_per_sec, 5 * 1024 * 1024);
    }

    #[test]
    fn extracts_m3u8_from_html() {
        let html = r#"
          <html><head><title>Sample Video</title>
          <meta property="og:image" content="/thumb.jpg"></head>
          <script>const src = "https:\/\/cdn.example.com\/hls\/master.m3u8?token=abc";</script>
          </html>"#;
        let info = extract_hls_from_html(html, "https://example.com/watch").unwrap();
        assert_eq!(info.title.as_deref(), Some("Sample Video"));
        assert_eq!(info.poster_url.as_deref(), Some("https://example.com/thumb.jpg"));
        assert_eq!(info.m3u8_url, "https://cdn.example.com/hls/master.m3u8?token=abc");
    }

    #[test]
    fn builds_deduped_quality_options() {
        let meta = json!({
            "formats": [
                {"vcodec": "none", "height": null},
                {"vcodec": "avc1", "height": 720, "fps": 30.0, "filesize": 10_485_760},
                {"vcodec": "vp9", "height": 1080, "fps": 60.0, "filesize_approx": 52_428_800},
                {"vcodec": "avc1", "height": 1080, "fps": 30.0, "filesize": 40_000_000}
            ]
        });
        let (q, sel) = build_quality_options(&meta);
        assert_eq!(sel, "web-best");
        assert_eq!(q.len(), 5);
        assert_eq!(q[1]["id"], "web-h1080");
        assert_eq!(q[1]["label"], "1080p60 · ~50 MB");
        assert_eq!(q[2]["id"], "web-h720");
        assert_eq!(q[3]["id"], "audio-m4a");
        assert_eq!(q[4]["id"], "audio-mp3");
    }

    #[test]
    fn encodes_base64_correctly() {
        assert_eq!(encode_base64(b"Man"), "TWFu");
        assert_eq!(encode_base64(b"Ma"), "TWE=");
        assert_eq!(encode_base64(b"M"), "TQ==");
    }

    fn temp_test_dir(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("intclip-web-{label}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_ffmpeg_precedence_env_managed_path_missing() {
        let root = temp_test_dir("ffmpeg-prec");
        let env_bin = root.join("custom-ffmpeg.exe");
        let data_dir = root.join("data");
        let data_bin = data_dir.join("bin");
        let managed_bin = data_bin.join("ffmpeg.exe");
        let path_dir = root.join("sys-path");
        let path_bin = path_dir.join("ffmpeg.exe");
        let missing_env = root.join("does-not-exist.exe");

        std::fs::create_dir_all(&data_bin).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::write(&env_bin, b"env").unwrap();
        std::fs::write(&managed_bin, b"managed").unwrap();
        std::fs::write(&path_bin, b"path").unwrap();

        let names = &["ffmpeg.exe", "ffmpeg"];

        // Env wins over managed and PATH.
        let resolved = resolve_tool_with(
            Some(env_bin.as_os_str()),
            Some(&data_dir),
            None,
            Some(path_dir.as_os_str()),
            names,
            true,
        )
        .unwrap();
        assert_eq!(resolved.source, ToolSource::Env);
        assert_eq!(resolved.path, env_bin);

        // Non-existent env falls through to managed <data_dir>/bin/.
        let resolved = resolve_tool_with(
            Some(missing_env.as_os_str()),
            Some(&data_dir),
            None,
            Some(path_dir.as_os_str()),
            names,
            true,
        )
        .unwrap();
        assert_eq!(resolved.source, ToolSource::Managed);
        assert_eq!(resolved.path, managed_bin);

        // Without managed binary, falls back to PATH.
        std::fs::remove_file(&managed_bin).unwrap();
        let resolved = resolve_tool_with(
            None,
            Some(&data_dir),
            None,
            Some(path_dir.as_os_str()),
            names,
            true,
        )
        .unwrap();
        assert_eq!(resolved.source, ToolSource::Path);
        assert_eq!(resolved.path, path_bin);

        // Missing everywhere returns None.
        std::fs::remove_file(&path_bin).unwrap();
        assert!(resolve_tool_with(None, Some(&data_dir), None, Some(path_dir.as_os_str()), names, true).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_managed_ffprobe_in_data_bin() {
        let root = temp_test_dir("ffprobe-managed");
        let data_dir = root.join("data");
        let bin_dir = data_dir.join("bin");
        let ffprobe_path = bin_dir.join("ffprobe.exe");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(&ffprobe_path, b"ffprobe").unwrap();

        let resolved = resolve_tool_with(
            None,
            Some(&data_dir),
            None,
            None,
            &["ffprobe.exe", "ffprobe"],
            true,
        )
        .unwrap();
        assert_eq!(resolved.source, ToolSource::Managed);
        assert_eq!(resolved.path, ffprobe_path);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ytdlp_download_args_include_ffmpeg_location_when_present() {
        let bin_dir = PathBuf::from(r"C:\IntClip\data\bin");
        let ffmpeg = bin_dir.join("ffmpeg.exe");
        let out = PathBuf::from(r"C:\Downloads\video.mp4");

        let args_with = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            Some(&ffmpeg),
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pos = args_with
            .iter()
            .position(|a| a == "--ffmpeg-location")
            .expect("expected --ffmpeg-location");
        assert_eq!(args_with[pos + 1], bin_dir.as_os_str());

        let args_without = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!args_without.iter().any(|a| a == "--ffmpeg-location"));
    }

    #[test]
    fn ytdlp_download_args_include_limit_rate_when_nonzero() {
        let out = PathBuf::from(r"C:\Downloads\video.mp4");

        let limited = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            1024,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pos = limited
            .iter()
            .position(|a| a == "--limit-rate")
            .expect("expected --limit-rate");
        assert_eq!(limited[pos + 1], "1024K");

        let unlimited = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!unlimited.iter().any(|a| a == "--limit-rate"));
    }

    #[test]
    fn ytdlp_download_args_support_audio_only_m4a_and_mp3() {
        let out = PathBuf::from(r"C:\Downloads\song.m4a");
        let m4a = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "bestaudio[ext=m4a]/bestaudio/best",
            OutputFormat::M4a,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(m4a.iter().any(|a| a == "-x"));
        let fmt_pos = m4a.iter().position(|a| a == "--audio-format").unwrap();
        assert_eq!(m4a[fmt_pos + 1], "m4a");
        assert!(!m4a.iter().any(|a| a == "--merge-output-format"));
        let o_pos = m4a.iter().position(|a| a == "-o").unwrap();
        assert_eq!(m4a[o_pos + 1], r"C:\Downloads\song.%(ext)s");

        let mp3_out = PathBuf::from(r"C:\Downloads\song.mp3");
        let mp3 = build_ytdlp_download_args(
            "https://example.com/watch",
            &mp3_out,
            "bestaudio/best",
            OutputFormat::Mp3,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(mp3.iter().any(|a| a == "-x"));
        let fmt_pos = mp3.iter().position(|a| a == "--audio-format").unwrap();
        assert_eq!(mp3[fmt_pos + 1], "mp3");
        let o_pos = mp3.iter().position(|a| a == "-o").unwrap();
        assert_eq!(mp3[o_pos + 1], r"C:\Downloads\song.%(ext)s");
    }

    #[test]
    fn ytdlp_download_args_use_partial_temp_dir_and_continue_when_enabled() {
        let out = PathBuf::from(r"C:\Downloads\video.mp4");
        let partial = PathBuf::from(r"C:\Data\.partial\job-1");
        let args = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            Some(&partial),
            None,
            None,
        )
        .unwrap();
        assert!(args.iter().any(|a| a == "--continue"));
        assert!(!args.iter().any(|a| a == "--no-part"));
        let p_values: Vec<_> = args
            .windows(2)
            .filter(|w| w[0] == "-P")
            .map(|w| w[1].to_string_lossy().into_owned())
            .collect();
        assert_eq!(p_values, vec![r"home:C:\Downloads", r"temp:C:\Data\.partial\job-1"]);
        let o_pos = args.iter().position(|a| a == "-o").unwrap();
        assert_eq!(args[o_pos + 1], "video.mp4");

        let audio_out = PathBuf::from(r"C:\Downloads\track.m4a");
        let audio_args = build_ytdlp_download_args(
            "https://example.com/watch",
            &audio_out,
            "bestaudio[ext=m4a]/bestaudio/best",
            OutputFormat::M4a,
            4,
            None,
            0,
            false,
            None,
            Some(&partial),
            None,
            None,
        )
        .unwrap();
        assert!(audio_args.iter().any(|a| a == "--continue"));
        assert!(!audio_args.iter().any(|a| a == "--no-part"));
        let o_pos = audio_args.iter().position(|a| a == "-o").unwrap();
        assert_eq!(audio_args[o_pos + 1], "track.%(ext)s");
    }

    #[test]
    fn ytdlp_download_args_include_download_sections_and_force_keyframes() {
        let out = PathBuf::from(r"C:\Downloads\clip.mp4");
        let fast = ClipRange {
            start_seconds: Some(70.0),
            end_seconds: Some(165.0),
            accurate: false,
        };
        let args_fast = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            Some(&fast),
            None,
        )
        .unwrap();
        let pos = args_fast
            .iter()
            .position(|a| a == "--download-sections")
            .expect("expected --download-sections");
        assert_eq!(args_fast[pos + 1], "*00:01:10-00:02:45");
        assert!(!args_fast.iter().any(|a| a == "--force-keyframes-at-cuts"));

        let accurate = ClipRange {
            start_seconds: Some(70.0),
            end_seconds: Some(165.0),
            accurate: true,
        };
        let args_acc = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            Some(&accurate),
            None,
        )
        .unwrap();
        assert!(args_acc.iter().any(|a| a == "--force-keyframes-at-cuts"));

        let start_only = ClipRange {
            start_seconds: Some(70.0),
            end_seconds: None,
            accurate: false,
        };
        let args_start = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            Some(&start_only),
            None,
        )
        .unwrap();
        let pos = args_start.iter().position(|a| a == "--download-sections").unwrap();
        assert_eq!(args_start[pos + 1], "*00:01:10-inf");

        let end_only = ClipRange {
            start_seconds: None,
            end_seconds: Some(165.0),
            accurate: false,
        };
        let args_end = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            Some(&end_only),
            None,
        )
        .unwrap();
        let pos = args_end.iter().position(|a| a == "--download-sections").unwrap();
        assert_eq!(args_end[pos + 1], "*00:00:00-00:02:45");

        let args_none = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!args_none.iter().any(|a| a == "--download-sections"));
        assert!(!args_none.iter().any(|a| a == "--force-keyframes-at-cuts"));
    }

    #[test]
    fn extract_ytdlp_subtitles_parses_manual_and_auto_and_skips_live_chat() {
        let meta = json!({
            "subtitles": {
                "en": [{ "ext": "vtt", "name": "English" }],
                "live_chat": [{ "ext": "json" }]
            },
            "automatic_captions": {
                "en": [{ "ext": "vtt", "name": "English (auto)" }],
                "id": [{ "ext": "vtt", "name": "Indonesian" }],
                "live_chat": [{ "ext": "json" }]
            }
        });
        let subs = extract_ytdlp_subtitles(&meta);
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0]["lang"], "en");
        assert_eq!(subs[0]["source"], "manual");
        assert_eq!(subs[0]["label"], "English");
        assert_eq!(subs[1]["lang"], "id");
        assert_eq!(subs[1]["source"], "auto");
    }

    #[test]
    fn ytdlp_download_args_include_subtitle_flags_and_skip_audio_only() {
        let out = PathBuf::from(r"C:\Downloads\video.mp4");
        let ffmpeg = PathBuf::from(r"C:\Tools\ffmpeg.exe");
        let srt = SubtitleOptions {
            mode: SubtitleMode::SidecarSrt,
            languages: vec!["en".into(), "id".into()],
        };
        let srt_args = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            Some(&ffmpeg),
            0,
            false,
            None,
            None,
            None,
            Some(&srt),
        )
        .unwrap();
        assert!(srt_args.iter().any(|a| a == "--write-subs"));
        assert!(srt_args.iter().any(|a| a == "--write-auto-subs"));
        let langs_pos = srt_args.iter().position(|a| a == "--sub-langs").unwrap();
        assert_eq!(srt_args[langs_pos + 1], "en,id");
        let conv_pos = srt_args.iter().position(|a| a == "--convert-subs").unwrap();
        assert_eq!(srt_args[conv_pos + 1], "srt");

        let embed = SubtitleOptions {
            mode: SubtitleMode::EmbedMp4,
            languages: vec!["en".into()],
        };
        let embed_args = build_ytdlp_download_args(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            Some(&ffmpeg),
            0,
            false,
            None,
            None,
            None,
            Some(&embed),
        )
        .unwrap();
        assert!(embed_args.iter().any(|a| a == "--embed-subs"));

        let audio_args = build_ytdlp_download_args(
            "https://example.com/watch",
            &PathBuf::from(r"C:\Downloads\audio.m4a"),
            "bestaudio",
            OutputFormat::M4a,
            4,
            Some(&ffmpeg),
            0,
            false,
            None,
            None,
            None,
            Some(&embed),
        )
        .unwrap();
        assert!(!audio_args.iter().any(|a| a == "--write-subs"));
        assert!(!audio_args.iter().any(|a| a == "--embed-subs"));
    }

    #[test]
    fn ytdlp_playlist_args_enforce_cap_pagination_and_fail_closed_proxy() {
        let direct = build_ytdlp_playlist_args(
            "https://www.youtube.com/playlist?list=PL123",
            0,
            DEFAULT_PLAYLIST_LIMIT,
            false,
            None,
        )
        .unwrap();
        assert!(direct.contains(&"--flat-playlist".to_owned()));
        assert!(direct.contains(&"--dump-single-json".to_owned()));
        let start_pos = direct.iter().position(|a| a == "--playlist-start").unwrap();
        assert_eq!(direct[start_pos + 1], "1");
        let end_pos = direct.iter().position(|a| a == "--playlist-end").unwrap();
        assert_eq!(direct[end_pos + 1], "101");
        let proxy_pos = direct.iter().position(|a| a == "--proxy").unwrap();
        assert_eq!(direct[proxy_pos + 1], "");
        assert_eq!(
            direct.last().map(String::as_str),
            Some("https://www.youtube.com/playlist?list=PL123")
        );

        let paged = build_ytdlp_playlist_args(
            "https://www.youtube.com/playlist?list=PL123",
            100,
            9999,
            true,
            Some("http://127.0.0.1:8080"),
        )
        .unwrap();
        let start_pos = paged.iter().position(|a| a == "--playlist-start").unwrap();
        assert_eq!(paged[start_pos + 1], "101");
        let end_pos = paged.iter().position(|a| a == "--playlist-end").unwrap();
        assert_eq!(paged[end_pos + 1], "601");
        let proxy_pos = paged.iter().position(|a| a == "--proxy").unwrap();
        assert_eq!(paged[proxy_pos + 1], "http://127.0.0.1:8080");

        let err = build_ytdlp_playlist_args(
            "https://www.youtube.com/playlist?list=PL123",
            0,
            100,
            true,
            None,
        )
        .unwrap_err();
        assert!(err.contains("HLS_PROXY_URL"));
    }

    #[test]
    fn parses_flat_playlist_json_with_missing_fields_unavailable_entries_and_pagination() {
        let meta = json!({
            "title": "Sample Playlist",
            "extractor_key": "YoutubeTab",
            "entries": [
                {
                    "id": "abc123",
                    "url": "abc123",
                    "title": "First Video",
                    "duration": 125.0,
                    "ie_key": "Youtube",
                    "thumbnails": [
                        { "url": "https://img.test/small.jpg", "width": 120 },
                        { "url": "https://img.test/med.jpg", "width": 320 },
                        { "url": "https://img.test/big.jpg", "width": 1280 }
                    ]
                },
                null,
                {
                    "id": "del1",
                    "url": "https://www.youtube.com/watch?v=del1",
                    "title": "[Deleted video]"
                },
                {
                    "id": "priv1",
                    "url": "https://www.youtube.com/watch?v=priv1",
                    "title": " [Private video] "
                },
                {
                    "id": "no_thumb",
                    "url": "https://example.test/video-2",
                    "title": "Second Playable"
                },
                {
                    "id": "extra_item",
                    "url": "https://example.test/video-3",
                    "title": "Third Page Trigger"
                }
            ]
        });

        let parsed = parse_ytdlp_playlist_json(&meta, 0, 5).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Sample Playlist"));
        assert_eq!(parsed.extractor.as_deref(), Some("YoutubeTab"));
        assert_eq!(parsed.offset, 0);
        assert_eq!(parsed.limit, 5);
        assert_eq!(parsed.next_offset, 5);
        assert!(parsed.has_more);
        assert_eq!(parsed.skipped_count, 3);
        assert_eq!(parsed.entries.len(), 2);

        assert_eq!(parsed.entries[0].index, 1);
        assert_eq!(parsed.entries[0].title, "First Video");
        assert_eq!(
            parsed.entries[0].url,
            "https://www.youtube.com/watch?v=abc123"
        );
        assert_eq!(parsed.entries[0].duration_secs, Some(125.0));
        assert_eq!(
            parsed.entries[0].thumbnail_url.as_deref(),
            Some("https://img.test/med.jpg")
        );

        assert_eq!(parsed.entries[1].index, 5);
        assert_eq!(parsed.entries[1].url, "https://example.test/video-2");
        assert_eq!(parsed.entries[1].duration_secs, None);
        assert_eq!(parsed.entries[1].thumbnail_url, None);
    }

    #[test]
    fn parses_single_video_fallback_in_playlist_json() {
        let meta = json!({
            "id": "single1",
            "title": "Single Clip",
            "webpage_url": "https://example.test/single1",
            "duration": 42.5,
            "thumbnail": "https://img.test/single.jpg"
        });
        let parsed = parse_ytdlp_playlist_json(&meta, 0, 100).unwrap();
        assert_eq!(parsed.total_count, Some(1));
        assert!(!parsed.has_more);
        assert_eq!(parsed.next_offset, 1);
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].title, "Single Clip");
        assert_eq!(parsed.entries[0].url, "https://example.test/single1");
        assert_eq!(parsed.entries[0].duration_secs, Some(42.5));
        assert_eq!(
            parsed.entries[0].thumbnail_url.as_deref(),
            Some("https://img.test/single.jpg")
        );
    }

    #[test]
    fn ytdlp_download_args_include_resilient_retry_flags() {
        let out = PathBuf::from(r"C:\Downloads\video.mp4");
        let args = build_ytdlp_download_args(
            "https://www.youtube.com/watch?v=abc123",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let pairs: Vec<(String, String)> = args
            .windows(2)
            .map(|w| {
                (
                    w[0].to_string_lossy().into_owned(),
                    w[1].to_string_lossy().into_owned(),
                )
            })
            .collect();
        assert!(pairs.contains(&("--retries".into(), "5".into())));
        assert!(pairs.contains(&("--fragment-retries".into(), "6".into())));
        assert!(pairs.contains(&("--extractor-retries".into(), "3".into())));
        assert!(pairs.contains(&("--retry-sleep".into(), "http:exp=1:15".into())));
        assert!(pairs.contains(&("--retry-sleep".into(), "fragment:exp=1:15".into())));
    }

    #[test]
    fn retryable_ytdlp_error_distinguishes_transient_from_permanent_403() {
        assert!(is_retryable_ytdlp_error(
            "unable to download video data: HTTP Error 403: Forbidden"
        ));
        assert!(is_retryable_ytdlp_error(
            "HTTP Error 429: Too Many Requests"
        ));
        assert!(!is_retryable_ytdlp_error(
            "Sign in to confirm you're not a bot. HTTP Error 403: Forbidden"
        ));
        assert!(!is_retryable_ytdlp_error(
            "Private video. HTTP Error 403: Forbidden"
        ));
        assert!(!is_retryable_ytdlp_error(
            "Unsupported URL: https://example.com/nope"
        ));
    }

    #[test]
    fn playlist_pagination_stops_when_short_page_returned_despite_higher_total_count() {
        // Simulates YouTube reporting playlist_count=100 while omitting 10 deleted videos,
        // so yt-dlp's lookahead query (1..=101) only yields 3 entries (< limit=5).
        let meta = json!({
            "title": "Playlist With Hidden Deleted Entries",
            "extractor_key": "YoutubeTab",
            "playlist_count": 100,
            "entries": [
                { "id": "vid1", "url": "vid1", "title": "Ep 1", "ie_key": "Youtube" },
                { "id": "vid2", "url": "vid2", "title": "Ep 2", "ie_key": "Youtube" },
                { "id": "vid3", "url": "vid3", "title": "Ep 3", "ie_key": "Youtube" }
            ]
        });
        let parsed = parse_ytdlp_playlist_json(&meta, 0, 5).unwrap();
        assert_eq!(parsed.entries.len(), 3);
        assert!(
            !parsed.has_more,
            "short page must stop pagination instead of looping Load more"
        );
    }

    #[test]
    fn flags_youtube_hidden_null_title_entries_as_unavailable_without_skipping() {
        let meta = json!({
            "title": "Mixed Playlist",
            "extractor_key": "YoutubeTab",
            "entries": [
                {
                    "id": "pub1",
                    "url": "https://www.youtube.com/watch?v=pub1",
                    "title": "Public Episode",
                    "duration": 1449.0,
                    "channel": "Muse Indonesia",
                    "ie_key": "Youtube",
                    "thumbnails": [{ "url": "https://i.ytimg.com/vi/pub1/hqdefault.jpg", "width": 336 }]
                },
                {
                    "id": "hid1",
                    "url": "https://www.youtube.com/watch?v=hid1",
                    "title": null,
                    "duration": null,
                    "view_count": null,
                    "channel_url": null,
                    "uploader_url": null,
                    "ie_key": "Youtube",
                    "thumbnails": [{ "url": "https://i.ytimg.com/vi/hid1/hqdefault.jpg", "width": 336 }]
                },
                {
                    "id": "priv_flag",
                    "url": "https://www.youtube.com/watch?v=priv_flag",
                    "title": "Members or Private",
                    "availability": "private",
                    "ie_key": "Youtube",
                    "thumbnails": [{ "url": "https://i.ytimg.com/vi/priv_flag/hqdefault.jpg", "width": 336 }]
                }
            ]
        });

        let parsed = parse_ytdlp_playlist_json(&meta, 0, 10).unwrap();
        assert_eq!(parsed.entries.len(), 3);
        assert_eq!(parsed.skipped_count, 0);

        assert!(!parsed.entries[0].unavailable);
        assert!(parsed.entries[0].thumbnail_url.is_some());

        assert!(parsed.entries[1].unavailable);
        assert_eq!(parsed.entries[1].title, "Video 2");
        assert_eq!(parsed.entries[1].thumbnail_url, None);

        assert!(parsed.entries[2].unavailable);
        assert_eq!(parsed.entries[2].thumbnail_url, None);
    }

    #[test]
    fn ffmpeg_section_http_error_detects_403_exit_code_and_cleans_message() {
        let stderr = "ERROR: ffmpeg exited with code 3436169992";
        assert!(is_ffmpeg_section_http_error(stderr));
        assert!(is_retryable_ytdlp_error(stderr));
        let cleaned = clean_ytdlp_error(stderr);
        assert!(cleaned.contains("HTTP 403 Forbidden"));
        assert!(cleaned.contains("3436169992"));
    }

    #[test]
    fn local_trim_ffmpeg_args_support_mp4_fast_accurate_and_audio_formats() {
        let clip_fast = ClipRange {
            start_seconds: Some(306.0),
            end_seconds: Some(1107.0),
            accurate: false,
        };
        let fast_args: Vec<String> = build_local_trim_ffmpeg_args(
            Path::new("src.mp4"),
            Path::new("out.mp4"),
            &clip_fast,
            OutputFormat::Mp4,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(fast_args.windows(2).any(|w| w == ["-ss", "306.000"]));
        assert!(fast_args.windows(2).any(|w| w == ["-t", "801.000"]));
        assert!(fast_args.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(fast_args.windows(2).any(|w| w == ["-movflags", "+faststart"]));

        let clip_acc = ClipRange {
            start_seconds: Some(10.0),
            end_seconds: Some(25.0),
            accurate: true,
        };
        let acc_args: Vec<String> = build_local_trim_ffmpeg_args(
            Path::new("src.mp4"),
            Path::new("out.mp4"),
            &clip_acc,
            OutputFormat::Mp4,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(acc_args.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(acc_args.windows(2).any(|w| w == ["-c:a", "aac"]));

        let m4a_args: Vec<String> = build_local_trim_ffmpeg_args(
            Path::new("src.m4a"),
            Path::new("out.m4a"),
            &clip_fast,
            OutputFormat::M4a,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(m4a_args.contains(&"-vn".to_owned()));
        assert!(m4a_args.windows(2).any(|w| w == ["-c:a", "copy"]));

        let mp3_args: Vec<String> = build_local_trim_ffmpeg_args(
            Path::new("src.mp3"),
            Path::new("out.mp3"),
            &clip_acc,
            OutputFormat::Mp3,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(mp3_args.contains(&"-vn".to_owned()));
        assert!(mp3_args.windows(2).any(|w| w == ["-c:a", "libmp3lame"]));
    }

    #[test]
    fn extract_ytdlp_audio_tracks_and_multistream_selector() {
        let meta = json!({
            "formats": [
                { "format_id": "137", "vcodec": "avc1", "acodec": "none", "ext": "mp4" },
                { "format_id": "140-en", "vcodec": "none", "acodec": "mp4a", "ext": "m4a", "abr": 128.0, "language": "en", "format_note": "English original", "language_preference": 10 },
                { "format_id": "251-ja", "vcodec": "none", "acodec": "opus", "ext": "webm", "abr": 160.0, "language": "ja", "format_note": "Japanese" }
            ]
        });
        let tracks = extract_ytdlp_audio_tracks(&meta);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0]["id"], "140-en");
        assert_eq!(tracks[0]["isDefault"], true);
        assert_eq!(tracks[1]["id"], "251-ja");

        let (sel_single, multi_single) =
            format_selector_for_audio(Some("web-h1080"), &["140-en".into()]);
        assert!(!multi_single);
        assert!(sel_single.contains("+140-en"));

        let (sel_multi, multi_flag) =
            format_selector_for_audio(Some("web-h720"), &["140-en".into(), "251-ja".into()]);
        assert!(multi_flag);
        assert!(sel_multi.contains("+140-en+251-ja"));
    }

    #[test]
    fn ytdlp_embed_metadata_adds_flags_with_ffmpeg_and_skips_without() {
        let out = PathBuf::from(r"C:\Downloads\video.mp4");
        let ffmpeg = PathBuf::from(r"C:\Tools\ffmpeg.exe");
        let with_ffmpeg: Vec<String> = build_ytdlp_download_args_ext(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            Some(&ffmpeg),
            0,
            false,
            None,
            None,
            None,
            None,
            true,
            true,
        )
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(with_ffmpeg.contains(&"--audio-multistreams".into()));
        assert!(with_ffmpeg.contains(&"--embed-metadata".into()));
        assert!(with_ffmpeg.contains(&"--embed-thumbnail".into()));
        assert!(with_ffmpeg.contains(&"--embed-chapters".into()));

        let without_ffmpeg: Vec<String> = build_ytdlp_download_args_ext(
            "https://example.com/watch",
            &out,
            "best",
            OutputFormat::Mp4,
            4,
            None,
            0,
            false,
            None,
            None,
            None,
            None,
            false,
            true,
        )
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert!(!without_ffmpeg.contains(&"--embed-metadata".into()));
        assert!(!without_ffmpeg.contains(&"--embed-thumbnail".into()));
        assert!(!without_ffmpeg.contains(&"--embed-chapters".into()));
    }

    #[test]
    fn ytdlp_output_target_escapes_percent_and_leading_dash() {
        let pct = PathBuf::from(r"C:\Downloads\100% Real.mp4");
        assert_eq!(
            ytdlp_output_target(&pct, OutputFormat::Mp4),
            PathBuf::from(r"C:\Downloads\100%% Real.mp4")
        );
        let (dir, rel_mp4) = ytdlp_relative_output_target(&pct, OutputFormat::Mp4).unwrap();
        assert_eq!(dir, PathBuf::from(r"C:\Downloads"));
        assert_eq!(rel_mp4, "100%% Real.mp4");

        let dash_audio = PathBuf::from(r"C:\Downloads\-leading 50%.m4a");
        let (_, rel_audio) = ytdlp_relative_output_target(&dash_audio, OutputFormat::M4a).unwrap();
        assert_eq!(rel_audio, "./-leading 50%%.%(ext)s");
    }

    #[test]
    fn ytdlp_errno22_detection_and_staged_output_relocation() {
        assert!(is_ytdlp_path_errno22_error(
            "ERROR: Unable to download video: [Errno 22] Invalid argument"
        ));
        assert!(!is_ytdlp_path_errno22_error(
            "ERROR: unable to download video data: HTTP Error 403: Forbidden"
        ));

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("intclip-ytdlp-relocate-{nanos}"));
        let stage_dir = root.join("partial");
        let out_dir = root.join("out");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let staged_mp4 = stage_dir.join("download.mp4");
        let staged_sub = stage_dir.join("download.en.srt");
        std::fs::write(&staged_mp4, b"video-bytes").unwrap();
        std::fs::write(&staged_sub, b"1\n00:00:00,000 --> 00:00:01,000\nhi\n").unwrap();

        let final_mp4 = out_dir.join("Asmongold's $100K AI Game Jam — Avoid These 6 Mistakes.mp4");
        relocate_staged_ytdlp_output(&staged_mp4, &final_mp4, true).unwrap();

        assert!(final_mp4.is_file());
        assert_eq!(std::fs::read(&final_mp4).unwrap(), b"video-bytes");
        assert!(out_dir
            .join("Asmongold's $100K AI Game Jam — Avoid These 6 Mistakes.en.srt")
            .is_file());
        assert!(!staged_mp4.exists());
        assert!(!staged_sub.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
