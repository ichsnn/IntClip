# IntClip v0.3.0 Roadmap

- **Status**: Approved (Design Locked)
- **Target Version**: `v0.3.0`
- **Theme**: *Precision Clipping, Resumable Downloads & Power-User Workflow*
- **Baseline**: `v0.2.0`

## Locked Design Decisions

| Topic | Decision |
| --- | --- |
| **Release Scope** | Include all 7 milestones sequentially (M1 -> M7), then cut tag `v0.3.0` on GitHub Releases. |
| **Pause & Resume (M1)** | Cross-restart resumable checkpoints stored locally under `<data_dir>/.partial/<job_id>/`. HLS saves completed segments plus a manifest checksum; web downloads use `yt-dlp --continue` inside a stable partial directory. Browser-session headers remain strictly memory-only and are never persisted. |
| **Clip Trimming (M2)** | Start and end duration (`clipStartSeconds`, `clipEndSeconds`) for both HLS (segment-level `#EXTINF` pruning so only overlapping segments + init/audio are downloaded, plus FFmpeg `-ss`/`-to`) and web videos (`yt-dlp --download-sections "*START-END"`). Defaults to fast stream-copy cut with an optional accurate re-encode toggle for exact frame boundaries. |
| **Subtitles (M3)** | Inspect HLS WebVTT renditions and `yt-dlp` manual/auto subtitles. Users can choose sidecar export (`.srt` / `.vtt`) or embed subtitles into MP4 (`mov_text`). Disabled/skipped for audio-only M4A/MP3 outputs. |
| **Playlist Picker (M4)** | Flat playlist inspection (`yt-dlp --flat-playlist --dump-single-json`) with a safe default cap (100 entries + Load more), checklist selection, and shared preset queuing directly into the FIFO scheduler. |
| **In-App Proxy Config (M5)** | Store only the non-secret proxy URL (`scheme://host:port`) in local `settings.json`. Store optional proxy credentials strictly in Windows Credential Manager (`IntClip/ProxyAuth` via the `windows` crate) or the `HLS_PROXY_URL` environment variable. When `HLS_PROXY_URL` is set, it takes precedence as a read-only override. Keep fail-closed routing enforced. |
| **Quick Capture UX (M6)** | Drag & drop URLs directly onto the desktop window, opt-in clipboard watcher (default `false`, non-intrusive detection banner with deduplication), and keyboard shortcuts. |
| **Distribution & Release (M7)** | Update `.github/workflows/release.yml` to extract release notes automatically from `CHANGELOG.md`. Defer `website/privacy.html` and Edge Add-ons / Chrome Web Store submissions to `v0.4.0+`. |

## Non-Negotiable Project Invariants

Every change in `v0.3.0` must preserve these core guarantees:

