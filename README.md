# IntClip

IntClip is a Windows desktop media downloader and companion Chrome/Edge extension powered by a local Rust engine (`intclip-engine`). It detects and downloads authorized, unencrypted HLS streams (MPEG-TS or fMP4, including a separate default audio rendition) as well as web videos via optional `yt-dlp`. HTTP/HTTPS and SOCKS5 proxies and system VPN routes are supported.

For project structure, development workflow, UI design, deployment, and architecture details, see [the development guide](docs/DEVELOPMENT_GUIDE.md), [architecture overview](docs/ARCHITECTURE.md), [design system](docs/DESIGN.md), and [deployment guide](docs/DEPLOYMENT.md). Landing page: https://ichsnn.github.io/IntClip/

## Desktop app (`intclip-desktop`)

The standalone Tauri desktop app lives under `crates/intclip-desktop/` and uses Microsoft Edge WebView2 on Windows. It supports manual URL entry (HLS `.m3u8` and web URLs via `yt-dlp`), quality inspection, filtering/sorting, bulk actions, real-time SSE updates, a full-page sidebar Settings view, default download folder configuration, and an in-app `yt-dlp` installer.

Build the engine and desktop app:

```powershell
cargo build -p intclip-engine
cargo build --manifest-path crates/intclip-desktop/Cargo.toml
```

Or build the release binaries and portable Windows package (`dist/IntClip-portable-windows-x64.zip`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

Storage modes:
- **Installed mode**: job data and config live under `%APPDATA%\IntClip`; default downloads go to `%USERPROFILE%\Downloads\IntClip`.
- **Portable mode**: when `portable.flag` or `data\` exists beside `intclip-desktop.exe` (or `INTCLIP_PORTABLE=1`), data is stored in `.\data\` and default downloads in `.\downloads\`. If `.\data\` is not writable, IntClip falls back to `%APPDATA%\IntClip` and displays a notice in Settings.

## Local engine API

All endpoints run on loopback `http://127.0.0.1:8787`:

- `GET /health` — Engine runtime, version, proxy, `yt-dlp`, FFmpeg, storage mode, and API auth mode
- `GET /events` — Server-Sent Events (SSE) stream pushing live job updates
- `GET /settings` / `POST /settings` — Read or update the default download folder
- `GET /ip-check?proxy=0|1` — Egress IP check through the selected route
- `GET /jobs` / `GET /jobs/:id` — Job list and single snapshot
- `POST /qualities` — Inspect HLS variants or web video formats
- `POST /thumbnail` — Extract a preview frame from a short HLS segment
- `POST /download` — Queue a download job
- `POST /jobs/:id/cancel` — Cancel an active job
- `POST /jobs/:id/play` / `POST /jobs/:id/open-folder` — Play a completed file or reveal it in the file manager
- `GET /jobs/:id/thumbnail` — Cached FFmpeg JPEG thumbnail for a completed download
- `GET /jobs/:id/file` — Serve a completed MP4 file
- `DELETE /jobs/:id` — Remove terminal metadata (`?deleteFile=1` also removes the MP4 file)

Local API security:
- Wildcard CORS (`*`) is disabled. Only extension origins (`chrome-extension://`, `edge-extension://`, `moz-extension://`) or callers presenting the per-session `X-IntClip-Token` written to `engine-handshake.json` are accepted.
- Optional env vars: `INTCLIP_REQUIRE_TOKEN=1` (require token for all clients), `INTCLIP_ALLOWED_EXTENSION_IDS` (comma-separated allowlist).

## Requirements

- Rust toolchain (stable, MSVC on Windows)
- FFmpeg installed and available on `PATH` (or via `FFMPEG_PATH`)
- Chrome / Chromium / Edge (for the optional extension)
- Optional: `yt-dlp` (can be installed directly from **Settings → Engine & Tools**)

## Run in development

Start the Rust engine directly:

```powershell
cargo run -p intclip-engine --offline
```

Load the extension:
1. Open `chrome://extensions` or `edge://extensions`.
2. Enable Developer mode, select **Load unpacked**, and choose `extension/`.

## Proxy configuration

Set `HLS_PROXY_URL` in the engine's environment before starting it:

Windows PowerShell:
```powershell
$env:HLS_PROXY_URL='http://127.0.0.1:8080'
cargo run -p intclip-engine --offline
```

Linux/macOS:
```bash
HLS_PROXY_URL='socks5h://127.0.0.1:9050' cargo run -p intclip-engine --offline
```

Supported URL schemes: `http://`, `https://`, `socks5://`, `socks5h://`. Proxy credentials stay strictly in the engine environment. Proxy mode fails closed if `HLS_PROXY_URL` is missing or the egress IP check via `https://api.ipify.org` fails.

## VPN

A VPN operates at the OS level. The Rust engine uses the system network route unless proxy mode is explicitly selected.

## Important privacy notes

- Keep the local engine bound to `127.0.0.1`; do not expose it to the LAN or public internet.
- Do not put proxy credentials in extension storage, job metadata, API responses, or logs.
- Use IntClip only for authorized, unencrypted streams. It does not bypass DRM, encryption, login requirements, paywalls, or access controls.

## Supported media

- **HLS**: unencrypted master/media playlists with MPEG-TS or fMP4 (`EXT-X-MAP`) segments, plus a default separate audio rendition. Encrypted HLS (`EXT-X-KEY`), byte-range playlists, changing init segments mid-stream, and unfinished live playlists are rejected.
- **Web URLs**: supported when `yt-dlp` is installed (or when an unencrypted `.m3u8` URL can be extracted from the page HTML).
