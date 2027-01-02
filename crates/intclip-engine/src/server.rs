//! Loopback HTTP/1.1 and SSE server exposing [`crate::Engine`] to desktop and extension clients.

use crate::Engine;
use crate::engine::{
    App, apply_jobs_group_update, apply_settings_update, cancel_job_inner, clear_partial_cache,
    delete_job_inner, extract_audio_job_inner, find_duplicate_jobs, ip_check_inner,
    job_output_path, job_thumbnail_bytes, move_job_to_top_inner, pause_job_inner, public_job,
    qualities_inner, reorder_queue_inner, resolve_completed_file, resolve_playlist_request,
    resume_job_inner, retrim_job_inner, retry_job_inner, start_download_inner, thumbnail_inner,
    update_proxy_auth_inner, valid_id,
};
use intclip_core::OutputFormat;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

thread_local! {
    static CURRENT_CORS_ORIGIN: RefCell<Option<String>> = const { RefCell::new(None) };
}

struct CorsScope(Option<String>);

impl CorsScope {
    fn enter(origin: Option<&str>) -> Self {
        let prev = CURRENT_CORS_ORIGIN.with(|slot| slot.replace(origin.map(str::to_owned)));
        Self(prev)
    }
}

impl Drop for CorsScope {
    fn drop(&mut self) {
        let prev = self.0.take();
        CURRENT_CORS_ORIGIN.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

pub(crate) fn cors_headers(cors_origin: Option<&str>, include_methods: bool) -> String {
    let Some(origin) = cors_origin else {
        return String::new();
    };
    if include_methods {
        format!(
            "Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, X-IntClip-Token, X-IntClip-Client\r\n"
        )
    } else {
        format!("Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n")
    }
}

fn current_cors_headers(include_methods: bool) -> String {
    CURRENT_CORS_ORIGIN.with(|slot| cors_headers(slot.borrow().as_deref(), include_methods))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn header_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.lines().skip(1).find_map(|line| {
        line.split_once(':')
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
    })
}

fn is_allowed_extension_origin(origin: &str, allowed_ids: &[String]) -> bool {
    let id = origin
        .strip_prefix("chrome-extension://")
        .or_else(|| origin.strip_prefix("edge-extension://"))
        .or_else(|| origin.strip_prefix("moz-extension://"));
    let Some(id) = id else {
        return false;
    };
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return false;
    }
    if allowed_ids.is_empty() {
        true
    } else {
        allowed_ids.iter().any(|allowed| allowed == id)
    }
}

pub(crate) fn authorize_request<'a>(
    header: &'a str,
    method: &str,
    path: &str,
    app_token: &str,
    require_token: bool,
    allowed_ids: &[String],
) -> Result<Option<&'a str>, (u16, &'static str)> {
    let cors_origin = if let Some(origin) = header_value(header, "origin") {
        if is_allowed_extension_origin(origin, allowed_ids) {
            Some(origin)
        } else {
            return Err((403, "Origin not allowed."));
        }
    } else {
        None
    };

    let has_valid_token = header_value(header, "x-intclip-token")
        .is_some_and(|t| constant_time_eq(t.as_bytes(), app_token.as_bytes()));
    let has_extension_client_header = header_value(header, "x-intclip-client")
        .is_some_and(|v| v.eq_ignore_ascii_case("extension"));

    if !has_valid_token && cors_origin.is_none() {
        if let Some(referer) = header_value(header, "referer") {
            let lower = referer.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                return Err((403, "Cross-origin referer not allowed."));
            }
        }
        if let Some(fetch_site) = header_value(header, "sec-fetch-site") {
            if fetch_site.eq_ignore_ascii_case("cross-site")
                || fetch_site.eq_ignore_ascii_case("same-site")
            {
                return Err((403, "Cross-site request not allowed."));
            }
        }
    }

    if method == "OPTIONS" {
        return Ok(cors_origin);
    }
    if method == "GET" && path == "/health" {
        return Ok(cors_origin);
    }
    if path == "/proxy-auth" {
        return if has_valid_token {
            Ok(cors_origin)
        } else {
            Err((401, "Authentication required."))
        };
    }
    let authorized = if require_token {
        has_valid_token
    } else {
        has_valid_token
            || cors_origin.is_some()
            || (has_extension_client_header && allowed_ids.is_empty())
    };
    if authorized {
        Ok(cors_origin)
    } else {
        Err((401, "Authentication required."))
    }
}

