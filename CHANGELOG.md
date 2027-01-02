# Changelog

All notable changes to **IntClip** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0] - 2027-01-02

### Added
- **Download list grouping, subfolders & duplicate detection (Milestone 1)**:
  - Added backward-compatible `groupId`, `groupTitle`, `groupSource`, and `groupIndex` metadata on job records and `POST /download`, `PATCH /jobs/group` (assign, move, rename, ungroup, and `moveFiles` subfolder relocation), and `POST /jobs/duplicates` normalized URL hash checks without exposing `sourceUrl`.
  - Added collapsible group headers with **Grouped / Flat** toggle, 1-click **Group Picker**, inline group rename, opt-in `<output_dir>/<group_title>/` subfolder saving (defaulting ON), and duplicate confirmation prompts.
- **Queue priority, reordering & per-download output folders (Milestone 2)**:
  - Extended `FifoQueue` with `move_to_front` and `reorder_pending`, added `POST /jobs/:id/move-top` and `POST /queue/reorder` endpoints, exposed `queuePosition` in `/jobs` and SSE snapshots, and added **Move to top** / **Download next** controls plus drag-and-drop queue reordering.
  - Added validated per-download `outputDir` overrides in **Add Download** (Single / Batch / Playlist) and configurable audio-only subfolder routing (`audioSubfolders` / `audioSubfolderName`) in **Settings → Downloads**.
- **Multi-audio track selection & local post-download FFmpeg actions (Milestone 3)**:
  - Surfaced HLS `AudioRendition` entries and `yt-dlp` audio tracks in `POST /qualities` (`audioTracks`), with multi-track selection (`audioTrackIds`) and language-tagged MP4 muxing.
  - Added local post-download FFmpeg actions (`POST /jobs/:id/extract-audio` for M4A/MP3 and `POST /jobs/:id/retrim` for MP4/M4A/MP3/GIF/WebP) with zero network requests, plus opt-in `embedMetadata` / cover-art / chapter embedding that skips cleanly when FFmpeg is unavailable.
- **Seamless passive NSIS updates & daily `yt-dlp` auto-update (Milestone 4)**:
  - Updated Windows Installed-mode in-app updater (`install_app_update`) to wait for process exit, run passive NSIS upgrade (`/P /UPDATE`), and automatically relaunch `intclip-desktop.exe`, plus retry-hardened portable binary swapping.
  - Added 24-hour throttled media-tool update cache (`tools-update-cache.json`), opt-in `autoUpdateYtdlp` preference under **Settings → Engine & Tools**, and fail-closed desktop proxy routing (`HLS_PROXY_URL` / `config.json` + Credential Manager) for app & media-tool updates.
- **Embeddable `intclip-engine` library & cross-platform core traits (Milestone 5)**:
  - Extracted `Engine`, `EngineLaunchConfig`, `CliFfmpegMuxerBackend`, and `server::serve` into `crates/intclip-engine` wrapped by a thin loopback sidecar binary (`src/main.rs`), and added `intclip-core::platform` trait boundaries (`SecretStore`, `MediaStorage`, `MuxerBackend`, `BackgroundHost`, `PlatformServices`).
- **Custom top-layer tooltips & pre-release CI**:
  - Replaced native HTML `title` tooltips with `#ui-tooltip` (`popover="manual"`), directional arrow caret, viewport edge clamping, `<kbd>` shortcut badges, and truncation-only detection.
  - Added full SemVer 2.0 pre-release comparison in `intclip-desktop` / `extension/background.js` and automatic pre-release publishing in `.github/workflows/release.yml`.

### Fixed
- **Desktop drag-and-drop (`intclip-desktop`)**: Disabled Tauri native `dragDropEnabled` in `tauri.conf.json` and replaced HTML5 row DnD with pointer-based drag-and-drop (grouping into existing groups, creating groups from ungrouped rows, ungrouping, and queue reordering).
- **Extension completed toast & playlist Load More**: Restyled `#toast` as an in-flow card matching `#activeDownloadBar`, and moved `#add-playlist-more-row` inside `#add-playlist-picker` so **Load more** only appears inside the video picker list when expanded.
- **`yt-dlp` Windows `[Errno 22] Invalid argument` hardening**: Stripped invisible Unicode formatting characters in `sanitize_filename_stem`, enabled `PYTHONUTF8=1` / `PYTHONIOENCODING=utf-8:replace`, escaped `%` and leading `-` in output templates, and added automatic short-ASCII staging retry + sidecar subtitle relocation.

