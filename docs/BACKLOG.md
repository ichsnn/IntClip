# IntClip Backlog & Future Improvements

Planned improvements and major-update candidates for `v0.4.0+`.

> **Note:** The `v0.4.0` candidates and Android mobile track below have been drafted into [docs/ROADMAP_V0_4_0.md](ROADMAP_V0_4_0.md) (pending design lock). `BACKLOG.md` remains the source for broader future ideas and deferred items. Browser extension store publishing is explicitly on hold (see **Deferred** below).

---

## Major Update Candidates (`v0.4.0`)

### 1. Download List Grouping (Playlists & Custom Groups) + Duplicate Detection

#### Problem
- Every queued item currently renders as an individual flat row in the main download list (`renderJobs` in `crates/intclip-desktop/frontend/app.js`).
- Queuing multiple entries from the **Playlist** tab (`submitPlaylistDownloads`) or **Batch URLs** tab—or downloading several related standalone items (e.g., episodes of a series, course lessons, album tracks)—clutters the list and mixes them with unrelated downloads.
- There is currently no group metadata on jobs (`DownloadParams` / `.jobs/<id>.json` in `crates/intclip-engine/src/main.rs`), no way to collapse or act on related downloads as a single unit, and no warning when re-queuing a URL already present in history or the active queue.

#### Proposed Scope & Design
1. **Automatic grouping for Playlist & Batch downloads**
   - When queuing from **Playlist**, attach a shared `groupId` and `groupTitle` (defaulting to `playlistState.title`, editable in the dialog before queuing) plus optional `groupSource` (`"playlist"` | `"batch"` | `"manual"`) and `groupIndex` to preserve episode/playlist order.
   - Optionally allow setting a group name in **Batch URLs** and choosing an existing or new group in **Single URL**.
2. **Manual / custom grouping for any downloads**
   - From multi-row checkbox selection, add bulk actions to **Group selected…** (create a new group or add to an existing group) and **Ungroup**.
   - Allow assigning, changing, or clearing a job's group from the Details sidebar, and allow renaming or ungrouping a group header non-destructively (keeps jobs and downloaded files untouched).
3. **Collapsible group UI in the download list**
   - Render groups as collapsible parent rows in `renderJobs` (strict CSP compliant: no inline styles/handlers) showing group title, item count, aggregate status summary (e.g., `3/5 completed · 2 downloading`), combined progress bar while active, and total size.
   - Support group-level actions: expand/collapse (persisted locally), select all items in group, **Pause / Resume all**, **Rename / Ungroup**, and **Delete group** (preserving the existing non-destructive default for files on disk).
   - Keep search, status filters, and sort modes predictable: auto-expand groups with matching items during search/filtering, hide groups with zero matches, and optionally offer a **Grouped / Flat** view toggle.
4. **Engine metadata & persistence**
   - Extend `POST /download` (`DownloadParams`) and persisted `.jobs/<id>.json` records with optional, backward-compatible `groupId`, `groupTitle`, `groupSource`, and `groupIndex` fields, exposed through `public_job` (no private URLs or headers added).
   - Add a lightweight engine endpoint (e.g., `PATCH /jobs/group`) to assign, move, rename, or clear groups across one or more job IDs so grouping persists across restarts in both Portable and Installed modes.
5. **Optional subfolder output**
   - Add an opt-in option (checkbox in Playlist/Batch dialog or setting under **Settings → Downloads**) to save grouped downloads into a sanitized subfolder `<output_dir>/<group_title>/` using existing filename sanitization and collision-safe path logic (`crates/intclip-core/src/lib.rs`), enabling a direct **Open folder** action on the group row.
6. **Duplicate detection**
   - Detect when a queued URL (single, batch, or playlist entry) already exists in the active queue or completed history (hashed/normalized locally without leaking `sourceUrl` in public responses) and let the user **Skip duplicates** or **Download anyway**.

---

### 2. Queue Priority, Reordering & Per-Download Output Folder

#### Problem
- `FifoQueue` (`crates/intclip-core/src/lib.rs`) strictly executes queued jobs in insertion order; when a large playlist or batch is queued, users cannot move an urgent download ahead without cancelling others.
- All downloads currently share a single default output folder from `settings.json` with no per-job override or automatic folder routing.

