<div align="center">
  <img src="crates/intclip-desktop/icons/icon.png" alt="IntClip icon" width="72" height="72" />
  <h1>IntClip</h1>
  <p><strong>Fast, local, privacy-first media downloader for Windows</strong></p>
  <p>
    <a href="https://github.com/ichsnn/IntClip/actions/workflows/ci.yml"><img src="https://github.com/ichsnn/IntClip/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/ichsnn/IntClip/releases/latest"><img src="https://img.shields.io/github/v/release/ichsnn/IntClip?label=release" alt="Latest Release" /></a>
    <a href="https://ichsnn.github.io/IntClip/"><img src="https://github.com/ichsnn/IntClip/actions/workflows/pages.yml/badge.svg" alt="GitHub Pages" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%20x64-0078D6.svg" alt="Windows x64" />
  </p>
  <p>
    <a href="https://ichsnn.github.io/IntClip/">Landing Page</a> ·
    <a href="https://github.com/ichsnn/IntClip/releases/latest">Latest Release</a> ·
    <a href="docs/ARCHITECTURE.md">Architecture</a> ·
    <a href="docs/DEPLOYMENT.md">Deployment</a> ·
    <a href="SECURITY.md">Security</a>
  </p>
</div>

IntClip is a Windows desktop media downloader and companion Chrome/Edge extension powered by a local Rust engine (`intclip-engine`). It detects and downloads authorized, unencrypted HLS streams (MPEG-TS or fMP4, including a separate default audio rendition) as well as web videos via optional `yt-dlp`. HTTP/HTTPS and SOCKS5 proxies and system VPN routes are supported.

## Download & Install

