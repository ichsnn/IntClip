#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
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
const APP_USER_MODEL_ID: &str = "dev.intclip.desktop";
const FALLBACK_TOAST_AUMID: &str =
    r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";
const MAX_ACTIVE_TOASTS: usize = 32;
const SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\IntClip.Desktop.SingleInstance.Mutex";
const SINGLE_INSTANCE_ACTIVATE_EVENT_NAME: &str = r"Local\IntClip.Desktop.SingleInstance.Activate";
const TRAY_ICON_ID: &str = "main-tray";
const PROXY_CREDENTIAL_TARGET: &str = "IntClip/ProxyAuth";
const APP_ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");
const DEFAULT_BTBN_FFMPEG_URL: &str =
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
const GYAN_FFMPEG_RELEASE_API: &str =
    "https://api.github.com/repos/GyanD/codexffmpeg/releases/latest";
const YTDLP_RELEASE_API: &str =
    "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
const TOOLS_UPDATE_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const INSTALLED_NSIS_UPDATE_ARGS: &[&str] = &["/P", "/UPDATE"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopPrefs {
    minimize_to_tray: bool,
    notifications_enabled: bool,
    auto_update_ytdlp: bool,
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            minimize_to_tray: false,
            notifications_enabled: true,
            auto_update_ytdlp: false,
        }
    }
}

#[derive(Default, Clone)]
struct DesktopState(Arc<Mutex<Option<EngineProcess>>>);

#[derive(Clone)]
struct DesktopPrefsState {
    data_dir: PathBuf,
    prefs: Arc<Mutex<DesktopPrefs>>,
}

#[derive(Default, Clone)]
struct TrayState(Arc<Mutex<Option<MenuItem<tauri::Wry>>>>);

#[derive(Default, Clone)]
struct AllowExitState(Arc<AtomicBool>);

#[derive(Default, Clone)]
struct PendingFocusJob(Arc<Mutex<Option<String>>>);

#[derive(Default, Clone)]
struct AutoUpdateChecked(Arc<AtomicBool>);

fn should_prevent_exit(code: Option<i32>, allow_exit: bool) -> bool {
    code.is_none() && !allow_exit
}

fn set_pending_focus_job(state: &PendingFocusJob, job_id: String) {
    if let Ok(mut slot) = state.0.lock() {
        *slot = Some(job_id);
    }
}

fn take_pending_focus_job_inner(state: &PendingFocusJob) -> Option<String> {
    state.0.lock().ok().and_then(|mut slot| slot.take())
}

fn consume_auto_update_check(state: &AutoUpdateChecked) -> bool {
    !state.0.swap(true, Ordering::AcqRel)
}

fn request_app_exit(app: &tauri::AppHandle) {
    app.state::<AllowExitState>()
        .0
        .store(true, Ordering::SeqCst);
    app.exit(0);
}

#[cfg(windows)]
struct ToastRequest {
    app: tauri::AppHandle,
    job_id: String,
    title: String,
    body: String,
}

#[derive(Clone)]
struct ToastDispatcher {
    #[cfg(windows)]
    tx: mpsc::Sender<ToastRequest>,
}

impl ToastDispatcher {
    fn new() -> Self {
        #[cfg(windows)]
        {
            let (tx, rx) = mpsc::channel::<ToastRequest>();
            let _ = thread::Builder::new()
                .name("intclip-toast-worker".into())
                .spawn(move || toast_worker_loop(rx));
            Self { tx }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

fn desktop_prefs_path(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop-prefs.json")
}

fn load_desktop_prefs(data_dir: &Path) -> DesktopPrefs {
    let Ok(raw) = fs::read_to_string(desktop_prefs_path(data_dir)) else {
        return DesktopPrefs::default();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return DesktopPrefs::default();
    };
    DesktopPrefs {
        minimize_to_tray: parsed["minimizeToTray"].as_bool().unwrap_or(false),
        notifications_enabled: parsed["notificationsEnabled"].as_bool().unwrap_or(true),
        auto_update_ytdlp: parsed["autoUpdateYtdlp"].as_bool().unwrap_or(false),
    }
}

fn save_desktop_prefs(data_dir: &Path, prefs: &DesktopPrefs) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("Failed creating settings directory: {e}"))?;
    let payload = json!({
        "minimizeToTray": prefs.minimize_to_tray,
        "notificationsEnabled": prefs.notifications_enabled,
        "autoUpdateYtdlp": prefs.auto_update_ytdlp
    })
    .to_string();
    let target = desktop_prefs_path(data_dir);
    let tmp = data_dir.join(format!("desktop-prefs.{}.tmp", std::process::id()));
    fs::write(&tmp, payload).map_err(|e| format!("Failed writing desktop preferences: {e}"))?;
    replace_file(&tmp, &target, "desktop-prefs.json")
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn format_autostart_value(exe_path: &Path) -> String {
    format!("\"{}\" --autostart", exe_path.display())
}

fn get_start_with_windows() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("reg.exe")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "IntClip",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn set_start_with_windows(enabled: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Could not determine executable path: {e}"))?;
            let value = format_autostart_value(&exe);
            let output = Command::new("reg.exe")
                .args([
                    "add",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "IntClip",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &value,
                    "/f",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(0x08000000)
                .output()
                .map_err(|e| format!("Failed updating startup setting: {e}"))?;
            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                return Err(if err.is_empty() {
                    "Failed enabling Start with Windows.".into()
                } else {
                    err
                });
            }
            Ok(true)
        } else {
            let output = Command::new("reg.exe")
                .args([
                    "delete",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "IntClip",
                    "/f",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(0x08000000)
                .output()
                .map_err(|e| format!("Failed updating startup setting: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
                if !stderr.contains("unable to find") {
                    return Err("Failed disabling Start with Windows.".into());
                }
            }
            Ok(false)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Start with Windows is only supported on Windows.".into())
    }
}

fn desktop_prefs_json(prefs: &DesktopPrefs, start_with_windows: bool) -> Value {
    json!({
        "minimizeToTray": prefs.minimize_to_tray,
        "notificationsEnabled": prefs.notifications_enabled,
        "autoUpdateYtdlp": prefs.auto_update_ytdlp,
        "startWithWindows": start_with_windows,
        "appVersion": APP_VERSION
    })
}

fn is_active_status_str(status: &str) -> bool {
    !matches!(status, "completed" | "error" | "cancelled" | "paused")
}

fn format_tray_status(jobs: &[Value]) -> (String, String) {
    let mut downloading = 0usize;
    let mut queued = 0usize;
    let mut paused = 0usize;
    for job in jobs {
        let status = job["status"].as_str().unwrap_or("");
        if status == "queued" {
            queued += 1;
        } else if status == "paused" {
            paused += 1;
        } else if is_active_status_str(status) {
            downloading += 1;
        }
    }
    let mut parts = Vec::new();
    if downloading > 0 {
        parts.push(format!("{downloading} downloading"));
    }
    if queued > 0 {
        parts.push(format!("{queued} queued"));
    }
    if paused > 0 {
        parts.push(format!("{paused} paused"));
    }
    if parts.is_empty() {
        ("No active downloads".into(), "IntClip".into())
    } else {
        let summary = parts.join(" · ");
        let tooltip = format!("IntClip — {summary}");
        (summary, tooltip)
    }
}

fn update_tray_status(app: &tauri::AppHandle, menu_text: &str, tooltip: &str) {
    if let Some(item) = app.state::<TrayState>().0.lock().ok().and_then(|g| g.clone()) {
        let _ = item.set_text(menu_text);
    }
    if let Some(tray) = app.tray_by_id(TRAY_ICON_ID) {
        let _ = tray.set_tooltip(Some(tooltip));
    }
}

fn should_notify_transition(
    prev_status: Option<&str>,
    curr_status: &str,
    is_foreground: bool,
    notifications_enabled: bool,
) -> bool {
    notifications_enabled
        && !is_foreground
        && prev_status.is_some_and(is_active_status_str)
        && matches!(curr_status, "completed" | "error")
}

fn truncate_chars(input: &str, limit: usize) -> String {
    let mut chars = input.chars();
    let out: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{out}…")
    } else {
        out
    }
}

fn format_toast_content(status: &str, file_name: &str, error: Option<&str>) -> (String, String) {
    let name = if file_name.trim().is_empty() {
        "Download"
    } else {
        file_name.trim()
    };
    if status == "error" {
        let body = match error.map(str::trim).filter(|s| !s.is_empty()) {
            Some(err) => format!("{name} — {}", truncate_chars(err, 120)),
            None => name.to_owned(),
        };
        ("Download failed".into(), body)
    } else {
        ("Download completed".into(), name.to_owned())
    }
}

fn ensure_toast_icon_and_aumid(data_dir: &Path) {
    let icon_path = data_dir.join("app-icon.png");
    if !icon_path.is_file() {
        let _ = fs::create_dir_all(data_dir);
        let _ = fs::write(&icon_path, APP_ICON_PNG);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let key = format!(r"HKCU\Software\Classes\AppUserModelId\{APP_USER_MODEL_ID}");
        let _ = Command::new("reg.exe")
            .args(["add", &key, "/v", "DisplayName", "/t", "REG_SZ", "/d", "IntClip", "/f"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .status();
        if icon_path.is_file() {
            let icon_uri = icon_path.to_string_lossy().into_owned();
            let _ = Command::new("reg.exe")
                .args(["add", &key, "/v", "IconUri", "/t", "REG_SZ", "/d", &icon_uri, "/f"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x08000000)
                .status();
        }
    }
}

fn escape_xml_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let normalized = stripped.replace('\\', "/");
    let mut out = String::with_capacity(normalized.len() + 8);
    out.push_str("file://");
    if !normalized.starts_with('/') {
        out.push('/');
    }
    for ch in normalized.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            '"' => out.push_str("%22"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_toast_xml(title: &str, body: &str, icon_path: Option<&Path>) -> String {
    let escaped_title = escape_xml_text(title);
    let escaped_body = escape_xml_text(body);
    let icon_xml = match icon_path.filter(|p| p.is_file()) {
        Some(path) => {
            let escaped_icon = escape_xml_text(&path_to_file_uri(path));
            format!(r#"<image placement="appLogoOverride" src="{escaped_icon}"/>"#)
        }
        None => String::new(),
    };
    format!(
        r#"<toast><visual><binding template="ToastGeneric">{icon_xml}<text>{escaped_title}</text><text>{escaped_body}</text></binding></visual></toast>"#
    )
}

#[cfg(windows)]
fn remove_active_toast(
    active: &Arc<Mutex<Vec<(u64, windows::UI::Notifications::ToastNotification)>>>,
    toast_id: u64,
) {
    if let Ok(mut list) = active.lock() {
        list.retain(|(id, _)| *id != toast_id);
    }
}

#[cfg(windows)]
fn create_toast_notification(
    title: &str,
    body: &str,
    icon_path: Option<&Path>,
) -> windows::core::Result<windows::UI::Notifications::ToastNotification> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::ToastNotification;
    use windows::core::HSTRING;

    let xml = build_toast_xml(title, body, icon_path);
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(&xml))?;
    ToastNotification::CreateToastNotification(&doc)
}

#[cfg(windows)]
fn toast_worker_loop(rx: mpsc::Receiver<ToastRequest>) {
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::HSTRING;

    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let active: Arc<Mutex<Vec<(u64, ToastNotification)>>> = Arc::new(Mutex::new(Vec::new()));
    let mut next_id: u64 = 1;

    while let Ok(req) = rx.recv() {
        let data_dir = req.app.state::<DesktopPrefsState>().data_dir.clone();
        let icon_path = data_dir.join("app-icon.png");
        if !icon_path.is_file() {
            ensure_toast_icon_and_aumid(&data_dir);
        }
        let icon_opt = icon_path.is_file().then_some(icon_path.as_path());
        let toast = match create_toast_notification(&req.title, &req.body, icon_opt) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("[intclip-desktop] failed creating toast notification: {err}");
                continue;
            }
        };

        let toast_id = next_id;
        next_id = next_id.wrapping_add(1);

        let app_cb = req.app.clone();
        let job_id_cb = req.job_id.clone();
        let active_act = Arc::clone(&active);
        let activated = TypedEventHandler::new(move |_, _| {
            let app_for_main = app_cb.clone();
            let job_id_for_main = job_id_cb.clone();
            let _ = app_cb.run_on_main_thread(move || {
                if app_for_main.get_webview_window("main").is_some() {
                    show_main_window(&app_for_main);
                    let _ = app_for_main.emit("intclip-focus-job", json!({ "id": job_id_for_main }));
                } else {
                    set_pending_focus_job(
                        &app_for_main.state::<PendingFocusJob>(),
                        job_id_for_main,
                    );
                    show_main_window(&app_for_main);
                }
            });
            remove_active_toast(&active_act, toast_id);
            Ok(())
        });
        if let Err(err) = toast.Activated(&activated) {
            eprintln!("[intclip-desktop] failed attaching toast Activated handler: {err}");
        }

        let active_dis = Arc::clone(&active);
        let dismissed = TypedEventHandler::new(move |_, _| {
            remove_active_toast(&active_dis, toast_id);
            Ok(())
        });
        if let Err(err) = toast.Dismissed(&dismissed) {
            eprintln!("[intclip-desktop] failed attaching toast Dismissed handler: {err}");
        }

        let active_fail = Arc::clone(&active);
        let failed = TypedEventHandler::new(move |_, _| {
            eprintln!("[intclip-desktop] toast notification failed");
            remove_active_toast(&active_fail, toast_id);
            Ok(())
        });
        if let Err(err) = toast.Failed(&failed) {
            eprintln!("[intclip-desktop] failed attaching toast Failed handler: {err}");
        }

        if let Ok(mut list) = active.lock() {
            list.push((toast_id, toast.clone()));
            if list.len() > MAX_ACTIVE_TOASTS {
                let overflow = list.len() - MAX_ACTIVE_TOASTS;
                list.drain(0..overflow);
            }
        }

        let primary_res =
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))
                .and_then(|notifier| notifier.Show(&toast));
        if let Err(err) = primary_res {
            eprintln!(
                "[intclip-desktop] primary toast notifier ({APP_USER_MODEL_ID}) failed: {err}"
            );
            let fallback_res = ToastNotificationManager::CreateToastNotifierWithId(
                &HSTRING::from(FALLBACK_TOAST_AUMID),
            )
            .and_then(|notifier| notifier.Show(&toast));
            if let Err(fb_err) = fallback_res {
                eprintln!("[intclip-desktop] fallback toast notifier failed: {fb_err}");
                remove_active_toast(&active, toast_id);
            }
        }
    }

    if let Ok(mut list) = active.lock() {
        list.clear();
    }
    drop(active);

    if com_hr.is_ok() {
        unsafe { CoUninitialize() };
    }
}

fn show_windows_toast(app: tauri::AppHandle, job_id: String, title: String, body: String) {
    #[cfg(windows)]
    {
        let tx = app.state::<ToastDispatcher>().tx.clone();
        if tx
            .send(ToastRequest {
                app,
                job_id,
                title,
                body,
            })
            .is_err()
        {
            eprintln!("[intclip-desktop] toast worker channel is closed");
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (app, job_id, title, body);
    }
}

#[cfg(windows)]
fn apply_windows_frame_style(window: &tauri::WebviewWindow) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };

    let Ok(raw_hwnd) = window.hwnd() else {
        return;
    };
    let hwnd = HWND(raw_hwnd.0 as usize as *mut c_void);
    let border_color: u32 = 0x003A_2923; // #23293a in Win32 BGR COLORREF (--line)
    let corner_pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&corner_pref).cast::<c_void>(),
            std::mem::size_of_val(&corner_pref) as u32,
        );
    }
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    let Some(config) = app.config().app.windows.first() else {
        eprintln!("[intclip-desktop] missing main window config");
        return;
    };
    match tauri::WebviewWindowBuilder::from_config(app, config).and_then(|builder| builder.build())
    {
        Ok(window) => {
            #[cfg(windows)]
            apply_windows_frame_style(&window);
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        Err(err) => {
            eprintln!("[intclip-desktop] failed creating main window: {err}");
        }
    }
}