## [0.4.0-rc.2] - 2027-01-02

### Added
- **Multi-audio track selection & local post-download FFmpeg actions (Milestone 3)**:
  - Surfaced HLS `AudioRendition` entries and `yt-dlp` audio tracks in `POST /qualities` (`audioTracks`), with multi-track selection (`audioTrackIds`) and language-tagged MP4 muxing.
  - Added local post-download FFmpeg actions (`POST /jobs/:id/extract-audio` for M4A/MP3 and `POST /jobs/:id/retrim` for MP4/M4A/MP3/GIF/WebP) with zero network requests, plus opt-in `embedMetadata` / cover-art / chapter embedding that skips cleanly when FFmpeg is unavailable.
- **Seamless passive NSIS updates & daily `yt-dlp` auto-update (Milestone 4)**:
  - Updated Windows Installed-mode in-app updater (`install_app_update`) to wait for process exit, run passive NSIS upgrade (`/P /UPDATE`), and automatically relaunch `intclip-desktop.exe`, plus retry-hardened portable binary swapping.
  - Added 24-hour throttled media-tool update cache (`tools-update-cache.json`), opt-in `autoUpdateYtdlp` preference under **Settings → Engine & Tools**, and fail-closed desktop proxy routing (`HLS_PROXY_URL` / `config.json` + Credential Manager) for app & media-tool updates.

### Fixed
- **Playlist Load More button (`intclip-desktop`)**: Moved `#add-playlist-more-row` inside `#add-playlist-picker` so **Load more** only appears inside the video picker list when expanded.

### Changed
- Prepared `0.4.0-rc.2` pre-release version across crates, Tauri config, and extension (`version: 0.3.99.2`, `version_name: 0.4.0-rc.2`).

## [0.4.0-rc.1] - 2027-01-02

### Added
- **Download list grouping, subfolders & duplicate detection (Milestone 1)**:
  - Added backward-compatible `groupId`, `groupTitle`, `groupSource`, and `groupIndex` metadata on job records and `POST /download`, `PATCH /jobs/group` (assign, move, rename, ungroup, and `moveFiles` subfolder relocation), and `POST /jobs/duplicates` normalized URL hash checks without exposing `sourceUrl`.
  - Added collapsible group headers with **Grouped / Flat** toggle, 1-click **Group Picker**, inline group rename, opt-in `<output_dir>/<group_title>/` subfolder saving (defaulting ON), and duplicate confirmation prompts.
- **Queue priority, reordering & per-download output folders (Milestone 2)**:
  - Extended `FifoQueue` with `move_to_front` and `reorder_pending`, added `POST /jobs/:id/move-top` and `POST /queue/reorder` endpoints, exposed `queuePosition` in `/jobs` and SSE snapshots, and added **Move to top** / **Download next** controls plus drag-and-drop queue reordering.
  - Added validated per-download `outputDir` overrides in **Add Download** (Single / Batch / Playlist) and configurable audio-only subfolder routing (`audioSubfolders` / `audioSubfolderName`) in **Settings → Downloads**.
- **Custom top-layer tooltips (`intclip-desktop`)**:
  - Replaced native HTML `title` tooltips with `#ui-tooltip` (`popover="manual"`), directional arrow caret, viewport edge clamping, `<kbd>` shortcut badges, and truncation-only detection.
- **Pre-release CI & SemVer 2.0 updater support**:
  - Configured `.github/workflows/release.yml` to publish `-rc`/`-beta`/`-alpha` tags as GitHub **Pre-releases** (`prerelease: true`, `make_latest: false`) without triggering stable auto-updates.
  - Added full SemVer 2.0 pre-release comparison in `intclip-desktop` and `extension/background.js`.

### Fixed
- **Desktop drag-and-drop (`intclip-desktop`)**: Disabled Tauri native `dragDropEnabled` in `tauri.conf.json` and replaced HTML5 row DnD with pointer-based drag-and-drop (supporting grouping into existing groups, creating new groups on ungrouped items, ungrouping, and queue reordering).
- **Extension completed toast (`extension`)**: Restyled `#toast` as an in-flow card matching `#activeDownloadBar` so it no longer overlaps the Stream card or Trim clip bar.