#### Proposed Scope & Design
1. **Queue priority & reordering**
   - Extend `FifoQueue` and engine API (e.g., `POST /jobs/:id/move-top`, `POST /queue/reorder`) so queued jobs can be reordered via drag-and-drop or **Move to top / Download next** row actions.
2. **Per-download output folder & smart routing**
   - Add an optional destination folder selector in **Add download** (Single / Batch / Playlist) that passes `outputDir` to `POST /download`.
   - Optional lightweight auto-routing rules in **Settings → Downloads** (e.g., separate subfolder for Audio-only M4A/MP3 outputs, or per-group subfolders).
3. **Global speed limit & post-queue actions *(optional stretch)***
   - Add an optional global total bandwidth cap alongside per-download `speedLimitKBps`, plus optional post-queue actions when all active jobs finish (Notify only / Sleep / Shutdown).

---

### 3. Multi-Audio Track Selection & Post-Download FFmpeg Actions

#### Problem
- HLS currently selects only the default separate audio rendition (`crates/intclip-hls/src/lib.rs`), limiting dual-audio / multi-language streams.
- Although FFmpeg is already integrated and managed in-app, completed files cannot be post-processed (e.g., extracting audio or re-trimming) without re-downloading.
- Unencrypted HLS `#EXT-X-BYTERANGE` streams and direct multi-connection HTTP media files (`.mp4`/`.mkv`/`.mp3`) are not yet supported natively.

#### Proposed Scope & Design
1. **Multi-audio track selection (HLS & Web)**
   - Surface available audio renditions during `POST /qualities` (language, name, default flag) and let users pick a specific audio track—or mux multiple audio tracks into MP4.
2. **Post-download FFmpeg actions (local, no re-download)**
   - From a completed item's Details sidebar / actions menu:
     - **Extract Audio (M4A / MP3)** directly from an already downloaded video.
     - **Quick Re-trim / Export Clip** (including optional short **GIF / WebP** clip export).
   - Optional **Embed metadata, chapters & cover art** (`--embed-thumbnail` / `--embed-chapters` for `yt-dlp` and FFmpeg metadata/attached-pic muxing for MP4/M4A/MP3).
3. **Expanded native engine support *(optional stretch)***
   - Support unencrypted HLS `#EXT-X-BYTERANGE` playlists (fixture already exists at `fixtures/hls/byterange.m3u8`).
   - Support direct HTTP/HTTPS media downloads via parallel HTTP Range connections (reusing the parallel downloader pattern already used for tool installers).

---

### 4. Seamless In-App Update + Auto-Update `yt-dlp`

#### Problem
- In Installed mode (`currentUser` NSIS bundle in `crates/intclip-desktop/tauri.conf.json`), `install_app_update` (`crates/intclip-desktop/src/main.rs`) currently launches the downloaded `*-setup.exe` without silent/passive flags.
- Tauri v2's default NSIS wizard detects the existing installation and prompts the user to uninstall the previous version and step through the install wizard again on every update.
- By contrast, Portable mode already updates in-place by swapping `intclip-desktop.exe` and `intclip-engine.exe` and relaunching automatically.
- `yt-dlp` extractors break frequently when sites change, requiring users to manually visit Settings and trigger updates.

#### Candidate Solutions
1. **Passive / Silent NSIS upgrade (`/P` or `/S`) + auto-relaunch *(recommended quick win)***
   - Wait for the current `intclip-desktop.exe` PID to exit, run `*-setup.exe /P` (progress-bar only) or `/S` (fully silent), then relaunch `intclip-desktop.exe`.
   - Keeps Windows *Installed Apps* registry version in sync and preserves `%APPDATA%\IntClip` without needing new signing secrets.
