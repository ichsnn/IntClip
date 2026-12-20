# IntClip v0.2.0 Roadmap

- **Status**: Approved (Design Locked)
- **Target Version**: `v0.2.0`
- **Theme**: *Zero-Friction Setup, Queue Control & Native Windows Polish*
- **Baseline**: `v0.1.0`

## Locked Design Decisions

| Topic | Decision |
| --- | --- |
| **Release Scope** | Include all 5 milestones sequentially (M1 → M5), then cut tag `v0.2.0`. |
| **FFmpeg Installer (M1)** | On-demand Tauri command downloading Windows x64 essentials ZIP (~85 MB) from BtbN/Gyan GitHub Releases via the parallel HTTP Range downloader, extracting only `ffmpeg.exe` & `ffprobe.exe` into `<data_dir>/bin/`. Shown in first-run onboarding when missing. |
| **Retry Privacy (M2)** | Cross-restart retry for regular jobs (`sourceUrl`, `selectedQualityId`, `concurrency`, `useProxy` stored strictly in local job JSON, never exposed in API responses or logs). Browser-session headers remain strictly memory-only and are never persisted. |
| **Speed Limit Scope (M2)** | **Per-download** cap (`speedLimitKBps`, `0` = unlimited), mapping cleanly to `--limit-rate` in `yt-dlp` and a per-job token-bucket limiter in `intclip-hls`. |
| **Window Close Behavior (M3)** | **Minimize to tray on close** is **opt-in** (default `false`), preserving `v0.1.0` behavior where closing exits both desktop app and `intclip-engine.exe`. |
| **Audio-Only Formats (M4)** | Provide both **Audio only (M4A)** (fast lossless copy/remux) and **Audio only (MP3)** (universal FFmpeg transcode). |
| **Batch URL UX (M4)** | **Single URL \| Batch URLs** mode toggle inside the desktop **Add download** dialog. Batch mode takes one URL per line with a shared preset (quality/audio, route, workers) and **Queue all**, plus auto-rename deduplication. |
| **Distribution (M5)** | Stay focused on **GitHub Releases** in `v0.2.0`. Defer browser store prep (`website/privacy.html`, Edge Add-ons / Chrome Web Store) to `v0.3.0`. |

## Non-Negotiable Project Invariants

Every change in `v0.2.0` must preserve these core guarantees:

