# IntClip v0.4.0 Roadmap

- **Status**: Draft (Pending Design Lock)
- **Target Version**: `v0.4.0` (Desktop + Engine) & Mobile Track — Android First, iOS-Ready (`v0.4.0-android-alpha` / `v0.5.0`)
- **Theme**: *Download Organization, Media Power, Seamless Updates & Mobile Foundation*
- **Baseline**: `v0.3.4`

## Proposed Design Decisions

| Topic | Decision |
| --- | --- |
| **Release Scope** | Ship Desktop & Engine milestones **M1 -> M5** as `v0.4.0` on GitHub Releases (including refactoring `intclip-engine` into a reusable library crate as the Android foundation). Run **M6 (Mobile Track — Android First, iOS-Ready)** without blocking the desktop `v0.4.0` tag (shippable as an initial GitHub Releases APK alpha or `v0.5.0`). |
| **Download Grouping & Duplicate Detection (M1)** | Backward-compatible optional fields (`groupId`, `groupTitle`, `groupSource`, `groupIndex`) on job records and `POST /download`; automatic grouping for Playlist & Batch queues plus manual bulk/single grouping; collapsible group rows (strict CSP, persisted collapse state, Flat/Grouped view toggle); opt-in `<output_dir>/<group_title>/` subfolder saving; local normalized URL hash for duplicate warnings without exposing `sourceUrl` in public responses or logs. |
| **Queue Priority & Output Folder (M2)** | Extend `FifoQueue` (`crates/intclip-core/src/lib.rs`) with move-to-front and arbitrary queue reordering (`POST /jobs/:id/move-top`, `POST /queue/reorder`); add optional per-download `outputDir` override in Single/Batch/Playlist dialogs plus simple auto-routing rules (e.g., audio-only subfolder); optional stretch for global speed cap and post-queue actions (Notify / Sleep / Shutdown). |
| **Multi-Audio & Post-Download FFmpeg Actions (M3)** | Expose HLS `AudioRendition` tracks (`crates/intclip-hls/src/lib.rs`) and `yt-dlp` audio tracks in `POST /qualities` for single or multi-track MP4 muxing; add local post-processing on completed downloads (Extract Audio M4A/MP3, Quick Re-trim / GIF-WebP clip export, Embed Metadata/Chapters/Cover Art) without re-downloading; optional stretch for `#EXT-X-BYTERANGE` and direct multi-connection HTTP Range media downloads. |
| **Seamless In-App Update & Auto-Update `yt-dlp` (M4)** | Passive/silent NSIS upgrade (`/P` or `/S`) that waits for the exiting `intclip-desktop.exe` PID and relaunches automatically in Installed mode (matching Portable mode's in-place UX); daily throttled check + opt-in auto-update for managed `yt-dlp` respecting fail-closed proxy routing. |
| **Engine Library Refactor & Cross-Mobile Architecture (M5–M6)** | Extract core engine orchestration from `crates/intclip-engine/src/main.rs` into an embeddable library crate (`intclip-engine` lib) with clean platform traits (`SecretStore`, `MediaStorage`, `MuxerBackend`, `BackgroundHost`) so Android and future iOS share the exact same Rust core in-process. Chosen mobile shell: **Tauri v2 Mobile (WebView + Rust: `tauri android` first, `tauri ios` later)** to maximize reuse of IntClip's existing Tauri v2 + dark-first HTML/CSS/JS frontend and ship faster across Android and future iOS, isolating OS-specific features inside thin Kotlin/Swift Tauri plugins. Because M5 decouples `intclip-engine` into a reusable library crate, moving to **Flutter + `flutter_rust_bridge`** (zero WebView) or Native Kotlin/SwiftUI (`UniFFI`) later stays cleanly possible without rewriting the Rust core. Alongside Share Sheet capture, add a **Built-in Privacy-First Media Browser** (isolated native WebView with zero Tauri IPC access, built-in Anti-Tracking & Anti-Ads Shields using local `EasyList` + `EasyPrivacy` filtering via pure-Rust engine / `WKContentRuleList`, cosmetic ad hiding, pop-up & ad-redirect blocking, ephemeral/no-3rd-party-cookie sessions, disabled WebView telemetry/Safe Browsing, URL tracking-param stripping, WebRTC IP-leak guard, and fail-closed WebView proxy), which also enables HLS/direct stream detection on iOS without `yt-dlp`. Account for iOS constraints upfront: no `fork`/`exec` subprocesses and no runtime binary downloads on iOS—pure-Rust HLS/Direct HTTP + in-process muxing (`AVFoundation` or statically linked FFmpeg `libav*`) keep the core portable to iOS. |
| **Distribution Policy (No Store Publishing)** | Keep browser extension store publishing (**Chrome Web Store**, **Microsoft Edge Add-ons**, `website/privacy.html`), **Google Play Store**, and **Apple App Store** publishing explicitly deferred. Distribute Windows Installer/Portable ZIP, Extension ZIP, and signed Android APKs (`arm64-v8a` + universal) directly via **GitHub Releases** with `SHA256SUMS.txt` (and future iOS via TestFlight / signed IPA / sideloading when ready). |

## Non-Negotiable Project Invariants

Every change in `v0.4.0` and the Android mobile track must preserve these core guarantees:

- **Authorized, unencrypted media only**: No DRM, encryption (`EXT-X-KEY`), authentication, paywall, or anti-bot bypass.
- **Fail-closed proxy routing**: Never fall back silently to direct networking when proxy mode is selected or proxy configuration is invalid/missing. Proxy credentials must never enter `settings.json`, job JSON, extension storage, API responses, or logs—store secrets strictly in **Windows Credential Manager** (desktop), **Android Keystore** (Android), **iOS Keychain** (iOS), or process memory.
- **Loopback-only local API**: Keep `intclip-engine` bound strictly to `127.0.0.1` on desktop, enforce `X-IntClip-Token` + scoped extension origins (no wildcard CORS `*`), and never log secrets or source URLs.
- **Strict WebView CSP & Browser Isolation**: No inline `<script>`, no inline `style=""`, and no `.style.` assignments in IntClip's own Tauri UI WebView; strictly isolate any mobile in-app browsing WebView in a separate instance with **zero Tauri IPC / engine-token access**, zero telemetry, and fail-closed proxy enforcement.
- **Non-destructive defaults**: Clearing history, ungrouping, or uninstalling never deletes downloaded media files unless explicitly opted in.
- **Storage mode & platform compliance**: Respect Installed (`%APPDATA%\IntClip`) and Portable (`.\data\`) storage modes with read-only fallback on Windows, Scoped Storage / `MediaStore` on Android, and iOS App Sandbox / Files & Photos export on iOS.

## Milestone Overview

| Milestone | Priority | Focus | Primary Areas |
| --- | --- | --- | --- |
| **1. Download List Grouping & Duplicate Detection** | P0 | Auto/manual groups, collapsible UI, subfolders & dedup | `intclip-core`, `intclip-engine`, `intclip-desktop` |
| **2. Queue Priority & Per-Download Folder** | P0 | Reordering, Move to top & output folder routing | `intclip-core`, `intclip-engine`, `intclip-desktop` |
| **3. Multi-Audio & Post-Download FFmpeg Actions** | P1 | Audio track selection, local extract/re-trim & cover art | `intclip-hls`, `intclip-engine`, `intclip-desktop` |
| **4. Seamless In-App Update & Auto-Update `yt-dlp`** | P1 | Silent/passive NSIS upgrade & managed `yt-dlp` updates | `intclip-desktop`, `intclip-engine` |
| **5. Engine Library Refactor & Desktop `v0.4.0` Release** | P1 | Extract `intclip-engine` lib + platform traits, docs & tag | `intclip-engine`, docs, CI/release |
| **6. IntClip Mobile — Android First (iOS-Ready)** | P1 | Tauri v2 Mobile (WebView + Rust), Android MVP -> parity, iOS-ready | `intclip-core`, `intclip-hls`, `intclip-engine` lib, Tauri mobile plugins |

---

## Milestone 1: Download List Grouping, Subfolders & Duplicate Detection (P0)

Organize playlist, batch, and related standalone downloads into collapsible groups and prevent accidental duplicate downloads.

### Scope & Design
- **Engine metadata & persistence** (`crates/intclip-engine/src/main.rs`):
  - Extend `DownloadParams`, `POST /download`, and persisted `.jobs/<id>.json` records with optional, backward-compatible `groupId`, `groupTitle`, `groupSource` (`"playlist"` | `"batch"` | `"manual"`), and `groupIndex` fields, exposed via `public_job` without leaking `sourceUrl` or headers.
  - Add `PATCH /jobs/group` to assign, move, rename, or clear groups across one or more job IDs non-destructively.
  - Compute a local normalized URL hash on queued/completed jobs to detect duplicates across single, batch, and playlist submissions without exposing `sourceUrl` in API responses.
- **Optional subfolder output** (`crates/intclip-core/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Support an opt-in option (dialog checkbox or **Settings → Downloads** toggle) to save grouped items into `<output_dir>/<group_title>/` using existing filename sanitization and `unique_output_path` collision handling.
- **Desktop UI** (`crates/intclip-desktop/frontend/app.js`, `index.html`, `styles.css`):
  - Automatically attach `groupId` / `groupTitle` (defaulting to `playlistState.title`, editable before queuing) in `submitPlaylistDownloads` and optionally in `submitBatchDownloads` / Single URL.
  - Render collapsible group header rows in `renderJobs` (strict CSP compliant: zero inline styles/handlers) showing group title, item count, aggregate status summary, combined progress bar while active, and total size.
  - Add bulk **Group selected… / Ungroup**, Details sidebar group assignment, group-level **Pause / Resume all**, **Rename / Ungroup**, **Open folder**, and **Delete group** (preserving non-destructive file defaults), plus a **Grouped / Flat** view toggle and auto-expand on search/filter matches.
  - Prompt **Skip duplicates** vs. **Download anyway** when matching normalized URL hashes are detected.

### Verification Checklist
- [x] Unit tests for `groupId` / `groupTitle` persistence, `PATCH /jobs/group` mutations, and backward-compatible loading of legacy `.jobs/<id>.json` files.
- [x] Unit tests for normalized URL duplicate detection confirming `sourceUrl` remains omitted from `public_job` and logs.
- [x] Verify `<output_dir>/<group_title>/` subfolder sanitization and collision-safe naming in both Installed and Portable modes.
- [x] Verify collapsible group UI, search auto-expand, and bulk grouping comply strictly with WebView CSP.

---

## Milestone 2: Queue Priority, Reordering & Per-Download Output Folder (P0)

Let users prioritize urgent downloads ahead of large queues and control where individual downloads are saved.

### Scope & Design
- **Priority queue & reordering** (`crates/intclip-core/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Extend `FifoQueue` with move-to-front and arbitrary pending-order rearrangement while preserving single-active-run guarantees per job ID.
  - Add `POST /jobs/:id/move-top` and `POST /queue/reorder` endpoints and emit SSE updates when queue order changes.
- **Per-download output folder & smart routing** (`crates/intclip-engine/src/main.rs`, `crates/intclip-desktop/frontend/`):
  - Add an optional `outputDir` field on `DownloadParams` / `POST /download` with a folder picker in **Add download** (Single / Batch / Playlist).
  - Add lightweight auto-routing rules in **Settings → Downloads** (e.g., route audio-only M4A/MP3 outputs to a dedicated subfolder).
- **Optional stretch**:
  - Global bandwidth cap across all active downloads alongside per-download `speedLimitKBps`.
  - Post-queue action selector when all active downloads finish (**Notify only** / **Sleep** / **Shutdown**).

### Verification Checklist
- [ ] Unit tests for `FifoQueue` move-to-top and reorder operations under concurrent slot limits.
- [ ] Verify `POST /download` `outputDir` override respects sanitization and falls back cleanly when unset.
- [ ] Verify drag-and-drop / **Move to top** queue controls update live SSE state without disrupting active downloads.

---

## Milestone 3: Multi-Audio Track Selection & Post-Download FFmpeg Actions (P1)

Unlock multi-language audio tracks and local post-processing on completed downloads without re-downloading.

### Scope & Design
- **Multi-audio track selection** (`crates/intclip-hls/src/lib.rs`, `crates/intclip-engine/src/web.rs`, `crates/intclip-engine/src/main.rs`):
  - Surface parsed HLS `AudioRendition` entries (replacing the single `default_audio_for_quality` limitation) and `yt-dlp` audio tracks in `POST /qualities`.
  - Allow selecting a specific audio track or muxing multiple selected audio tracks with language metadata into MP4.
- **Post-download FFmpeg actions (local, no re-download)** (`crates/intclip-engine/src/main.rs`, `crates/intclip-desktop/frontend/`):
  - Add local post-processing actions on completed jobs in the Details sidebar / row actions:
    - **Extract Audio (M4A / MP3)** directly from a completed video file.
    - **Quick Re-trim / Export Clip** (including optional short **GIF / WebP** clip export).
  - Optional **Embed metadata, chapters & cover art** (`--embed-thumbnail` / `--embed-chapters` for `yt-dlp` and FFmpeg metadata/attached-pic muxing for MP4/M4A/MP3).
- **Optional stretch**:
  - Support unencrypted HLS `#EXT-X-BYTERANGE` playlists (fixture already present at `fixtures/hls/byterange.m3u8`).
  - Support direct HTTP/HTTPS media downloads via parallel HTTP Range connections.

### Verification Checklist
- [ ] Unit and integration tests for multi-audio `AudioRendition` selection and MP4 multi-track muxing verified via `ffprobe`.
- [ ] Integration tests verifying local **Extract Audio** and **Quick Re-trim** produce valid outputs without network requests.
- [ ] Verify cover art / metadata embedding skips cleanly when FFmpeg is unavailable and surfaces clear UI guidance.

---

## Milestone 4: Seamless In-App Update & Auto-Update `yt-dlp` (P1)

Eliminate manual uninstall/reinstall prompts on Windows updates and keep `yt-dlp` extractors fresh automatically.

### Scope & Design
- **Seamless Windows Installed-mode upgrade** (`crates/intclip-desktop/src/main.rs`):
  - Update `install_app_update` so Installed mode (`currentUser` NSIS bundle) runs a passive/silent NSIS upgrade (`/P` or `/S`), waits for the exiting `intclip-desktop.exe` PID, and relaunches automatically—matching Portable mode's in-place update flow while keeping Windows *Installed Apps* registry version in sync.
- **Managed `yt-dlp` update check & opt-in auto-update** (`crates/intclip-desktop/src/main.rs`, `crates/intclip-desktop/frontend/`):
  - Add a throttled (e.g., daily) release tag check for managed `yt-dlp` (`install_ytdlp`) and an opt-in **Auto-update `yt-dlp`** toggle under **Settings → Engine & Tools**, honoring active fail-closed proxy routing.

### Verification Checklist
- [ ] Verify Installed-mode update waits for PID exit, completes `/P` or `/S` upgrade without manual wizard steps, and relaunches `intclip-desktop.exe`.
- [ ] Verify Portable-mode in-place update continues to swap `intclip-desktop.exe` and `intclip-engine.exe` cleanly.
- [ ] Verify `yt-dlp` update checks respect throttle interval and fail-closed proxy rules.

---

## Milestone 5: Engine Library Refactor & Desktop `v0.4.0` Release (P1)

Decouple the engine core from its desktop CLI/HTTP entrypoint so Android can embed it in-process, and ship Desktop `v0.4.0`.

### Scope & Design
- **Engine library crate refactor** (`crates/intclip-engine/src/lib.rs`, `crates/intclip-engine/src/main.rs`):
  - Extract job state, `FifoQueue` orchestration, checkpointing, and download execution into `intclip-engine` library modules while keeping `intclip-engine` binary as a thin loopback HTTP/SSE server for desktop and extension clients.
  - Define cross-platform trait boundaries (`SecretStore`, `MediaStorage`, `MuxerBackend`, `BackgroundHost`) in `intclip-core` / `intclip-engine` lib so Windows desktop, Android, and future iOS share one engine core without OS-specific leaks.
- **Desktop `v0.4.0` release**:
  - Align version `0.4.0` across `Cargo.toml`, `crates/intclip-desktop/Cargo.toml`, `crates/intclip-desktop/tauri.conf.json`, `extension/manifest.json`, and UI fallback strings.
  - Update `CHANGELOG.md`, `README.md`, `docs/ARCHITECTURE.md`, and `docs/DEPLOYMENT.md`.
  - Run full verification (`cargo test --workspace`, `cargo test --manifest-path crates/intclip-desktop/Cargo.toml`, `node --check`, and `scripts/package-windows.ps1`) and cut tag `v0.4.0`.

### Verification Checklist
- [ ] `intclip-engine` exposes an embeddable Rust API with zero behavior regression in the Windows sidecar binary and extension SSE flow.
- [ ] `intclip-core`, `intclip-hls`, and `intclip-engine` lib compile cleanly without Windows-only dependencies leaking outside `cfg(windows)`.
- [ ] All workspace and desktop tests, JS syntax checks, and Windows packaging succeed cleanly.
- [ ] Annotated tag `v0.4.0` published via `.github/workflows/release.yml` with `SHA256SUMS.txt`.

---

## Milestone 6: IntClip Mobile — Android First, iOS-Ready (`v0.4.0-android-alpha` / `v0.5.0`)

Bring IntClip's fast, local, privacy-first downloader to Android using the shared Rust core (`intclip-core`, `intclip-hls`, and the refactored `intclip-engine` library) with direct GitHub Releases APK distribution, while keeping the architecture cleanly portable to iOS.

### Scope & Design
- **Mobile UI shell & Rust integration (Chosen: Tauri v2 Mobile — WebView + Rust)**:
  - Reuse the existing **Tauri v2** stack and lightweight vanilla HTML/CSS/JS frontend (`docs/DESIGN.md`, strict WebView CSP, throttled progress updates, lazy thumbnails) adapted to a mobile-first layout (bottom navigation, touch-friendly cards/groups) for **Android first (`tauri android`)** and **future iOS (`tauri ios`)**.
  - Embed `intclip-engine` lib in-process inside the Tauri Rust backend, isolating OS features in thin Kotlin/Swift Tauri mobile plugins.
  - Keep **Flutter + `flutter_rust_bridge`** as an optional future non-WebView UI upgrade path without rewriting the Rust engine.
- **Android platform integration**:
  - **In-process engine**: Embed `intclip-engine` lib directly inside the Android app process (avoiding fragile background loopback executables under SELinux/`W^X`).
  - **Background execution**: Run active downloads in an Android **Foreground Service** (`foregroundServiceType="dataSync"`) via a thin Kotlin Tauri plugin with live progress notification (speed, percentage, Pause/Cancel).
  - **URL capture (replaces browser extension)**: Register Android **Share Sheet** intent (`ACTION_SEND` for `text/plain`) via a thin Kotlin Tauri plugin / Android Activity handler so **Share → IntClip** opens Add / Playlist / Clip prefilled, plus manual paste / opt-in clipboard detection and the **Built-in Privacy-First Media Browser** below.
  - **Storage & proxy security**: Export completed files via Android **Scoped Storage / `MediaStore`** (`Movies/IntClip`, `Music/IntClip`, `Download/IntClip`) and store optional proxy credentials in **Android Keystore** (via Kotlin Tauri plugin) with fail-closed HTTP/SOCKS5 routing.
- **Built-in Privacy-First Media Browser (Anti-Tracking, Anti-Ads & Stream Sniffer)**:
  - **Scope guardrail**: Lightweight media browser tab (address bar, basic navigation, simple tabs, 1-tap **Burn / Clear Session** button)—not a full daily browser (no account sync, news feed, password manager, or search autocomplete pings).
  - **Strict security isolation**: Runs in a separate native WebView instance with **zero Tauri IPC or engine-token exposure** to untrusted web pages; detected stream URLs and memory-only session headers are handed to `intclip-engine` only on explicit user action.
  - **Stream detection**: Android `WebViewClient.shouldInterceptRequest` (plus lightweight `<video>` hook) and iOS `WKUserScript` (`<video>`/`<source>`, `fetch`/`XHR`, resource entries) detect authorized, unencrypted `.m3u8` / direct media streams (still rejecting DRM / `EXT-X-KEY` / paywall bypass).
  - **Anti-tracking & Anti-ads controls (Shields — local, zero telemetry)**:
    - **Network ad & tracker blocking**: Block ad servers, trackers, and analytics domains locally using bundled `EasyList` + `EasyPrivacy` / mobile filter lists powered by a pure-Rust filter engine (e.g., `adblock-rust`) inside Android `shouldInterceptRequest` and compiled native `WKContentRuleList` on iOS (zero cloud lookup).
    - **Cosmetic ad hiding**: Hide leftover banner slots, sticky mobile ads, and ad overlays via local CSS cosmetic rules (`css-display-none` / injected stylesheet).
    - **Pop-up & ad-redirect blocking**: Block unwanted pop-ups, fake-play pop-unders, and ad redirects to external schemes (`intent://`, `market://`, unknown deep links) via Android `onCreateWindow` / `shouldOverrideUrlLoading` and iOS `WKUIDelegate` / `WKNavigationDelegate`.
    - **Shields UX (default ON)**: Show blocked ad/tracker count per page with a per-site Shields toggle (for authorized players that break) and optional local filter-list refresh honoring fail-closed proxy routing.
    - **Ephemeral session by default**: iOS `WKWebsiteDataStore.nonPersistent()`; Android disables third-party cookies (`setAcceptThirdPartyCookies(false)`), disables Google Safe Browsing WebView telemetry (`setSafeBrowsingEnabled(false)`), disables form/autofill/geolocation storage, and auto-wipes cookies, WebStorage, and cache on session exit or 1-tap Burn.
    - **URL & referrer hygiene**: Strip common tracking query params (`utm_*`, `fbclid`, `gclid`, `igshid`, `si`, etc.), blank start page (no search suggestions), HTTPS-upgrade warnings, and minimal referrer policy.
    - **Proxy fail-closed & WebRTC leak guard**: Sync proxy mode to the browser WebView via Android `androidx.webkit.ProxyController` and iOS 17+ `WKWebsiteDataStore.proxyConfigurations` (fail-closed: block browsing instead of leaking real IP if WebView proxy cannot be enforced, e.g., iOS < 17 or unsupported WebView), and block WebRTC local/egress IP leaks.
- **Phased media capability**:
  - **Phase 1 (MVP)**: Pure-Rust parallel HLS (`intclip-hls`) + direct HTTP downloads using Android `MediaMuxer` or bundled native FFmpeg `jniLibs`, pause/resume checkpoints, and fail-closed proxy support.
  - **Phase 2 (Full parity)**: Add web URL & playlist inspection via embedded Python + `yt-dlp` Android runtime, clip trimming, subtitles, and download grouping.
- **iOS expansion readiness (Post-Android)**:
  - **Zero-subprocess core**: Pure-Rust `intclip-hls` + direct HTTP downloader compile cleanly for `aarch64-apple-ios` / `aarch64-apple-ios-sim`. Because iOS forbids spawning CLI subprocesses or downloading runtime binaries, keep remuxing behind `MuxerBackend` (`AVFoundation` via Swift Tauri plugin or statically linked FFmpeg `libav*`) and avoid hard-coupling core flows to external `yt-dlp` executables. The `WKWebView` + `WKUserScript` sniffer + `WKContentRuleList` tracker blocker also lets iOS detect and download authorized unencrypted HLS/direct streams cleanly without needing `yt-dlp`.
  - **iOS native plugin counterparts**: Map the same Tauri mobile plugin boundaries to Swift plugins for **iOS Keychain** (`SecretStore`), **Share Extension + App Groups** (URL capture), **Files / Photos export** (`MediaStorage`), and iOS background transfer APIs (`URLSession` background tasks / `BGProcessingTask`).
  - **Build & distribution**: Requires macOS + Xcode (e.g., GitHub Actions `macos-latest`) and Apple signing (TestFlight / signed IPA sideloading first; App Store review remains deferred).
- **Direct APK distribution**:
  - Build signed release APKs (`arm64-v8a` + universal) via GitHub Actions and publish directly on **GitHub Releases** alongside `SHA256SUMS.txt` (no Play Store release required).

### Verification Checklist
- [ ] `tauri android` builds cleanly with thin Kotlin Tauri plugins and strict WebView CSP compliance on mobile.
- [ ] Verify isolated mobile browser WebView has zero Tauri IPC access, blocks ad and tracker requests locally (`EasyList` + `EasyPrivacy`), hides cosmetic ad banners, blocks unwanted pop-ups / external ad redirects, strips tracking parameters, clears ephemeral session state on Burn/exit, and fails closed when proxy mode cannot be enforced on WebView.
- [ ] Phase 1 MVP downloads unencrypted HLS and direct HTTP media in the background via Foreground Service and saves playable files to `MediaStore`.
- [ ] Proxy credentials round-trip through Android Keystore and proxy mode fails closed when misconfigured or unreachable.
- [ ] Share Sheet (`ACTION_SEND`) reliably captures shared URLs into the Add flow.
- [ ] Rust core crates (`intclip-core`, `intclip-hls`, `intclip-engine` lib) cross-check cleanly for Android and iOS targets without desktop-only dependencies.
- [ ] Signed release APKs (`arm64-v8a` + universal) build reproducibly in CI with `SHA256SUMS.txt`.

---

## Deferred (On Hold) & Later Ideas

### Explicitly On Hold
- **Browser Extension Store Publishing** (**Chrome Web Store**, **Microsoft Edge Add-ons**, and public `website/privacy.html`): Remains deferred; continue distributing `IntClip-extension.zip` via GitHub Releases (`Load unpacked`).
- **Google Play Store & Apple App Store Publishing**: Deferred in favor of direct signed APK distribution on GitHub Releases (and TestFlight / signed IPA when iOS is ready).

### Tracked in `docs/BACKLOG.md` for Later
- **iOS App Build & Packaging (Post-Android)**: Build the shared Tauri v2 Mobile app (`tauri ios`) via Xcode/macOS CI + Swift plugins (`Keychain`, `Share Extension`, `AVFoundation`/`libav*`, `URLSession`/`BGProcessingTask`)
- Visual Clip Scrubber & lightweight in-app preview player
- Export / Import queue & settings (`.json` / `.txt`, excluding proxy credentials)
- Multi-language UI (i18n: EN / ID) & Light / Dark / System themes
- Cross-platform desktop support (Linux & macOS)

---

## Recommended Execution Order

1. **Milestone 1**: Download List Grouping, Subfolders & Duplicate Detection *(foundational job metadata & list UX)*
2. **Milestone 2**: Queue Priority, Reordering & Per-Download Output Folder *(extends `FifoQueue` and `DownloadParams`)*
3. **Milestone 3**: Multi-Audio Track Selection & Post-Download FFmpeg Actions
4. **Milestone 4**: Seamless In-App Update & Auto-Update `yt-dlp`
5. **Milestone 5**: Engine Library Refactor & Desktop `v0.4.0` Release *(ships `v0.4.0` and prepares the in-process engine crate + platform traits for mobile)*
6. **Milestone 6**: IntClip Mobile — Android First, iOS-Ready *(Phase 1 Android MVP -> Phase 2 parity, with clean path to iOS)*
