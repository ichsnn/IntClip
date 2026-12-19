#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager, State, WindowEvent};

struct EngineProcess {
    base_url: String,
    api_token: String,
    child: Child,
    parent_pipe: Option<ChildStdin>,
    sse_stop: Arc<AtomicBool>,
}

impl EngineProcess {
    fn shutdown(&mut self) {
        self.sse_stop.store(true, Ordering::Relaxed);
        // Closing stdin notifies the engine's parent watchdog to cancel active
        // jobs (including yt-dlp subprocesses) and exit immediately.
        drop(self.parent_pipe.take());
        for _ in 0..10 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_UPDATE_REPO: &str = "ichsnn/IntClip";

#[derive(Default, Clone)]
struct DesktopState(Arc<Mutex<Option<EngineProcess>>>);

fn main() {
    let app = tauri::Builder::default()
        .manage(DesktopState::default())
        .invoke_handler(tauri::generate_handler![
            engine_start,
            engine_request,
            job_thumbnail,
            play_job,
            delete_job,
            show_in_folder,
            install_ytdlp,
            check_app_update,
            install_app_update,
            open_external_url,
            pick_download_folder,
            open_download_folder,
            quit_app
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.emit("intclip-close-requested", ());
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build IntClip desktop");

    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            stop_engine(&app.state::<DesktopState>());
        }
    });
}

#[tauri::command]
async fn play_job(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let (base_url, api_token) = engine_conn(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), &api_token, None)?;
        if job["status"] != "completed" || job["fileAvailable"] != true {
            return Err("Completed file is not available.".into());
        }
        let path = job["output"]["path"]
            .as_str()
            .ok_or("Output path is unavailable.")?;
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open video: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn delete_job(
    state: State<'_, DesktopState>,
    id: String,
    delete_file: bool,
) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let (base_url, api_token) = engine_conn(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let query = if delete_file { "?deleteFile=1" } else { "" };
        request(
            "DELETE",
            &format!("{base_url}/jobs/{id}{query}"),
            &api_token,
            None,
        )
        .map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn job_thumbnail(state: State<'_, DesktopState>, id: String) -> Result<Vec<u8>, String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let (base_url, api_token) = engine_conn(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), &api_token, None)?;
        if job["status"] != "completed" || job["fileAvailable"] != true {
            return Err("Completed file is not available.".into());
        }
        let path = job["output"]["path"]
            .as_str()
            .ok_or("Output path is unavailable.")?;
        let ffmpeg = std::env::var_os("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
        let mut command = Command::new(ffmpeg);
        command
            .args([
                "-v",
                "error",
                "-ss",
                "1",
                "-i",
                path,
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
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let output = command.output().map_err(|e| e.to_string())?;
        if !output.status.success() || output.stdout.is_empty() {
            return Err("Thumbnail unavailable.".into());
        }
        Ok(output.stdout)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn engine_start(
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut engine = state.0.lock().map_err(|_| "Engine state unavailable.")?;
        if let Some(process) = engine.as_mut() {
            if process
                .child
                .try_wait()
                .map_err(|e| e.to_string())?
                .is_none()
            {
                return Ok(process.base_url.clone());
            }
        }
        let process = start_engine()?;
        let url = process.base_url.clone();
        spawn_sse_bridge(
            app,
            url.clone(),
            process.api_token.clone(),
            Arc::clone(&process.sse_stop),
        );
        *engine = Some(process);
        Ok(url)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn spawn_sse_bridge(
    app: tauri::AppHandle,
    base_url: String,
    api_token: String,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let Ok(client) = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
        else {
            return;
        };
        let events_url = format!("{base_url}/events");
        let mut announced_offline = false;

        while !stop.load(Ordering::Relaxed) {
            let mut req = client
                .get(&events_url)
                .header("Accept", "text/event-stream");
            if !api_token.is_empty() {
                req = req.header("X-IntClip-Token", &api_token);
            }
            let connected = req
                .send()
                .ok()
                .filter(|resp| resp.status().is_success());

            if let Some(resp) = connected {
                announced_offline = false;
                let _ = app.emit("intclip-engine-status", json!({ "online": true }));
                let mut reader = BufReader::new(resp);
                let mut line = String::new();
                let mut event_name = String::new();
                let mut data_buf = String::new();

                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                            if trimmed.is_empty() {
                                if event_name == "jobs" && !data_buf.is_empty() {
                                    if let Ok(value) = serde_json::from_str::<Value>(&data_buf) {
                                        let _ = app.emit("intclip-jobs-updated", value);
                                    }
                                }
                                event_name.clear();
                                data_buf.clear();
                            } else if trimmed.starts_with(':') {
                                continue;
                            } else if let Some(rest) = trimmed.strip_prefix("event:") {
                                event_name = rest.trim().to_owned();
                            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                                let piece = rest.strip_prefix(' ').unwrap_or(rest);
                                if !data_buf.is_empty() {
                                    data_buf.push('\n');
                                }
                                data_buf.push_str(piece);
                            }
                        }
                    }
                }
            }

            if stop.load(Ordering::Relaxed) {
                return;
            }
            if !announced_offline {
                announced_offline = true;
                let _ = app.emit("intclip-engine-status", json!({ "online": false }));
            }
            for _ in 0..10 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

#[tauri::command]
async fn engine_request(
    state: State<'_, DesktopState>,
    method: String,
    path: String,
    body: Option<Value>,
) -> Result<Value, String> {
    if !allowed_route(&method, &path) {
        return Err("Unsupported engine request.".into());
    }
    let (base_url, api_token) = engine_conn(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        request(&method, &format!("{base_url}{path}"), &api_token, body)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn show_in_folder(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let (base_url, api_token) = engine_conn(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), &api_token, None)?;
        if job["status"] != "completed" || job["fileAvailable"] != true {
            return Err("Completed file is not available.".into());
        }
        let path = job["output"]["path"]
            .as_str()
            .ok_or("Output path is unavailable.")?;
        Command::new("explorer.exe")
            .arg(format!("/select,{path}"))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open output location: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn quit_app(
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
    cancel: bool,
) -> Result<(), String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Ok((base_url, api_token)) = engine_conn(&state) {
            let value = match request("GET", &format!("{base_url}/jobs"), &api_token, None) {
                Ok(value) => value,
                Err(error) if !cancel => return Err(format!("Engine unavailable: {error}")),
                Err(_) => {
                    stop_engine(&state);
                    return Ok(());
                }
            };
            let active: Vec<_> = value["jobs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|job| is_active(job))
                .filter_map(|job| job["id"].as_str())
                .collect();
            if !active.is_empty() && !cancel {
                return Err("Downloads are still active.".into());
            }
            for id in active {
                let _ = request(
                    "POST",
                    &format!("{base_url}/jobs/{id}/cancel"),
                    &api_token,
                    Some(json!({})),
                );
            }
            for _ in 0..100 {
                let Ok(value) = request("GET", &format!("{base_url}/jobs"), &api_token, None)
                else {
                    break;
                };
                if !value["jobs"]
                    .as_array()
                    .is_some_and(|jobs| jobs.iter().any(is_active))
                {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        stop_engine(&state);
        Ok::<_, String>(())
    })
    .await
    .map_err(|e| e.to_string())??;
    app.exit(0);
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn allowed_route(method: &str, path: &str) -> bool {
    match (method, path) {
        ("GET", "/jobs" | "/health" | "/settings" | "/ip-check?proxy=0" | "/ip-check?proxy=1")
        | ("POST", "/qualities" | "/thumbnail" | "/download" | "/settings") => true,
        ("POST", path) => path
            .strip_prefix("/jobs/")
            .and_then(|id| id.strip_suffix("/cancel"))
            .is_some_and(valid_id),
        _ => false,
    }
}

fn is_active(job: &Value) -> bool {
    !matches!(
        job["status"].as_str(),
        Some("completed" | "error" | "cancelled")
    )
}

fn engine_conn(state: &DesktopState) -> Result<(String, String), String> {
    state
        .0
        .lock()
        .map_err(|_| "Engine state unavailable.")?
        .as_ref()
        .map(|engine| (engine.base_url.clone(), engine.api_token.clone()))
        .ok_or_else(|| "Engine is offline.".into())
}

fn request(method: &str, url: &str, token: &str, body: Option<Value>) -> Result<Value, String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let mut builder = match method {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "DELETE" => client.delete(url),
        _ => return Err("Unsupported engine request.".into()),
    };
    if !token.is_empty() {
        builder = builder.header("X-IntClip-Token", token);
    }
    let builder = if let Some(body) = body {
        builder.json(&body)
    } else {
        builder
    };
    let response = builder.send().map_err(|e| e.to_string())?;
    let status = response.status();
    let value: Value = response.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(value["error"]
            .as_str()
            .unwrap_or("Engine request failed.")
            .into());
    }
    Ok(value)
}

#[tauri::command]
async fn pick_download_folder(initial_dir: Option<String>) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Select default download folder'
$dialog.ShowNewFolderButton = $true
if ($env:INTCLIP_INITIAL_DIR -and (Test-Path -LiteralPath $env:INTCLIP_INITIAL_DIR)) {
  $dialog.SelectedPath = $env:INTCLIP_INITIAL_DIR
}
if ($dialog.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
  [Console]::Out.Write($dialog.SelectedPath)
}
"#;
            let mut command = Command::new("powershell.exe");
            command
                .args(["-NoProfile", "-STA", "-Command", script])
                .stdin(Stdio::null())
                .stderr(Stdio::piped())
                .stdout(Stdio::piped())
                .creation_flags(0x08000000);
            if let Some(dir) = initial_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                command.env("INTCLIP_INITIAL_DIR", dir);
            }
            let output = command
                .output()
                .map_err(|e| format!("Could not open folder picker: {e}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                return Err(if err.is_empty() {
                    "Folder picker failed.".into()
                } else {
                    err
                });
            }
            let chosen = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if chosen.is_empty() {
                Ok(None)
            } else {
                Ok(Some(chosen))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = initial_dir;
            Err("Native folder picker is only supported on Windows.".into())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_download_folder(
    state: State<'_, DesktopState>,
    path: Option<String>,
) -> Result<(), String> {
    let conn = engine_conn(&state).ok();
    tauri::async_runtime::spawn_blocking(move || {
        let mut target = path
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        if target.is_none() {
            if let Some((base_url, api_token)) = conn {
                if let Ok(settings) =
                    request("GET", &format!("{base_url}/settings"), &api_token, None)
                {
                    if let Some(dir) = settings["outputDir"].as_str() {
                        target = Some(PathBuf::from(dir));
                    }
                }
            }
        }
        let dir = target.ok_or("Download folder is not available.")?;
        fs::create_dir_all(&dir).map_err(|e| format!("Could not access folder: {e}"))?;
        Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open folder: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_ytdlp(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app_data_dir();
        fs::create_dir_all(&data_dir).map_err(|e| format!("Could not create app folder: {e}"))?;

        let (asset_name, download_url) = if cfg!(windows) {
            (
                "yt-dlp.exe",
                "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
            )
        } else {
            (
                "yt-dlp",
                "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp",
            )
        };
        let target = data_dir.join(asset_name);
        let tmp = data_dir.join(format!("{asset_name}.{}.tmp", std::process::id()));

        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        let emit_progress = |app: &tauri::AppHandle, downloaded: u64, total: u64, started: Instant| {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = (downloaded as f64 / elapsed) as u64;
            let percent = if total > 0 {
                ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let eta_seconds = if total > downloaded && speed > 0 {
                Some(((total - downloaded) as f64 / speed as f64).ceil() as u64)
            } else {
                None
            };
            let _ = app.emit(
                "intclip-ytdlp-progress",
                json!({
                    "downloaded": downloaded,
                    "total": total,
                    "percent": percent,
                    "speed": speed,
                    "etaSeconds": eta_seconds
                }),
            );
        };

        let head = client
            .head(download_url)
            .header("User-Agent", "IntClip-Desktop")
            .send()
            .ok()
            .filter(|r| r.status().is_success());
        let head_total = head
            .as_ref()
            .and_then(|r| r.content_length())
            .unwrap_or(0);
        let supports_range = head.as_ref().is_some_and(|r| {
            r.headers()
                .get("accept-ranges")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("bytes"))
        });

        let mut downloaded: u64 = 0;

        if supports_range && head_total >= 2_000_000 {
            let final_url = head.as_ref().unwrap().url().clone();
            let workers: u64 = 4;
            let chunk_size = head_total.div_ceil(workers);
            let part_paths: Vec<PathBuf> = (0..workers)
                .map(|i| data_dir.join(format!("{asset_name}.{}.part{i}", std::process::id())))
                .collect();
            let cleanup_parts = || {
                for p in &part_paths {
                    let _ = fs::remove_file(p);
                }
            };

            let shared_downloaded = Arc::new(AtomicU64::new(0));
            let failed = Arc::new(AtomicBool::new(false));
            let started = Instant::now();
            let last_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));

            let results: Vec<Result<(), String>> = thread::scope(|s| {
                let handles: Vec<_> = (0..workers)
                    .map(|i| {
                        let start = i * chunk_size;
                        let end = ((i + 1) * chunk_size - 1).min(head_total - 1);
                        let part_path = &part_paths[i as usize];
                        let client = &client;
                        let final_url = &final_url;
                        let shared_downloaded = Arc::clone(&shared_downloaded);
                        let failed = Arc::clone(&failed);
                        let last_emit = Arc::clone(&last_emit);
                        let app = &app;
                        s.spawn(move || -> Result<(), String> {
                            if start > end {
                                return Ok(());
                            }
                            let mut resp = client
                                .get(final_url.clone())
                                .header("User-Agent", "IntClip-Desktop")
                                .header("Range", format!("bytes={start}-{end}"))
                                .send()
                                .map_err(|e| format!("Failed to download yt-dlp: {e}"))?;
                            if resp.status().as_u16() != 206 && !resp.status().is_success() {
                                return Err(format!(
                                    "Failed to download yt-dlp (HTTP {}).",
                                    resp.status().as_u16()
                                ));
                            }
                            let file = File::create(part_path)
                                .map_err(|e| format!("Failed creating temp part: {e}"))?;
                            let mut writer = BufWriter::with_capacity(256 * 1024, file);
                            let mut buf = [0u8; 128 * 1024];
                            loop {
                                if failed.load(Ordering::Relaxed) {
                                    return Err("Download aborted.".into());
                                }
                                let n = resp
                                    .read(&mut buf)
                                    .map_err(|e| format!("Failed reading yt-dlp download: {e}"))?;
                                if n == 0 {
                                    break;
                                }
                                writer
                                    .write_all(&buf[..n])
                                    .map_err(|e| format!("Failed saving yt-dlp: {e}"))?;
                                let total_now =
                                    shared_downloaded.fetch_add(n as u64, Ordering::Relaxed)
                                        + n as u64;
                                if let Ok(mut guard) = last_emit.try_lock() {
                                    if guard.elapsed() >= Duration::from_millis(120) {
                                        *guard = Instant::now();
                                        emit_progress(app, total_now, head_total, started);
                                    }
                                }
                            }
                            writer
                                .flush()
                                .map_err(|e| format!("Failed flushing yt-dlp part: {e}"))?;
                            Ok(())
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| match h.join() {
                        Ok(res) => {
                            if res.is_err() {
                                failed.store(true, Ordering::Relaxed);
                            }
                            res
                        }
                        Err(_) => {
                            failed.store(true, Ordering::Relaxed);
                            Err("Download worker panicked.".into())
                        }
                    })
                    .collect()
            });

            if let Some(err) = results.into_iter().find_map(Result::err) {
                cleanup_parts();
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }

            let out_file = File::create(&tmp).map_err(|e| {
                cleanup_parts();
                format!("Failed creating temp file: {e}")
            })?;
            let mut out_writer = BufWriter::with_capacity(512 * 1024, out_file);
            for part in &part_paths {
                let mut f = File::open(part).map_err(|e| {
                    cleanup_parts();
                    let _ = fs::remove_file(&tmp);
                    format!("Failed reading yt-dlp part: {e}")
                })?;
                if let Err(e) = std::io::copy(&mut f, &mut out_writer) {
                    cleanup_parts();
                    let _ = fs::remove_file(&tmp);
                    return Err(format!("Failed assembling yt-dlp: {e}"));
                }
            }
            out_writer.flush().map_err(|e| {
                cleanup_parts();
                let _ = fs::remove_file(&tmp);
                format!("Failed flushing yt-dlp file: {e}")
            })?;
            cleanup_parts();
            downloaded = shared_downloaded.load(Ordering::Relaxed);
            emit_progress(&app, downloaded, head_total.max(downloaded), started);
        } else {
            let mut response = client
                .get(download_url)
                .header("User-Agent", "IntClip-Desktop")
                .send()
                .map_err(|e| format!("Failed to download yt-dlp: {e}"))?;

            if !response.status().is_success() {
                return Err(format!(
                    "Failed to download yt-dlp (HTTP {}).",
                    response.status().as_u16()
                ));
            }

            let total = response.content_length().unwrap_or(0);
            let file = File::create(&tmp).map_err(|e| format!("Failed creating temp file: {e}"))?;
            let mut writer = BufWriter::with_capacity(256 * 1024, file);

            let started = Instant::now();
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let mut buf = [0u8; 128 * 1024];

            loop {
                let n = response.read(&mut buf).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("Failed reading yt-dlp download: {e}")
                })?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("Failed saving yt-dlp: {e}")
                })?;
                downloaded += n as u64;
                if last_emit.elapsed() >= Duration::from_millis(120) {
                    last_emit = Instant::now();
                    emit_progress(&app, downloaded, total, started);
                }
            }
            writer.flush().map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("Failed flushing yt-dlp file: {e}")
            })?;
            drop(writer);

            emit_progress(&app, downloaded, total.max(downloaded), started);
        }

        if downloaded < 100_000 {
            let _ = fs::remove_file(&tmp);
            return Err("Downloaded yt-dlp file was unexpectedly small.".into());
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&tmp).map_err(|e| e.to_string())?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&tmp, perms).map_err(|e| e.to_string())?;
        }

        if let Err(first) = fs::rename(&tmp, &target) {
            if target.exists() {
                fs::remove_file(&target).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("Could not replace existing yt-dlp (is a download running?): {e}")
                })?;
                fs::rename(&tmp, &target).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    format!("Could not finalize yt-dlp install: {e}")
                })?;
            } else {
                let _ = fs::remove_file(&tmp);
                return Err(format!("Could not finalize yt-dlp install: {first}"));
            }
        }

        Ok(json!({
            "installed": true,
            "path": target.to_string_lossy(),
            "sizeBytes": downloaded
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

struct StoragePaths {
    data_dir: PathBuf,
    output_dir: PathBuf,
    mode: &'static str,
    warning: Option<String>,
}

fn installed_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
        .join("IntClip")
}

fn installed_output_dir() -> PathBuf {
    std::env::var_os("INTCLIP_OUTPUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
                .join("Downloads")
                .join("IntClip")
        })
}

fn dir_is_writable(dir: &PathBuf) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let probe = dir.join(format!(".write-probe-{}", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn resolve_storage_paths() -> StoragePaths {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let portable_requested = std::env::var("INTCLIP_PORTABLE").is_ok_and(|v| v == "1")
        || exe_dir.as_ref().is_some_and(|dir| {
            dir.join("portable.flag").is_file() || dir.join("data").is_dir()
        });

    if portable_requested {
        if let Some(dir) = exe_dir.as_ref() {
            let portable_data = dir.join("data");
            match dir_is_writable(&portable_data) {
                Ok(()) => {
                    let output_dir = std::env::var_os("INTCLIP_OUTPUT_DIR")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| dir.join("downloads"));
                    return StoragePaths {
                        data_dir: portable_data,
                        output_dir,
                        mode: "portable",
                        warning: None,
                    };
                }
                Err(err) => {
                    let fallback_data = installed_data_dir();
                    return StoragePaths {
                        warning: Some(format!(
                            "Portable data folder ({}) is not writable ({err}); using {} instead.",
                            portable_data.display(),
                            fallback_data.display()
                        )),
                        data_dir: fallback_data,
                        output_dir: installed_output_dir(),
                        mode: "portable-fallback",
                    };
                }
            }
        }
    }

    StoragePaths {
        data_dir: installed_data_dir(),
        output_dir: installed_output_dir(),
        mode: "installed",
        warning: None,
    }
}

fn app_data_dir() -> PathBuf {
    resolve_storage_paths().data_dir
}

fn start_engine() -> Result<EngineProcess, String> {
    let storage = resolve_storage_paths();
    let data_dir = storage.data_dir;
    let output_dir = storage.output_dir;
    fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&output_dir).map_err(|e| e.to_string())?;
    let handshake = data_dir.join("engine-handshake.json");
    let _ = fs::remove_file(&handshake);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .ok_or("Desktop executable has no parent directory.")?;
    let sibling = dir.join("intclip-engine.exe");
    let binary = std::env::var_os("INTCLIP_ENGINE_BIN")
        .map(PathBuf::from)
        .or_else(|| sibling.is_file().then_some(sibling.clone()))
        .or_else(|| {
            dir.ancestors()
                .flat_map(|p| {
                    ["debug", "release"]
                        .map(|profile| p.join("target").join(profile).join("intclip-engine.exe"))
                })
                .find(|p| p.is_file())
        })
        .unwrap_or(sibling);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("engine.log"))
        .map_err(|e| e.to_string())?;
    let mut command = Command::new(&binary);
    command
        .env("INTCLIP_RUNTIME", "rust")
        .env(
            "INTCLIP_PORT",
            std::env::var("INTCLIP_PORT").unwrap_or_else(|_| "8787".into()),
        )
        .env("INTCLIP_DATA_DIR", &data_dir)
        .env("INTCLIP_OUTPUT_DIR", &output_dir)
        .env("INTCLIP_STORAGE_MODE", storage.mode)
        .env("INTCLIP_HANDSHAKE_FILE", &handshake)
        .env("INTCLIP_WATCH_PARENT_STDIN", "1")
        .stdin(Stdio::piped())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    if let Some(warning) = storage.warning.as_deref() {
        command.env("INTCLIP_PORTABLE_WARNING", warning);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", binary.display()))?;
    let parent_pipe = child.stdin.take();
    for _ in 0..100 {
        if let Ok(bytes) = fs::read(&handshake) {
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                if value["runtime"] == "rust" {
                    return Ok(EngineProcess {
                        base_url: format!(
                            "http://{}:{}",
                            value["host"].as_str().unwrap_or("127.0.0.1"),
                            value["port"].as_u64().unwrap_or(8787)
                        ),
                        api_token: value["token"].as_str().unwrap_or_default().to_owned(),
                        child,
                        parent_pipe,
                        sse_stop: Arc::new(AtomicBool::new(false)),
                    });
                }
            }
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            return Err(format!(
                "Engine exited during startup. See {}.",
                data_dir.join("engine.log").display()
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
    drop(parent_pipe);
    let _ = child.kill();
    let _ = child.wait();
    Err("Timed out waiting for the engine handshake.".into())
}

fn stop_engine(state: &DesktopState) {
    if let Ok(mut engine) = state.0.lock() {
        if let Some(mut process) = engine.take() {
            process.shutdown();
        }
    }
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').or_else(|| raw.trim().strip_prefix('V')).unwrap_or(raw.trim());
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn is_allowed_release_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    matches!(
        url.host_str(),
        Some("github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com")
    )
}

fn sanitize_asset_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || (!trimmed.to_ascii_lowercase().ends_with(".exe")
            && !trimmed.to_ascii_lowercase().ends_with(".zip"))
    {
        return Err("Invalid update asset filename.".into());
    }
    Ok(trimmed.to_owned())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return Err("Invalid URL.".into());
    };
    if parsed.scheme() != "https" || parsed.host_str() != Some("github.com") {
        return Err("Only HTTPS GitHub links are allowed.".into());
    }
    let clean = parsed.to_string();
    #[cfg(windows)]
    let res = Command::new("explorer.exe").arg(&clean).spawn();
    #[cfg(target_os = "macos")]
    let res = Command::new("open").arg(&clean).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let res = Command::new("xdg-open").arg(&clean).spawn();
    res.map(|_| ()).map_err(|e| format!("Could not open link: {e}"))
}

#[tauri::command]
async fn check_app_update() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let repo = std::env::var("INTCLIP_UPDATE_REPO")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_UPDATE_REPO.to_owned());
        let storage_mode = resolve_storage_paths().mode;
        let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let fallback_release_url = format!("https://github.com/{repo}/releases");

        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;
        let resp = client
            .get(&api_url)
            .header("User-Agent", format!("IntClip-Desktop/{APP_VERSION}"))
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|e| format!("Could not check for updates: {e}"))?;

        if resp.status().as_u16() == 404 {
            return Ok(json!({
                "currentVersion": APP_VERSION,
                "latestVersion": APP_VERSION,
                "updateAvailable": false,
                "noReleaseYet": true,
                "storageMode": storage_mode,
                "releaseUrl": fallback_release_url
            }));
        }
        if !resp.status().is_success() {
            return Err(format!(
                "Update check failed (HTTP {}).",
                resp.status().as_u16()
            ));
        }

        let data: Value = resp
            .json()
            .map_err(|e| format!("Invalid update response: {e}"))?;
        let tag = data["tag_name"].as_str().unwrap_or(APP_VERSION);
        let latest_version = tag
            .strip_prefix('v')
            .or_else(|| tag.strip_prefix('V'))
            .unwrap_or(tag);
        let update_available = is_newer_version(latest_version, APP_VERSION);
        let release_url = data["html_url"]
            .as_str()
            .unwrap_or(&fallback_release_url)
            .to_owned();
        let published_at = data["published_at"].as_str().unwrap_or("").to_owned();
        let notes = data["body"].as_str().unwrap_or("").to_owned();

        let assets = data["assets"].as_array().cloned().unwrap_or_default();
        let mut installer_asset: Option<Value> = None;
        let mut portable_asset: Option<Value> = None;
        let mut extension_asset: Option<Value> = None;

        for asset in assets {
            let name = asset["name"].as_str().unwrap_or("");
            let lower = name.to_ascii_lowercase();
            let dl_url = asset["browser_download_url"].as_str().unwrap_or("");
            if dl_url.is_empty() || !is_allowed_release_url(dl_url) {
                continue;
            }
            if lower.ends_with(".exe") {
                if installer_asset.is_none() || lower.contains("setup") {
                    installer_asset = Some(asset.clone());
                }
            } else if lower.contains("portable") && lower.ends_with(".zip") {
                portable_asset = Some(asset.clone());
            } else if lower.contains("extension") && lower.ends_with(".zip") {
                extension_asset = Some(asset.clone());
            }
        }

        let chosen = if storage_mode == "portable" {
            portable_asset.or(installer_asset)
        } else {
            installer_asset.or(portable_asset)
        };

        Ok(json!({
            "currentVersion": APP_VERSION,
            "latestVersion": latest_version,
            "updateAvailable": update_available,
            "noReleaseYet": false,
            "storageMode": storage_mode,
            "releaseUrl": release_url,
            "publishedAt": published_at,
            "notes": notes,
            "assetName": chosen.as_ref().and_then(|a| a["name"].as_str()),
            "assetUrl": chosen.as_ref().and_then(|a| a["browser_download_url"].as_str()),
            "assetSize": chosen.as_ref().and_then(|a| a["size"].as_u64()),
            "extensionAssetUrl": extension_asset.as_ref().and_then(|a| a["browser_download_url"].as_str())
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_app_update(
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
    asset_url: String,
    asset_name: String,
) -> Result<Value, String> {
    if !is_allowed_release_url(&asset_url) {
        return Err("Update download URL is not from an allowed GitHub release host.".into());
    }
    let clean_name = sanitize_asset_name(&asset_name)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let temp_root = std::env::temp_dir().join(format!("IntClip-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root)
            .map_err(|e| format!("Could not create temp update folder: {e}"))?;
        let target = temp_root.join(&clean_name);

        let client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        let mut response = client
            .get(&asset_url)
            .header("User-Agent", format!("IntClip-Desktop/{APP_VERSION}"))
            .send()
            .map_err(|e| format!("Failed downloading update: {e}"))?;
        if !response.status().is_success() {
            let _ = fs::remove_dir_all(&temp_root);
            return Err(format!(
                "Failed downloading update (HTTP {}).",
                response.status().as_u16()
            ));
        }

        let total = response.content_length().unwrap_or(0);
        let file = File::create(&target).map_err(|e| {
            let _ = fs::remove_dir_all(&temp_root);
            format!("Failed creating update file: {e}")
        })?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        let mut buf = [0u8; 128 * 1024];
        let mut downloaded: u64 = 0;
        let started = Instant::now();
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        let emit_progress = |app: &tauri::AppHandle, downloaded: u64, total: u64, started: Instant| {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let speed = (downloaded as f64 / elapsed) as u64;
            let percent = if total > 0 {
                ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let eta_seconds = if total > downloaded && speed > 0 {
                Some(((total - downloaded) as f64 / speed as f64).ceil() as u64)
            } else {
                None
            };
            let _ = app.emit(
                "intclip-app-update-progress",
                json!({
                    "downloaded": downloaded,
                    "total": total,
                    "percent": percent,
                    "speed": speed,
                    "etaSeconds": eta_seconds
                }),
            );
        };

        loop {
            let n = response.read(&mut buf).map_err(|e| {
                let _ = fs::remove_dir_all(&temp_root);
                format!("Failed reading update stream: {e}")
            })?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n]).map_err(|e| {
                let _ = fs::remove_dir_all(&temp_root);
                format!("Failed writing update file: {e}")
            })?;
            downloaded += n as u64;
            if last_emit.elapsed() >= Duration::from_millis(120) {
                last_emit = Instant::now();
                emit_progress(&app, downloaded, total, started);
            }
        }
        writer.flush().map_err(|e| {
            let _ = fs::remove_dir_all(&temp_root);
            format!("Failed flushing update file: {e}")
        })?;
        drop(writer);
        emit_progress(&app, downloaded, total.max(downloaded), started);

        stop_engine(&state);

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let lower = clean_name.to_ascii_lowercase();
            if lower.ends_with(".exe") {
                Command::new(&target)
                    .spawn()
                    .map_err(|e| format!("Could not launch installer: {e}"))?;
            } else {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let exe_dir = exe
                    .parent()
                    .ok_or("Desktop executable has no parent directory.")?
                    .to_path_buf();
                let extracted = temp_root.join("extracted");
                let extract_script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
if (Test-Path -LiteralPath $env:INTCLIP_EXTRACT_DIR) { Remove-Item -Recurse -Force -LiteralPath $env:INTCLIP_EXTRACT_DIR }
[System.IO.Compression.ZipFile]::ExtractToDirectory($env:INTCLIP_UPDATE_ZIP, $env:INTCLIP_EXTRACT_DIR)
"#;
                let status = Command::new("powershell.exe")
                    .args(["-NoProfile", "-Command", extract_script])
                    .env("INTCLIP_UPDATE_ZIP", &target)
                    .env("INTCLIP_EXTRACT_DIR", &extracted)
                    .creation_flags(0x08000000)
                    .status()
                    .map_err(|e| format!("Could not extract update archive: {e}"))?;
                if !status.success() {
                    let _ = fs::remove_dir_all(&temp_root);
                    return Err("Failed extracting portable update archive.".into());
                }

                let apply_script_path = temp_root.join("apply-update.ps1");
                let apply_script = r#"
$ErrorActionPreference = 'SilentlyContinue'
Wait-Process -Id ([int]$env:INTCLIP_OLD_PID) -Timeout 30 -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300
foreach ($bin in @('intclip-desktop.exe', 'intclip-engine.exe')) {
  $src = Join-Path $env:INTCLIP_EXTRACT_DIR $bin
  $dst = Join-Path $env:INTCLIP_TARGET_DIR $bin
  if (Test-Path -LiteralPath $src) {
    Copy-Item -LiteralPath $src -Destination $dst -Force
  }
}
$newExe = Join-Path $env:INTCLIP_TARGET_DIR 'intclip-desktop.exe'
if (Test-Path -LiteralPath $newExe) {
  Start-Process -FilePath $newExe
}
Remove-Item -Recurse -Force -LiteralPath $env:INTCLIP_UPDATE_ROOT -ErrorAction SilentlyContinue
"#;
                fs::write(&apply_script_path, apply_script)
                    .map_err(|e| format!("Could not write updater helper: {e}"))?;
                Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        &apply_script_path.to_string_lossy(),
                    ])
                    .env("INTCLIP_OLD_PID", std::process::id().to_string())
                    .env("INTCLIP_EXTRACT_DIR", &extracted)
                    .env("INTCLIP_TARGET_DIR", &exe_dir)
                    .env("INTCLIP_UPDATE_ROOT", &temp_root)
                    .creation_flags(0x08000000)
                    .spawn()
                    .map_err(|e| format!("Could not start portable updater: {e}"))?;
            }
            let app_handle = app.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(250));
                app_handle.exit(0);
            });
        }
        #[cfg(not(windows))]
        {
            return Err("In-app update installation is currently supported on Windows only.".into());
        }

        Ok(json!({ "started": true }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_compares_semver() {
        assert_eq!(parse_semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("V2.0.1-beta.1"), Some((2, 0, 1)));
        assert_eq!(parse_semver("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver("invalid"), None);
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
    }

    #[test]
    fn validates_release_urls() {
        assert!(is_allowed_release_url(
            "https://github.com/ichsnn/IntClip/releases/download/v0.2.0/IntClip-portable-windows-x64.zip"
        ));
        assert!(is_allowed_release_url(
            "https://objects.githubusercontent.com/github-production-release-asset/file.zip"
        ));
        assert!(is_allowed_release_url(
            "https://release-assets.githubusercontent.com/file.exe"
        ));
        assert!(!is_allowed_release_url("http://github.com/file.exe"));
        assert!(!is_allowed_release_url("https://evil.example/file.exe"));
    }

    #[test]
    fn sanitizes_asset_names() {
        assert_eq!(
            sanitize_asset_name("IntClip_0.2.0_x64-setup.exe").as_deref(),
            Ok("IntClip_0.2.0_x64-setup.exe")
        );
        assert_eq!(
            sanitize_asset_name("IntClip-portable-windows-x64.zip").as_deref(),
            Ok("IntClip-portable-windows-x64.zip")
        );
        assert!(sanitize_asset_name("../evil.exe").is_err());
        assert!(sanitize_asset_name("dir/file.zip").is_err());
        assert!(sanitize_asset_name("script.ps1").is_err());
    }
}
