# IntClip Architecture

This document describes IntClip's Rust-based architecture across the core engine, source adapters, desktop shell, and browser extension.

## Goals and boundaries

- IntClip is a multi-source media downloader. HLS and optional `yt-dlp` web-URL extraction run behind the engine host.
- The browser extension detects candidates, presents options, and renders engine-owned job state.
- The local Rust engine (`intclip-engine`) owns network requests, downloads, persistence, assembly, FFmpeg orchestration, and local API security.
- The system must not bypass DRM, encryption, authentication, or other access controls.

## Runtime components

```mermaid
flowchart LR
  Page[Web page and media requests] -->|webRequest / content| Worker[MV3 background worker]
  Popup[Extension popup] -->|REST + SSE /events| API[Rust engine host 127.0.0.1:8787]
  Desk[Tauri desktop shell] -->|Tauri IPC + X-IntClip-Token / SSE bridge| API
  API --> Core[intclip-core]
  API --> HLS[intclip-hls]
  API --> Web[web module: yt-dlp / HTML .m3u8]
  Core --> Net[Direct route or fail-closed proxy]
  HLS --> FFmpeg[FFmpeg remux / thumbnails]
  Web --> FFmpeg
  FFmpeg --> Files[Downloads folder]
  API --> Jobs[(data/.jobs metadata)]
```

### Cargo workspace & crates

- **`crates/intclip-core`**: generic job lifecycle (including `Paused` transitions), `FifoQueue` with move-to-front/reorder, clip-range & subtitle contracts, smart filename template rendering (`{clip}`), normalized URL hashing, explicit routing context, fail-closed proxy configuration, and `core::platform` cross-platform `Send + Sync` trait boundaries (`SecretStore`, `MediaStorage`, `MuxerBackend`, `BackgroundHost`, `PlatformServices`).
- **`crates/intclip-hls`**: HLS master/media playlist parser (including `TYPE=SUBTITLES` WebVTT renditions), nested-master resolution, `#EXTINF` clip pruning, resumable `.partial/` segment checkpoints, preview extraction, cancellable async segment downloader with bounded workers, per-job token-bucket rate limiting & retries, and FFmpeg MP4/M4A/MP3 remuxing/transcoding with sidecar `.srt`/`.vtt` or `mov_text` subtitle muxing.
- **`crates/intclip-engine`**: embeddable Rust engine library (`engine::Engine`, `EngineLaunchConfig`, `CliFfmpegMuxerBackend`, `direct`, `web`, `postprocess`, and `server`) plus a thin loopback HTTP/1.1 + SSE sidecar binary (`src/main.rs` -> `127.0.0.1:8787`, `.engine.lock`, parent-stdin pipe watcher). In-process callers inject `PlatformServices`, while `server::serve` exposes the local API (`EventHub` SSE `/events`, `FifoQueue`, `.jobs/`, `POST /proxy-auth`, `web.rs`, `postprocess.rs`, and defense-in-depth token/extension-origin checks).
- **`crates/intclip-desktop`**: standalone Tauri v2 desktop app (excluded from root workspace) that spawns and watches `intclip-engine` via parent-stdin pipe, reads `engine-handshake.json` (`token`), syncs Windows Credential Manager (`IntClip/ProxyAuth`) credentials, bridges SSE `/events` to Tauri events, and provides installed/portable storage mode, seamless passive NSIS (`/P /UPDATE`) & portable in-place app updates with automatic relaunch, 24h-throttled media-tool update checks (`tools-update-cache.json`) with opt-in `yt-dlp` auto-update and fail-closed proxy routing (`HLS_PROXY_URL` / `config.json` + Credential Manager), native folder picker, parallel `yt-dlp` & FFmpeg installers, Single/Batch/Playlist modes, Drag & Drop URL capture, opt-in clipboard watcher, keyboard shortcuts, system tray (destroying the WebView2 window while idling in tray) with Start with Windows, and native Windows WinRT toast notifications.
- **`crates/intclip-shields`**: pure-Rust local EasyList/EasyPrivacy network & cosmetic ad/tracker blocker, `WKContentRuleList` compiler, tracking-param stripper, pop-up & external scheme redirect guard, fail-closed WebView proxy policy, WebRTC leak guard, and authorized unencrypted HLS/direct stream sniffer.
- **`crates/intclip-mobile`**: Tauri v2 Mobile app (excluded from root workspace) embedding `intclip-engine` in-process with `PlatformServices`, Share Sheet (`ACTION_SEND`) capture, Android Kotlin plugins (`DownloadForegroundService`, `AndroidKeyStoreManager`, `IsolatedMediaBrowser`, `AndroidMediaMuxer`), iOS Swift plugin blueprint, and a strict-CSP mobile-first frontend.

