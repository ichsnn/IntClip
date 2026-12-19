# Changelog

All notable changes to **IntClip** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Generated PNG extension icons (`16x16`, `32x32`, `48x48`, `128x128`) and wired `icons`, `default_icon`, and `homepage_url` in `extension/manifest.json`.
- GitHub Issue Forms (`bug_report.yml`, `feature_request.yml`, `config.yml`), `PULL_REQUEST_TEMPLATE.md`, and Dependabot configuration (`.github/dependabot.yml`).
- `SECURITY.md` and `CHANGELOG.md`.

### Changed
- Polished `README.md` with project icon, status badges, Download & Install section, checksum verification, and community links.
- Updated `docs/DEPLOYMENT.md` with the fixed `cargo-binstall` release step, GitHub Pages landing page deployment notes, and browser extension store checklist.

## [0.1.0] - 2026-12-19

### Added
- **Rust engine (`intclip-engine`, `intclip-hls`, `intclip-core`)**:
  - Unencrypted HLS downloader supporting MPEG-TS and fMP4 (`EXT-X-MAP`) playlists plus separate default audio renditions.
  - Parallel segment downloading with retries, cancellation, and FFmpeg MP4 remuxing.
  - Optional web video inspection and downloads via `yt-dlp` with a 4-connection parallel HTTP Range installer.
  - Real-time Server-Sent Events (`GET /events`) stream for live job updates.
  - Cached FFmpeg JPEG thumbnails (`GET /jobs/:id/thumbnail`) and native `play` / `open-folder` endpoints.
  - Configurable default download folder (`GET/POST /settings`).
  - Installed (`%APPDATA%\IntClip`) and Portable (`portable.flag` / `.\data\`) storage modes with automatic read-only fallback.
  - Local API security hardening: 256-bit OS CSPRNG `X-IntClip-Token`, scoped extension `Origin` CORS (no `*`), and `Referer` / `Sec-Fetch-Site` checks.
  - Fail-closed proxy routing (`http://`, `https://`, `socks5://`, `socks5h://`) with egress IP verification.
- **Desktop app (`intclip-desktop`)**:
  - Standalone Tauri v2 + WebView2 Windows desktop app with strict CSP.
  - Manual Add Download dialog supporting both HLS `.m3u8` and web URLs.
  - Search, status filter, sort, bulk select/actions, and clean single-line/two-line truncation.
  - Full-page sidebar Settings view with download folder picker, FFmpeg diagnostics, `yt-dlp` installer with progress/ETA, and app update checker.
  - First-run `yt-dlp` onboarding prompt.
  - Rust SSE bridge forwarding engine events to the UI with a live 1-second elapsed timer.
  - Clean `intclip-engine` child-process shutdown on desktop exit.
  - Updated blue-cyan Play application icon (`icon.ico` / `icon.png`) with `build.rs` rebuild tracking.
- **Companion browser extension (`extension/`)**:
  - Manifest V3 Chrome/Edge extension with compact single-row header.
  - Stream detection, quality inspection, and `yt-dlp` requirement validation with setup guidance.
  - Native `EventSource` SSE updates with zero idle polling.
  - History view with thumbnails, `Play`, and `Open folder` actions.
  - Extension update check via `chrome.alarms`.
- **Packaging, CI/CD & Documentation**:
  - `scripts/package-windows.ps1` producing per-user NSIS installer, portable ZIP, extension ZIP, and `SHA256SUMS.txt`.
  - GitHub Actions workflows for Windows CI (`ci.yml`), tagged releases (`release.yml` using `cargo-binstall` for `tauri-cli`), and GitHub Pages (`pages.yml`).
  - GitHub Pages landing page (`website/`) with GSAP 3 and Three.js that dynamically pulls the latest GitHub Release assets.
  - Documentation suite (`README.md`, `LICENSE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `docs/DESIGN.md`, `docs/DEPLOYMENT.md`).

### Fixed
- Switched accepted test sockets in `crates/intclip-hls/tests/download_http.rs` back to blocking mode on Windows to prevent `WSAEWOULDBLOCK` (10035) race panics in CI.
- Replaced invalid `taiki-e/install-action@cargo-tauri` reference in `.github/workflows/release.yml` with `taiki-e/install-action@v2` (`cargo-binstall`) + `cargo binstall tauri-cli`.

### Removed
- Retired the legacy Node.js backend (`server.mjs`, `hls-playlist.mjs`, `job-metadata.mjs`, `package.json`, `test/`) while retaining shared `fixtures/hls/` for Rust tests.

[Unreleased]: https://github.com/ichsnn/IntClip/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/ichsnn/IntClip/releases/tag/v0.1.0