### Changed
- Prepared `0.4.0-rc.1` pre-release version across crates, Tauri config, and extension (`version: 0.3.99`, `version_name: 0.4.0-rc.1`).

## [0.3.4] - 2026-12-31

### Added
- **Direct video detection & resumable download (`intclip-engine`, `extension`, `intclip-desktop`)**:
  - Added `sourceType: "direct"` (`crates/intclip-engine/src/direct.rs`) for direct HTTP video URLs (`.mp4`, `.webm`, `.m4v`, `.mov`, `.mkv`, and `video/*` responses such as `tapecontent.net` and `googlevideo.com/videoplayback`), with `HEAD` / `Range: bytes=0-0` inspection, IPv4/IPv6 family matching for `&ip=` signed URLs, multi-connection parallel bounded HTTP `Range` chunking (`direct-checkpoint.json`) with automatic single-stream fallback, percent-decoded URL/`Content-Disposition` title extraction, speed limiting, pause/resume/cancel support, and optional FFmpeg clip trimming.
  - Updated the browser extension (`extension/background.js`, `extension/popup.js`) to detect direct video responses via `webRequest.onHeadersReceived` (filtering out small previews/media segments), forward `sourceType: "direct"` for extensionless direct streams (e.g. `googlevideo.com/videoplayback`) with page-title fallback, capture browser session headers on media requests (including cross-origin iframes), and display direct streams without requiring `yt-dlp`.
  - Updated `intclip-desktop` (`app.js`) to preserve `"direct"` in Add Download, Batch URLs, Playlist queues, and job details.
- **Desktop update banners & media tools update checker (`intclip-desktop`)**:
  - Added `check_media_tools_updates` Tauri command to compare installed `yt-dlp` and `FFmpeg` versions against latest GitHub releases (respecting `YTDLP_PATH`/`FFMPEG_PATH` overrides and skipping non-semver FFmpeg git builds).
  - Added dismissible update banners on the desktop Downloads view for both IntClip application updates and media tool updates (`yt-dlp`/`FFmpeg`) with live download progress, synced with Settings indicators and a manual **Check updates** button under **Engine & Tools**.
- **Single-scroll tabbed extension popup & skeleton loading (`extension`, `intclip-desktop`)**:
  - Redesigned the extension popup into a single-scroll tabbed layout (**Streams** | **Downloads** | **History**) with Settings moved to the header, a compact 1-line clickable active-download strip when viewing other tabs, an auto-hiding idle footer, and a single layout-matched shimmer skeleton card while streams are inspecting (plus matching shimmer skeleton loading in desktop Add Download).

### Fixed
- **Windows `yt-dlp` Pause/Resume queue stall (`intclip-engine`)**:
  - Terminated the full `yt-dlp` child process tree via `taskkill /PID <pid> /T /F` on Pause/Cancel so inherited pipes close immediately and resumed jobs dispatch without getting stuck in `Queued`.
- **YouTube/web clip trimming HTTP 403 (`ffmpeg exited with code 3436169992`) (`intclip-engine`)**:
  - Detected FFmpeg `AVERROR_HTTP_FORBIDDEN` (`3436169992` / `-858797304`) during `yt-dlp --download-sections` and automatically fell back to native `yt-dlp` download followed by local FFmpeg trimming (`build_local_trim_ffmpeg_args` / `trim_local_media_with_ffmpeg`).
- **Stream deduplication, UI polish & engine badges (`intclip-engine`, `extension`, `intclip-desktop`)**:
  - Exposed `isMaster` and `variantUrls` from `/qualities` and tracked HTTP redirects via `webRequest.onBeforeRedirect` (`redirectTarget` / `resolvedUrl`) so duplicate HLS Master+Media cards and redirector+target cards (e.g. `get_video` -> `.mp4?stream=1`) merge into a single stream card.
  - Added color-coded `Native` vs `yt-dlp` engine badges, `<optgroup>` dropdown headers, cleaner quality copywriting, and a full-width Trim Clip accordion bar with scissors and chevron icons.
