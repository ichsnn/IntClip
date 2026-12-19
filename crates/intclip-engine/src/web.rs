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

pub struct WebInspect {
    pub title: Option<String>,
    pub thumbnail: Option<String>,
    pub extractor: Option<String>,
    pub duration_secs: Option<f64>,
    pub qualities: Vec<Value>,
    pub selected_id: String,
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
}

pub fn find_ytdlp() -> Option<PathBuf> {
    find_tool("YTDLP_PATH", &["yt-dlp.exe", "yt-dlp"])
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    find_tool("FFMPEG_PATH", &["ffmpeg.exe", "ffmpeg"])
}

fn find_tool(env_key: &str, names: &[&str]) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os(env_key) {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(data_dir) = std::env::var_os("INTCLIP_DATA_DIR") {
        let dir = PathBuf::from(data_dir);
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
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

    Ok(WebInspect {
        title,
        thumbnail,
        extractor,
        duration_secs,
        qualities,
        selected_id,
    })
}

pub fn quality_label_for(quality_id: Option<&str>) -> String {
    match quality_id {
        Some(id) if id.starts_with("web-h") => format!("{}p", &id[5..]),
        _ => "Best available".to_owned(),
    }
}

pub fn format_selector_for(quality_id: Option<&str>) -> String {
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

pub fn download_ytdlp(
    url: &str,
    out_path: &Path,
    quality_id: Option<&str>,
    concurrency: usize,
    use_proxy: bool,
    proxy_url: Option<&str>,
    cancel: &Arc<AtomicBool>,
    on_progress: impl Fn(WebProgress) + Send + Sync + 'static,
) -> Result<WebDownloadOutput, String> {
    let bin = find_ytdlp().ok_or_else(|| {
        "yt-dlp is not installed. Install it (e.g. winget install yt-dlp.yt-dlp) to download from YouTube and other websites.".to_owned()
    })?;
    let selector = format_selector_for(quality_id);
    let label = quality_label_for(quality_id);
    let fragments = concurrency.clamp(1, 16).to_string();

    let mut cmd = Command::new(&bin);
    cmd.args([
        "--newline",
        "--progress",
        "--no-playlist",
        "--no-part",
        "--no-mtime",
        "--no-warnings",
        "--no-color",
        "--merge-output-format",
        "mp4",
        "--concurrent-fragments",
        &fragments,
    ]);
    if let Some(ffmpeg) = find_ffmpeg() {
        if let Some(dir) = ffmpeg.parent() {
            cmd.arg("--ffmpeg-location").arg(dir);
        }
    }
    apply_proxy_arg(&mut cmd, use_proxy, proxy_url)?;
    cmd.arg("-f")
        .arg(&selector)
        .arg("-o")
        .arg(out_path)
        .arg("--")
        .arg(url);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start yt-dlp: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let on_progress = Arc::new(on_progress);
    let last_bytes = Arc::new(Mutex::new(0u64));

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
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stdout_handle {
                let _ = h.join();
            }
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            let _ = std::fs::remove_file(out_path);
            return Err("Download cancelled.".to_owned());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => thread::sleep(Duration::from_millis(120)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed waiting for yt-dlp: {e}"));
            }
        }
    };

    if let Some(h) = stdout_handle {
        let _ = h.join();
    }
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let _ = std::fs::remove_file(out_path);
        return Err(clean_ytdlp_error(&stderr_text));
    }

    let size_bytes = std::fs::metadata(out_path)
        .map(|m| m.len())
        .map_err(|_| "yt-dlp finished, but output file was not found.".to_owned())?;
    let downloaded_bytes = (*last_bytes.lock().unwrap()).max(size_bytes);

    Ok(WebDownloadOutput {
        path: out_path.to_path_buf(),
        size_bytes,
        downloaded_bytes,
        quality_label: label,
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
        Some(msg) => msg.trim_start_matches("ERROR:").trim().to_owned(),
        None => "yt-dlp could not extract video information from this URL.".to_owned(),
    }
}

fn parse_progress_line(line: &str) -> Option<WebProgress> {
    let trimmed = line.trim();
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
        assert_eq!(q.len(), 3);
        assert_eq!(q[1]["id"], "web-h1080");
        assert_eq!(q[1]["label"], "1080p60 · ~50 MB");
        assert_eq!(q[2]["id"], "web-h720");
    }

    #[test]
    fn encodes_base64_correctly() {
        assert_eq!(encode_base64(b"Man"), "TWFu");
        assert_eq!(encode_base64(b"Ma"), "TWE=");
        assert_eq!(encode_base64(b"M"), "TQ==");
    }
}