- **Authorized, unencrypted media only**: No DRM, encryption (`EXT-X-KEY`), authentication, paywall, or anti-bot bypass.
- **Fail-closed proxy routing**: Never fall back silently to direct networking when proxy mode is selected or proxy configuration is invalid/missing. Proxy credentials must never enter `settings.json`, job JSON, extension storage, API responses, or logs.
- **Loopback-only local API**: Keep `intclip-engine` bound strictly to `127.0.0.1`, enforce `X-IntClip-Token` + scoped extension origins (no wildcard CORS `*`), and never log secrets or source URLs.
- **Strict WebView CSP**: No inline `<script>`, no inline `style=""`, and no `.style.` assignments in the Tauri desktop frontend.
- **Non-destructive defaults**: Clearing history or uninstalling never deletes downloaded media files unless explicitly opted in. Partial checkpoint files under `<data_dir>/.partial/` are cleaned up on completion or explicit job deletion.
- **Portable compatibility**: All checkpoints, temp files, settings, and managed binaries must respect both Installed (`%APPDATA%\IntClip`) and Portable (`.\data\`) storage modes with read-only fallback.

## Milestone Overview

| Milestone | Priority | Focus | Primary Areas |
| --- | --- | --- | --- |
| **1. Pause & Resume (Cross-Restart)** | P0 | Resumable HLS segments & `yt-dlp` partial state | `intclip-core`, `intclip-hls`, `intclip-engine`, UI |
| **2. Video Clip Trimming** | P0 | Download only a selected start/end time range | `intclip-core`, `intclip-hls`, `intclip-engine`, UI, `extension` |
| **3. Subtitle Support** | P1 | Language selection, sidecar `.srt`/`.vtt`, MP4 embed | `intclip-hls`, `intclip-engine`, UI |
| **4. Playlist & Multi-Video Picker** | P1 | Inspect playlists and queue selected entries | `intclip-engine`, `intclip-desktop` |
| **5. In-App Proxy Configuration** | P1 | Settings UI + Windows Credential Manager auth | `intclip-engine`, `intclip-desktop` |
| **6. Quick Capture UX** | P1 | Drag & drop, opt-in clipboard detect, shortcuts | `intclip-desktop` |
| **7. v0.3.0 Release** | P2 | Verification, automated CHANGELOG notes & tag | docs, CI/release |

---

## Milestone 1: Pause & Resume with Cross-Restart Checkpoints (P0)

Allow users to pause active downloads and resume them from the last saved progress even after closing and reopening IntClip.

### Scope & Design
- **Core state & API** (`crates/intclip-core/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Add `Paused` status and valid transitions (`Downloading -> Paused`, `Queued -> Paused`, `Paused -> Queued`, `Paused -> Cancelled`).
  - Add `POST /jobs/:id/pause` and `POST /jobs/:id/resume` endpoints, plus bulk Pause/Resume support in the desktop UI.
  - Keep `sourceUrl` and resume metadata strictly out of public API responses and logs. Browser-session headers stay memory-only (if a paused browser job is resumed after a restart without live headers, surface a clear message instead of silently dropping required headers).
- **Checkpoint storage** (`<data_dir>/.partial/<job_id>/`):
  - **HLS** (`crates/intclip-hls/src/lib.rs`): persist `checkpoint.json` (manifest checksum/fingerprint, selected quality, clip range, total segment count, completed segment indices) alongside downloaded segment files inside the stable partial folder. On resume, validate the manifest fingerprint, skip already completed segments, and re-download only missing or truncated files.
  - **Web / `yt-dlp`** (`crates/intclip-engine/src/web.rs`): pass `-P temp:<partial_dir>` and `--continue` so partial `.part` files survive pause and restart cleanly.
  - Clean up `<data_dir>/.partial/<job_id>/` automatically on completion, cancel, or explicit delete. Expose optional partial-cache size cleanup in **Settings -> Downloads**.
- **Desktop & Extension UI**:
  - Add `Paused` status pill styling and **Pause / Resume** buttons on table rows, Details sidebar, and bulk action bar.
  - Emit real-time SSE updates on pause, resume, and restored progress percentages.

### Verification Checklist
- [ ] Unit tests for `Paused` lifecycle transitions and FIFO queue slot release on pause.
- [ ] HLS integration test verifying pause mid-download followed by resume skips already downloaded segments and produces a valid MP4 via `ffprobe`.
- [ ] Cross-restart test verifying checkpoint metadata survives engine restart, keeps `sourceUrl` private, and does not persist browser-session headers.
- [ ] Verify `<data_dir>/.partial/<job_id>/` is removed on completion and cancel, and respects Portable mode (`.\data\.partial\`).

---

## Milestone 2: Video Clip Trimming - Start & End Range (P0)

Save only the exact section of a video needed without downloading the entire file first.

### Scope & Design
- **Data contract & validation** (`crates/intclip-core/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Extend `POST /download` with optional `clipStartSeconds` and `clipEndSeconds` (`Option<f64>`) plus `clipAccurate` (`bool`, default `false`).
  - Validate non-negative timestamps, `clipStartSeconds < clipEndSeconds` when both are set, and clamp or reject ranges beyond known media duration.
  - Include clip range labels cleanly in job metadata and optional smart filename template token (`{clip}`, e.g. `01m10s-02m45s`).
- **HLS trimming** (`crates/intclip-hls/src/lib.rs`):
  - Prune `#EXTINF` media segments before downloading so only segments overlapping `[start, end]` (plus `EXT-X-MAP` init and matching default audio segments) are fetched.
  - Apply FFmpeg `-ss` and `-to` offset relative to the first kept segment during remux: fast `-c copy` by default, or accurate re-encode (`libx264` / `aac`) when `clipAccurate` is enabled.
- **Web / `yt-dlp` trimming** (`crates/intclip-engine/src/web.rs`):
  - Pass `--download-sections "*START-END"` and optional `--force-keyframes-at-cuts` when `clipAccurate` is enabled (requires managed or system FFmpeg).
- **Desktop & Extension UI**:
  - Add an expandable **Clip range** section (`Start`, `End`, `Exact cut` toggle, plus `Reset`) in the desktop **Add download** dialog and compact optional range inputs in the extension popup.
  - Show live calculated clip duration and warn cleanly when FFmpeg is missing for trimming.

### Verification Checklist
- [ ] Unit tests for timestamp parsing/formatting (`MM:SS`, `HH:MM:SS`), range validation, and HLS segment-index pruning.
- [ ] HLS integration test verifying only overlapping segments are requested from the local HTTP server and output duration matches via `ffprobe`.
- [ ] Unit tests verifying `yt-dlp` argument generation with `--download-sections` and `--force-keyframes-at-cuts`.
- [ ] Verify audio-only clip export (M4A/MP3) produces valid trimmed audio streams.

---

## Milestone 3: Subtitle Support - Sidecar & MP4 Embed (P1)

Inspect available captions and save them cleanly alongside or inside downloaded videos.

### Scope & Design
- **Inspection & selection** (`crates/intclip-hls/src/lib.rs`, `crates/intclip-engine/src/web.rs`):
  - Parse HLS `#EXT-X-MEDIA:TYPE=SUBTITLES` WebVTT renditions (language, name, default/forced flags).
  - Inspect `yt-dlp` manual subtitles and auto-generated captions during `POST /qualities` and return a lightweight `subtitles` array (language code, display label, source: `manual` | `auto` | `hls`).
- **Download & export modes**:
  - Support `subtitleMode`: `"none"` (default), `"sidecar-srt"`, `"sidecar-vtt"`, or `"embed-mp4"`.
  - Support multiple selected language codes (e.g. `["en", "id"]`).
  - For HLS WebVTT playlists, fetch and concatenate subtitle segments cleanly, strip duplicate cues/headers, and convert to `.srt` via FFmpeg when requested.
  - For MP4 embed, mux subtitle tracks using `-c:s mov_text` with proper `language` metadata tags. Skip subtitles automatically when exporting audio-only M4A/MP3.
- **Desktop UI**:
  - Add a **Subtitles** selector (mode + language checkboxes) inside the desktop **Add download** dialog when tracks are detected.
  - Show attached subtitle info inside the Details sidebar.

### Verification Checklist
- [ ] Unit tests for HLS `TYPE=SUBTITLES` parsing and `yt-dlp` subtitle argument mapping.
- [ ] Integration test verifying `.vtt` / `.srt` sidecar output and embedded `mov_text` track detection via `ffprobe`.
- [ ] Verify subtitle download is skipped cleanly for audio-only M4A/MP3 exports and respects fail-closed proxy routing.

---

## Milestone 4: Playlist & Multi-Video Picker (P1)

Browse multi-video playlists once and enqueue only the items you want with a shared preset.

### Scope & Design
- **Engine endpoint** (`crates/intclip-engine/src/main.rs`, `web.rs`):
  - Add `POST /playlist` running `yt-dlp --flat-playlist --dump-single-json --playlist-end <limit>` (default cap `100`, configurable via `offset`/`limit` for Load more).
  - Return playlist title, entry count, and lightweight item rows (`index`, `title`, `url`, `durationSeconds`, `thumbnailUrl`).
  - Strictly preserve fail-closed proxy routing and require `yt-dlp` (return clear actionable guidance when missing).
- **Desktop UI** (`crates/intclip-desktop/frontend/`):
  - Add a **Playlist** tab inside the **Add download** dialog alongside **Single URL** and **Batch URLs**.
  - Render a scrollable checklist with **Select all / None**, filter-by-title box, thumbnail/duration preview, shared quality/subtitle/network/workers preset, and **Queue selected (N)** button feeding directly into the FIFO scheduler.

### Verification Checklist
- [ ] Unit tests parsing mock `--flat-playlist --dump-single-json` output (including missing durations/thumbnails and deleted/unavailable entries).
- [ ] Verify playlist inspection honors proxy routing and enforces the default cap cleanly.
- [ ] Verify queuing multiple selected entries respects `maxConcurrentJobs` and collision-safe filename deduplication.

---

## Milestone 5: In-App Proxy Configuration UI (P1)

Let users configure HTTP/HTTPS/SOCKS5 proxies right inside Settings without editing environment variables, while keeping credentials secure.

### Scope & Design
- **Storage & credential security** (`crates/intclip-engine/src/main.rs`, `crates/intclip-desktop/src/main.rs`):
  - Persist only the non-secret proxy endpoint URL (`proxyUrl`, e.g. `http://127.0.0.1:8080` or `socks5h://127.0.0.1:9050`) in `settings.json`, rejecting URLs that embed `user:pass@` directly in `settings.json`.
  - Store optional proxy username/password strictly in **Windows Credential Manager** under `IntClip/ProxyAuth` using the `windows` crate (passing secrets only via process memory / engine handshake, never writing them to disk JSON, logs, or API responses).
  - Precedence rule: if `HLS_PROXY_URL` env var is set, it always overrides the saved setting and is displayed as read-only in the UI.
  - Preserve **fail-closed** behavior: invalid/unreachable proxy config must fail immediately without falling back to Direct networking.
- **Settings UI** (`Settings -> Network & Privacy`):
  - Add proxy scheme/host/port input, optional username/password fields (Save / Clear credentials actions), live **Test proxy & Check IP** button, and clear status indicator showing active source (`env` | `settings` | `unconfigured`).

### Verification Checklist
- [ ] Unit tests confirming `settings.json` rejects embedded credentials and never serializes secrets in `GET /settings`, `GET /health`, or logs.
- [ ] Unit tests confirming precedence (`HLS_PROXY_URL` env var -> saved `settings.json` -> unconfigured) and fail-closed errors on invalid schemes/ports.
- [ ] Verify proxy credentials round-trip safely through Windows Credential Manager and are cleared completely on **Clear credentials**.

---

## Milestone 6: Quick Capture UX - Drag & Drop, Clipboard & Shortcuts (P1)

Speed up daily use in the desktop app with minimal friction and zero surprise behavior.

### Scope & Design
- **Drag & drop URLs**:
  - Accept dropped text URLs and `.m3u8` / multi-line URL lists anywhere on the main desktop window with a crisp visual drop-zone overlay.
  - Single dropped URL opens **Add download** in **Single URL** mode (auto-fetching); multiple URLs open **Batch URLs** prefilled.
- **Opt-in clipboard watcher**:
  - Disabled by default (`watchClipboard: false` under **Settings -> Downloads**).
  - When enabled and the window gains focus (or polls conservatively while open), detect supported HTTP/HTTPS video/HLS URLs, deduplicate against the last dismissed/queued URL, and show a non-intrusive bottom-right banner (**Add** / **Dismiss**) instead of auto-queuing.
- **Keyboard shortcuts**:
  - `Ctrl+N`: Open **Add download** dialog
  - `Ctrl+F`: Focus search bar
  - `Ctrl+,`: Open **Settings**
  - `Space` / `Enter`: Pause/Resume or Play selected download (when not typing in an input)
  - `Delete`: Delete selected download(s) (with confirmation when file deletion is checked)
  - `Esc`: Close dialog, Details drawer, or exit Settings

### Verification Checklist
- [ ] Verify drag & drop handles single URL, multi-line URL batch, and ignores invalid non-HTTP strings cleanly.
- [ ] Verify clipboard watcher defaults to `false`, deduplicates repeated copies, and never auto-starts downloads without user click.
- [ ] Verify all keyboard shortcuts skip firing while focus is inside `<input>`, `<textarea>`, or `<select>` elements and adhere strictly to CSP (zero inline handlers/styles).

---

## Milestone 7: v0.3.0 Release & Automated Release Notes (P2)

Verify everything end-to-end, automate changelog extraction for GitHub Releases, and ship `v0.3.0`.

### Checklist
- [ ] Update `.github/workflows/release.yml` to extract the matching version section from `CHANGELOG.md` as the GitHub Release body (instead of empty PR-only `generate_release_notes`).
- [ ] Align version `0.3.0` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, and UI fallback strings.
- [ ] Update `CHANGELOG.md`, `README.md`, `docs/ARCHITECTURE.md`, `docs/DEPLOYMENT.md`, and landing page (`website/`) previews if UI changed significantly.
- [ ] Run full verification: `cargo test --workspace`, `cargo test --manifest-path crates/intclip-desktop/Cargo.toml`, `node --check` on all JS files, and `scripts/package-windows.ps1`.
- [ ] Cut annotated tag `v0.3.0` and push to trigger `.github/workflows/release.yml`.

---

## Deferred to v0.4.0+

- Public `website/privacy.html` on GitHub Pages disclosing local-only networking (`127.0.0.1`), zero telemetry, and extension permission justifications.
- Store listing copy, screenshots, and submission for **Microsoft Edge Add-ons** and **Chrome Web Store**.

---

## Recommended Execution Order

1. **Milestone 1**: Pause & Resume with Cross-Restart Checkpoints *(core job state & partial-dir foundation)*
2. **Milestone 2**: Video Clip Trimming - Start & End Range *(builds cleanly on HLS/yt-dlp download options)*
3. **Milestone 3**: Subtitle Support - Sidecar & MP4 Embed
4. **Milestone 4**: Playlist & Multi-Video Picker *(feeds into FIFO queue & smart naming)*
5. **Milestone 5**: In-App Proxy Configuration UI
6. **Milestone 6**: Quick Capture UX - Drag & Drop, Clipboard & Shortcuts
7. **Milestone 7**: `v0.3.0` Release & Automated Release Notes
