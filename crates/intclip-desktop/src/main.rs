#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{Emitter, Manager, State, WindowEvent};

struct EngineProcess {
    base_url: String,
    child: Child,
}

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
    let base_url = engine_url(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), None)?;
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
    let base_url = engine_url(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let query = if delete_file { "?deleteFile=1" } else { "" };
        request("DELETE", &format!("{base_url}/jobs/{id}{query}"), None).map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn job_thumbnail(state: State<'_, DesktopState>, id: String) -> Result<Vec<u8>, String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let base_url = engine_url(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), None)?;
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
async fn engine_start(state: State<'_, DesktopState>) -> Result<String, String> {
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
        *engine = Some(process);
        Ok(url)
    })
    .await
    .map_err(|e| e.to_string())?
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
    let base_url = engine_url(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        request(&method, &format!("{base_url}{path}"), body)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn show_in_folder(state: State<'_, DesktopState>, id: String) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("Invalid job ID.".into());
    }
    let base_url = engine_url(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let job = request("GET", &format!("{base_url}/jobs/{id}"), None)?;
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
        if let Ok(base_url) = engine_url(&state) {
            let value = match request("GET", &format!("{base_url}/jobs"), None) {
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
                    Some(json!({})),
                );
            }
            for _ in 0..100 {
                let Ok(value) = request("GET", &format!("{base_url}/jobs"), None) else {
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
        ("GET", "/jobs" | "/health") | ("POST", "/qualities" | "/thumbnail" | "/download") => true,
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

fn engine_url(state: &DesktopState) -> Result<String, String> {
    state
        .0
        .lock()
        .map_err(|_| "Engine state unavailable.")?
        .as_ref()
        .map(|engine| engine.base_url.clone())
        .ok_or_else(|| "Engine is offline.".into())
}

fn request(method: &str, url: &str, body: Option<Value>) -> Result<Value, String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let builder = match method {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "DELETE" => client.delete(url),
        _ => return Err("Unsupported engine request.".into()),
    };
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

fn start_engine() -> Result<EngineProcess, String> {
    let data_dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
        .join("IntClip");
    let output_dir = std::env::var_os("INTCLIP_OUTPUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
                .join("Downloads")
                .join("IntClip")
        });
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
        .env("INTCLIP_HANDSHAKE_FILE", &handshake)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", binary.display()))?;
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
                        child,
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
    let _ = child.kill();
    let _ = child.wait();
    Err("Timed out waiting for the engine handshake.".into())
}

fn stop_engine(state: &DesktopState) {
    if let Ok(mut engine) = state.0.lock() {
        if let Some(mut process) = engine.take() {
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }
}