/// Serve the loopback HTTP/1.1 + SSE API for `engine` until the listener fails.
pub fn serve(listener: TcpListener, engine: Engine) -> std::io::Result<()> {
    let app = Arc::clone(engine.app());
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let state = Arc::clone(&app);
                std::thread::spawn(move || {
                    if let Err(error) = handle(stream, state) {
                        eprintln!("[http] request I/O error: {error}");
                    }
                });
            }
            Err(error) => eprintln!("Request accept failed: {error}"),
        }
    }
    Ok(())
}

pub(crate) fn respond_result(
    stream: &mut TcpStream,
    ok_status: u16,
    res: Result<Value, (u16, String)>,
) -> std::io::Result<()> {
    match res {
        Ok(val) => response(stream, ok_status, val),
        Err((status, msg)) => response(stream, status, json!({ "error": msg })),
    }
}

fn handle(mut stream: TcpStream, app: Arc<App>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut data = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = i + 4;
            break;
        }
        if data.len() > 32768 {
            return response(
                &mut stream,
                413,
                json!({"error":"Request headers too large."}),
            );
        }
    }
    let header = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let mut parts = header.lines().next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");
    let host_ok = header
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
                .map(|(_, v)| v.trim())
        })
        .is_some_and(|host| {
            host == "127.0.0.1"
                || host.starts_with("127.0.0.1:")
                || host == "localhost"
                || host.starts_with("localhost:")
        });
    if !host_ok {
        return response(&mut stream, 403, json!({"error":"Loopback Host required."}));
    }
    let cors_origin = match authorize_request(
        &header,
        method,
        path,
        &app.api_token,
        app.require_token,
        &app.allowed_extension_ids,
    ) {
        Ok(origin) => origin,
        Err((status, msg)) => return response(&mut stream, status, json!({"error": msg})),
    };
    let _cors_scope = CorsScope::enter(cors_origin);
    let length = header
        .lines()
        .find_map(|l| {
            l.split_once(':')
                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    if length > 100_000 {
        return response(&mut stream, 413, json!({"error":"Request terlalu besar."}));
    }
    while data.len() < header_end + length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    let body = &data[header_end..data.len().min(header_end + length)];
    let payload: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return response(&mut stream, 400, json!({"error":"Invalid JSON body."})),
        }
    };
    if method == "OPTIONS" {
        return empty_response(&mut stream, 204);
    }
    if method == "GET" && path == "/health" {
        return response(&mut stream, 200, app.health_snapshot());
    }
    if method == "GET" && path == "/settings" {
        return response(&mut stream, 200, app.settings_snapshot());
    }
    if method == "POST" && path == "/settings" {
        return respond_result(&mut stream, 200, apply_settings_update(&app, &payload));
    }
    if method == "POST" && path == "/proxy-auth" {
        return respond_result(&mut stream, 200, update_proxy_auth_inner(&app, &payload));
    }
    if method == "POST" && path == "/partial-cache/clear" {
        return response(&mut stream, 200, clear_partial_cache(&app));
    }
    if method == "GET" && path == "/events" {
        return serve_events(stream, &app);
    }
    if method == "GET" && path == "/jobs" {
        return response(&mut stream, 200, app.jobs_snapshot());
    }
    if method == "GET" && path == "/ip-check" {
        let use_proxy = target
            .split('?')
            .nth(1)
            .unwrap_or("")
            .split('&')
            .any(|part| part == "proxy=1");
        return respond_result(&mut stream, 200, ip_check_inner(use_proxy, &app));
    }
    if method == "POST" && path == "/qualities" {
        return respond_result(&mut stream, 200, qualities_inner(&payload, &app));
    }
    if method == "POST" && path == "/playlist" {
        return respond_result(
            &mut stream,
            200,
            resolve_playlist_request(&payload, &app).map_err(|e| (400, e)),
        );
    }
    if method == "POST" && path == "/thumbnail" {
        return respond_result(&mut stream, 200, thumbnail_inner(&payload, &app));
    }
    if method == "POST" && path == "/download" {
        return respond_result(&mut stream, 202, start_download_inner(&payload, &app));
    }
    if method == "PATCH" && path == "/jobs/group" {
        return respond_result(&mut stream, 200, apply_jobs_group_update(&app, &payload));
    }
    if method == "POST" && path == "/jobs/duplicates" {
        return respond_result(&mut stream, 200, find_duplicate_jobs(&app, &payload));
    }
    if method == "POST" && path == "/queue/reorder" {
        return respond_result(&mut stream, 200, reorder_queue_inner(&app, &payload));
    }
    if let Some(id) = path.strip_prefix("/jobs/") {
        if !valid_id(id.split('/').next().unwrap_or("")) {
            return response(&mut stream, 404, json!({"error":"Job tidak ditemukan."}));
        }
        if let Some(id) = id.strip_suffix("/move-top") {
            if method == "POST" {
                return respond_result(&mut stream, 200, move_job_to_top_inner(&app, id));
            }
        }
        if let Some(id) = id.strip_suffix("/extract-audio") {
            if method == "POST" {
                return respond_result(&mut stream, 201, extract_audio_job_inner(&app, id, &payload));
            }
        }
        if let Some(id) = id.strip_suffix("/retrim") {
            if method == "POST" {
                return respond_result(&mut stream, 201, retrim_job_inner(&app, id, &payload));
            }
        }
        if let Some(id) = id.strip_suffix("/pause") {
            if method == "POST" {
                return respond_result(&mut stream, 200, pause_job_inner(&app, id));
            }
        }
        if let Some(id) = id.strip_suffix("/resume") {
            if method == "POST" {
                return respond_result(&mut stream, 202, resume_job_inner(&app, id, &payload));
            }
        }
        if let Some(id) = id.strip_suffix("/cancel") {
            if method == "POST" {
                return respond_result(&mut stream, 200, cancel_job_inner(&app, id));
            }
        }
        if let Some(id) = id.strip_suffix("/retry") {
            if method == "POST" {
                return respond_result(&mut stream, 202, retry_job_inner(&app, id, &payload));
            }
        }
        if let Some(id) = id.strip_suffix("/play") {
            if method == "POST" {
                return play_job(&mut stream, id, &app);
            }
        }
        if let Some(id) = id.strip_suffix("/open-folder") {
            if method == "POST" {
                return open_job_folder(&mut stream, id, &app);
            }
        }
        if let Some(id) = id.strip_suffix("/thumbnail") {
            if method == "GET" {
                return serve_job_thumbnail(&mut stream, id, &app);
            }
        }
        if let Some(id) = id.strip_suffix("/file") {
            if method == "GET" {
                return serve_file(&mut stream, id, &app);
            }
        }
        if method == "GET" {
            let output_dir = app.output_dir();
            let positions = app.queue_positions();
            let job = app.jobs.lock().unwrap().get(id).cloned();
            return match job {
                Some(j) => {
                    let mut pub_j = public_job(&j, &output_dir);
                    pub_j["queuePosition"] = json!(positions.get(id).copied());
                    response(&mut stream, 200, pub_j)
                }
                None => response(&mut stream, 404, json!({"error":"Job tidak ditemukan."})),
            };
        }
        if method == "DELETE" {
            let delete_file = target
                .split('?')
                .nth(1)
                .unwrap_or("")
                .split('&')
                .any(|part| part == "deleteFile=1");
            return respond_result(&mut stream, 200, delete_job_inner(&app, id, delete_file));
        }
    }
    if method == "GET" {
        if let Some(id) = path.strip_prefix("/files/") {
            return serve_file(&mut stream, id, &app);
        }
    }
    response(&mut stream, 404, json!({"error":"Not found"}))
}