- **Extension popup per-tab state persistence (`extension`)**:
  - Persisted loaded stream qualities, selected quality, and clip trim draft (`clipStart`, `clipEnd`, `clipAccurate`, `clipOpen`) per tab in `chrome.storage.session` across popup close/focus loss while remaining on the same URL, clearing them on tab navigation, reload, or close and pruning stale stream cards/drafts when switching video resources or iframes on the same page.
- **HLS `User-Agent` preservation & header propagation (`intclip-engine`, `intclip-hls`, `extension`)**:
  - Stopped overwriting browser `User-Agent` with `HLS-Parallel-Downloader/1.1` in `fetch_playlist()` and updated `intclip-hls` default `User-Agent` to a standard browser UA with safe cross-origin `User-Agent`-only fallback (keeping cookies/referer/origin strictly origin-scoped).
  - Forwarded `browserHeadersByOrigin` into HLS thumbnail previews (`preview_with_ffmpeg_and_headers`) and ignored `OPTIONS` CORS preflights in `extension/background.js` `onBeforeSendHeaders`.
- **Extensionless HLS MIME routing, signed query-token inheritance, cross-CDN headers & `401` rate-limit recovery (`intclip-hls`, `intclip-engine`, `extension`)**:
  - Preserved explicit `sourceType: "hls"` routing for MIME-detected (`application/vnd.apple.mpegurl`) non-`.m3u8` manifests and exposed parent-query-inherited `variantUrls` in `inspect_hls_text` for master/media popup deduplication.
  - Added parent-to-child query-token inheritance (`with_inherited_query`, immediate activation via `inherited_query_used`, and fast-fail on untokenized `401`/`403`) across child playlists, `#EXT-X-MAP` init segments, media segments, subtitles, and preview probes while keeping `manifest_checksum` computed on raw URIs.
  - Propagated only non-credential headers (`Referer`, `Origin`, `User-Agent`) from playlist origins to rotating CDN segment origins (`headers_for_hls_request`, never leaking `Cookie`/`Authorization`), pinned active stream origins against LRU eviction in `extension/background.js`, and raised `browser_headers` origin intake to 32 in `intclip-engine`.
  - Surfaced sanitized `X-Auth-Reason` diagnostics on HTTP rejections without leaking source URLs and handled `401`/`403` rate-limit/burst responses (`Retry-After` or rate-limit `X-Auth-Reason`) via `HostRateController` adaptive backoff.

### Changed
- Aligned version `0.3.4` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, UI fallback labels, and `website/index.html`.
- Documented HLS stream detection, header scoping, and resiliency mechanisms in `docs/ARCHITECTURE.md` and added external standalone `text/vtt` subtitle capture to `docs/BACKLOG.md`.

## [0.3.3] - 2026-12-31

### Fixed
- **Hidden / private YouTube playlist entries (`intclip-engine`, `intclip-desktop`)**:
  - Flagged hidden YouTube playlist entries (`title: null` with no duration/author/views or `availability: "private" | "needs_auth"`) as `unavailable: true` without skipping them from the picker, skipping dead `404` thumbnail fetches.
  - Displayed an **`Unavailable / Private`** badge on those items in **Select videos** and defaulted initial selection to playable entries only (while still allowing manual selection).
- **Desktop status bar message color (`intclip-desktop`)**:
  - Added `#message.ok` / `#message.info` styling so positive feedback such as `Queued X playlist downloads.` and `Queued X downloads.` renders in green instead of error red.
- **Browser extension footer (`extension`)**:
  - Removed the idle `"Ready to download"` / `"Ready"` footer label while keeping `#footerStatus` active for errors and action feedback.

### Changed
- Aligned version `0.3.3` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, UI fallback labels, and `website/index.html`.

## [0.3.2] - 2026-12-31

### Added
- **Custom Playlist Video Picker (`intclip-desktop`)**:
  - Defaults to selecting all loaded playlist entries with a compact summary bar and a **Select videos** / **Hide videos** toggle.
  - Added a **Selected (N)** filter toggle, **Select range** input (`1-5, 8, 12-15`), Shift+Click range selection, highlighted selected rows, and smart **Load more** selection inheritance.