fn is_main_window_foreground(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("main").is_some_and(|w| {
        w.is_visible().unwrap_or(false)
            && !w.is_minimized().unwrap_or(false)
            && w.is_focused().unwrap_or(false)
    })
}

fn trigger_tray_quit(app: tauri::AppHandle) {
    thread::spawn(move || {
        let engine_state = app.state::<DesktopState>().inner().clone();
        let _ = shutdown_engine_gracefully(&engine_state, true);
        request_app_exit(&app);
    });
}

#[cfg(windows)]
mod single_instance {
    use std::ffi::c_void;
    use std::thread;
    use std::time::Duration;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForMultipleObjects,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::{HSTRING, PCWSTR};

    struct OwnedHandle(HANDLE);

    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn invalid() -> Self {
            Self(HANDLE(std::ptr::null_mut()))
        }

        fn is_valid(&self) -> bool {
            !self.0.is_invalid() && !self.0.0.is_null()
        }

        fn as_raw_usize(&self) -> usize {
            self.0.0 as usize
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if self.is_valid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub struct SingleInstanceGuard {
        watcher: Option<thread::JoinHandle<()>>,
        shutdown_event: OwnedHandle,
        activate_event: OwnedHandle,
        _mutex: OwnedHandle,
    }

    impl SingleInstanceGuard {
        fn disabled() -> Self {
            Self {
                watcher: None,
                shutdown_event: OwnedHandle::invalid(),
                activate_event: OwnedHandle::invalid(),
                _mutex: OwnedHandle::invalid(),
            }
        }

        pub fn start_watcher<F>(&mut self, on_activate: F)
        where
            F: Fn() + Send + 'static,
        {
            if !self.activate_event.is_valid() || !self.shutdown_event.is_valid() {
                return;
            }
            let activate_raw = self.activate_event.as_raw_usize();
            let shutdown_raw = self.shutdown_event.as_raw_usize();
            let handle = thread::Builder::new()
                .name("intclip-single-instance".into())
                .spawn(move || {
                    let activate = HANDLE(activate_raw as *mut c_void);
                    let shutdown = HANDLE(shutdown_raw as *mut c_void);
                    let handles = [activate, shutdown];
                    loop {
                        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            on_activate();
                        } else {
                            break;
                        }
                    }
                });
            if let Ok(join_handle) = handle {
                self.watcher = Some(join_handle);
            }
        }
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if self.shutdown_event.is_valid() {
                unsafe {
                    let _ = SetEvent(self.shutdown_event.0);
                }
            }
            if let Some(watcher) = self.watcher.take() {
                let _ = watcher.join();
            }
        }
    }

    pub enum SingleInstanceOutcome {
        Primary(SingleInstanceGuard),
        SecondaryNotified,
    }

    pub fn acquire_single_instance_named(
        mutex_name: &str,
        event_name: &str,
        notify_existing: bool,
    ) -> SingleInstanceOutcome {
        let mutex_wide = HSTRING::from(mutex_name);
        let event_wide = HSTRING::from(event_name);

        let mutex_result = unsafe { CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr())) };
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;

        let mutex = match mutex_result {
            Ok(handle) => OwnedHandle(handle),
            Err(err) => {
                eprintln!("[intclip-desktop] single-instance mutex error: {err}");
                return SingleInstanceOutcome::Primary(SingleInstanceGuard::disabled());
            }
        };

        if already_exists {
            drop(mutex);
            if notify_existing {
                unsafe {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                }
                for _ in 0..20 {
                    let opened = unsafe {
                        OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_wide.as_ptr()))
                    };
                    if let Ok(ev) = opened {
                        let ev = OwnedHandle(ev);
                        unsafe {
                            let _ = SetEvent(ev.0);
                        }
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            return SingleInstanceOutcome::SecondaryNotified;
        }

        let activate_event =
            match unsafe { CreateEventW(None, false, false, PCWSTR(event_wide.as_ptr())) } {
                Ok(handle) => OwnedHandle(handle),
                Err(err) => {
                    eprintln!("[intclip-desktop] single-instance activate event error: {err}");
                    OwnedHandle::invalid()
                }
            };
        let shutdown_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(handle) => OwnedHandle(handle),
            Err(err) => {
                eprintln!("[intclip-desktop] single-instance shutdown event error: {err}");
                OwnedHandle::invalid()
            }
        };

        SingleInstanceOutcome::Primary(SingleInstanceGuard {
            watcher: None,
            shutdown_event,
            activate_event,
            _mutex: mutex,
        })
    }

    pub fn acquire_single_instance(notify_existing: bool) -> SingleInstanceOutcome {
        acquire_single_instance_named(
            super::SINGLE_INSTANCE_MUTEX_NAME,
            super::SINGLE_INSTANCE_ACTIVATE_EVENT_NAME,
            notify_existing,
        )
    }
}