2. **In-place binary replacement for Installed mode**
   - Download `IntClip-portable-windows-x64.zip`, replace `intclip-desktop.exe` and `intclip-engine.exe` in `%LOCALAPPDATA%\IntClip` (writable without UAC under `currentUser`), update `DisplayVersion` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\...`, and relaunch.
   - Fastest (~2s) with zero installer UI, though it does not update shortcuts or additional bundle files if introduced later.
3. **Official `tauri-plugin-updater` (Tauri v2)**
   - Generate `latest.json` and minisign `.sig` artifacts in `.github/workflows/release.yml` (requires `TAURI_SIGNING_PRIVATE_KEY` in GitHub Actions Secrets).
   - Provides cryptographic signature verification and built-in passive/quiet NSIS upgrades.
4. **Managed `yt-dlp` update check / auto-update**
   - Check latest `yt-dlp` release tag on startup (throttled, e.g. daily) or offer an opt-in **Auto-update `yt-dlp`** toggle in **Settings → Engine & Tools**, respecting active proxy routing and fail-closed rules.

---

## Mobile Expansion: IntClip Mobile — Android First, iOS-Ready (`v0.5.0` / Parallel Track)

### Goal
Bring IntClip's fast, local, privacy-first media downloader experience to **Android** first while keeping the architecture cleanly portable to **iOS**, reusing the existing Rust core (`intclip-core` and `intclip-hls`, which already rely on pure Rust + `rustls` + `tokio` with zero Windows-specific dependencies).

### Architectural Considerations & Key Challenges
1. **Shared Rust core & in-process engine refactor**
   - On mobile, spawning a standalone `intclip-engine` executable over loopback is fragile (Android SELinux / W^X) or prohibited (iOS forbids `fork`/`exec` subprocesses).
   - Refactor shared job state, scheduler (`FifoQueue`), checkpointing, and orchestration out of `crates/intclip-engine/src/main.rs` into a reusable library crate (`intclip-engine` lib) with platform-agnostic traits (`SecretStore`, `MediaStorage`, `MuxerBackend`, `BackgroundHost`) so Android and future iOS embed the exact same engine **in-process**.
2. **Chosen UI shell: Tauri v2 Mobile (WebView + Rust)**
   - Reuse IntClip's existing Tauri v2 + lightweight vanilla HTML/CSS/JS stack (`tauri android` first, `tauri ios` later) for fastest time-to-ship across Desktop, Android, and iOS, isolating OS-specific features in thin Kotlin/Swift Tauri plugins (with throttled progress updates and lazy thumbnails to keep scrolling smooth).
   - Future upgrade path without rewriting Rust core: **Flutter + `flutter_rust_bridge`** (zero WebView, single mobile codebase) or Native Kotlin/Compose + SwiftUI (`UniFFI`), enabled cleanly by the M5 `intclip-engine` library refactor.
3. **Background downloads via Android Foreground Service**
   - Run active downloads inside an Android **Foreground Service** (`foregroundServiceType="dataSync"`) with a live progress notification (speed, percentage, Pause/Cancel actions) so downloads continue reliably when the app is backgrounded or the screen turns off.
4. **Mobile URL capture & privacy-first media browser (replaces browser extension)**
   - **Share Sheet (`ACTION_SEND`)**: Register Android Share Sheet intent for `text/plain` so users can tap **Share → IntClip** from Chrome, Firefox, YouTube, or other apps to open Add / Playlist / Clip prefilled, plus manual paste / opt-in clipboard prompt.
   - **Built-in Privacy-First Media Browser (Anti-Tracking, Anti-Ads & Stream Sniffer)**: Lightweight media browser tab (address bar, basic navigation, simple tabs, 1-tap **Burn / Clear Session**—not a full daily browser) running in a **separate isolated WebView** with **zero Tauri IPC / engine-token access**:
     - Detects authorized unencrypted `.m3u8` / direct media streams via Android `WebViewClient.shouldInterceptRequest` and iOS `WKUserScript`.
     - **Anti-tracking & Anti-ads (Shields — default ON, local, zero telemetry)**:
       - Network blocking via local `EasyList` + `EasyPrivacy` (`adblock-rust` in Android `shouldInterceptRequest`, native `WKContentRuleList` on iOS — zero cloud lookup).
       - Cosmetic CSS hiding for leftover ad banners, sticky ads, and overlays.
       - Pop-up, fake-play pop-under, and external ad-redirect (`intent://` / `market://`) blocking (`onCreateWindow` / `shouldOverrideUrlLoading` on Android; `WKUIDelegate` / `WKNavigationDelegate` on iOS).
       - Per-site Shields toggle + blocked counter, ephemeral session by default (`WKWebsiteDataStore.nonPersistent()`, 3rd-party cookies off, Safe Browsing telemetry off, auto-wipe on exit/Burn), tracking query-param stripping (`utm_*`, `fbclid`, `gclid`, etc.), blank start page, WebRTC IP-leak guard, and fail-closed WebView proxy (`ProxyController` / iOS 17+ `proxyConfigurations`).