### Fixed
- **Playlist duration crash (`intclip-desktop`)**: Fixed `ReferenceError: formatClipTime is not defined` in `renderPlaylistEntries()` by using the existing `formatDuration()` helper.
- **Playlist pagination & slow inspection timeouts (`intclip-engine`, `intclip-desktop`)**:
  - Stopped `Load more` from looping when sites report a higher `playlist_count` than playable entries (e.g., omitted deleted/private videos), and added a frontend guard when append returns no new entries.
  - Increased desktop IPC request timeouts for slow inspections (`120s` for `/playlist`, `60s` for `/qualities`, `30s` default) with cleaner timeout error messages.
- **Batch URLs HLS routing (`intclip-engine`, `intclip-hls`, `intclip-desktop`)**:
  - Preserved explicit `sourceType: "hls"` when shared batch height presets (`web-h1080`, `web-h720`, etc.) are used, added HLS height-cap variant selection and single media-playlist compatibility, and stopped falling back non-`.m3u8` batch URLs to `"hls"` when `yt-dlp` is missing.
- **Extension clip drawer (`extension`)**:
  - Attached global `pointerup` / `pointercancel` / `blur` listeners so `clipDragging` cannot get stuck `true`.
  - Immediately rebuilt the clip drawer when **`Now`** discovers video duration for the first time so the range slider appears without requiring a manual refresh.
- **Partial cache cleanup (`intclip-engine`)**: Reset saved progress, downloaded bytes, segment counts, and elapsed time for both `paused` and `error` jobs when **Clear partial cache** removes their partial directories.

### Changed
- Aligned version `0.3.2` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, UI fallback labels, and `website/index.html`.
- Documented seamless in-app update options in `docs/BACKLOG.md`.

## [0.3.1] - 2026-12-31

### Fixed
- **Multi-download HLS rate-limiting (`intclip-hls`, `intclip-engine`)**:
  - Added a shared per-host `HostRateController` with AIMD adaptive concurrency backoff, `Retry-After` header support, wave deduplication, and shared cooldowns across concurrent HLS jobs targeting the same CDN/domain so parallel downloads no longer fail prematurely with `HTTP 429`.
  - Extended rate-limit retry budgets (`429` and `503` with `Retry-After`) for both segment and playlist requests while keeping standard non-rate-limit retry behavior intact.
- **Resume failed downloads on Retry (`intclip-engine`)**:
  - Preserved `.partial/<job_id>/` checkpoints, filenames, and progress when retrying failed (`error`) jobs so HLS downloads resume from the failed/remaining segments and `yt-dlp` downloads continue from `.part` files instead of restarting from 0%.
  - Cancelled retries and explicit fresh retries (`{"fresh": true}`) continue to clear partial state cleanly.
- **Multi-download web / YouTube playlist resilience (`intclip-engine`)**:
  - Added per-host launch stagger (`1.5s`), automatic `--concurrent-fragments` scaling across concurrent jobs on the same host, `--retries` / `--fragment-retries` / `--extractor-retries` / `--retry-sleep` backoff flags, and automatic re-extraction retries on transient `HTTP 403`/`429` failures.

### Changed
- Improved the companion browser extension clip-trim drawer with a dual-thumb range slider, current video timestamp capture (`Now` buttons), Fast/Exact mode toggle, and incremental DOM updates for stream and job cards to prevent flicker.
- Aligned version `0.3.1` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, UI fallback labels, and `website/index.html`.

## [0.3.0] - 2026-12-28

### Added
- **Pause & Resume with cross-restart checkpoints (`intclip-core`, `intclip-hls`, `intclip-engine`, UI)**:
  - `Paused` job status with `POST /jobs/:id/pause` and `POST /jobs/:id/resume`, freeing FIFO queue slots immediately on pause and supporting bulk Pause/Resume in the desktop UI.
  - Resumable `.partial/<job_id>/` checkpoints (HLS `checkpoint.json` + manifest fingerprint validation + segment skip; `yt-dlp --continue` with `-P temp:<partial_dir>`), automatic cleanup on completion/cancel/delete, and partial cache management under **Settings → Downloads**.
  - Browser-session headers remain strictly memory-only and never leak to disk or API responses.