fn main() {
    #[cfg(windows)]
    unsafe {
        let aumid = windows::core::HSTRING::from(APP_USER_MODEL_ID);
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            windows::core::PCWSTR(aumid.as_ptr()),
        );
    }

    let autostart_launch = std::env::args().any(|arg| arg == "--autostart");

    #[cfg(windows)]
    let mut single_instance =
        match single_instance::acquire_single_instance(!autostart_launch) {
            single_instance::SingleInstanceOutcome::Primary(guard) => guard,
            single_instance::SingleInstanceOutcome::SecondaryNotified => return,
        };

    let storage = resolve_storage_paths();
    let initial_prefs = load_desktop_prefs(&storage.data_dir);
    let prefs_state = DesktopPrefsState {
        data_dir: storage.data_dir.clone(),
        prefs: Arc::new(Mutex::new(initial_prefs)),
    };

    let app = tauri::Builder::default()
        .manage(DesktopState::default())
        .manage(prefs_state)
        .manage(TrayState::default())
        .manage(AllowExitState::default())
        .manage(PendingFocusJob::default())
        .manage(AutoUpdateChecked::default())
        .manage(ToastDispatcher::new())
        .setup(move |app| {
            let open_item =
                MenuItem::with_id(app, "tray-open", "Open IntClip", true, None::<&str>)?;
            let status_item = MenuItem::with_id(
                app,
                "tray-status",
                "No active downloads",
                false,
                None::<&str>,
            )?;
            let separator = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "tray-quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_item, &status_item, &separator, &quit_item])?;

            if let Ok(mut slot) = app.state::<TrayState>().0.lock() {
                *slot = Some(status_item);
            }

            let mut tray_builder = TrayIconBuilder::with_id(TRAY_ICON_ID)
                .menu(&menu)
                .tooltip("IntClip")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "tray-open" => show_main_window(app),
                    "tray-quit" => trigger_tray_quit(app.clone()),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        }
                    ) {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;

            let minimize_on_autostart = app
                .state::<DesktopPrefsState>()
                .prefs
                .lock()
                .map(|p| p.minimize_to_tray)
                .unwrap_or(false);
            if autostart_launch && minimize_on_autostart {
                let app_handle = app.handle().clone();
                let engine_state = app.state::<DesktopState>().inner().clone();
                thread::spawn(move || {
                    if let Err(err) = ensure_engine_started(app_handle, engine_state) {
                        eprintln!("[intclip-desktop] failed starting engine in tray mode: {err}");
                    }
                });
            } else {
                show_main_window(app.handle());
            }

            let data_dir = app.state::<DesktopPrefsState>().data_dir.clone();
            thread::spawn(move || ensure_toast_icon_and_aumid(&data_dir));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            engine_start,
            engine_request,
            job_thumbnail,
            play_job,
            delete_job,
            show_in_folder,
            install_ytdlp,
            install_ffmpeg,
            check_app_update,
            check_media_tools_updates,
            install_app_update,
            open_external_url,
            pick_download_folder,
            open_download_folder,
            get_desktop_prefs,
            set_desktop_prefs,
            get_proxy_auth_status,
            save_proxy_credentials,
            clear_proxy_credentials,
            read_clipboard_text,
            take_window_init_state,
            quit_app
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let minimize_to_tray = window
                    .app_handle()
                    .state::<DesktopPrefsState>()
                    .prefs
                    .lock()
                    .map(|p| p.minimize_to_tray)
                    .unwrap_or(false);
                if !minimize_to_tray {
                    api.prevent_close();
                    let _ = window.emit("intclip-close-requested", ());
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build IntClip desktop");

    #[cfg(windows)]
    {
        let handle = app.handle().clone();
        single_instance.start_watcher(move || {
            let h = handle.clone();
            let _ = handle.run_on_main_thread(move || show_main_window(&h));
        });
    }

    app.run(|app, event| match event {
        tauri::RunEvent::ExitRequested { api, code, .. } => {
            let allow_exit = app.state::<AllowExitState>().0.load(Ordering::SeqCst);
            if should_prevent_exit(code, allow_exit) {
                api.prevent_exit();
            }
        }
        tauri::RunEvent::Exit => {
            stop_engine(&app.state::<DesktopState>());
        }
        _ => {}
    });

    #[cfg(windows)]
    drop(single_instance);
}

#[tauri::command]
async fn get_desktop_prefs(state: State<'_, DesktopPrefsState>) -> Result<Value, String> {
    let prefs = state
        .prefs
        .lock()
        .map_err(|_| "Preferences unavailable.")?
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        let start_with_windows = get_start_with_windows();
        Ok(desktop_prefs_json(&prefs, start_with_windows))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_desktop_prefs(
    state: State<'_, DesktopPrefsState>,
    minimize_to_tray: Option<bool>,
    notifications_enabled: Option<bool>,
    auto_update_ytdlp: Option<bool>,
    start_with_windows: Option<bool>,
) -> Result<Value, String> {
    let data_dir = state.data_dir.clone();
    let prefs_arc = Arc::clone(&state.prefs);
    tauri::async_runtime::spawn_blocking(move || {
        let updated = {
            let mut prefs = prefs_arc
                .lock()
                .map_err(|_| "Preferences unavailable.")?;
            if let Some(val) = minimize_to_tray {
                prefs.minimize_to_tray = val;
            }
            if let Some(val) = notifications_enabled {
                prefs.notifications_enabled = val;
            }
            if let Some(val) = auto_update_ytdlp {
                prefs.auto_update_ytdlp = val;
            }
            save_desktop_prefs(&data_dir, &prefs)?;
            prefs.clone()
        };
        let autostart = if let Some(val) = start_with_windows {
            set_start_with_windows(val)?
        } else {
            get_start_with_windows()
        };
        Ok(desktop_prefs_json(&updated, autostart))
    })
    .await
    .map_err(|e| e.to_string())?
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
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".m4a") || lower.ends_with(".mp3") {
            return Err("Thumbnail unavailable for audio-only file.".into());
        }
        let ffmpeg = resolve_ffmpeg_bin();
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

fn ensure_engine_started(app: tauri::AppHandle, state: DesktopState) -> Result<String, String> {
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
}

#[tauri::command]
fn take_window_init_state(
    pending_focus: State<'_, PendingFocusJob>,
    auto_update_checked: State<'_, AutoUpdateChecked>,
) -> Value {
    json!({
        "pendingFocusJobId": take_pending_focus_job_inner(&pending_focus),
        "shouldAutoCheckUpdate": consume_auto_update_check(&auto_update_checked),
    })
}

#[tauri::command]
async fn engine_start(
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || ensure_engine_started(app, state))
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
        let mut seen_statuses: HashMap<String, String> = HashMap::new();
        let mut seeded = false;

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
                                        if let Some(jobs) = value["jobs"].as_array() {
                                            let (menu_text, tooltip) = format_tray_status(jobs);
                                            update_tray_status(&app, &menu_text, &tooltip);

                                            if seeded {
                                                let is_fg = is_main_window_foreground(&app);
                                                let notifications_enabled = app
                                                    .state::<DesktopPrefsState>()
                                                    .prefs
                                                    .lock()
                                                    .map(|p| p.notifications_enabled)
                                                    .unwrap_or(true);
                                                for job in jobs {
                                                    let Some(id) = job["id"].as_str() else {
                                                        continue;
                                                    };
                                                    let Some(status) = job["status"].as_str() else {
                                                        continue;
                                                    };
                                                    let prev =
                                                        seen_statuses.get(id).map(String::as_str);
                                                    if should_notify_transition(
                                                        prev,
                                                        status,
                                                        is_fg,
                                                        notifications_enabled,
                                                    ) {
                                                        let file_name = job["fileName"]
                                                            .as_str()
                                                            .unwrap_or("Download");
                                                        let (title, body) = format_toast_content(
                                                            status,
                                                            file_name,
                                                            job["error"].as_str(),
                                                        );
                                                        show_windows_toast(
                                                            app.clone(),
                                                            id.to_owned(),
                                                            title,
                                                            body,
                                                        );
                                                    }
                                                }
                                            }
                                            seen_statuses.clear();
                                            for job in jobs {
                                                if let (Some(id), Some(status)) =
                                                    (job["id"].as_str(), job["status"].as_str())
                                                {
                                                    seen_statuses
                                                        .insert(id.to_owned(), status.to_owned());
                                                }
                                            }
                                            seeded = true;
                                        }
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
                update_tray_status(
                    &app,
                    "Engine reconnecting…",
                    "IntClip — Engine reconnecting…",
                );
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

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn normalize_windows_shell_path(raw: &str) -> String {
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    };
    stripped.replace('/', r"\").replace('"', "")
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn format_windows_explorer_select_arg(raw: &str) -> String {
    format!("/select,\"{}\"", normalize_windows_shell_path(raw))
}

#[cfg(windows)]
fn reveal_file_in_explorer(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    use windows::core::{HSTRING, PCWSTR};

    let clean = normalize_windows_shell_path(path);
    let wide = HSTRING::from(clean.as_str());
    let shell_result = unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        let res = if pidl.is_null() {
            Err(())
        } else {
            let r = SHOpenFolderAndSelectItems(pidl, None, 0).map_err(|_| ());
            ILFree(Some(pidl));
            r
        };
        if com_hr.is_ok() {
            CoUninitialize();
        }
        res
    };
    if shell_result.is_ok() {
        return Ok(());
    }

    Command::new("explorer.exe")
        .raw_arg(format_windows_explorer_select_arg(path))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open output location: {e}"))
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
        #[cfg(windows)]
        {
            reveal_file_in_explorer(path)
        }
        #[cfg(not(windows))]
        {
            Command::new("explorer.exe")
                .arg(format_windows_explorer_select_arg(path))
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Could not open output location: {e}"))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

fn shutdown_engine_gracefully(state: &DesktopState, cancel: bool) -> Result<(), String> {
    if let Ok((base_url, api_token)) = engine_conn(state) {
        let value = match request("GET", &format!("{base_url}/jobs"), &api_token, None) {
            Ok(value) => value,
            Err(error) if !cancel => return Err(format!("Engine unavailable: {error}")),
            Err(_) => {
                stop_engine(state);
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
            let Ok(value) = request("GET", &format!("{base_url}/jobs"), &api_token, None) else {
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
    stop_engine(state);
    Ok(())
}

#[tauri::command]
async fn quit_app(
    app: tauri::AppHandle,
    state: State<'_, DesktopState>,
    cancel: bool,
) -> Result<(), String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || shutdown_engine_gracefully(&state, cancel))
        .await
        .map_err(|e| e.to_string())??;
    request_app_exit(&app);
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn allowed_route(method: &str, path: &str) -> bool {
    match (method, path) {
        ("GET", "/jobs" | "/health" | "/settings" | "/ip-check?proxy=0" | "/ip-check?proxy=1")
        | (
            "POST",
            "/qualities"
                | "/playlist"
                | "/thumbnail"
                | "/download"
                | "/settings"
                | "/partial-cache/clear"
                | "/jobs/duplicates"
                | "/queue/reorder",
        )
        | ("PATCH", "/jobs/group") => true,
        ("POST", path) => path
            .strip_prefix("/jobs/")
            .and_then(|rest| {
                rest.strip_suffix("/cancel")
                    .or_else(|| rest.strip_suffix("/retry"))
                    .or_else(|| rest.strip_suffix("/pause"))
                    .or_else(|| rest.strip_suffix("/resume"))
                    .or_else(|| rest.strip_suffix("/move-top"))
                    .or_else(|| rest.strip_suffix("/extract-audio"))
                    .or_else(|| rest.strip_suffix("/retrim"))
            })
            .is_some_and(valid_id),
        _ => false,
    }
}

fn is_active(job: &Value) -> bool {
    !matches!(
        job["status"].as_str(),
        Some("completed" | "error" | "cancelled" | "paused")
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

fn request_timeout_for(url: &str) -> Duration {
    let path = reqwest::Url::parse(url)
        .ok()
        .map(|u| u.path().to_owned())
        .unwrap_or_default();
    match path.as_str() {
        "/playlist" => Duration::from_secs(120),
        "/qualities" => Duration::from_secs(60),
        p if p.ends_with("/extract-audio") || p.ends_with("/retrim") => Duration::from_secs(120),
        _ => Duration::from_secs(30),
    }
}

fn request(method: &str, url: &str, token: &str, body: Option<Value>) -> Result<Value, String> {
    let client = Client::builder()
        .timeout(request_timeout_for(url))
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let mut builder = match method {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "PATCH" => client.patch(url),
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
    let response = builder.send().map_err(|e| {
        if e.is_timeout() {
            "Engine request timed out. Try again or check your connection/proxy.".to_owned()
        } else {
            e.to_string()
        }
    })?;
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
$dialog.Description = 'Select download folder'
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
        let dir_clean = normalize_windows_shell_path(&dir.to_string_lossy());
        Command::new("explorer.exe")
            .arg(&dir_clean)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open folder: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn emit_tool_progress(
    app: &tauri::AppHandle,
    event_name: &str,
    phase: &str,
    downloaded: u64,
    total: u64,
    speed: u64,
    eta_seconds: Option<u64>,
) {
    let percent = if total > 0 {
        ((downloaded as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let _ = app.emit(
        event_name,
        json!({
            "phase": phase,
            "downloaded": downloaded,
            "total": total,
            "percent": percent,
            "speed": speed,
            "etaSeconds": eta_seconds
        }),
    );
}

fn progress_metrics(downloaded: u64, total: u64, started: Instant) -> (u64, Option<u64>) {
    let elapsed = started.elapsed().as_secs_f64().max(0.05);
    let speed = (downloaded as f64 / elapsed) as u64;
    let eta_seconds = if total > downloaded && speed > 0 {
        Some(((total - downloaded) as f64 / speed as f64).ceil() as u64)
    } else {
        None
    };
    (speed, eta_seconds)
}

fn download_file_with_progress(
    client: &Client,
    download_url: &str,
    tmp_path: &Path,
    part_dir: &Path,
    part_prefix: &str,
    label: &str,
    on_progress: &(impl Fn(u64, u64, u64, Option<u64>) + Send + Sync),
) -> Result<u64, String> {
    let head = client
        .head(download_url)
        .header("User-Agent", "IntClip-Desktop")
        .send()
        .ok()
        .filter(|r| r.status().is_success());
    let head_total = head
        .as_ref()
        .and_then(|r| {
            r.headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .or_else(|| r.content_length())
        })
        .unwrap_or(0);
    let supports_range = head.as_ref().is_some_and(|r| {
        r.headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bytes"))
    });

    let mut try_parallel = supports_range && head_total >= 2_000_000;
    if try_parallel {
        let final_url = head.as_ref().unwrap().url().clone();
        let workers: u64 = 4;
        let chunk_size = head_total.div_ceil(workers);
        let part_paths: Vec<PathBuf> = (0..workers)
            .map(|i| part_dir.join(format!("{part_prefix}.{}.part{i}", std::process::id())))
            .collect();
        let cleanup_parts = || {
            for p in &part_paths {
                let _ = fs::remove_file(p);
            }
        };

        let shared_downloaded = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let fallback_single = Arc::new(AtomicBool::new(false));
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
                    let fallback_single = Arc::clone(&fallback_single);
                    let last_emit = Arc::clone(&last_emit);
                    s.spawn(move || -> Result<(), String> {
                        if start > end {
                            return Ok(());
                        }
                        let mut resp = client
                            .get(final_url.clone())
                            .header("User-Agent", "IntClip-Desktop")
                            .header("Range", format!("bytes={start}-{end}"))
                            .send()
                            .map_err(|e| format!("Failed to download {label}: {e}"))?;
                        if resp.status().as_u16() == 200 {
                            fallback_single.store(true, Ordering::Relaxed);
                            failed.store(true, Ordering::Relaxed);
                            return Err("Server ignored Range header.".into());
                        }
                        if resp.status().as_u16() != 206 {
                            return Err(format!(
                                "Failed to download {label} (HTTP {}).",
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
                                .map_err(|e| format!("Failed reading {label} download: {e}"))?;
                            if n == 0 {
                                break;
                            }
                            writer
                                .write_all(&buf[..n])
                                .map_err(|e| format!("Failed saving {label}: {e}"))?;
                            let total_now =
                                shared_downloaded.fetch_add(n as u64, Ordering::Relaxed)
                                    + n as u64;
                            if let Ok(mut guard) = last_emit.try_lock() {
                                if guard.elapsed() >= Duration::from_millis(120) {
                                    *guard = Instant::now();
                                    let (speed, eta) = progress_metrics(total_now, head_total, started);
                                    on_progress(total_now, head_total, speed, eta);
                                }
                            }
                        }
                        writer
                            .flush()
                            .map_err(|e| format!("Failed flushing {label} part: {e}"))?;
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

        if fallback_single.load(Ordering::Relaxed) {
            cleanup_parts();
            let _ = fs::remove_file(tmp_path);
            try_parallel = false;
        } else if let Some(err) = results.into_iter().find_map(Result::err) {
            cleanup_parts();
            let _ = fs::remove_file(tmp_path);
            return Err(err);
        }

        if try_parallel {
            let out_file = File::create(tmp_path).map_err(|e| {
                cleanup_parts();
                format!("Failed creating temp file: {e}")
            })?;
            let mut out_writer = BufWriter::with_capacity(512 * 1024, out_file);
            for part in &part_paths {
                let mut f = File::open(part).map_err(|e| {
                    cleanup_parts();
                    let _ = fs::remove_file(tmp_path);
                    format!("Failed reading {label} part: {e}")
                })?;
                if let Err(e) = std::io::copy(&mut f, &mut out_writer) {
                    cleanup_parts();
                    let _ = fs::remove_file(tmp_path);
                    return Err(format!("Failed assembling {label}: {e}"));
                }
            }
            out_writer.flush().map_err(|e| {
                cleanup_parts();
                let _ = fs::remove_file(tmp_path);
                format!("Failed flushing {label} file: {e}")
            })?;
            cleanup_parts();
            let downloaded = shared_downloaded.load(Ordering::Relaxed);
            let total = head_total.max(downloaded);
            let (speed, eta) = progress_metrics(downloaded, total, started);
            on_progress(downloaded, total, speed, eta);
            return Ok(downloaded);
        }
    }

    let mut response = client
        .get(download_url)
        .header("User-Agent", "IntClip-Desktop")
        .send()
        .map_err(|e| format!("Failed to download {label}: {e}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "Failed to download {label} (HTTP {}).",
            response.status().as_u16()
        ));
    }

    let total = response.content_length().unwrap_or(0);
    let file = File::create(tmp_path).map_err(|e| format!("Failed creating temp file: {e}"))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut buf = [0u8; 128 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        let n = response.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(tmp_path);
            format!("Failed reading {label} download: {e}")
        })?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(tmp_path);
            format!("Failed saving {label}: {e}")
        })?;
        downloaded += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            let (speed, eta) = progress_metrics(downloaded, total, started);
            on_progress(downloaded, total, speed, eta);
        }
    }
    writer.flush().map_err(|e| {
        let _ = fs::remove_file(tmp_path);
        format!("Failed flushing {label} file: {e}")
    })?;
    drop(writer);

    let final_total = total.max(downloaded);
    let (speed, eta) = progress_metrics(downloaded, final_total, started);
    on_progress(downloaded, final_total, speed, eta);
    Ok(downloaded)
}

fn replace_file(src: &Path, dst: &Path, label: &str) -> Result<(), String> {
    if let Err(first) = fs::rename(src, dst) {
        if dst.exists() {
            fs::remove_file(dst).map_err(|e| {
                let _ = fs::remove_file(src);
                format!("Could not replace existing {label} (is a download running?): {e}")
            })?;
            fs::rename(src, dst).map_err(|e| {
                let _ = fs::remove_file(src);
                format!("Could not finalize {label} install: {e}")
            })?;
        } else {
            let _ = fs::remove_file(src);
            return Err(format!("Could not finalize {label} install: {first}"));
        }
    }
    Ok(())
}

#[tauri::command]
async fn install_ytdlp(app: tauri::AppHandle, use_proxy: Option<bool>) -> Result<Value, String> {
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

        let client = desktop_http_client(
            Duration::from_secs(120),
            Some(Duration::from_secs(15)),
            Some(10),
            use_proxy.unwrap_or(false),
        )?;

        let downloaded = download_file_with_progress(
            &client,
            download_url,
            &tmp,
            &data_dir,
            asset_name,
            "yt-dlp",
            &|dl, total, speed, eta| {
                emit_tool_progress(&app, "intclip-ytdlp-progress", "downloading", dl, total, speed, eta);
            },
        )?;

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

        replace_file(&tmp, &target, "yt-dlp")?;

        let installed_version = run_tool_version_line(&target, "--version")
            .and_then(|line| parse_ytdlp_version_line(&line));
        if let Some(ref ver) = installed_version {
            let mut cache = load_tools_update_cache(&data_dir).unwrap_or_default();
            let should_update_cached = cache
                .ytdlp_latest
                .as_deref()
                .is_none_or(|cached| is_newer_version_flex(ver, cached));
            if should_update_cached {
                cache.ytdlp_latest = Some(ver.clone());
                if cache.checked_at_unix == 0 {
                    cache.checked_at_unix = unix_now_secs();
                }
                let _ = save_tools_update_cache(&data_dir, &cache);
            }
        }

        Ok(json!({
            "installed": true,
            "path": target.to_string_lossy(),
            "sizeBytes": downloaded,
            "version": installed_version
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn resolve_ffmpeg_zip_url(client: &Client) -> String {
    let resp = client
        .get(GYAN_FFMPEG_RELEASE_API)
        .timeout(Duration::from_secs(15))
        .header("User-Agent", format!("IntClip-Desktop/{APP_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .ok()
        .filter(|r| r.status().is_success());
    if let Some(resp) = resp {
        if let Ok(data) = resp.json::<Value>() {
            if let Some(assets) = data["assets"].as_array() {
                for asset in assets {
                    let name = asset["name"].as_str().unwrap_or("");
                    let lower = name.to_ascii_lowercase();
                    let url = asset["browser_download_url"].as_str().unwrap_or("");
                    if lower.ends_with("essentials_build.zip") && is_allowed_release_url(url) {
                        return url.to_owned();
                    }
                }
            }
        }
    }
    DEFAULT_BTBN_FFMPEG_URL.to_owned()
}

#[cfg(windows)]
fn extract_ffmpeg_from_zip(
    zip_path: &Path,
    ffmpeg_out: &Path,
    ffprobe_out: &Path,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($env:INTCLIP_FFMPEG_ZIP)
try {
  $foundFfmpeg = $false
  $foundFfprobe = $false
  foreach ($entry in $zip.Entries) {
    $leaf = $entry.Name.ToLowerInvariant()
    if ($leaf -eq 'ffmpeg.exe' -and -not $foundFfmpeg) {
      [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $env:INTCLIP_FFMPEG_OUT, $true)
      $foundFfmpeg = $true
    } elseif ($leaf -eq 'ffprobe.exe' -and -not $foundFfprobe) {
      [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $env:INTCLIP_FFPROBE_OUT, $true)
      $foundFfprobe = $true
    }
    if ($foundFfmpeg -and $foundFfprobe) { break }
  }
  if (-not $foundFfmpeg) { throw 'ffmpeg.exe was not found in the downloaded archive.' }
  if (-not $foundFfprobe) { throw 'ffprobe.exe was not found in the downloaded archive.' }
} finally {
  $zip.Dispose()
}
"#;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", script])
        .env("INTCLIP_FFMPEG_ZIP", zip_path)
        .env("INTCLIP_FFMPEG_OUT", ffmpeg_out)
        .env("INTCLIP_FFPROBE_OUT", ffprobe_out)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| format!("Could not extract FFmpeg archive: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "Failed extracting FFmpeg binaries from archive.".into()
        } else {
            stderr
        });
    }
    Ok(())
}

#[cfg(windows)]
fn verify_ffmpeg_binary(path: &Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let output = Command::new(path)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| format!("Could not verify {}: {e}", path.display()))?;
    if !output.status.success() {
        return Err(format!("Verification failed for {}.", path.display()));
    }
    let first_line = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    Ok(first_line)
}

#[tauri::command]
async fn install_ffmpeg(app: tauri::AppHandle, use_proxy: Option<bool>) -> Result<Value, String> {
    #[cfg(not(windows))]
    {
        let _ = (app, use_proxy);
        Err("In-app FFmpeg installation is currently supported on Windows only.".into())
    }
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || {
            let data_dir = app_data_dir();
            let bin_dir = managed_bin_dir(&data_dir);
            fs::create_dir_all(&bin_dir)
                .map_err(|e| format!("Could not create managed bin folder: {e}"))?;

            let pid = std::process::id();
            let zip_tmp = bin_dir.join(format!("ffmpeg.{pid}.zip.tmp"));
            let ffmpeg_stage = bin_dir.join(format!("ffmpeg.{pid}.exe.tmp"));
            let ffprobe_stage = bin_dir.join(format!("ffprobe.{pid}.exe.tmp"));
            let ffmpeg_target = bin_dir.join("ffmpeg.exe");
            let ffprobe_target = bin_dir.join("ffprobe.exe");

            let cleanup_temp = || {
                let _ = fs::remove_file(&zip_tmp);
                let _ = fs::remove_file(&ffmpeg_stage);
                let _ = fs::remove_file(&ffprobe_stage);
            };

            let client = desktop_http_client(
                Duration::from_secs(600),
                Some(Duration::from_secs(15)),
                Some(10),
                use_proxy.unwrap_or(false),
            )?;

            let download_url = resolve_ffmpeg_zip_url(&client);
            let downloaded = download_file_with_progress(
                &client,
                &download_url,
                &zip_tmp,
                &bin_dir,
                "ffmpeg-zip",
                "FFmpeg",
                &|dl, total, speed, eta| {
                    emit_tool_progress(
                        &app,
                        "intclip-ffmpeg-progress",
                        "downloading",
                        dl,
                        total,
                        speed,
                        eta,
                    );
                },
            )?;

            if downloaded < 1_000_000 {
                cleanup_temp();
                return Err("Downloaded FFmpeg archive was unexpectedly small.".into());
            }

            emit_tool_progress(&app, "intclip-ffmpeg-progress", "extracting", 0, 0, 0, None);
            let extract_res = extract_ffmpeg_from_zip(&zip_tmp, &ffmpeg_stage, &ffprobe_stage);
            let _ = fs::remove_file(&zip_tmp);
            if let Err(err) = extract_res {
                cleanup_temp();
                return Err(err);
            }

            emit_tool_progress(&app, "intclip-ffmpeg-progress", "verifying", 0, 0, 0, None);
            let version_line = match verify_ffmpeg_binary(&ffmpeg_stage) {
                Ok(v) => v,
                Err(err) => {
                    cleanup_temp();
                    return Err(err);
                }
            };
            if let Err(err) = verify_ffmpeg_binary(&ffprobe_stage) {
                cleanup_temp();
                return Err(err);
            }

            if let Err(err) = replace_file(&ffmpeg_stage, &ffmpeg_target, "ffmpeg.exe") {
                cleanup_temp();
                return Err(err);
            }
            if let Err(err) = replace_file(&ffprobe_stage, &ffprobe_target, "ffprobe.exe") {
                let _ = fs::remove_file(&ffprobe_stage);
                return Err(err);
            }

            let installed_size = fs::metadata(&ffmpeg_target).map(|m| m.len()).unwrap_or(0)
                + fs::metadata(&ffprobe_target).map(|m| m.len()).unwrap_or(0);

            Ok(json!({
                "installed": true,
                "ffmpegPath": ffmpeg_target.to_string_lossy(),
                "ffprobePath": ffprobe_target.to_string_lossy(),
                "binDir": bin_dir.to_string_lossy(),
                "version": version_line,
                "sizeBytes": installed_size,
                "downloadBytes": downloaded
            }))
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

fn managed_bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bin")
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_ytdlp_bin_with_source() -> Option<(PathBuf, &'static str)> {
    if let Some(env_val) = std::env::var_os("YTDLP_PATH") {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some((p, "env"));
        }
    }
    let data_dir = app_data_dir();
    let names: &[&str] = if cfg!(windows) {
        &["yt-dlp.exe", "yt-dlp"]
    } else {
        &["yt-dlp"]
    };
    for name in names {
        let candidate = data_dir.join(name);
        if candidate.is_file() {
            return Some((candidate, "managed"));
        }
    }
    let bin_dir = managed_bin_dir(&data_dir);
    for name in names {
        let candidate = bin_dir.join(name);
        if candidate.is_file() {
            return Some((candidate, "managed"));
        }
    }
    if let Some(exe_dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        for name in names {
            let candidate = exe_dir.join(name);
            if candidate.is_file() {
                return Some((candidate, "bundled"));
            }
        }
    }
    find_in_path(names).map(|p| (p, "path"))
}

fn resolve_ffmpeg_bin_with_source() -> Option<(PathBuf, &'static str)> {
    if let Some(env_val) = std::env::var_os("FFMPEG_PATH") {
        let p = PathBuf::from(env_val);
        if p.is_file() {
            return Some((p, "env"));
        }
    }
    let data_dir = app_data_dir();
    let names: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    let bin_dir = managed_bin_dir(&data_dir);
    for name in names {
        let candidate = bin_dir.join(name);
        if candidate.is_file() {
            return Some((candidate, "managed"));
        }
    }
    for name in names {
        let candidate = data_dir.join(name);
        if candidate.is_file() {
            return Some((candidate, "managed"));
        }
    }
    if let Some(exe_dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        for name in names {
            let candidate = exe_dir.join(name);
            if candidate.is_file() {
                return Some((candidate, "bundled"));
            }
        }
    }
    find_in_path(names).map(|p| (p, "path"))
}

fn run_tool_version_line(path: &Path, arg: &str) -> Option<String> {
    let mut command = Command::new(path);
    command
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

fn resolve_ffmpeg_bin() -> PathBuf {
    resolve_ffmpeg_bin_with_source()
        .map(|(p, _)| p)
        .unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

struct StoragePaths {
    data_dir: PathBuf,
    output_dir: PathBuf,
    mode: &'static str,
    warning: Option<String>,
}

fn installed_data_dir_from(appdata_dir: PathBuf) -> PathBuf {
    appdata_dir.join("IntClip")
}

fn installed_output_dir_from(output_env: Option<PathBuf>, userprofile_dir: PathBuf) -> PathBuf {
    output_env.unwrap_or_else(|| userprofile_dir.join("Downloads").join("IntClip"))
}

fn dir_is_writable(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let probe = dir.join(format!(".write-probe-{}", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn resolve_storage_paths_with(
    exe_dir: Option<&Path>,
    portable_env: bool,
    appdata_dir: PathBuf,
    output_env: Option<PathBuf>,
    userprofile_dir: PathBuf,
) -> StoragePaths {
    let portable_requested = portable_env
        || exe_dir.is_some_and(|dir| {
            dir.join("portable.flag").is_file() || dir.join("data").is_dir()
        });

    if portable_requested {
        if let Some(dir) = exe_dir {
            let portable_data = dir.join("data");
            match dir_is_writable(&portable_data) {
                Ok(()) => {
                    let output_dir = output_env.unwrap_or_else(|| dir.join("downloads"));
                    return StoragePaths {
                        data_dir: portable_data,
                        output_dir,
                        mode: "portable",
                        warning: None,
                    };
                }
                Err(err) => {
                    let fallback_data = installed_data_dir_from(appdata_dir);
                    return StoragePaths {
                        warning: Some(format!(
                            "Portable data folder ({}) is not writable ({err}); using {} instead.",
                            portable_data.display(),
                            fallback_data.display()
                        )),
                        data_dir: fallback_data,
                        output_dir: installed_output_dir_from(output_env, userprofile_dir),
                        mode: "portable-fallback",
                    };
                }
            }
        }
    }

    StoragePaths {
        data_dir: installed_data_dir_from(appdata_dir),
        output_dir: installed_output_dir_from(output_env, userprofile_dir),
        mode: "installed",
        warning: None,
    }
}

fn resolve_storage_paths() -> StoragePaths {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let portable_env = std::env::var("INTCLIP_PORTABLE").is_ok_and(|v| v == "1");
    let appdata_dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let output_env = std::env::var_os("INTCLIP_OUTPUT_DIR").map(PathBuf::from);
    let userprofile_dir = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    resolve_storage_paths_with(
        exe_dir.as_deref(),
        portable_env,
        appdata_dir,
        output_env,
        userprofile_dir,
    )
}

fn app_data_dir() -> PathBuf {
    resolve_storage_paths().data_dir
}

#[cfg(windows)]
mod proxy_credentials {
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn to_wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read_named(target: &str) -> Result<Option<(String, String)>, String> {
        let target_w = to_wide_null(target);
        let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
        let res = unsafe { CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred_ptr) };
        if let Err(err) = res {
            if err.code() == ERROR_NOT_FOUND.to_hresult() {
                return Ok(None);
            }
            return Err(format!("Could not read proxy credentials: {err}"));
        }
        if cred_ptr.is_null() {
            return Ok(None);
        }
        let result = unsafe {
            let cred = &*cred_ptr;
            let username = if cred.UserName.is_null() {
                String::new()
            } else {
                cred.UserName
                    .to_string()
                    .map_err(|_| "Stored proxy username is invalid UTF-16.".to_owned())?
            };
            let password = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                String::new()
            } else {
                let bytes = std::slice::from_raw_parts(
                    cred.CredentialBlob,
                    cred.CredentialBlobSize as usize,
                );
                String::from_utf8(bytes.to_vec())
                    .map_err(|_| "Stored proxy password is invalid UTF-8.".to_owned())?
            };
            CredFree(cred_ptr.cast());
            Ok(Some((username, password)))
        };
        result
    }

    pub fn write_named(target: &str, username: &str, password: &str) -> Result<(), String> {
        let mut target_w = to_wide_null(target);
        let mut user_w = to_wide_null(username);
        let mut blob = password.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target_w.as_mut_ptr()),
            UserName: PWSTR(user_w.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: if blob.is_empty() {
                std::ptr::null_mut()
            } else {
                blob.as_mut_ptr()
            },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }
            .map_err(|err| format!("Could not save proxy credentials: {err}"))
    }

    pub fn delete_named(target: &str) -> Result<(), String> {
        let target_w = to_wide_null(target);
        let res = unsafe { CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, None) };
        if let Err(err) = res {
            if err.code() == ERROR_NOT_FOUND.to_hresult() {
                return Ok(());
            }
            return Err(format!("Could not clear proxy credentials: {err}"));
        }
        Ok(())
    }

    pub fn read() -> Result<Option<(String, String)>, String> {
        read_named(super::PROXY_CREDENTIAL_TARGET)
    }

    pub fn write(username: &str, password: &str) -> Result<(), String> {
        write_named(super::PROXY_CREDENTIAL_TARGET, username, password)
    }

    pub fn delete() -> Result<(), String> {
        delete_named(super::PROXY_CREDENTIAL_TARGET)
    }
}

fn push_proxy_auth(base_url: &str, api_token: &str, creds: Option<(&str, &str)>) -> Result<(), String> {
    let body = match creds {
        Some((username, password)) => json!({ "username": username, "password": password }),
        None => json!({ "clear": true }),
    };
    request("POST", &format!("{base_url}/proxy-auth"), api_token, Some(body)).map(|_| ())
}

fn sync_proxy_auth_to_engine(
    state: &DesktopState,
    creds: Option<(&str, &str)>,
) -> Result<(), String> {
    let Ok((base_url, api_token)) = engine_conn(state) else {
        return Ok(());
    };
    push_proxy_auth(&base_url, &api_token, creds)
}

#[tauri::command]
async fn get_proxy_auth_status() -> Result<Value, String> {
    #[cfg(windows)]
    {
        return tauri::async_runtime::spawn_blocking(|| {
            let creds = proxy_credentials::read()?;
            Ok(match creds {
                Some((username, _)) => json!({
                    "hasCredentials": true,
                    "username": username
                }),
                None => json!({
                    "hasCredentials": false,
                    "username": Value::Null
                }),
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        Ok(json!({ "hasCredentials": false, "username": Value::Null }))
    }
}

#[tauri::command]
async fn save_proxy_credentials(
    state: State<'_, DesktopState>,
    username: String,
    password: String,
) -> Result<Value, String> {
    let trimmed_user = username.trim().to_owned();
    if trimmed_user.is_empty() || password.is_empty() {
        return Err("Both proxy username and password are required.".into());
    }
    #[cfg(windows)]
    {
        let state = state.inner().clone();
        return tauri::async_runtime::spawn_blocking(move || {
            proxy_credentials::write(&trimmed_user, &password)?;
            sync_proxy_auth_to_engine(&state, Some((&trimmed_user, &password)))?;
            Ok(json!({
                "hasCredentials": true,
                "username": trimmed_user
            }))
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let _ = (state, trimmed_user, password);
        Err("Windows Credential Manager is only available on Windows.".into())
    }
}

#[tauri::command]
async fn clear_proxy_credentials(state: State<'_, DesktopState>) -> Result<Value, String> {
    #[cfg(windows)]
    {
        let state = state.inner().clone();
        return tauri::async_runtime::spawn_blocking(move || {
            proxy_credentials::delete()?;
            sync_proxy_auth_to_engine(&state, None)?;
            Ok(json!({
                "hasCredentials": false,
                "username": Value::Null
            }))
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        Err("Windows Credential Manager is only available on Windows.".into())
    }
}

#[cfg(windows)]
fn read_windows_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    const MAX_CLIPBOARD_UTF16_LEN: usize = 8192;

    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < MAX_CLIPBOARD_UTF16_LEN && *ptr.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hglobal);
            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        })();
        let _ = CloseClipboard();
        result
    }
}

#[tauri::command]
fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        read_windows_clipboard_text()
    }
    #[cfg(not(windows))]
    {
        None
    }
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
                    let base_url = format!(
                        "http://{}:{}",
                        value["host"].as_str().unwrap_or("127.0.0.1"),
                        value["port"].as_u64().unwrap_or(8787)
                    );
                    let api_token = value["token"].as_str().unwrap_or_default().to_owned();
                    #[cfg(windows)]
                    if let Ok(Some((username, password))) = proxy_credentials::read() {
                        if let Err(err) =
                            push_proxy_auth(&base_url, &api_token, Some((&username, &password)))
                        {
                            eprintln!(
                                "[intclip-desktop] failed syncing proxy credentials to engine: {err}"
                            );
                        }
                    }
                    return Ok(EngineProcess {
                        base_url,
                        api_token,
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

fn parse_semver_full(raw: &str) -> Option<((u64, u64, u64), Option<String>)> {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p.trim()).filter(|s| !s.is_empty()).map(str::to_owned)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), pre))
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    parse_semver_full(raw).map(|(core, _)| core)
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => {
            let parts_a: Vec<&str> = pa.split('.').collect();
            let parts_b: Vec<&str> = pb.split('.').collect();
            for (ia, ib) in parts_a.iter().zip(parts_b.iter()) {
                let ord = match (ia.parse::<u64>(), ib.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => ia.cmp(ib),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            parts_a.len().cmp(&parts_b.len())
        }
    }
}

fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver_full(latest), parse_semver_full(current)) {
        (Some((l_core, l_pre)), Some((c_core, c_pre))) => {
            l_core
                .cmp(&c_core)
                .then_with(|| compare_prerelease(l_pre.as_deref(), c_pre.as_deref()))
                == std::cmp::Ordering::Greater
        }
        _ => false,
    }
}

fn strip_version_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    if let (Some(first), Some(second)) = (chars.next(), chars.next()) {
        if matches!(first, 'v' | 'V' | 'n' | 'N') && second.is_ascii_digit() {
            return &trimmed[first.len_utf8()..];
        }
    }
    trimmed
}

fn parse_version_tuple(raw: &str) -> Option<Vec<u64>> {
    let stripped = strip_version_prefix(raw);
    let core = stripped.split(['-', '+']).next()?.split_whitespace().next()?;
    let mut parts = Vec::new();
    for seg in core.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u64>().ok()?);
    }
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    Some(parts)
}

fn is_newer_version_flex(latest: &str, current: &str) -> bool {
    let (Some(l), Some(c)) = (parse_version_tuple(latest), parse_version_tuple(current)) else {
        return false;
    };
    let len = l.len().max(c.len());
    for i in 0..len {
        let lv = l.get(i).copied().unwrap_or(0);
        let cv = c.get(i).copied().unwrap_or(0);
        if lv != cv {
            return lv > cv;
        }
    }
    false
}

fn parse_ytdlp_version_line(line: &str) -> Option<String> {
    let token = line.split_whitespace().next()?;
    parse_version_tuple(token)?;
    Some(strip_version_prefix(token).to_owned())
}

fn parse_ffmpeg_version_line(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let idx = lower.find("ffmpeg version ")?;
    let rest = line[idx + "ffmpeg version ".len()..].trim_start();
    let token = rest.split_whitespace().next()?;
    let stripped = strip_version_prefix(token);
    let core = stripped.split(['-', '+']).next()?;
    parse_version_tuple(core)?;
    Some(core.to_owned())
}

fn fetch_latest_github_release(
    client: &Client,
    api_url: &str,
) -> Result<(String, Option<String>), String> {
    let resp = client
        .get(api_url)
        .header("User-Agent", format!("IntClip-Desktop/{APP_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("Could not check release: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Release check failed (HTTP {}).", resp.status().as_u16()));
    }
    let data: Value = resp
        .json()
        .map_err(|e| format!("Invalid release response: {e}"))?;
    let tag = data["tag_name"]
        .as_str()
        .map(strip_version_prefix)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Release response missing tag_name.".to_owned())?
        .to_owned();
    let release_url = data["html_url"].as_str().map(str::to_owned);
    Ok((tag, release_url))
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

fn validate_saved_proxy_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Proxy URL cannot be empty.".into());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "Proxy URL must be a valid URL (e.g. http://127.0.0.1:8080 or socks5h://127.0.0.1:9050).".to_owned())?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "socks5" | "socks5h") {
        return Err("Proxy scheme must be http, https, socks5, or socks5h.".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Do not include username or password in the saved proxy URL.".into());
    }
    let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
        return Err("Proxy URL must include a host.".into());
    };
    let Some(port) = parsed.port_or_known_default().filter(|p| *p > 0) else {
        return Err("Proxy URL must include a valid port.".into());
    };
    Ok(format!("{scheme}://{host}:{port}"))
}

fn resolve_desktop_proxy_url(
    env_var: Option<&str>,
    data_dir: &Path,
    auth: Option<(&str, &str)>,
) -> Result<Option<String>, String> {
    if let Some(env_raw) = env_var.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = reqwest::Url::parse(env_raw)
            .map_err(|_| "Invalid proxy URL in HLS_PROXY_URL environment variable.".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
            || parsed.host_str().is_none_or(str::is_empty)
            || parsed.port_or_known_default().is_none_or(|p| p == 0)
        {
            return Err("Invalid proxy URL in HLS_PROXY_URL environment variable.".to_owned());
        }
        return Ok(Some(env_raw.to_owned()));
    }

    let config_path = data_dir.join("config.json");
    let saved_raw = fs::read_to_string(config_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v["proxyUrl"].as_str().map(str::to_owned));

    if let Some(saved) = saved_raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = validate_saved_proxy_url(saved)?;
        let mut parsed =
            reqwest::Url::parse(&normalized).map_err(|_| "Saved proxy URL is invalid.".to_owned())?;
        if let Some((username, password)) = auth {
            if !username.is_empty() {
                let _ = parsed.set_username(username);
                let _ = parsed.set_password(Some(password));
            }
        }
        return Ok(Some(parsed.to_string()));
    }

    Ok(None)
}

fn build_desktop_http_client(
    timeout: Duration,
    connect_timeout: Option<Duration>,
    redirect_limit: Option<usize>,
    use_proxy: bool,
    proxy_url: Option<&str>,
) -> Result<Client, String> {
    let mut builder = Client::builder().no_proxy().timeout(timeout);
    if let Some(ct) = connect_timeout {
        builder = builder.connect_timeout(ct);
    }
    if let Some(limit) = redirect_limit {
        builder = builder.redirect(reqwest::redirect::Policy::limited(limit));
    }
    if use_proxy {
        let raw_proxy = proxy_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Proxy mode is active, but no proxy URL is configured.".to_owned())?;
        let parsed = reqwest::Url::parse(raw_proxy)
            .map_err(|_| "Configured proxy URL is invalid.".to_owned())?;
        if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h")
            || parsed.host_str().is_none_or(str::is_empty)
            || parsed.port_or_known_default().is_none_or(|p| p == 0)
        {
            return Err("Configured proxy URL is invalid.".into());
        }
        let proxy = reqwest::Proxy::all(raw_proxy)
            .map_err(|e| format!("Invalid proxy configuration: {e}"))?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

fn desktop_http_client(
    timeout: Duration,
    connect_timeout: Option<Duration>,
    redirect_limit: Option<usize>,
    use_proxy: bool,
) -> Result<Client, String> {
    if !use_proxy {
        return build_desktop_http_client(timeout, connect_timeout, redirect_limit, false, None);
    }
    let env_var = std::env::var("HLS_PROXY_URL").ok();
    let data_dir = app_data_dir();
    #[cfg(windows)]
    let auth = if env_var.as_deref().map(str::trim).is_some_and(|s| !s.is_empty()) {
        None
    } else {
        proxy_credentials::read()?
    };
    #[cfg(not(windows))]
    let auth: Option<(String, String)> = None;

    let resolved = resolve_desktop_proxy_url(
        env_var.as_deref(),
        &data_dir,
        auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
    )?;
    let proxy = resolved
        .ok_or_else(|| "Proxy mode is active, but no proxy URL is configured.".to_owned())?;
    build_desktop_http_client(timeout, connect_timeout, redirect_limit, true, Some(&proxy))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ToolsUpdateCache {
    checked_at_unix: u64,
    ytdlp_latest: Option<String>,
    ytdlp_release_url: Option<String>,
    ffmpeg_latest: Option<String>,
    ffmpeg_release_url: Option<String>,
}

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn tools_update_cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tools-update-cache.json")
}

fn load_tools_update_cache(data_dir: &Path) -> Option<ToolsUpdateCache> {
    let raw = fs::read_to_string(tools_update_cache_path(data_dir)).ok()?;
    let parsed = serde_json::from_str::<Value>(&raw).ok()?;
    Some(ToolsUpdateCache {
        checked_at_unix: parsed["checkedAtUnix"].as_u64().unwrap_or(0),
        ytdlp_latest: parsed["ytdlpLatest"].as_str().map(str::to_owned),
        ytdlp_release_url: parsed["ytdlpReleaseUrl"].as_str().map(str::to_owned),
        ffmpeg_latest: parsed["ffmpegLatest"].as_str().map(str::to_owned),
        ffmpeg_release_url: parsed["ffmpegReleaseUrl"].as_str().map(str::to_owned),
    })
}

fn save_tools_update_cache(data_dir: &Path, cache: &ToolsUpdateCache) -> Result<(), String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("Failed creating settings directory: {e}"))?;
    let payload = json!({
        "checkedAtUnix": cache.checked_at_unix,
        "ytdlpLatest": cache.ytdlp_latest,
        "ytdlpReleaseUrl": cache.ytdlp_release_url,
        "ffmpegLatest": cache.ffmpeg_latest,
        "ffmpegReleaseUrl": cache.ffmpeg_release_url
    })
    .to_string();
    let target = tools_update_cache_path(data_dir);
    let tmp = data_dir.join(format!("tools-update-cache.{}.tmp", std::process::id()));
    fs::write(&tmp, payload).map_err(|e| format!("Failed writing tools update cache: {e}"))?;
    replace_file(&tmp, &target, "tools-update-cache.json")
}

fn is_tools_check_due(
    cache: Option<&ToolsUpdateCache>,
    now_unix: u64,
    interval_secs: u64,
    force: bool,
    need_ytdlp: bool,
    need_ffmpeg: bool,
) -> bool {
    if force {
        return true;
    }
    let Some(c) = cache else {
        return true;
    };
    if c.checked_at_unix == 0 || c.checked_at_unix > now_unix.saturating_add(3600) {
        return true;
    }
    if now_unix.saturating_sub(c.checked_at_unix) >= interval_secs {
        return true;
    }
    if (need_ytdlp && c.ytdlp_latest.is_none()) || (need_ffmpeg && c.ffmpeg_latest.is_none()) {
        return true;
    }
    false
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn build_installed_updater_script() -> &'static str {
    r#"
$ErrorActionPreference = 'SilentlyContinue'
Wait-Process -Id ([int]$env:INTCLIP_OLD_PID) -Timeout 30 -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300
$proc = Start-Process -FilePath $env:INTCLIP_INSTALLER -ArgumentList @('/P', '/UPDATE') -Wait -PassThru
if ($proc -and $proc.ExitCode -eq 0) {
  $relaunch = $env:INTCLIP_TARGET_EXE
  if (-not $relaunch -or -not (Test-Path -LiteralPath $relaunch)) {
    $relaunch = Join-Path $env:LOCALAPPDATA 'IntClip\intclip-desktop.exe'
  }
  if ($relaunch -and (Test-Path -LiteralPath $relaunch)) {
    $procName = [System.IO.Path]::GetFileNameWithoutExtension($relaunch)
    if (-not (Get-Process -Name $procName -ErrorAction SilentlyContinue)) {
      Start-Process -FilePath $relaunch
    }
  }
}
Remove-Item -Recurse -Force -LiteralPath $env:INTCLIP_UPDATE_ROOT -ErrorAction SilentlyContinue
"#
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn build_portable_updater_script() -> &'static str {
    r#"
$ErrorActionPreference = 'SilentlyContinue'
Wait-Process -Id ([int]$env:INTCLIP_OLD_PID) -Timeout 30 -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300
foreach ($bin in @('intclip-desktop.exe', 'intclip-engine.exe')) {
  $src = Join-Path $env:INTCLIP_EXTRACT_DIR $bin
  $dst = Join-Path $env:INTCLIP_TARGET_DIR $bin
  if (Test-Path -LiteralPath $src) {
    for ($attempt = 0; $attempt -lt 6; $attempt++) {
      try {
        Copy-Item -LiteralPath $src -Destination $dst -Force -ErrorAction Stop
        break
      } catch {
        Start-Sleep -Milliseconds 250
      }
    }
  }
}
$newExe = Join-Path $env:INTCLIP_TARGET_DIR 'intclip-desktop.exe'
if (Test-Path -LiteralPath $newExe) {
  Start-Process -FilePath $newExe
}
Remove-Item -Recurse -Force -LiteralPath $env:INTCLIP_UPDATE_ROOT -ErrorAction SilentlyContinue
"#
}

#[tauri::command]
async fn check_app_update(use_proxy: Option<bool>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let repo = std::env::var("INTCLIP_UPDATE_REPO")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_UPDATE_REPO.to_owned());
        let storage_mode = resolve_storage_paths().mode;
        let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let fallback_release_url = format!("https://github.com/{repo}/releases");

        let client = desktop_http_client(
            Duration::from_secs(15),
            Some(Duration::from_secs(10)),
            None,
            use_proxy.unwrap_or(false),
        )?;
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

fn build_media_tools_updates_response(
    ytdlp_installed: bool,
    ytdlp_source: &str,
    ytdlp_current: Option<String>,
    ytdlp_latest: Option<String>,
    ytdlp_release_url: Option<String>,
    ytdlp_error: Option<String>,
    ffmpeg_installed: bool,
    ffmpeg_source: &str,
    ffmpeg_current: Option<String>,
    ffmpeg_latest: Option<String>,
    ffmpeg_release_url: Option<String>,
    ffmpeg_error: Option<String>,
    throttled: bool,
    checked_at: Option<u64>,
) -> Value {
    let ytdlp_env_override = ytdlp_source == "env";
    let ytdlp_update_available = ytdlp_installed
        && !ytdlp_env_override
        && ytdlp_latest
            .as_deref()
            .zip(ytdlp_current.as_deref())
            .is_some_and(|(latest, cur)| is_newer_version_flex(latest, cur));

    let ffmpeg_env_override = ffmpeg_source == "env";
    let ffmpeg_update_available = cfg!(windows)
        && ffmpeg_installed
        && !ffmpeg_env_override
        && ffmpeg_latest
            .as_deref()
            .zip(ffmpeg_current.as_deref())
            .is_some_and(|(latest, cur)| is_newer_version_flex(latest, cur));

    let next_check_at = checked_at.map(|ts| ts.saturating_add(TOOLS_UPDATE_CHECK_INTERVAL_SECS));

    json!({
        "anyUpdateAvailable": ytdlp_update_available || ffmpeg_update_available,
        "throttled": throttled,
        "checkedAt": checked_at,
        "nextCheckAt": next_check_at,
        "ytdlp": {
            "installed": ytdlp_installed,
            "source": ytdlp_source,
            "envOverride": ytdlp_env_override,
            "currentVersion": ytdlp_current,
            "latestVersion": ytdlp_latest,
            "updateAvailable": ytdlp_update_available,
            "releaseUrl": ytdlp_release_url,
            "error": ytdlp_error,
        },
        "ffmpeg": {
            "installed": ffmpeg_installed,
            "source": ffmpeg_source,
            "envOverride": ffmpeg_env_override,
            "currentVersion": ffmpeg_current,
            "latestVersion": ffmpeg_latest,
            "updateAvailable": ffmpeg_update_available,
            "releaseUrl": ffmpeg_release_url,
            "error": ffmpeg_error,
        }
    })
}

fn check_media_tools_updates_with(
    data_dir: &Path,
    force: bool,
    use_proxy: bool,
    now_unix: u64,
    ytdlp_api_url: &str,
    ffmpeg_api_url: &str,
    ytdlp_resolved: Option<(PathBuf, &'static str)>,
    ffmpeg_resolved: Option<(PathBuf, &'static str)>,
    proxy_url_override: Option<&str>,
) -> Result<Value, String> {
    let (ytdlp_installed, ytdlp_source, ytdlp_current) = match ytdlp_resolved {
        Some((path, source)) => {
            let ver = run_tool_version_line(&path, "--version")
                .and_then(|line| parse_ytdlp_version_line(&line));
            (true, source, ver)
        }
        None => (false, "missing", None),
    };
    let (ffmpeg_installed, ffmpeg_source, ffmpeg_current) = match ffmpeg_resolved {
        Some((path, source)) => {
            let ver = run_tool_version_line(&path, "-version")
                .and_then(|line| parse_ffmpeg_version_line(&line));
            (true, source, ver)
        }
        None => (false, "missing", None),
    };

    let cached = load_tools_update_cache(data_dir);
    let due = is_tools_check_due(
        cached.as_ref(),
        now_unix,
        TOOLS_UPDATE_CHECK_INTERVAL_SECS,
        force,
        ytdlp_installed,
        cfg!(windows) && ffmpeg_installed,
    );

    if !due {
        let c = cached.unwrap_or_default();
        return Ok(build_media_tools_updates_response(
            ytdlp_installed,
            ytdlp_source,
            ytdlp_current,
            c.ytdlp_latest,
            c.ytdlp_release_url,
            None,
            ffmpeg_installed,
            ffmpeg_source,
            ffmpeg_current,
            c.ffmpeg_latest,
            c.ffmpeg_release_url,
            None,
            true,
            Some(c.checked_at_unix),
        ));
    }

    let client = match proxy_url_override {
        Some(url) => build_desktop_http_client(
            Duration::from_secs(12),
            Some(Duration::from_secs(8)),
            None,
            use_proxy,
            Some(url),
        )?,
        None => desktop_http_client(
            Duration::from_secs(12),
            Some(Duration::from_secs(8)),
            None,
            use_proxy,
        )?,
    };

    let mut ytdlp_ok = false;
    let (ytdlp_latest, ytdlp_release_url, ytdlp_error) = if ytdlp_installed {
        match fetch_latest_github_release(&client, ytdlp_api_url) {
            Ok((tag, url)) => {
                ytdlp_ok = true;
                (Some(tag), url, None)
            }
            Err(e) => (None, None, Some(e)),
        }
    } else {
        (None, None, None)
    };

    let mut ffmpeg_ok = false;
    let (ffmpeg_latest, ffmpeg_release_url, ffmpeg_error) = if ffmpeg_installed && cfg!(windows) {
        match fetch_latest_github_release(&client, ffmpeg_api_url) {
            Ok((tag, url)) => {
                ffmpeg_ok = true;
                (Some(tag), url, None)
            }
            Err(e) => (None, None, Some(e)),
        }
    } else {
        (None, None, None)
    };

    let checked_at = if ytdlp_ok || ffmpeg_ok {
        let mut next_cache = cached.unwrap_or_default();
        next_cache.checked_at_unix = now_unix;
        if ytdlp_ok {
            next_cache.ytdlp_latest = ytdlp_latest.clone();
            next_cache.ytdlp_release_url = ytdlp_release_url.clone();
        }
        if ffmpeg_ok {
            next_cache.ffmpeg_latest = ffmpeg_latest.clone();
            next_cache.ffmpeg_release_url = ffmpeg_release_url.clone();
        }
        let _ = save_tools_update_cache(data_dir, &next_cache);
        Some(now_unix)
    } else {
        cached.as_ref().map(|c| c.checked_at_unix).filter(|ts| *ts > 0)
    };

    Ok(build_media_tools_updates_response(
        ytdlp_installed,
        ytdlp_source,
        ytdlp_current,
        ytdlp_latest,
        ytdlp_release_url,
        ytdlp_error,
        ffmpeg_installed,
        ffmpeg_source,
        ffmpeg_current,
        ffmpeg_latest,
        ffmpeg_release_url,
        ffmpeg_error,
        false,
        checked_at,
    ))
}

#[tauri::command]
async fn check_media_tools_updates(
    force: Option<bool>,
    use_proxy: Option<bool>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let data_dir = app_data_dir();
        check_media_tools_updates_with(
            &data_dir,
            force.unwrap_or(false),
            use_proxy.unwrap_or(false),
            unix_now_secs(),
            YTDLP_RELEASE_API,
            GYAN_FFMPEG_RELEASE_API,
            resolve_ytdlp_bin_with_source(),
            resolve_ffmpeg_bin_with_source(),
            None,
        )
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
    use_proxy: Option<bool>,
) -> Result<Value, String> {
    if !is_allowed_release_url(&asset_url) {
        return Err("Update download URL is not from an allowed GitHub release host.".into());
    }
    let clean_name = sanitize_asset_name(&asset_name)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let client = desktop_http_client(
            Duration::from_secs(300),
            Some(Duration::from_secs(10)),
            Some(10),
            use_proxy.unwrap_or(false),
        )?;

        let temp_root = std::env::temp_dir().join(format!("IntClip-update-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root)
            .map_err(|e| format!("Could not create temp update folder: {e}"))?;
        let target = temp_root.join(&clean_name);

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
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if lower.ends_with(".exe") {
                let apply_script_path = temp_root.join("apply-installer-update.ps1");
                fs::write(&apply_script_path, build_installed_updater_script())
                    .map_err(|e| format!("Could not write installer updater helper: {e}"))?;
                Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        &apply_script_path.to_string_lossy(),
                    ])
                    .env("INTCLIP_OLD_PID", std::process::id().to_string())
                    .env("INTCLIP_INSTALLER", &target)
                    .env("INTCLIP_TARGET_EXE", &exe)
                    .env("INTCLIP_UPDATE_ROOT", &temp_root)
                    .creation_flags(0x08000000)
                    .spawn()
                    .map_err(|e| format!("Could not launch silent installer updater: {e}"))?;
            } else {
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
                fs::write(&apply_script_path, build_portable_updater_script())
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
                request_app_exit(&app_handle);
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
    fn desktop_prefs_default_to_exit_on_close_and_persist_roundtrip() {
        let root = temp_desktop_dir("prefs");
        let defaults = load_desktop_prefs(&root);
        assert!(!defaults.minimize_to_tray);
        assert!(defaults.notifications_enabled);
        assert!(!defaults.auto_update_ytdlp);

        // Legacy desktop-prefs.json without autoUpdateYtdlp defaults cleanly to false.
        fs::write(
            desktop_prefs_path(&root),
            r#"{"minimizeToTray":true,"notificationsEnabled":false}"#,
        )
        .unwrap();
        let legacy = load_desktop_prefs(&root);
        assert!(legacy.minimize_to_tray);
        assert!(!legacy.notifications_enabled);
        assert!(!legacy.auto_update_ytdlp);

        let updated = DesktopPrefs {
            minimize_to_tray: true,
            notifications_enabled: false,
            auto_update_ytdlp: true,
        };
        save_desktop_prefs(&root, &updated).unwrap();
        let reloaded = load_desktop_prefs(&root);
        assert_eq!(reloaded, updated);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tray_status_summary_formats_active_and_queued_counts() {
        assert_eq!(
            format_tray_status(&[]),
            ("No active downloads".into(), "IntClip".into())
        );
        let jobs_dl = vec![
            json!({ "status": "downloading_segments" }),
            json!({ "status": "completed" }),
        ];
        assert_eq!(
            format_tray_status(&jobs_dl),
            ("1 downloading".into(), "IntClip — 1 downloading".into())
        );
        let jobs_q = vec![json!({ "status": "queued" }), json!({ "status": "queued" })];
        assert_eq!(
            format_tray_status(&jobs_q),
            ("2 queued".into(), "IntClip — 2 queued".into())
        );
        let jobs_both = vec![
            json!({ "status": "merging" }),
            json!({ "status": "queued" }),
            json!({ "status": "error" }),
        ];
        assert_eq!(
            format_tray_status(&jobs_both),
            (
                "1 downloading · 1 queued".into(),
                "IntClip — 1 downloading · 1 queued".into()
            )
        );
        let jobs_paused = vec![json!({ "status": "paused" }), json!({ "status": "paused" })];
        assert_eq!(
            format_tray_status(&jobs_paused),
            ("2 paused".into(), "IntClip — 2 paused".into())
        );
        assert!(!is_active(&json!({ "status": "paused" })));
        assert!(!should_notify_transition(
            Some("downloading_segments"),
            "paused",
            false,
            true
        ));
    }

    #[test]
    fn toast_notification_triggers_only_when_backgrounded_on_completion_or_failure() {
        // Backgrounded transitions from active -> completed/error fire.
        assert!(should_notify_transition(
            Some("downloading_segments"),
            "completed",
            false,
            true
        ));
        assert!(should_notify_transition(
            Some("queued"),
            "error",
            false,
            true
        ));
        // Foreground window suppresses notifications.
        assert!(!should_notify_transition(
            Some("downloading_segments"),
            "completed",
            true,
            true
        ));
        // Disabled notifications suppress.
        assert!(!should_notify_transition(
            Some("downloading_segments"),
            "completed",
            false,
            false
        ));
        // Unseeded (None) or already-terminal or cancelled do not fire.
        assert!(!should_notify_transition(None, "completed", false, true));
        assert!(!should_notify_transition(
            Some("completed"),
            "completed",
            false,
            true
        ));
        assert!(!should_notify_transition(
            Some("downloading_segments"),
            "cancelled",
            false,
            true
        ));
    }

    #[test]
    fn build_autostart_command_quotes_exe_path_and_adds_flag() {
        let path = Path::new(r"C:\Program Files\IntClip\intclip-desktop.exe");
        assert_eq!(
            format_autostart_value(path),
            r#""C:\Program Files\IntClip\intclip-desktop.exe" --autostart"#
        );
    }

    #[test]
    fn toast_body_truncates_and_formats_completed_and_failed_messages() {
        let (title_ok, body_ok) = format_toast_content("completed", "video.mp4", None);
        assert_eq!(title_ok, "Download completed");
        assert_eq!(body_ok, "video.mp4");

        let long_err = "x".repeat(150);
        let (title_err, body_err) = format_toast_content("error", "clip.mp4", Some(&long_err));
        assert_eq!(title_err, "Download failed");
        assert!(body_err.starts_with("clip.mp4 — "));
        assert!(body_err.ends_with('…'));
        assert!(body_err.chars().count() < 140);
    }

    #[test]
    fn escapes_xml_special_characters() {
        assert_eq!(
            escape_xml_text(r#"a & b < c > d "e" 'f'"#),
            "a &amp; b &lt; c &gt; d &quot;e&quot; &apos;f&apos;"
        );
    }

    #[test]
    fn formats_windows_paths_as_file_uris() {
        assert_eq!(
            path_to_file_uri(Path::new(r"C:\Program Files\IntClip\app-icon.png")),
            "file:///C:/Program%20Files/IntClip/app-icon.png"
        );
        assert_eq!(
            path_to_file_uri(Path::new(r"\\?\C:\Users\Me\100% #1?a\icon.png")),
            "file:///C:/Users/Me/100%25%20%231%3Fa/icon.png"
        );
        assert_eq!(
            path_to_file_uri(Path::new(r#"C:\bad"name<1>\icon.png"#)),
            "file:///C:/bad%22name%3C1%3E/icon.png"
        );
    }

    #[test]
    fn builds_toast_xml_with_and_without_icon_and_escapes_text() {
        let dir = temp_desktop_dir("toast-xml");
        let missing_icon = dir.join("missing.png");
        let xml_no_icon = build_toast_xml("Done & <ok>", r#"clip "1" 'x'"#, Some(&missing_icon));
        assert!(!xml_no_icon.contains("appLogoOverride"));
        assert!(xml_no_icon.contains("<text>Done &amp; &lt;ok&gt;</text>"));
        assert!(xml_no_icon.contains("<text>clip &quot;1&quot; &apos;x&apos;</text>"));

        let icon = dir.join("app icon.png");
        fs::write(&icon, APP_ICON_PNG).unwrap();
        let xml_with_icon = build_toast_xml("Download completed", "video.mp4", Some(&icon));
        assert!(xml_with_icon.contains(r#"<image placement="appLogoOverride" src="file:///"#));
        assert!(xml_with_icon.contains("app%20icon.png"));
        assert!(xml_with_icon.contains("<text>Download completed</text>"));
        assert!(xml_with_icon.contains("<text>video.mp4</text>"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn constructs_winrt_toast_notification_from_xml() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

        let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let dir = temp_desktop_dir("toast-winrt");
        let icon = dir.join("app-icon.png");
        fs::write(&icon, APP_ICON_PNG).unwrap();

        let err_msg = create_toast_notification(
            "Download completed",
            "Sample <Video> & Audio.mp4",
            Some(&icon),
        )
        .err()
        .map(|e| e.to_string());
        let _ = fs::remove_dir_all(&dir);
        if com_hr.is_ok() {
            unsafe { CoUninitialize() };
        }
        assert!(err_msg.is_none(), "failed creating WinRT toast: {err_msg:?}");
    }

    #[test]
    fn allowed_route_permits_retry_cancel_pause_resume_and_cache_clear() {
        assert!(allowed_route("POST", "/jobs/12345-abc/cancel"));
        assert!(allowed_route("POST", "/jobs/12345-abc/retry"));
        assert!(allowed_route("POST", "/jobs/12345-abc/pause"));
        assert!(allowed_route("POST", "/jobs/12345-abc/resume"));
        assert!(allowed_route("POST", "/partial-cache/clear"));
        assert!(allowed_route("POST", "/playlist"));
        assert!(!allowed_route("POST", "/jobs/../evil/retry"));
        assert!(!allowed_route("POST", "/jobs/../evil/pause"));
        assert!(!allowed_route("POST", "/jobs/bad!id/resume"));
        assert!(!allowed_route("GET", "/jobs/12345-abc/retry"));
        assert!(!allowed_route("GET", "/jobs/12345-abc/pause"));
        assert!(allowed_route("GET", "/settings"));
        assert!(allowed_route("POST", "/settings"));
    }

    #[test]
    fn request_timeout_scales_for_slow_inspection_endpoints() {
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/playlist"),
            Duration::from_secs(120)
        );
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/qualities"),
            Duration::from_secs(60)
        );
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/jobs"),
            Duration::from_secs(30)
        );
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/ip-check?proxy=1"),
            Duration::from_secs(30)
        );
    }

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
        assert!(is_newer_version("0.4.0", "0.4.0-rc.1"));
        assert!(is_newer_version("v0.4.0-rc.2", "0.4.0-rc.1"));
        assert!(is_newer_version("0.4.0-rc.10", "0.4.0-rc.2"));
        assert!(is_newer_version("0.4.0-rc.1", "0.4.0-beta.3"));
        assert!(!is_newer_version("0.4.0-rc.1", "0.4.0"));
        assert!(!is_newer_version("0.4.0-rc.1", "0.4.0-rc.1"));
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

    fn temp_desktop_dir(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "intclip-desktop-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn storage_paths_portable_and_readonly_fallback() {
        let root = temp_desktop_dir("portable");
        let appdata = root.join("appdata");
        let userprofile = root.join("profile");

        // Writable portable directory.
        let portable_exe = root.join("portable-ok");
        fs::create_dir_all(&portable_exe).unwrap();
        fs::write(portable_exe.join("portable.flag"), b"1").unwrap();
        let ok_paths = resolve_storage_paths_with(
            Some(&portable_exe),
            false,
            appdata.clone(),
            None,
            userprofile.clone(),
        );
        assert_eq!(ok_paths.mode, "portable");
        assert!(ok_paths.warning.is_none());
        assert_eq!(ok_paths.data_dir, portable_exe.join("data"));
        assert_eq!(
            managed_bin_dir(&ok_paths.data_dir),
            portable_exe.join("data").join("bin")
        );

        // Unwritable portable directory (regular file named `data` blocks dir creation).
        let portable_ro = root.join("portable-ro");
        fs::create_dir_all(&portable_ro).unwrap();
        fs::write(portable_ro.join("portable.flag"), b"1").unwrap();
        fs::write(portable_ro.join("data"), b"blocker").unwrap();
        let fb_paths = resolve_storage_paths_with(
            Some(&portable_ro),
            false,
            appdata.clone(),
            None,
            userprofile,
        );
        assert_eq!(fb_paths.mode, "portable-fallback");
        assert!(fb_paths.warning.is_some());
        assert_eq!(fb_paths.data_dir, appdata.join("IntClip"));
        assert_eq!(
            managed_bin_dir(&fb_paths.data_dir),
            appdata.join("IntClip").join("bin")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    fn find_on_path(name: &str) -> Option<PathBuf> {
        let paths = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    #[cfg(windows)]
    #[test]
    fn downloads_zip_in_parallel_extracts_only_ffmpeg_and_ffprobe_and_verifies() {
        use std::net::TcpListener;
        use std::os::windows::process::CommandExt;

        let root = temp_desktop_dir("ffmpeg-zip-e2e");
        let stage = root.join("stage");
        let stage_bin = stage.join("ffmpeg-test").join("bin");
        let stage_doc = stage.join("ffmpeg-test").join("doc");
        fs::create_dir_all(&stage_bin).unwrap();
        fs::create_dir_all(&stage_doc).unwrap();

        let real_ffmpeg = find_on_path("ffmpeg.exe");
        let real_ffprobe = find_on_path("ffprobe.exe");
        let have_real_bins = real_ffmpeg.is_some() && real_ffprobe.is_some();

        if let (Some(ffmpeg_src), Some(ffprobe_src)) = (&real_ffmpeg, &real_ffprobe) {
            fs::copy(ffmpeg_src, stage_bin.join("ffmpeg.exe")).unwrap();
            fs::copy(ffprobe_src, stage_bin.join("ffprobe.exe")).unwrap();
        } else {
            // Ensure archive is >= 2 MiB so parallel Range download path runs even without FFmpeg installed.
            let dummy = vec![0x5Au8; 1_200_000];
            fs::write(stage_bin.join("ffmpeg.exe"), &dummy).unwrap();
            fs::write(stage_bin.join("ffprobe.exe"), &dummy).unwrap();
        }
        fs::write(stage_bin.join("ffplay.exe"), b"should-not-extract").unwrap();
        fs::write(stage_doc.join("readme.txt"), b"docs should not extract").unwrap();

        let zip_path = root.join("ffmpeg-test.zip");
        let zip_script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($env:SRC_DIR, $env:ZIP_PATH, [System.IO.Compression.CompressionLevel]::NoCompression, $false)
"#;
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", zip_script])
            .env("SRC_DIR", &stage)
            .env("ZIP_PATH", &zip_path)
            .creation_flags(0x08000000)
            .status()
            .unwrap();
        assert!(status.success(), "failed creating test zip");

        let payload = Arc::new(fs::read(&zip_path).unwrap());
        assert!(
            payload.len() >= 2_000_000,
            "expected zip >= 2 MB for parallel range download, got {}",
            payload.len()
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = Arc::clone(&payload);
        let range_hits = Arc::new(AtomicU64::new(0));
        let range_hits_srv = Arc::clone(&range_hits);
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop_server);
        listener.set_nonblocking(true).unwrap();

        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !stop_srv.load(Ordering::Relaxed) && Instant::now() < deadline {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let data = Arc::clone(&server_payload);
                let hits = Arc::clone(&range_hits_srv);
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                    let mut buf = [0u8; 4096];
                    let Ok(n) = stream.read(&mut buf) else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.starts_with("HEAD ") {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        return;
                    }
                    let range_hdr = req.lines().find_map(|l| {
                        l.split_once(':')
                            .filter(|(k, _)| k.eq_ignore_ascii_case("range"))
                            .map(|(_, v)| v.trim().to_owned())
                    });
                    if let Some(range) = range_hdr.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned)) {
                        if let Some((s, e)) = range.split_once('-') {
                            if let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) {
                                let end = end.min(data.len() - 1);
                                let slice = &data[start..=end];
                                hits.fetch_add(1, Ordering::Relaxed);
                                let header = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                                    slice.len(),
                                    data.len()
                                );
                                let _ = stream.write_all(header.as_bytes());
                                let _ = stream.write_all(slice);
                                let _ = stream.flush();
                                return;
                            }
                        }
                    }
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&data);
                    let _ = stream.flush();
                });
            }
        });

        let data_dir = root.join("data");
        let bin_dir = managed_bin_dir(&data_dir);
        fs::create_dir_all(&bin_dir).unwrap();
        let dl_zip = bin_dir.join("ffmpeg.test.zip.tmp");
        let ffmpeg_stage = bin_dir.join("ffmpeg.test.exe.tmp");
        let ffprobe_stage = bin_dir.join("ffprobe.test.exe.tmp");
        let ffmpeg_target = bin_dir.join("ffmpeg.exe");
        let ffprobe_target = bin_dir.join("ffprobe.exe");

        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap();
        let url = format!("http://{addr}/ffmpeg.zip");
        let saw_progress = AtomicBool::new(false);
        let downloaded = download_file_with_progress(
            &client,
            &url,
            &dl_zip,
            &bin_dir,
            "ffmpeg-zip-test",
            "FFmpeg",
            &|dl, total, _speed, _eta| {
                if dl > 0 && total > 0 {
                    saw_progress.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap();

        stop_server.store(true, Ordering::Relaxed);
        let _ = server.join();

        assert_eq!(downloaded, payload.len() as u64);
        assert!(range_hits.load(Ordering::Relaxed) >= 4, "expected 4 parallel range requests");
        assert!(saw_progress.load(Ordering::Relaxed));

        extract_ffmpeg_from_zip(&dl_zip, &ffmpeg_stage, &ffprobe_stage).unwrap();
        fs::remove_file(&dl_zip).unwrap();

        if have_real_bins {
            let ver = verify_ffmpeg_binary(&ffmpeg_stage).unwrap();
            assert!(ver.to_ascii_lowercase().contains("ffmpeg version"), "unexpected version: {ver}");
            verify_ffmpeg_binary(&ffprobe_stage).unwrap();
        }

        replace_file(&ffmpeg_stage, &ffmpeg_target, "ffmpeg.exe").unwrap();
        replace_file(&ffprobe_stage, &ffprobe_target, "ffprobe.exe").unwrap();

        assert!(ffmpeg_target.is_file());
        assert!(ffprobe_target.is_file());
        assert!(!bin_dir.join("ffplay.exe").exists());
        assert!(!bin_dir.join("doc").exists());

        let leftovers: Vec<_> = fs::read_dir(&bin_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp") || n.contains(".part"))
            .collect();
        assert!(leftovers.is_empty(), "unexpected leftover files: {leftovers:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn single_instance_blocks_second_acquire_and_signals_activate_event() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        let mutex_name = format!(r"Local\IntClip.Test.Mutex.{pid}.{nonce}");
        let event_name = format!(r"Local\IntClip.Test.Event.{pid}.{nonce}");

        let mut guard = match single_instance::acquire_single_instance_named(
            &mutex_name,
            &event_name,
            true,
        ) {
            single_instance::SingleInstanceOutcome::Primary(g) => g,
            single_instance::SingleInstanceOutcome::SecondaryNotified => {
                panic!("first acquire must be primary");
            }
        };

        let (tx, rx) = mpsc::channel();
        guard.start_watcher(move || {
            let _ = tx.send(());
        });

        let second =
            single_instance::acquire_single_instance_named(&mutex_name, &event_name, true);
        assert!(matches!(
            second,
            single_instance::SingleInstanceOutcome::SecondaryNotified
        ));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("expected activate signal from second instance");

        let third =
            single_instance::acquire_single_instance_named(&mutex_name, &event_name, false);
        assert!(matches!(
            third,
            single_instance::SingleInstanceOutcome::SecondaryNotified
        ));
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "notify_existing=false must not signal activate event"
        );

        drop(guard);

        let after_drop =
            single_instance::acquire_single_instance_named(&mutex_name, &event_name, true);
        assert!(matches!(
            after_drop,
            single_instance::SingleInstanceOutcome::Primary(_)
        ));
    }

    #[test]
    fn formats_windows_explorer_select_arg_for_spaces_unicode_and_verbatim_paths() {
        assert_eq!(
            format_windows_explorer_select_arg(
                r"C:\Users\IchsanN\Downloads\IntClip\DLDSS-600_ A Mom—The Kids' Pool.mp4"
            ),
            r#"/select,"C:\Users\IchsanN\Downloads\IntClip\DLDSS-600_ A Mom—The Kids' Pool.mp4""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(r"\\?\C:/Downloads/my video.mp4"),
            r#"/select,"C:\Downloads\my video.mp4""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(r"\\?\UNC\server\share\clip 1.mp4"),
            r#"/select,"\\server\share\clip 1.mp4""#
        );
    }

    #[test]
    fn prevent_exit_only_when_no_code_and_not_allowed() {
        assert!(should_prevent_exit(None, false));
        assert!(!should_prevent_exit(None, true));
        assert!(!should_prevent_exit(Some(0), false));
        assert!(!should_prevent_exit(Some(0), true));
    }

    #[test]
    fn pending_focus_job_and_auto_update_check_are_consumed_once() {
        let pending = PendingFocusJob::default();
        assert_eq!(take_pending_focus_job_inner(&pending), None);
        set_pending_focus_job(&pending, "job-123".to_owned());
        assert_eq!(
            take_pending_focus_job_inner(&pending).as_deref(),
            Some("job-123")
        );
        assert_eq!(take_pending_focus_job_inner(&pending), None);

        let checked = AutoUpdateChecked::default();
        assert!(consume_auto_update_check(&checked));
        assert!(!consume_auto_update_check(&checked));
    }

    #[cfg(windows)]
    #[test]
    fn proxy_credentials_roundtrip_and_clear_in_windows_credential_manager() {
        let target = format!("IntClip/ProxyAuth/Test-{}", std::process::id());
        let _ = proxy_credentials::delete_named(&target);
        assert_eq!(proxy_credentials::read_named(&target).unwrap(), None);

        proxy_credentials::write_named(&target, "alice", "s3cr3t-pass!").unwrap();
        assert_eq!(
            proxy_credentials::read_named(&target).unwrap(),
            Some(("alice".to_owned(), "s3cr3t-pass!".to_owned()))
        );

        proxy_credentials::delete_named(&target).unwrap();
        assert_eq!(proxy_credentials::read_named(&target).unwrap(), None);
    }

    #[test]
    fn parses_and_compares_semver_calver_and_ffmpeg_versions() {
        assert!(is_newer_version_flex("7.1.1", "7.1"));
        assert!(!is_newer_version_flex("7.1.0", "7.1"));
        assert!(is_newer_version_flex("2025.03.21", "2025.02.19"));
        assert!(!is_newer_version_flex("2025.03.21", "2025.03.21.232813"));
        assert!(is_newer_version_flex("2025.03.22", "2025.03.21.232813"));

        assert_eq!(
            parse_ytdlp_version_line("2025.03.21").as_deref(),
            Some("2025.03.21")
        );
        assert_eq!(
            parse_ytdlp_version_line("2025.03.21.232813\r\n").as_deref(),
            Some("2025.03.21.232813")
        );

        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version 7.1-essentials_build-www.gyan.dev Copyright (c) 2000-2024")
                .as_deref(),
            Some("7.1")
        );
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version 7.1.1-essentials_build-www.gyan.dev").as_deref(),
            Some("7.1.1")
        );
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version n7.0.2-15-gabcdef").as_deref(),
            Some("7.0.2")
        );
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version N-118234-g1234abcd-20250101"),
            None
        );
        assert_eq!(
            parse_ffmpeg_version_line("ffmpeg version 2025-02-10-git-abcdef"),
            None
        );
    }

    #[test]
    fn allowed_route_permits_group_patch_and_duplicates_check() {
        assert!(allowed_route("PATCH", "/jobs/group"));
        assert!(allowed_route("POST", "/jobs/duplicates"));
        assert!(!allowed_route("PATCH", "/jobs/123"));
        assert!(!allowed_route("PATCH", "/settings"));
        assert!(!allowed_route("GET", "/jobs/group"));
    }

    #[test]
    fn allowed_route_permits_queue_move_top_and_reorder() {
        assert!(allowed_route("POST", "/jobs/12345-abc/move-top"));
        assert!(allowed_route("POST", "/queue/reorder"));
        assert!(!allowed_route("GET", "/queue/reorder"));
        assert!(!allowed_route("POST", "/jobs/../evil/move-top"));
    }

    #[test]
    fn allowed_route_and_timeout_permit_local_postprocess_actions() {
        assert!(allowed_route("POST", "/jobs/12345-abc/extract-audio"));
        assert!(allowed_route("POST", "/jobs/12345-abc/retrim"));
        assert!(!allowed_route("GET", "/jobs/12345-abc/extract-audio"));
        assert!(!allowed_route("POST", "/jobs/../evil/retrim"));
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/jobs/12345-abc/extract-audio"),
            Duration::from_secs(120)
        );
        assert_eq!(
            request_timeout_for("http://127.0.0.1:8787/jobs/12345-abc/retrim"),
            Duration::from_secs(120)
        );
    }

    #[cfg(windows)]
    #[test]
    fn installed_updater_script_waits_for_pid_runs_passive_update_and_relaunches() {
        use std::os::windows::process::CommandExt;

        assert_eq!(INSTALLED_NSIS_UPDATE_ARGS, &["/P", "/UPDATE"]);
        let script = build_installed_updater_script();
        assert!(script.contains("'/P', '/UPDATE'"));
        assert!(script.contains("INTCLIP_OLD_PID"));

        let root = temp_desktop_dir("installed-updater");
        let update_root = root.join("update-stage");
        fs::create_dir_all(&update_root).unwrap();
        let script_path = update_root.join("apply-installer-update.ps1");
        fs::write(&script_path, script).unwrap();

        let args_log = root.join("installer-args.txt");
        let relaunch_log = root.join("relaunch.txt");
        let mock_installer = root.join("IntClip-setup.cmd");
        let mock_exe = root.join("intclip-desktop-mock.cmd");

        fs::write(
            &mock_installer,
            format!(
                "@echo off\r\necho %* > \"{}\"\r\nexit /b 0\r\n",
                args_log.display()
            ),
        )
        .unwrap();
        fs::write(
            &mock_exe,
            format!(
                "@echo off\r\necho relaunched > \"{}\"\r\nexit /b 0\r\n",
                relaunch_log.display()
            ),
        )
        .unwrap();

        // Spawn a short-lived dummy process so Wait-Process actually waits on a real PID.
        let dummy = Command::new("cmd.exe")
            .args(["/C", "ping -n 2 127.0.0.1 >nul"])
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();
        let dummy_pid = dummy.id();

        let status = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .env("INTCLIP_OLD_PID", dummy_pid.to_string())
            .env("INTCLIP_INSTALLER", &mock_installer)
            .env("INTCLIP_TARGET_EXE", &mock_exe)
            .env("INTCLIP_UPDATE_ROOT", &update_root)
            .creation_flags(0x08000000)
            .status()
            .unwrap();
        assert!(status.success());

        let captured_args = fs::read_to_string(&args_log).unwrap_or_default();
        assert!(
            captured_args.contains("/P") && captured_args.contains("/UPDATE"),
            "unexpected installer args: {captured_args}"
        );
        // Start-Process -FilePath *.cmd runs asynchronously; poll briefly for marker.
        for _ in 0..25 {
            if relaunch_log.is_file() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(relaunch_log.is_file(), "relaunch marker was not created");
        assert!(!update_root.exists(), "temp update root should be cleaned up");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn portable_updater_script_swaps_desktop_and_engine_cleanly() {
        use std::os::windows::process::CommandExt;

        let root = temp_desktop_dir("portable-updater");
        let update_root = root.join("update-stage");
        let extracted = update_root.join("extracted");
        let target_dir = root.join("portable-app");
        fs::create_dir_all(&extracted).unwrap();
        fs::create_dir_all(&target_dir).unwrap();

        fs::write(extracted.join("intclip-desktop.exe"), b"new-desktop-bin").unwrap();
        fs::write(extracted.join("intclip-engine.exe"), b"new-engine-bin").unwrap();
        fs::write(target_dir.join("intclip-desktop.exe"), b"old-desktop-bin").unwrap();
        fs::write(target_dir.join("intclip-engine.exe"), b"old-engine-bin").unwrap();

        let script_path = update_root.join("apply-update.ps1");
        fs::write(&script_path, build_portable_updater_script()).unwrap();

        let dummy = Command::new("cmd.exe")
            .args(["/C", "exit /b 0"])
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();

        let status = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .env("INTCLIP_OLD_PID", dummy.id().to_string())
            .env("INTCLIP_EXTRACT_DIR", &extracted)
            .env("INTCLIP_TARGET_DIR", &target_dir)
            .env("INTCLIP_UPDATE_ROOT", &update_root)
            .creation_flags(0x08000000)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            fs::read(target_dir.join("intclip-desktop.exe")).unwrap(),
            b"new-desktop-bin"
        );
        assert_eq!(
            fs::read(target_dir.join("intclip-engine.exe")).unwrap(),
            b"new-engine-bin"
        );
        assert!(!update_root.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_update_cache_throttle_and_zero_network_when_fresh() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let root = temp_desktop_dir("tools-cache");
        let cache = ToolsUpdateCache {
            checked_at_unix: 1_700_000_000,
            ytdlp_latest: Some("2026.01.10".into()),
            ytdlp_release_url: Some("https://github.com/yt-dlp/yt-dlp/releases/tag/2026.01.10".into()),
            ffmpeg_latest: Some("7.1.1".into()),
            ffmpeg_release_url: Some("https://github.com/GyanD/codexffmpeg/releases/tag/7.1.1".into()),
        };
        save_tools_update_cache(&root, &cache).unwrap();
        let loaded = load_tools_update_cache(&root).unwrap();
        assert_eq!(loaded, cache);

        // Within 24h interval -> throttled.
        assert!(!is_tools_check_due(
            Some(&loaded),
            1_700_000_000 + 3600,
            TOOLS_UPDATE_CHECK_INTERVAL_SECS,
            false,
            true,
            true
        ));
        // Past 24h interval -> due.
        assert!(is_tools_check_due(
            Some(&loaded),
            1_700_000_000 + TOOLS_UPDATE_CHECK_INTERVAL_SECS,
            TOOLS_UPDATE_CHECK_INTERVAL_SECS,
            false,
            true,
            true
        ));
        // Force -> due.
        assert!(is_tools_check_due(
            Some(&loaded),
            1_700_000_000 + 10,
            TOOLS_UPDATE_CHECK_INTERVAL_SECS,
            true,
            true,
            true
        ));
        // Future clock skew (> 1h ahead) -> due.
        assert!(is_tools_check_due(
            Some(&loaded),
            1_700_000_000 - 4000,
            TOOLS_UPDATE_CHECK_INTERVAL_SECS,
            false,
            true,
            true
        ));

        // Verify zero network requests are made when throttled.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let api_url = format!("http://{addr}/releases/latest");
        let hits = Arc::new(AtomicU64::new(0));
        let hits_bg = Arc::clone(&hits);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let srv = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    hits_bg.fetch_add(1, Ordering::Relaxed);
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let throttled_res = check_media_tools_updates_with(
            &root,
            false,
            false,
            1_700_000_000 + 60,
            &api_url,
            &api_url,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(throttled_res["throttled"], true);
        assert_eq!(hits.load(Ordering::Relaxed), 0);

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_proxy_resolution_and_client_fail_closed() {
        use std::io::Read;
        use std::net::TcpListener;

        let root = temp_desktop_dir("desktop-proxy");
        fs::create_dir_all(&root).unwrap();

        // Embedded credentials in saved URL must be rejected.
        assert!(validate_saved_proxy_url("http://user:pass@127.0.0.1:8080").is_err());

        // No env and no config.json -> Ok(None), and use_proxy=true fails closed.
        assert_eq!(resolve_desktop_proxy_url(None, &root, None).unwrap(), None);
        assert!(build_desktop_http_client(
            Duration::from_secs(5),
            None,
            None,
            true,
            None
        )
        .is_err());

        // Saved proxyUrl in config.json + credential injection.
        fs::write(
            root.join("config.json"),
            r#"{"proxyUrl":"socks5h://127.0.0.1:9050"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_desktop_proxy_url(None, &root, Some(("alice", "s3cr3t"))).unwrap(),
            Some("socks5h://alice:s3cr3t@127.0.0.1:9050".to_owned())
        );

        // HLS_PROXY_URL overrides saved config, and invalid env fails closed.
        assert_eq!(
            resolve_desktop_proxy_url(Some("http://127.0.0.1:8118"), &root, None).unwrap(),
            Some("http://127.0.0.1:8118".to_owned())
        );
        assert!(resolve_desktop_proxy_url(Some("ftp://127.0.0.1:21"), &root, None).is_err());

        // Sending through an unreachable proxy never leaks directly to target server.
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        target_listener.set_nonblocking(true).unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let dead_proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_proxy_port = dead_proxy_listener.local_addr().unwrap().port();
        drop(dead_proxy_listener);

        let target_hits = Arc::new(AtomicU64::new(0));
        let target_hits_bg = Arc::clone(&target_hits);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let srv = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = target_listener.accept() {
                    target_hits_bg.fetch_add(1, Ordering::Relaxed);
                    let mut buf = [0u8; 64];
                    let _ = s.read(&mut buf);
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let client = build_desktop_http_client(
            Duration::from_secs(2),
            Some(Duration::from_secs(1)),
            None,
            true,
            Some(&format!("http://127.0.0.1:{dead_proxy_port}")),
        )
        .unwrap();
        let req_res = client.get(format!("http://{target_addr}/health")).send();
        assert!(req_res.is_err());
        assert_eq!(target_hits.load(Ordering::Relaxed), 0);

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&root);
    }
}
