use intclip_engine::{ENGINE_NAME, ENGINE_VERSION, Engine, EngineLaunchConfig, server};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var("INTCLIP_RUNTIME").is_ok_and(|v| v != "rust") {
        return Err("INTCLIP_RUNTIME must be rust when launching this binary".into());
    }
    let data_dir = std::env::var_os("INTCLIP_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?.join("downloads"));
    let default_output_dir = std::env::var_os("INTCLIP_OUTPUT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.clone());
    let legacy_dir = std::env::var_os("INTCLIP_LEGACY_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?.join("downloads"));

    fs::create_dir_all(&data_dir)?;
    // The OS releases this advisory lock when the process exits, including crashes.
    // Keep the lock file in place to avoid inode replacement races between processes.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join(".engine.lock"))?;
    lock.try_lock()
        .map_err(|e| format!("Engine data directory is already owned by another process: {e}"))?;

    let engine = Engine::open(EngineLaunchConfig {
        data_dir,
        default_output_dir,
        legacy_dir: Some(legacy_dir),
        platform: None,
    })
    .map_err(std::io::Error::other)?;

    if std::env::var("INTCLIP_WATCH_PARENT_STDIN").is_ok_and(|v| v == "1") {
        let engine_handle = engine.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        eprintln!("[engine] parent desktop exited; pausing active runs and shutting down");
                        engine_handle.pause_all_active();
                        std::thread::sleep(Duration::from_millis(250));
                        std::process::exit(0);
                    }
                    Ok(_) => continue,
                }
            }
        });
    }

    eprintln!("[engine] restored {} job record(s)", engine.job_count());
    let port = std::env::var("INTCLIP_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787u16);
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))?;
    let actual_port = listener.local_addr()?.port();
    if let Some(path) = std::env::var_os("INTCLIP_HANDSHAKE_FILE") {
        fs::write(
            path,
            json!({
                "host": "127.0.0.1",
                "port": actual_port,
                "runtime": "rust",
                "version": ENGINE_VERSION,
                "token": engine.api_token()
            })
            .to_string(),
        )?;
    }
    println!("[engine] {ENGINE_NAME} {ENGINE_VERSION} listening at http://127.0.0.1:{actual_port}");
    println!("[engine] output directory: {}", engine.output_dir().display());
    server::serve(listener, engine)?;
    Ok(())
}
