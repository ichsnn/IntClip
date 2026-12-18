# IntClip Development Guide

This guide is for people and coding agents continuing work on IntClip. Read it with the [architecture overview](ARCHITECTURE.md), [Rust and desktop migration plan](RUST_DESKTOP_MIGRATION_PLAN.md), active task, and README before changing code.

## Product direction

IntClip is intended to support more than HLS. HLS is the first implemented media source, not the product boundary. Keep the UI and job model generic so future source types can provide their own detection, inspection, quality choices, and download implementation.

Do not describe a source type as supported until its download path and output have been verified. Current implementation support is limited to the HLS formats listed in the README.

## Project map

| Path | Responsibility |
| --- | --- |
| `server.mjs` | Local Node.js API, HLS parsing, quality inspection, thumbnail extraction, segment downloads, audio/video assembly, FFmpeg, job persistence, proxy routing |
| `extension/background.js` | MV3 service worker, tab request detection, session stream cache, persistent job tracking and alarms |
| `extension/content.js` | Reads page/video title, poster, and an available video frame; reports HTML5 playback state |
| `extension/popup.html` | Main, history, and settings views |
| `extension/popup.js` | Engine API calls, stream cards, quality selection, progress/history rendering, refresh feedback, completion toast |
| `extension/popup.css` | Popup layout and visual states |
| `extension/manifest.json` | Extension permissions, host access, popup, and service worker registration |
| `downloads/` | Completed output files and local job metadata in `.jobs/` |

### Rust migration workspace

The workspace is under `crates/`: `intclip-core` defines generic job and routing contracts, `intclip-hls` inspects playlists, extracts previews, downloads and remuxes HLS media, and `intclip-engine` exposes the Rust loopback API. Shared Node/Rust parser results and error messages are defined in `fixtures/hls/parity.json` and checked by `test/hls-playlist.test.mjs` and the Rust crate tests. Run `cargo test --workspace --offline` and `npm test` for these suites. The Rust host implements the extension routes; use the migration plan's Phase 3 checklist to track live extension compatibility verification.

`intclip-desktop` is a standalone Tauri app (excluded from the root Cargo workspace so GUI dependencies do not block engine builds). Windows requires WebView2. Build it with `cargo build --manifest-path crates/intclip-desktop/Cargo.toml`, then launch the executable next to `intclip-engine` (or set `INTCLIP_ENGINE_BIN`). Job metadata is stored under `%APPDATA%\IntClip`; new downloads go to `%USERPROFILE%\Downloads\IntClip` by default, with `INTCLIP_OUTPUT_DIR` as an override. The engine uses port `8787` by default, so the optional Chrome extension can connect. The UI accepts HLS URLs manually; browser detection remains an extension feature. Closing with active work offers to cancel and quit or keep the app open. FFmpeg is still required on `PATH`.

The engine currently lives in one file. For future source types, consider extracting source-specific code into modules instead of growing `server.mjs` with more protocol-specific branches.

## Current request and job flow

1. The background worker observes requests associated with a tab and records HLS playlist candidates without waiting for video playback.
2. The popup asks the local engine to inspect quality options and create a preview from a short playlist segment where supported.
3. Starting a card creates a job in Node.js. The engine owns downloads, worker concurrency, audio/video assembly, and FFmpeg.
4. The popup reads job state from the engine. The background worker stores tracked IDs and periodically syncs job snapshots.
5. Job metadata is stored under `downloads/.jobs/`. On engine restart, work that cannot safely resume is marked interrupted. Completed MP4 files are stored under `downloads/`.
6. Removing a history entry deletes its job metadata, not the downloaded media file.

The popup must render progress from engine job data. Do not estimate progress with a popup-side counter.

## Local development

Requirements: Node.js 18.17 or newer, FFmpeg on `PATH`, and Chrome or Chromium.

```powershell
npm install
npm start
```

`npm start` selects the Node development engine. To select Rust instead, use `cargo run -p intclip-engine --offline`. Do not run both engines at once against port `8787` or the same data directory. Rust accepts `INTCLIP_PORT`, `INTCLIP_DATA_DIR`, and `INTCLIP_HANDSHAKE_FILE`; `/health` reports its runtime and version. Set `HLS_PROXY_URL` before launching the selected engine when using proxy mode.