- **Video Clip Trimming (`intclip-core`, `intclip-hls`, `intclip-engine`, UI, `extension`)**:
  - Optional `clipStartSeconds`, `clipEndSeconds`, and `clipAccurate` options with `#EXTINF` segment-level pruning (downloading only overlapping segments + init/audio) and `yt-dlp --download-sections` / `--force-keyframes-at-cuts`.
  - Fast `-c copy` by default with optional accurate re-encode, live clip duration summary, FFmpeg availability warning, and `{clip}` smart filename template token.
- **Subtitle Support (`intclip-core`, `intclip-hls`, `intclip-engine`, UI)**:
  - Inspects HLS `#EXT-X-MEDIA:TYPE=SUBTITLES` WebVTT renditions and `yt-dlp` manual/auto captions.
  - Supports `sidecar-srt`, `sidecar-vtt`, and `embed-mp4` (`mov_text` with ISO 639-2 language metadata), automatically skipping subtitles for audio-only M4A/MP3 outputs.
- **Playlist & Multi-Video Picker (`intclip-engine`, `intclip-desktop`)**:
  - `POST /playlist` endpoint using `yt-dlp --flat-playlist --dump-single-json` with default 100-entry cap, `Load more` pagination, and fail-closed proxy enforcement.
  - **Playlist** tab in the desktop **Add download** dialog with checklist selection, **Select all / None**, title filter, lazy proxy-aware thumbnails, and shared quality/subtitle/network/workers preset queuing into the FIFO scheduler.
- **In-App Proxy Configuration UI (`intclip-engine`, `intclip-desktop`)**:
  - Non-secret `proxyUrl` (`http://`, `https://`, `socks5://`, `socks5h://`) stored in `settings.json`, rejecting embedded `user:pass@` URLs.
  - Optional proxy credentials stored strictly in **Windows Credential Manager** (`IntClip/ProxyAuth`), synced in-memory via token-only `POST /proxy-auth`, with read-only `HLS_PROXY_URL` environment override and live **Test proxy & Check IP** verification.
- **Quick Capture UX (`intclip-desktop`)**:
  - Window-wide Drag & Drop URL overlay (single URL auto-fetches; playlist URL opens Playlist picker; multi-line drops prefill Batch URLs).
  - Opt-in clipboard watcher (`watchClipboard: false` by default) displaying a non-intrusive bottom-right **Add / Dismiss** banner without auto-queuing.
  - Keyboard shortcuts (`Ctrl+N`, `Ctrl+F`, `Ctrl+,`, `Space`/`Enter`, `Delete`, `Esc`) skipped inside inputs and native buttons.
- **Automated Release Notes (`.github/workflows/release.yml`)**:
  - Extracts the matching version section from `CHANGELOG.md` into `dist/RELEASE_NOTES.md` when publishing tagged GitHub Releases.

### Changed
- Aligned version `0.3.0` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, and UI fallback labels.
- Custom frameless dark titlebar and `#23293a` DWM window border matching the landing page palette.
- Destroys the `"main"` WebView2 window when minimized/closed to the system tray (and skips creating it on `--autostart` when `minimizeToTray` is enabled), releasing `WebView2 Manager` memory while keeping `intclip-engine` and tray/toast notifications running.
- Buffered 4 MB HLS segment joining with live `Merging` / `Remuxing` progress phases and cancellable FFmpeg remuxing.

### Fixed
- Prevented duplicate desktop windows and tray icons via a Windows single-instance named mutex and activation event.
- Normalized BMP/image-disguised HLS segments before FFmpeg remuxing to avoid `Could not find tag for codec bmp in stream #0`.
- Fixed Windows **Show in folder** on paths containing spaces or Unicode via `SHOpenFolderAndSelectItems`.
- Removed extension popup card hover shift glitch.

## [0.2.0] - 2026-12-21

### Added
- **In-app FFmpeg installer (`intclip-desktop`, `intclip-engine`)**:
  - One-click `install_ffmpeg` command downloading Windows x64 essentials ZIP via the 4-connection parallel HTTP Range downloader and extracting only `ffmpeg.exe` and `ffprobe.exe` into `<data_dir>/bin/`.
  - `ffmpegSource` (`"env"` | `"managed"` | `"path"` | `"missing"`) reported by `GET /health` and `--ffmpeg-location` forwarding to `yt-dlp`.
  - Unified first-run **Setup Media Tools** onboarding covering required FFmpeg and optional `yt-dlp`, plus live install progress, speed, and ETA under **Settings → Engine & Tools**.