### Browser extension (`extension/`)

- `background.js` detects media requests per tab and caches candidates in `chrome.storage.session`, plus syncs engine jobs periodically via `chrome.alarms`.
- `content.js` extracts live page/YouTube and video metadata, filtered playback state, and poster previews while avoiding false-positive cards on non-video pages.
- `popup.js` communicates with `http://127.0.0.1:8787` using CORS extension requests (`apiFetch` with `X-IntClip-Client: extension`), subscribes to real-time streaming `fetch("/events")` SSE (with disconnected-only fallback polling), supports audio-only M4A/MP3 selection and live `yt-dlp` titles, validates `yt-dlp` availability for web videos, ticks elapsed time locally for active jobs, and shows compact History cards with authenticated blob-URL FFmpeg thumbnails plus **Play** / **Open folder** actions.

## Engine API

All routes are served on `http://127.0.0.1:8787`.

| Endpoint | Responsibility |
| --- | --- |
| `GET /health` | Runtime identity, version, proxy, `yt-dlp`, FFmpeg (`ffmpegSource`), storage mode, and `apiAuth` |
| `GET /events` | Chunked SSE stream emitting `event: jobs` snapshots and 15s keepalives |
| `GET /settings` / `POST /settings` | Read or update `outputDir`, `maxConcurrentJobs`, `speedLimitKBps`, `filenameTemplate`, `groupSubfolders`, `audioSubfolders`, `audioSubfolderName`, `embedMetadata`, and non-secret `proxyUrl` |
| `POST /proxy-auth` | Token-only endpoint setting/clearing in-memory proxy credentials |
| `POST /partial-cache/clear` | Remove inactive/paused `.partial/` checkpoints |
| `GET /ip-check?proxy=0\|1` | Egress IP check through the selected route |
| `GET /jobs` / `GET /jobs/:id` | List or read job snapshots (omits `sourceUrl`, includes `queuePosition`) |
| `POST /qualities` | Inspect HLS variants, audio tracks (`audioTracks`), subtitles, or web video formats |
| `POST /playlist` | Flat playlist inspection via `yt-dlp` (`offset` / `limit`) |
| `POST /thumbnail` | Extract a preview frame from a short HLS sample or proxy-aware `imageUrl` |
| `POST /download` | Queue a download job (MP4, audio-only M4A/MP3, optional `outputDir` override, clip range, subtitles, `audioTrackIds`, `embedMetadata`, and group metadata) |
| `PATCH /jobs/group` | Assign, move, rename, or ungroup jobs non-destructively |
| `POST /jobs/duplicates` | Check normalized URL hashes against active/completed jobs without exposing `sourceUrl` |
| `POST /jobs/:id/move-top` / `POST /queue/reorder` | Move a queued job to the front or reorder pending queue items and emit SSE updates |
| `POST /jobs/:id/extract-audio` / `POST /jobs/:id/retrim` | Locally extract M4A/MP3 audio or re-trim / export MP4/GIF/WebP clips from completed jobs via FFmpeg without re-downloading |
| `POST /jobs/:id/pause` / `POST /jobs/:id/resume` | Pause an active/queued job or resume from checkpoint |
| `POST /jobs/:id/retry` | Re-queue a failed or cancelled job |
| `POST /jobs/:id/cancel` | Cancel an active or queued job |
| `POST /jobs/:id/play` | Open a completed file with the OS default player |
| `POST /jobs/:id/open-folder` | Reveal a completed file in the OS file manager |
| `GET /jobs/:id/thumbnail` | Serve cached FFmpeg JPEG thumbnail for a completed video job |
| `GET /jobs/:id/file` | Serve a completed MP4, M4A, or MP3 file |
| `DELETE /jobs/:id` | Remove terminal metadata; `?deleteFile=1` also deletes the media file |