fn play_job(s: &mut TcpStream, id: &str, a: &App) -> std::io::Result<()> {
    let path = match resolve_completed_file(id, a) {
        Ok(path) => path,
        Err((status, msg)) => return response(s, status, json!({"error": msg})),
    };
    #[cfg(windows)]
    let spawned = std::process::Command::new("explorer.exe").arg(&path).spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(&path).spawn();

    match spawned {
        Ok(_) => response(s, 200, json!({"ok": true})),
        Err(e) => response(s, 500, json!({"error": format!("Tidak dapat memutar video: {e}")})),
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn format_windows_explorer_select_arg(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    let clean = stripped.replace('/', r"\").replace('"', "");
    format!("/select,\"{clean}\"")
}

fn open_job_folder(s: &mut TcpStream, id: &str, a: &App) -> std::io::Result<()> {
    let path = match resolve_completed_file(id, a) {
        Ok(path) => path,
        Err((status, msg)) => return response(s, status, json!({"error": msg})),
    };
    #[cfg(windows)]
    let spawned = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe")
            .raw_arg(format_windows_explorer_select_arg(&path))
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open")
        .arg("-R")
        .arg(&path)
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = {
        let dir = path.parent().unwrap_or(&path);
        std::process::Command::new("xdg-open").arg(dir).spawn()
    };

    match spawned {
        Ok(_) => response(s, 200, json!({"ok": true})),
        Err(e) => response(s, 500, json!({"error": format!("Tidak dapat membuka folder: {e}")})),
    }
}

fn serve_job_thumbnail(s: &mut TcpStream, id: &str, a: &App) -> std::io::Result<()> {
    let bytes = match job_thumbnail_bytes(id, a) {
        Ok(bytes) => bytes,
        Err((status, msg)) => return response(s, status, json!({"error": msg})),
    };
    let cors = current_cors_headers(false);
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nCache-Control: private, max-age=86400\r\n{cors}Connection: close\r\n\r\n",
        bytes.len()
    )?;
    s.write_all(&bytes)
}

fn serve_file(s: &mut TcpStream, id: &str, a: &App) -> std::io::Result<()> {
    if !valid_id(id) {
        return response(s, 404, json!({"error":"File belum tersedia."}));
    }
    let jobs = a.jobs.lock().unwrap();
    let Some(j) = jobs.get(id) else {
        return response(s, 404, json!({"error":"File belum tersedia."}));
    };
    if j["status"] != "completed" {
        return response(s, 404, json!({"error":"File belum tersedia."}));
    }
    let filename = j["fileName"].as_str().unwrap_or("video.mp4");
    let output_dir = a.output_dir();
    let Some(path) = job_output_path(j, &output_dir) else {
        return response(s, 404, json!({"error":"File tidak ditemukan."}));
    };
    let Ok(mut f) = File::open(&path) else {
        return response(s, 404, json!({"error":"File tidak ditemukan."}));
    };
    let Ok(meta) = f.metadata() else {
        return response(s, 404, json!({"error":"File tidak ditemukan."}));
    };
    let name = filename.replace(['"', '\\'], "_");
    let lower_name = filename.to_ascii_lowercase();
    let content_type = if lower_name.ends_with(".gif") {
        "image/gif"
    } else if lower_name.ends_with(".webp") {
        "image/webp"
    } else {
        OutputFormat::from_file_name(filename).content_type()
    };
    let cors = current_cors_headers(false);
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{}\"\r\n{cors}Connection: close\r\n\r\n",
        meta.len(),
        name
    )?;
    std::io::copy(&mut f, s).map(|_| ())
}

fn response(s: &mut TcpStream, status: u16, value: Value) -> std::io::Result<()> {
    let body = value.to_string();
    let label = match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let cors = current_cors_headers(true);
    write!(
        s,
        "HTTP/1.1 {status} {label}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{cors}Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn format_sse_chunk(data: &str) -> String {
    format!("{:x}\r\n{data}\r\n", data.len())
}

fn write_sse_chunk(stream: &mut TcpStream, data: &str) -> std::io::Result<()> {
    let chunk = format_sse_chunk(data);
    stream.write_all(chunk.as_bytes())?;
    stream.flush()
}

fn serve_events(mut stream: TcpStream, app: &App) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let cors = current_cors_headers(false);
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache, no-store\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n{cors}\r\n"
    );
    stream.write_all(headers.as_bytes())?;
    stream.flush()?;

    let mut seen = app.events.current();
    let initial = app.jobs_snapshot();
    if write_sse_chunk(&mut stream, &format!("event: jobs\ndata: {initial}\n\n")).is_err() {
        return Ok(());
    }

    loop {
        match app.events.wait_for_change(seen, Duration::from_secs(15)) {
            Some(next_seq) => {
                seen = next_seq;
                let snapshot = app.jobs_snapshot();
                if write_sse_chunk(&mut stream, &format!("event: jobs\ndata: {snapshot}\n\n"))
                    .is_err()
                {
                    break;
                }
            }
            None => {
                if write_sse_chunk(&mut stream, ": keepalive\n\n").is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn empty_response(s: &mut TcpStream, status: u16) -> std::io::Result<()> {
    let cors = current_cors_headers(true);
    write!(
        s,
        "HTTP/1.1 {status} No Content\r\n{cors}Connection: close\r\n\r\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_chunked_sse_frame() {
        let frame = format_sse_chunk("event: jobs\ndata: {\"jobs\":[]}\n\n");
        let payload = "event: jobs\ndata: {\"jobs\":[]}\n\n";
        assert_eq!(frame, format!("{:x}\r\n{payload}\r\n", payload.len()));
    }

    #[test]
    fn constant_time_eq_checks_equality() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secrex"));
        assert!(!constant_time_eq(b"secret", b"secret1"));
    }

    #[test]
    fn validates_extension_origins_and_allowlist() {
        assert!(is_allowed_extension_origin(
            "chrome-extension://abcdefghijklmnop",
            &[]
        ));
        assert!(is_allowed_extension_origin(
            "edge-extension://my_ext-123",
            &[]
        ));
        assert!(is_allowed_extension_origin(
            "moz-extension://firefox-ext-id",
            &[]
        ));
        assert!(!is_allowed_extension_origin("https://evil.example", &[]));
        assert!(!is_allowed_extension_origin(
            "chrome-extension://abc/extra",
            &[]
        ));
        assert!(!is_allowed_extension_origin(
            "chrome-extension://abc:8080",
            &[]
        ));
        let allowlist = vec!["allowed-id".to_owned()];
        assert!(is_allowed_extension_origin(
            "chrome-extension://allowed-id",
            &allowlist
        ));
        assert!(!is_allowed_extension_origin(
            "chrome-extension://other-id",
            &allowlist
        ));
    }

    #[test]
    fn authorizes_requests_with_defense_in_depth() {
        let token = "abc123token";
        let empty: Vec<String> = vec![];

        let req_tok = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nX-IntClip-Token: abc123token\r\n\r\n";
        assert_eq!(
            authorize_request(req_tok, "GET", "/jobs", token, true, &empty),
            Ok(None)
        );

        let req_ext = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nOrigin: chrome-extension://myext\r\n\r\n";
        assert_eq!(
            authorize_request(req_ext, "GET", "/jobs", token, false, &empty),
            Ok(Some("chrome-extension://myext"))
        );
        assert_eq!(
            authorize_request(req_ext, "GET", "/jobs", token, true, &empty),
            Err((401, "Authentication required."))
        );

        let req_evil = "GET /health HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nOrigin: https://evil.example\r\n\r\n";
        assert_eq!(
            authorize_request(req_evil, "GET", "/health", token, false, &empty),
            Err((403, "Origin not allowed."))
        );

        let req_ref = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nReferer: https://evil.example/page\r\n\r\n";
        assert_eq!(
            authorize_request(req_ref, "GET", "/jobs", token, false, &empty),
            Err((403, "Cross-origin referer not allowed."))
        );

        let req_sfs = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nSec-Fetch-Site: cross-site\r\n\r\n";
        assert_eq!(
            authorize_request(req_sfs, "GET", "/jobs", token, false, &empty),
            Err((403, "Cross-site request not allowed."))
        );

        let req_plain = "GET /health HTTP/1.1\r\nHost: 127.0.0.1:8787\r\n\r\n";
        assert_eq!(
            authorize_request(req_plain, "GET", "/health", token, false, &empty),
            Ok(None)
        );
        assert_eq!(
            authorize_request(req_plain, "GET", "/jobs", token, false, &empty),
            Err((401, "Authentication required."))
        );

        let req_mv3_get = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nX-IntClip-Client: extension\r\nSec-Fetch-Site: none\r\n\r\n";
        assert_eq!(
            authorize_request(req_mv3_get, "GET", "/jobs", token, false, &empty),
            Ok(None)
        );
        assert_eq!(
            authorize_request(req_mv3_get, "GET", "/jobs", token, true, &empty),
            Err((401, "Authentication required."))
        );
        let allowlist = vec!["allowed-id".to_owned()];
        assert_eq!(
            authorize_request(req_mv3_get, "GET", "/jobs", token, false, &allowlist),
            Err((401, "Authentication required."))
        );
        let req_mv3_evil_origin = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nX-IntClip-Client: extension\r\nOrigin: https://evil.example\r\n\r\n";
        assert_eq!(
            authorize_request(req_mv3_evil_origin, "GET", "/jobs", token, false, &empty),
            Err((403, "Origin not allowed."))
        );
        let req_mv3_evil_ref = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nX-IntClip-Client: extension\r\nReferer: https://evil.example/page\r\n\r\n";
        assert_eq!(
            authorize_request(req_mv3_evil_ref, "GET", "/jobs", token, false, &empty),
            Err((403, "Cross-origin referer not allowed."))
        );
        let req_mv3_cross_site = "GET /jobs HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nX-IntClip-Client: extension\r\nSec-Fetch-Site: cross-site\r\n\r\n";
        assert_eq!(
            authorize_request(req_mv3_cross_site, "GET", "/jobs", token, false, &empty),
            Err((403, "Cross-site request not allowed."))
        );
    }

    #[test]
    fn formats_windows_explorer_select_arg_without_quoting_switch() {
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(
                r"C:\Users\IchsanN\Downloads\IntClip\DLDSS-600_ A Mom—The Kids' Pool.mp4"
            )),
            r#"/select,"C:\Users\IchsanN\Downloads\IntClip\DLDSS-600_ A Mom—The Kids' Pool.mp4""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(r"\\?\C:/Downloads/my video.mp4")),
            r#"/select,"C:\Downloads\my video.mp4""#
        );
    }
}