- **Download queue, speed limit & 1-click retry (`intclip-core`, `intclip-hls`, `intclip-engine`, UI)**:
  - FIFO queue scheduler enforcing configurable `maxConcurrentJobs` (`1–6`, default `2`) with `Queued` status pills.
  - Per-download bandwidth cap (`speedLimitKBps`, `0` = unlimited) via token-bucket throttling in `intclip-hls` and `--limit-rate` in `yt-dlp`.
  - `POST /jobs/:id/retry` endpoint and Retry actions on rows, Details sidebar, and bulk bar, with privacy-preserving cross-restart metadata for regular jobs (browser-session headers remain strictly memory-only and `sourceUrl` is never exposed in API responses or logs).
- **System tray, background mode & Windows notifications (`intclip-desktop`)**:
  - Tauri v2 system tray icon with **Open IntClip**, live active/queued download summary, and clean **Quit** shutting down `intclip-engine.exe` with zero orphaned processes.
  - Opt-in **Minimize to tray on close** (default `false`) and optional **Start with Windows** setting.
  - Native Windows WinRT toast notifications on download completion or failure when backgrounded/unfocused, opening and highlighting the target job on click.
- **Audio-only export, batch URLs & smart naming (`intclip-engine`, `intclip-hls`, UI, `extension`)**:
  - **Audio only (M4A)** lossless copy/remux and **Audio only (MP3)** transcode options in both desktop and extension UIs.
  - **Single URL | Batch URLs** mode toggle in the desktop **Add download** dialog with shared preset and **Queue all**.
  - Automatic collision-safe deduplication (`video (1).mp4`, `video (2).mp4`, ...) and filename template selector (`{title}`, `{title} [{quality}]`) under **Settings → Downloads**.
- **Repository & extension polish**:
  - Generated PNG extension icons (`16x16`, `32x32`, `48x48`, `128x128`) and wired `icons`, `default_icon`, and `homepage_url` in `extension/manifest.json`.
  - GitHub Issue Forms (`bug_report.yml`, `feature_request.yml`, `config.yml`), `PULL_REQUEST_TEMPLATE.md`, and Dependabot configuration (`.github/dependabot.yml`).
  - `SECURITY.md` and `CHANGELOG.md`.

### Changed
- Aligned version `0.2.0` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, and `extension/manifest.json`.
- Updated `README.md`, `docs/DEPLOYMENT.md`, `docs/ARCHITECTURE.md`, and redesigned the interactive GitHub Pages landing page (`website/`) with live Desktop, Extension, and Settings demos, plus consistent SVG icons across the desktop app, extension, and website.

### Fixed
- Chromium MV3 extension auth (`401 Authentication required`) by accepting `X-IntClip-Client: extension` when token enforcement and ID allowlisting are unset (with strict web `Origin`/`Referer`/`Sec-Fetch-Site` rejections), switching extension SSE from `EventSource` to streaming `fetch("/events")`, and fetching history thumbnails via authenticated blob URLs.
- Prevented false-positive and flickering `"YouTube" / "www.google.com"` video cards on non-video pages in the extension.
- Used live YouTube/page titles and `yt-dlp` titles instead of stale `<meta property="og:title">` values after SPA navigation.
- Replaced the broken PowerShell 5.1 `Register-ObjectEvent` toast script with native WinRT `ToastNotificationManager` calls via the `windows` crate so Windows toast notifications appear reliably and handle click activation.
- Fixed vertical scrolling in the Desktop Details sidebar when metadata overflows (`.details-scroll > * { flex-shrink: 0; }`).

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

[Unreleased]: https://github.com/ichsnn/IntClip/compare/v0.4.0-rc.1...HEAD
[0.4.0-rc.1]: https://github.com/ichsnn/IntClip/compare/v0.3.4...v0.4.0-rc.1
[0.3.4]: https://github.com/ichsnn/IntClip/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/ichsnn/IntClip/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/ichsnn/IntClip/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/ichsnn/IntClip/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/ichsnn/IntClip/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ichsnn/IntClip/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ichsnn/IntClip/releases/tag/v0.1.0