The Rust terminal logs engine startup and restored job count, then each job's route, egress-check result, progress about every five seconds, completion size/path, and failures or cancellation. Logs omit the source URL and egress IP.

Load `extension/` as an unpacked extension from `chrome://extensions`. After changing `server.mjs`, restart the Node engine. After changing extension files or permissions, reload the extension and reopen the popup.

For proxy mode, set `HLS_PROXY_URL` in the environment before starting Node.js. Direct mode must remain an explicit choice; never fall back to direct networking when proxy mode is selected but unavailable.

## Local engine API

All routes use `http://127.0.0.1:8787`.

| Route | Purpose |
| --- | --- |
| `GET /health` | Engine and proxy configuration status |
| `GET /ip-check?proxy=0\|1` | Checks egress through the selected route |
| `GET /jobs` | Lists active and retained job records |
| `GET /jobs/:id` | Reads a job snapshot |
| `POST /qualities` | Inspects quality variants for an HLS master playlist |
| `POST /thumbnail` | Extracts a preview frame from a short HLS sample |
| `POST /download` | Creates a download job |
| `POST /jobs/:id/cancel` | Cancels a specific active job |
| `DELETE /jobs/:id` | Removes terminal metadata; `?deleteFile=1` also deletes a completed MP4 after user confirmation |
| `GET /jobs/:id/file` | Serves a completed MP4 to the extension |

The JSON API is local and does not replace URL validation. Keep it bound to loopback. Proxy credentials belong only in the selected engine's process environment; never put them in extension storage, job metadata, API responses, or logs.

## Adding another media source

When adding a source beyond HLS, keep source-specific parsing and download rules out of the generic popup. A useful source adapter boundary should provide:

- **Detection:** identify a candidate and its source type from the current tab or user input.
- **Inspection:** return a title, preview if available, and selectable quality/format options.
- **Download:** execute the selected option and report progress through the common job model.

Normalize job data across source types. Preserve fields such as `id`, `sourceType`, `status`, `phase`, `progress`, `fileName`, `createdAt`, `updatedAt`, `completedSegments`/`totalSegments` when meaningful, `speedBytesPerSec`, `elapsedMs`, `error`, and output availability. Protocol-specific fields should be optional and should not make the popup depend on HLS tags.

Keep quality selection tied to the inspected option. The engine should validate that the option still exists when the download starts; do not trust a URL or quality label supplied by the popup as proof of an allowed source.

## HLS-specific behavior today

The current engine supports unencrypted MPEG-TS and fMP4 HLS, with a default separate audio rendition when declared in the master playlist. It concatenates init segments and media segments in playlist order, then remuxes with FFmpeg. It rejects encrypted playlists, byte-range playlists, changing init segments mid-playlist, and playlists that do not finish.

Quality options come from master-playlist variant attributes. The selector defaults to the highest advertised bandwidth. `BANDWIDTH` is metadata, not actual download throughput; actual speed is reported separately from downloaded bytes and elapsed time.

## Change and review checklist

- Preserve proxy fail-closed behavior and keep the engine on `127.0.0.1`.
- Do not bypass DRM, encryption, authentication, or access controls.
- Do not store proxy credentials. Treat source URLs as potentially signed/private; the current engine stores its source URL in local job metadata, so avoid exposing it in UI/API logs and revisit persistence before expanding history/export features.
- Keep popup state recoverable after closing the popup or suspending the service worker.
- Update the README and this guide when routes, supported formats, permissions, or setup steps change.
- For code changes, run `node --check server.mjs` and check changed extension JavaScript with `node --check`. Then perform the relevant Chrome and engine scenario; do not claim a live download, proxy mode, or browser flow was tested unless it was actually run.
- There is no dedicated automated test suite documented yet. Add focused tests when changing parsers, playlist selection, segment assembly, or job-state transitions.
- Use Conventional Commits for commit subjects, such as `feat: add another media source` or `fix: preserve audio rendition`.