5. **Media remuxing (`FFmpeg` / `MediaMuxer`) & `yt-dlp` on Android**
   - Android 10+ blocks executing binaries downloaded into writable app storage (`W^X` / `noexec`); native binaries must be packaged as `jniLibs/<abi>/lib*.so` or linked natively.
   - **Phase 1 (MVP)**: Pure-Rust parallel HLS (`intclip-hls`) + direct HTTP downloads using Android's built-in `MediaMuxer` (or bundled lightweight FFmpeg native libs) for MP4/M4A remuxing, plus pause/resume checkpoints and fail-closed HTTP/SOCKS5 proxy support.
   - **Phase 2 (Full parity)**: Add web URL & playlist extraction via embedded Python + `yt-dlp` Android runtime (e.g., `youtubedl-android` / Chaquopy pattern), clip trimming, subtitles, and download grouping.
6. **Storage, privacy & security parity**
   - Save finished media using Android **Scoped Storage / `MediaStore`** (`Movies/IntClip`, `Music/IntClip`, or `Download/IntClip`) so files appear in Gallery/Files without invasive all-files permissions.
   - Store optional proxy credentials in **Android Keystore** (equivalent to Windows Credential Manager), preserving fail-closed proxy routing, zero telemetry, and authorized/unencrypted-only media invariants.
7. **Direct distribution (No Play Store required initially)**
   - Build signed release APKs (`arm64-v8a` + universal) via GitHub Actions and publish directly on **GitHub Releases** alongside `SHA256SUMS.txt`, with an in-app GitHub Release update checker.
8. **iOS expansion readiness (post-Android)**
   - **Zero-subprocess core**: Because iOS forbids spawning external CLI binaries (`yt-dlp` / `ffmpeg` processes) or downloading executable binaries at runtime, keep pure-Rust HLS/Direct HTTP independent and abstract remuxing behind `MuxerBackend` (`AVFoundation` via Swift plugin or statically linked FFmpeg `libav*`).
   - **iOS plugin mappings**: Map the same Tauri mobile plugin boundaries to matching Swift plugins for **iOS Keychain** (`SecretStore`), **Share Extension + App Groups** (URL capture), **Files / Photos export** (`MediaStorage`), `URLSession` background tasks / `BGProcessingTask` (`BackgroundHost`), and `WKWebView` (`WKUserScript` stream detection + `WKContentRuleList` ad/tracker blocking + `WKUIDelegate`/`WKNavigationDelegate` pop-up/redirect blocking + `WKWebsiteDataStore.nonPersistent()` / iOS 17+ `proxyConfigurations`).
   - **Build & distribution**: Requires macOS + Xcode (e.g., GitHub Actions `macos-latest`) and Apple signing (TestFlight / signed IPA sideloading first; App Store review remains deferred).

---

## Other Future Ideas (Nice-to-Have / Later)

- **External Standalone Subtitle Capture (`text/vtt`) & Extension Subtitle Picker**: Detect standalone `text/vtt` subtitle requests loaded outside HLS `#EXT-X-MEDIA:TYPE=SUBTITLES` manifests and expose subtitle download/embed options in the browser extension popup.
- **Visual Clip Scrubber & Lightweight In-App Preview**: Timeline range slider for `Start`/`End` clip trimming and quick preview inside the Details panel.
- **Export / Import Queue & Settings**: Backup/restore URL lists, presets, and history (excluding proxy credentials) as `.json` / `.txt`.
- **Localization (i18n: EN / ID) & Theme Options**: Consistent English/Indonesian UI & engine error messages, plus Light / Dark / System theme support.
- **Cross-Platform Desktop (Linux & macOS)**: Keychain/Secret Service abstraction for proxy auth, per-OS FFmpeg/`yt-dlp` installers, and CI build matrix (`.AppImage` / `.deb`, `.dmg`).

---

## Deferred (On Hold)

- **Browser Extension Store Publishing (`Chrome Web Store` & `Microsoft Edge Add-ons`)** and public `website/privacy.html`: Explicitly deferred for now; continue distributing `IntClip-extension.zip` via GitHub Releases (`Load unpacked`).
