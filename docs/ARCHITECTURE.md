# IntClip Architecture

This document describes the architecture that exists today and the intended direction for adding more media sources. HLS is the only implemented source adapter at this time.

## Goals and boundaries

- IntClip is a media downloader product, not an HLS-only product.
- The Chrome extension detects candidates, presents source options, and displays engine-owned job state.
- The selected local Node.js or Rust engine owns network requests, downloads, persistence, assembly, and FFmpeg.
- Source-specific parsing belongs behind an engine adapter boundary as more formats are added.
- The system must not bypass DRM, encryption, authentication, or other access controls.

## Runtime components

```mermaid
flowchart LR
  Page[Web page and media requests] -->|webRequest| Worker[MV3 background worker]
  Content[Content script: title, poster, video frame] --> Worker
  Worker -->|session stream cache| Storage[(chrome.storage.session)]
  Worker -->|tracked job IDs and snapshots| Local[(chrome.storage.local)]
  Popup[Popup: streams, downloads, history, settings] -->|messages| Worker
  Popup -->|HTTP on loopback| API[Node.js or Rust engine API]
  API --> Source[Selected media source]
  API --> Proxy[Direct route or configured proxy]
  Source --> API
  Proxy --> Source
  API --> Temp[Temporary segment and track files]
  Temp --> FFmpeg[FFmpeg remux / audio-video assembly]
  FFmpeg --> Files[downloads: completed media]
  API --> Jobs[(downloads/.jobs: job metadata)]
  API -->|job snapshots and file response| Popup
```

### Chrome extension

- `extension/background.js` observes playlist requests and associates candidates with tab IDs. Stream candidates are cached in `chrome.storage.session`; this survives service-worker suspension but is scoped to the browser session.
- The background worker also syncs engine jobs on an alarm. It stores IDs and recent snapshots in `chrome.storage.local`; it does not download media.
- `extension/content.js` reads page/video title, poster, and a current video frame when available. It also reports HTML5 playback state. Playlist detection does not depend on playback.
- `extension/popup.js` renders detected candidates, requests quality and thumbnail data, starts and cancels jobs, polls engine state, shows completion toasts, and separates active downloads from history.
- `extension/popup.html` and `extension/popup.css` define the views and presentation. Settings in the popup choose the worker count and network route.

### Tauri desktop proof of concept

- `crates/intclip-desktop/` provides a manual URL workflow with Tauri and the Windows WebView2 runtime.
- Its Rust commands start and manage the existing `intclip-engine` process; they do not implement a second downloader. The engine owns persistence, networking, HLS work, cancellation, and output files.
- The HTML interface invokes Tauri Rust commands for inspection, download start, cancellation, and history. The interface polls the engine through these commands. On close, the user can cancel jobs and quit or keep the app open while jobs continue.
- Desktop mode does not detect streams from external browser pages. That remains in the Chrome extension.

### Node.js engine

`server.mjs` currently combines the HTTP API, HLS adapter, job manager, proxy routing, and FFmpeg orchestration. It binds to `127.0.0.1:8787`. Job metadata is persisted as JSON under `downloads/.jobs/`; output media is saved under `downloads/`, with temporary segments in the operating system temp directory.

The Cargo workspace contains `intclip-core` (generic job lifecycle and routing contracts), `intclip-hls` (playlist inspection, preview extraction, segment downloads, and remuxing), and `intclip-engine` (loopback HTTP host and job lifecycle). The Rust host implements the extension routes and identifies its runtime/version through `/health`; Phase 3 remains open until extension smoke verification passes. See [`RUST_DESKTOP_MIGRATION_PLAN.md`](RUST_DESKTOP_MIGRATION_PLAN.md) for phase DoD tracking.

The selected engine reads `HLS_PROXY_URL` from its environment. Direct mode bypasses configured proxy environment variables. Proxy mode fails closed when the proxy is missing or unusable. Proxy credentials are not returned by the API or included in public job snapshots. The local metadata currently includes the source URL, so treat `downloads/.jobs/` as potentially sensitive.

## Request flows

### Detection, inspection, and selection

1. The MV3 worker observes media requests for the active browser tabs and saves HLS playlist candidates by tab.
2. The popup asks the engine to inspect the candidate with `POST /qualities` and, where supported, generate a preview using `POST /thumbnail`.
3. The user selects a quality option. The popup sends the option ID with `POST /download`; the engine re-reads the playlist and validates that the selection still exists.