Grab the latest Windows build from the [landing page](https://ichsnn.github.io/IntClip/) or [GitHub Releases](https://github.com/ichsnn/IntClip/releases/latest):

| Package | Description |
| --- | --- |
| **Installer** (`IntClip_*_x64-setup.exe`) | Per-user NSIS Windows installer (no admin required) with bundled `intclip-engine.exe` |
| **Portable ZIP** (`IntClip-portable-windows-x64.zip`) | Extract and run `intclip-desktop.exe` with data kept in `.\data\` |
| **Browser Extension** (`IntClip-extension.zip`) | Companion Chrome/Edge MV3 extension (`Load unpacked` in Developer mode) |
| **Checksums** (`SHA256SUMS.txt`) | SHA-256 verification hashes for all release archives and executables |

Verify a downloaded archive with PowerShell:

```powershell
Get-Content SHA256SUMS.txt
Get-FileHash IntClip-portable-windows-x64.zip -Algorithm SHA256
```

## Desktop app (`intclip-desktop`)

The standalone Tauri desktop app lives under `crates/intclip-desktop/` and uses Microsoft Edge WebView2 on Windows. It supports **Single URL**, **Batch URLs**, and **Playlist** multi-video picker modes (HLS `.m3u8`, direct HTTP, and web URLs via `yt-dlp`), **Download Grouping** with collapsible headers, `<output_dir>/<group_title>/` subfolders, and normalized URL duplicate detection, **Queue Priority** (`Move to top`, drag-and-drop reordering, per-download output folders, and audio subfolder routing), **Multi-Audio Track Selection** & **Local Post-Download FFmpeg Actions** (`Extract Audio` M4A/MP3 and `Re-trim / Clip` MP4/M4A/MP3/GIF/WebP), **Pause & Resume** with cross-restart `.partial/` checkpoints, **Video Clip Trimming** (`Start` / `End` range with optional exact re-encode), **Subtitle** sidecar (`.srt` / `.vtt`) or MP4 embed (`mov_text`), video or audio-only (**M4A** / **MP3**) export, smart filename templates (`{title}`, `{quality}`, `{date}`, `{clip}`) with collision-safe deduplication, Drag & Drop URL capture, opt-in clipboard watcher, keyboard shortcuts, system tray (destroying WebView2 while idling in tray) with Start with Windows, native Windows toast notifications, in-app proxy & Windows Credential Manager configuration, in-app **FFmpeg** and `yt-dlp` installers, daily `yt-dlp` auto-update, and seamless passive NSIS app updates.

The download core (`intclip-core`, `intclip-hls`, and `intclip-engine`) is also structured as an embeddable Rust library (`Engine` + `PlatformServices` trait boundaries) wrapped by the thin `intclip-engine.exe` loopback HTTP/SSE sidecar.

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
- `GET /settings` / `POST /settings` — Read or update default download folder, `maxConcurrentJobs`, `speedLimitKBps`, `filenameTemplate`, and non-secret `proxyUrl`
- `POST /proxy-auth` — Token-only endpoint storing optional proxy credentials in engine memory (synced from Windows Credential Manager)
- `POST /partial-cache/clear` — Clear inactive/paused `.partial/` checkpoints
- `GET /ip-check?proxy=0|1` — Egress IP check through the selected route
- `GET /jobs` / `GET /jobs/:id` — Job list and single snapshot
- `POST /qualities` — Inspect HLS variants, subtitles, or web video formats
- `POST /playlist` — Flat playlist inspection via `yt-dlp` with pagination (`offset` / `limit`)
- `POST /thumbnail` — Extract a preview frame from a short HLS segment or proxy-aware `imageUrl`
- `POST /download` — Queue a download job (MP4, audio-only M4A/MP3, optional clip range & subtitles)
- `POST /jobs/:id/pause` / `POST /jobs/:id/resume` — Pause an active/queued job or resume from checkpoint
- `POST /jobs/:id/retry` — Re-queue a failed or cancelled job
- `POST /jobs/:id/cancel` — Cancel an active or queued job
- `POST /jobs/:id/move-top` / `POST /queue/reorder` — Prioritize a queued job or reorder pending queue items
- `PATCH /jobs/group` / `POST /jobs/duplicates` — Assign/rename/ungroup downloads (with optional file relocation) and check normalized URL duplicates
- `POST /jobs/:id/extract-audio` / `POST /jobs/:id/retrim` — Local FFmpeg post-processing on completed downloads without network requests
- `POST /jobs/:id/play` / `POST /jobs/:id/open-folder` — Play a completed file or reveal it in the file manager
- `GET /jobs/:id/thumbnail` — Cached FFmpeg JPEG thumbnail for a completed video download
- `GET /jobs/:id/file` — Serve a completed MP4, M4A, MP3, GIF, or WebP file
- `DELETE /jobs/:id` — Remove terminal metadata (`?deleteFile=1` also removes the media file)

Local API security:
- Wildcard CORS (`*`) is disabled. Only extension origins (`chrome-extension://`, `edge-extension://`, `moz-extension://`) or callers presenting the per-session `X-IntClip-Token` written to `engine-handshake.json` are accepted.
- Optional env vars: `INTCLIP_REQUIRE_TOKEN=1` (require token for all clients), `INTCLIP_ALLOWED_EXTENSION_IDS` (comma-separated allowlist).

## Requirements

- Rust toolchain (stable, MSVC on Windows)
- FFmpeg (install directly in-app via **Setup Media Tools** / **Settings → Engine & Tools**, or provide on `PATH` / `FFMPEG_PATH`)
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

Configure a non-secret proxy endpoint (`http://`, `https://`, `socks5://`, `socks5h://`) directly in **Settings → Network & Privacy**, with optional credentials stored strictly in **Windows Credential Manager** (`IntClip/ProxyAuth`).

Alternatively, set `HLS_PROXY_URL` in the engine's environment before starting it (takes read-only precedence over saved settings):

Windows PowerShell:
```powershell
$env:HLS_PROXY_URL='http://127.0.0.1:8080'
cargo run -p intclip-engine --offline
```

Linux/macOS:
```bash
HLS_PROXY_URL='socks5h://127.0.0.1:9050' cargo run -p intclip-engine --offline
```

Proxy credentials never enter `settings.json`, job JSON, extension storage, API responses, or logs. Proxy mode fails closed if no valid proxy is configured or the egress IP check via `https://api.ipify.org` fails.

## VPN

A VPN operates at the OS level. The Rust engine uses the system network route unless proxy mode is explicitly selected.

## Important privacy notes

- Keep the local engine bound to `127.0.0.1`; do not expose it to the LAN or public internet.
- Do not put proxy credentials in extension storage, job metadata, API responses, or logs.
- Use IntClip only for authorized, unencrypted streams. It does not bypass DRM, encryption, login requirements, paywalls, or access controls.

## Supported media

- **HLS**: unencrypted master/media playlists with MPEG-TS or fMP4 (`EXT-X-MAP`) segments, plus a default separate audio rendition. Encrypted HLS (`EXT-X-KEY`), byte-range playlists, changing init segments mid-stream, and unfinished live playlists are rejected.
- **Web URLs**: supported when `yt-dlp` is installed (or when an unencrypted `.m3u8` URL can be extracted from the page HTML).

## Documentation & Community

- [Architecture overview](docs/ARCHITECTURE.md)
- [Design system](docs/DESIGN.md)
- [Development guide](docs/DEVELOPMENT_GUIDE.md)
- [Deployment & release guide](docs/DEPLOYMENT.md)
- [v0.2.0 roadmap](docs/ROADMAP_V0_2_0.md)
- [v0.3.0 roadmap](docs/ROADMAP_V0_3_0.md)
- [v0.4.0 roadmap (draft)](docs/ROADMAP_V0_4_0.md)
- [Changelog](CHANGELOG.md)
- [Contributing guide](CONTRIBUTING.md)
- [Security policy](SECURITY.md)
- [Code of conduct](CODE_OF_CONDUCT.md)
- [MIT License](LICENSE)