## HLS Stream Detection, Header Scoping & Resiliency

- **MIME-first HLS detection & routing**: `extension/background.js` detects HLS playlists via `Content-Type` (`application/vnd.apple.mpegurl` / `mpegurl`) in addition to `.m3u8` URL patterns so extensionless or `.json`-disguised manifests route to Native HLS, and `intclip-engine` preserves explicit `sourceType: "hls"` rather than falling back to `yt-dlp`.
- **Master/variant deduplication**: `inspect_hls_text` exposes both bare and parent-query-inherited `variantUrls` so the extension popup collapses master, video, and audio playlist entries into a single stream card.
- **Disguised unencrypted payload handling**: `detect_segment_payload_offset` handles unencrypted MPEG-TS and fMP4 (`#EXT-X-MAP`, `styp`/`sidx`/`moof`/`moov`) payloads regardless of disguised segment file extensions (e.g., `.jpg`, `.webp`, `.html`, `.js`, `.css`), while `#EXT-X-KEY` encrypted and DRM-protected streams remain strictly rejected.
- **Signed query-token inheritance**: `with_inherited_query` inherits the parent playlist's query string onto bare child playlists, init segments, media segments, subtitles, and preview probes upon `401`/`403` without overwriting existing query parameters. When child playlist resolution already requires inheritance (`inherited_query_used`), segment workers enable inherited queries immediately from segment 0 (zero untokenized startup burst), and untokenized fallback attempts fast-fail on `401`/`403`. `manifest_checksum` hashes raw playlist URIs so pause/resume checkpoints remain valid across token refreshes.
- **Origin-safe cross-CDN header propagation & LRU pinning**: `headers_for_hls_request` propagates only non-credential headers (`Referer`, `Origin`, `User-Agent`) from the playlist origin to rotating CDN segment origins and never leaks `Cookie` or `Authorization` across origins. `extension/background.js` pins active stream origins (`getStreamOrigins` + `evictOriginHeaders`, cap 24, prioritized first in `GET_STREAMS`) and `intclip-engine` parses up to 32 origin entries so rotating segment hosts cannot evict playlist headers.
- **Adaptive rate-limit recovery & `X-Auth-Reason` diagnostics**: `HostRateController` handles `429`, `503 + Retry-After`, and `401`/`403` responses carrying `Retry-After` or rate-limit/burst `X-Auth-Reason` headers by halving concurrency and backing off automatically; non-rate-limit rejections surface sanitized `X-Auth-Reason` diagnostics (max 64 ASCII chars) without leaking source URLs or credentials.

## Local API security

- Binds strictly to `127.0.0.1` and validates loopback `Host`.
- Wildcard CORS (`*`) is removed. Only `chrome-extension://`, `edge-extension://`, and `moz-extension://` origins (optionally restricted via `INTCLIP_ALLOWED_EXTENSION_IDS`) or requests carrying the 256-bit per-session `X-IntClip-Token` from `engine-handshake.json` are accepted.
- Requests lacking both a valid token and extension `Origin` with an `http(s)://` `Referer` or `Sec-Fetch-Site: cross-site|same-site` are rejected with `403`.
- Unauthenticated local callers receive `401` on all endpoints except `GET /health` and `OPTIONS`.
- Set `INTCLIP_REQUIRE_TOKEN=1` to enforce token authentication for every client.

## Design constraints

- Preserve fail-closed proxy behavior; never fall back to direct networking when proxy mode is selected.
- Keep proxy credentials out of extension storage, job metadata, responses, and logs.
- Treat source URLs as sensitive; omit them from public job snapshots.
- Keep job state authoritative in `intclip-engine`.