### Download and persistence

1. The engine creates a `queued` job, selects the configured route, and checks egress for the download route.
2. The HLS adapter resolves the selected master-playlist variant and optional default separate audio rendition.
3. The engine downloads initialization data and media segments with bounded parallel workers, tracking completed segments, bytes, speed, and elapsed time.
4. It concatenates each track in playlist order and invokes FFmpeg to mux/remux the output as MP4.
5. Job snapshots are persisted throughout the process. The popup and background worker read those snapshots; closing the popup does not stop the engine.
6. On engine restart, a job left in an active state is marked interrupted because partial segment downloads are not resumed. Completed output files remain available in `downloads/`.

### History and output files

The engine retains terminal job records so the extension can populate History. `DELETE /jobs/:id` removes a terminal job record and retains the MP4 by default. After confirmation, `DELETE /jobs/:id?deleteFile=1` also deletes the completed MP4. Clearing all history retains files. `GET /jobs/:id/file` serves a completed output to the extension.

## Engine API

Every route is served from `http://127.0.0.1:8787`.

| Endpoint | Responsibility |
| --- | --- |
| `GET /health` | Engine status and whether proxy configuration exists |
| `GET /ip-check?proxy=0\|1` | Egress check through the selected route |
| `GET /jobs` | List active and retained jobs |
| `GET /jobs/:id` | Read one job snapshot |
| `POST /qualities` | Inspect HLS master-playlist variants |
| `POST /thumbnail` | Extract a preview frame from a short HLS sample |
| `POST /download` | Create a job using the selected option |
| `POST /jobs/:id/cancel` | Cancel a job |
| `DELETE /jobs/:id` | Remove terminal metadata; `?deleteFile=1` also removes its completed MP4 |
| `GET /jobs/:id/file` | Serve a completed MP4 |

The API is local but still validates URLs and request bodies. Keep the listener on loopback; do not expose it to the LAN or public internet.

## Job model

The current engine uses these states:

```text
queued → downloading_playlist → downloading_segments → merging → remuxing → completed
                    └───────────────────────────────→ error / cancelled
```

Current job fields include `id`, `status`, `phase`, `progress`, `completedSegments`, `totalSegments`, `downloadedBytes`, `speedBytesPerSec`, `elapsedMs`, `fileName`, timestamps, `qualityLabel`, route, and error/output data when available. `sourceUrl` is stored in local metadata and intentionally omitted from public snapshots.

For future source types, keep the common job fields independent of protocol. Add a generic `sourceType` and optional source-specific metadata rather than making the popup understand playlist tags, codecs, or transport details. Segment counts can be absent for sources that do not have segments.

## Source-adapter direction

The current source implementation is embedded in `server.mjs`; it is not yet a modular adapter system. As IntClip grows, move source-specific logic into modules with a small shared contract, for example:

```text
detect(request or user input) → candidate(s)
inspect(candidate, route) → title, preview, options
download(option, job context) → progress, output file(s)
```

The popup should consume normalized candidates and options, not branch on HLS, DASH, direct-file, or future protocol details. The engine should validate an option at start time and report common job progress. Do not claim a source type is supported until the full path from detection or input through a playable output has been verified.

## Current HLS support and limitations

The HLS implementation supports unencrypted MPEG-TS and fMP4 playlists, including a default separate audio rendition declared in the master playlist. It downloads fMP4 init segments and media segments, joins tracks, then remuxes with FFmpeg.

It currently rejects encrypted HLS, DRM, byte-range playlists, playlists that switch initialization segments mid-stream, and live playlists that do not finish. Only the default audio rendition is selected. These are current implementation limits, not product-wide IntClip limits.

## Design constraints for future work

- Preserve proxy fail-closed behavior and route all source requests through the selected route.
- Keep proxy credentials out of the extension, job metadata, responses, and logs.
- Treat signed source URLs as sensitive; avoid exposing them through public job APIs or telemetry.
- Keep job state in the engine, so popup lifetime and MV3 worker suspension do not control downloads.
- Do not let UI progress become a locally fabricated estimate. Render authoritative engine data.
- Keep content permissions and host access no broader than the feature requires.
- Keep source-specific processing separate from generic history, cancellation, progress, and settings behavior.