- **Authorized, unencrypted media only**: No DRM, encryption (`EXT-X-KEY`), authentication, paywall, or anti-bot bypass.
- **Fail-closed proxy routing**: Never fall back silently to direct networking when proxy mode is selected or `HLS_PROXY_URL` is invalid/missing.
- **Loopback-only local API**: Keep `intclip-engine` bound strictly to `127.0.0.1`, enforce `X-IntClip-Token` + scoped extension origins (no wildcard CORS `*`), and never log secrets or source URLs.
- **Strict WebView CSP**: No inline `<script>` or `style=""` in the Tauri desktop frontend.
- **Non-destructive defaults**: Clearing history or uninstalling never deletes downloaded media files unless explicitly opted in.
- **Portable compatibility**: All managed binaries and settings must respect both Installed (`%APPDATA%\IntClip`) and Portable (`.\data\`) storage modes with read-only fallback.

## Milestone Overview

| Milestone | Priority | Focus | Primary Areas |
| --- | --- | --- | --- |
| **1. In-App FFmpeg Installer** | P0 | Remove manual `winget` setup friction | `intclip-desktop`, `intclip-engine` |
| **2. Queue, Speed Limit & Retry** | P0 | Reliable multi-download scheduling and recovery | `intclip-core`, `intclip-hls`, `intclip-engine`, UI |
| **3. System Tray & Notifications** | P1 | Native Windows background utility experience | `intclip-desktop` |
| **4. Audio-Only, Batch URLs & Naming** | P1 | Expanded format flexibility and daily workflow | `intclip-engine`, `intclip-hls`, UI, `extension` |
| **5. v0.2.0 Release** | P2 | Verification, versioning, and GitHub Releases shipping | docs, CI/release |

---

## Milestone 1 — In-App FFmpeg Installer (P0)

Eliminate the biggest onboarding barrier for new Windows users by letting IntClip download and manage `ffmpeg.exe` and `ffprobe.exe` directly inside the app.

### Scope & Design
- **Binary resolution order** (`crates/intclip-engine/src/web.rs`):
  1. Explicit `FFMPEG_PATH` environment variable
  2. Managed binaries in `<data_dir>/bin/ffmpeg.exe` and `ffprobe.exe` (works seamlessly in portable mode `.\data\bin\`)
  3. System `PATH`
- **Tauri installer command** (`crates/intclip-desktop/src/main.rs`):
  - Add `install_ffmpeg` mirroring `install_ytdlp` using the existing 4-connection parallel HTTP Range downloader.
  - Download the Windows x64 essentials ZIP (~85 MB) from BtbN/Gyan GitHub Releases.
  - Extract only `ffmpeg.exe` and `ffprobe.exe` into `<data_dir>/bin/` (skipping docs/presets to keep disk footprint minimal) and verify with `ffmpeg -version`.
  - Emit live progress, speed, and ETA events to the desktop UI.
- **Engine integration** (`crates/intclip-engine/src/main.rs`, `web.rs`):
  - Add `ffmpegSource` (`"managed"` | `"path"` | `"env"` | `"missing"`) to `GET /health`.
  - Pass resolved `ffmpeg_path: web::find_ffmpeg()` into `intclip-hls::DownloadRequest` instead of `None`.
  - Pass `--ffmpeg-location <dir>` into `yt-dlp` invocations so high-resolution video+audio merges work automatically without system `PATH`.
- **Desktop UI** (`crates/intclip-desktop/frontend/index.html`, `app.js`):
  - Add **Install FFmpeg** button, live progress bar, speed, and ETA under **Settings → Engine & Tools**.
  - Unify the first-run onboarding dialog into **Setup Media Tools** covering required FFmpeg (when missing) and optional `yt-dlp`.

### Verification Checklist
- [x] Unit tests covering resolution precedence (`env` → `managed` → `path` → `missing`).
- [x] Verify `ffmpeg_path` is passed to `intclip-hls` and `--ffmpeg-location` is passed to `yt-dlp`.
- [x] End-to-end test installing FFmpeg when absent from `PATH` and remuxing a sample HLS stream to MP4.
- [x] Portable mode test confirming binaries land inside `.\data\bin\` (or fall back cleanly when read-only).

---

## Milestone 2 — Download Queue, Speed Limit & 1-Click Retry (P0)

Give users deterministic control over concurrent jobs, network bandwidth, and failed downloads.

### Scope & Design
- **Core & Engine** (`crates/intclip-core/src/lib.rs`, `crates/intclip-hls/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Add FIFO queue scheduler enforcing **Max concurrent downloads** (`1–6`, default `2`). Excess jobs enter `Queued` state and start automatically when a slot frees up.
  - Add optional **per-download bandwidth limiter** (`speedLimitKBps`, `0` = unlimited): token-bucket throttling inside `intclip-hls` segment downloads and `--limit-rate` forwarding for `yt-dlp`.
  - Add `POST /jobs/:id/retry` to re-queue `Failed` or `Cancelled` jobs in one click (plus bulk retry support).
  - Persist `sourceUrl` (already kept strictly out of public API responses and logs) together with `selectedQualityId`, `concurrency`, and `useProxy` in local job JSON so regular jobs can be retried across engine restarts. Browser-session headers remain strictly memory-only and are never persisted to disk.
  - Persist `maxConcurrentJobs` and `speedLimitKBps` via `GET /settings` and `POST /settings`.
- **Desktop & Extension UI**:
  - Add **Max concurrent downloads** and **Speed limit (per download)** controls under **Settings → Downloads**.
  - Add `Queued` status pill styling and **Retry** actions on list rows, Details sidebar, and bulk action bar.

### Verification Checklist
- [x] Unit tests for FIFO queue ordering, slot release on completion/failure, and cancelling a `Queued` job.
- [x] Rate-limiter test verifying cancellation still interrupts throttled downloads promptly.
- [x] Retry test confirming cross-restart retry works for regular jobs without exposing `sourceUrl` in API responses or persisting browser-session headers.

---

## Milestone 3 — System Tray, Background Mode & Windows Notifications (P1)

Make IntClip feel like a native Windows background utility when paired with the browser extension.

### Scope & Design
- **Desktop shell** (`crates/intclip-desktop/src/main.rs`, `crates/intclip-desktop/Cargo.toml`):
  - Enable Tauri v2 `tray-icon` feature using the IntClip app icon.
  - Context menu: **Open IntClip**, active download count summary, and **Quit** (which shuts down `intclip-engine.exe` cleanly with zero orphaned process).
  - Add **opt-in** toggle **Minimize to tray on close** (default `false`) under **Settings** so `v0.1.0` default close behavior remains unchanged unless enabled.
  - Add optional **Start with Windows** setting.
  - Trigger native Windows toast notifications on download completion or failure when the window is unfocused or minimized to tray.

### Verification Checklist
- [ ] With minimize-to-tray disabled (default), closing the window terminates both `intclip-desktop.exe` and `intclip-engine.exe`.
- [ ] With minimize-to-tray enabled, closing the window keeps `intclip-engine` and extension SSE connection alive, and **Quit** from the tray menu terminates both cleanly.
- [ ] Toast notification fires only when backgrounded/unfocused and opens or highlights the relevant download on click.

---

## Milestone 4 — Audio-Only Export, Batch URLs & Smart Naming (P1)

Expand format flexibility and speed up everyday multi-item download workflows.

### Scope & Design
- **Audio-only export (`.m4a` and `.mp3`)**:
  - Provide both **Audio only (M4A)** (fast lossless copy/remux) and **Audio only (MP3)** (universal FFmpeg transcode) in the desktop **Add download** dialog and browser extension quality dropdown (via FFmpeg / `yt-dlp -x`).
- **Batch URL input**:
  - Add a **Single URL | Batch URLs** mode toggle inside the desktop **Add download** dialog.
  - Batch mode accepts one URL per line with a shared preset (`Best quality` / `1080p max` / `720p max` / `Audio M4A` / `Audio MP3`, route, workers) and a **Queue all** button that feeds directly into the Milestone 2 scheduler.
- **Smart file naming**:
  - Automatic collision-safe deduplication (`video (1).mp4`, `video (2).mp4`, ...).
  - Lightweight filename template selector in **Settings → Downloads** (e.g., `{title}` or `{title} [{quality}]`).

### Verification Checklist
- [ ] Verify exported `.m4a` and `.mp3` outputs contain valid audio streams via `ffprobe`.
- [ ] Unit tests for filename sanitization, template rendering, and collision numbering.
- [ ] Manual batch paste test verifying queued jobs respect `maxConcurrentJobs`.

---

## Milestone 5 — v0.2.0 Release (GitHub Releases) (P2)

Verify everything end-to-end and publish `v0.2.0` via GitHub Releases.

### Checklist
- [ ] Align version `0.2.0` across:
  - `Cargo.toml` (`[workspace.package] version`)
  - `crates/intclip-desktop/Cargo.toml` (`[package] version`)
  - `crates/intclip-desktop/tauri.conf.json` (`version`)
  - `extension/manifest.json` (`version`)
- [ ] Update `CHANGELOG.md`, `docs/DEPLOYMENT.md`, `docs/ARCHITECTURE.md`, and landing page preview/docs if UI changed.
- [ ] Run full verification: `cargo test --workspace`, `cargo test --manifest-path crates/intclip-desktop/Cargo.toml`, `node --check` on all JS files, and `scripts/package-windows.ps1`.
- [ ] Cut annotated tag `v0.2.0` and push to trigger `.github/workflows/release.yml`.

---

## Deferred to v0.3.0

- Public `website/privacy.html` on GitHub Pages disclosing local-only networking (`127.0.0.1`), zero telemetry, and extension permission justifications.
- Store listing copy, screenshots, and submission for **Microsoft Edge Add-ons** and **Chrome Web Store**.

---

## Recommended Execution Order

1. **Milestone 1** — In-App FFmpeg Installer *(removes manual setup friction first)*
2. **Milestone 2** — Download Queue, Speed Limit & Retry *(required foundation for batch URLs and tray workflows)*
3. **Milestone 3** — System Tray, Background Mode & Windows Notifications
4. **Milestone 4** — Audio-Only Export, Batch URLs & Smart Naming
5. **Milestone 5** — `v0.2.0` Release via GitHub Releases
