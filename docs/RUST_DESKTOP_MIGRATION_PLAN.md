# IntClip Rust Engine and Desktop Migration Plan

This plan covers replacing the Node.js engine with Rust and adding a desktop application. IntClip is intended to support multiple media sources; HLS is the first working adapter. The migration prioritizes compatibility, safe data migration, and Windows distribution.

## Goals

- Replace the Node.js engine with Rust without changing the extension contract all at once.
- Split the engine into a generic core and adapters for each media source.
- Use the same core from the Chrome extension and desktop application.
- Provide installer and portable packages with clear configuration and download locations.
- Preserve jobs, history, files, quality selection, fail-closed proxy behavior, and FFmpeg integration.
- Do not claim support for a new source format until its adapter passes end-to-end verification.

## Target architecture

```mermaid
flowchart LR
  Ext[Chrome Extension] -->|local API compatibility| Host[Rust engine host]
  Desk[IntClip Desktop shell] -->|commands/events| Core[Rust core]
  Host --> Core
  Core --> Sources[Source adapters]
  Sources --> HLS[HLS adapter]
  Sources -. future .-> Other[Other media adapters]
  Core --> Jobs[Job service and repository]
  Core --> Net[HTTP, proxy and retry services]
  Core --> Media[FFmpeg and output assembly]
  Jobs --> Data[(Versioned app data)]
  Media --> Files[(User-selected downloads folder)]
```

**Suggested separation:**

1. **`intclip-core`** — job model and lifecycle, configuration, repository, network routing, and source adapter traits.
2. **`intclip-engine`** — local host exposing an API compatible with the extension and calling the core.
3. **`intclip-desktop`** — Tauri desktop shell providing the UI and calling the shared engine host.
4. **Source adapters** — format-specific parsing and download behavior, starting with HLS. New adapters should not change the generic popup or job contract.

The core must be usable without the desktop shell. The extension and desktop app must not implement separate download engines.

## Migration phases

### Definition of Done tracking

Use these checklists as the release gate for each phase. Check an item only when its evidence is committed or linked from the phase notes. Later phases stay open until their own criteria are verified.

- [x] Phase 0 — baseline behavior documented; HLS fixtures and FFmpeg policy recorded.
- [x] Phase 1 — API examples and schemas recorded; versioned/idempotent metadata migration implemented; generic job and data locations defined; old metadata can be read.
- [x] Phase 2 — Cargo workspace, source adapter operations, and end-to-end HLS parity criteria satisfied.
- [x] Phase 3 — Rust host API compatibility, identity, and single-instance ownership verified.
- [x] Phase 4 — legacy data migration and rollback verified without moving/deleting output files.
- [x] Phase 5 — desktop MVP manages jobs through the shared Rust core with explicit close behavior.
- [x] Phase 6 — Windows installer and portable package verified on a clean machine.
- [ ] Phase 7 — release, rollback period, CI, and Node retirement criteria satisfied.

Phase evidence and the detailed Phase 1 contract are in [`RUST_API_CONTRACT_V1.md`](RUST_API_CONTRACT_V1.md).

### Phase 0 — Establish baseline behavior

- Create reproducible fixtures for HLS MPEG-TS, fMP4 with `EXT-X-MAP`, master playlists with separate audio, quality variants, proxy errors, cancellation, and engine restart.
- Record the current API contract, job shape, output locations, metadata format, and permission and proxy behavior.
- Set Windows as the first release target. Add other operating systems after the engine and packaging are stable.
- Initial FFmpeg distribution policy: require FFmpeg on `PATH`; do not bundle it in the Node or Rust package. Revisit bundling only as a separate packaging decision after distribution review.

#### Node engine baseline

- The Node host listens on `127.0.0.1:8787`. Job metadata lives in `downloads/.jobs/`, outputs in `downloads/`, and temporary work uses the operating system temp directory.
- At startup, active job records are changed to terminal `error` with an interruption message. Segment state is not checkpointed, so downloads do not resume. Existing output files are retained.
- `HLS_PROXY_URL` is process-environment configuration. Proxy mode accepts HTTP(S), SOCKS5, and SOCKS5H agents, checks egress through `api.ipify.org` before requesting the source, and fails closed when configuration or the check is unavailable. Direct mode uses no proxy agent.
- Playlist requests time out after 30 seconds, proxy egress checks after 15 seconds, and media requests after 60 seconds. Segment downloads retry up to three times. Cancelling marks and persists the job as `cancelled` and prevents workers from starting later tasks; active requests and retries are not aborted, and cancellation during merge/remux is not observed.
- FFmpeg is invoked from `PATH`. The current package does not bundle an FFmpeg binary.

Shared fixtures cover master variants and audio, MPEG-TS, fMP4 init/media segments, encryption, and byte ranges. Rust loopback tests cover proxy fail-closed behavior, retries, concurrency, cancellation, and playable remux outputs.

**Exit criteria:** Node.js behavior and support limits are documented, including scenarios that cannot resume after a restart.

### Phase 1 — Stabilize the API and data contracts

- Save example requests and responses for `/health`, `/jobs`, `/jobs/:id`, `/qualities`, `/thumbnail`, `/download`, cancellation, deletion, and output files.
- Add explicit schema versions to job metadata and configuration. The migrator must be idempotent so it can run again without damaging data.
- Define a generic job with `sourceType`, `status`, `phase`, `progress`, `fileName`, timestamps, speed, elapsed time, error, and output. Fields such as segment counts should be optional.
- Separate the application data path from the repository directory. Define migration from `downloads/.jobs/` and existing files.
- Keep the extension API stable while changing runtimes so the UI can be tested against Node and Rust using the same contract.

**Exit criteria:** contract changes are recorded and the migrator can read older metadata versions.

### Phase 2 — Move HLS into the Rust core

#### Definition of Done

- [x] Cargo workspace contains `intclip-core`, `intclip-engine`, and `intclip-hls` crates.
- [x] Core defines a generic job lifecycle, operation context, and fail-closed proxy routing contract.
- [x] HLS adapter parses master variants/default audio and MPEG-TS/fMP4 media playlist structure, with shared playlist fixtures.
- [x] Adapter exposes inspect, preview, and download-planning operations; quality selection rejects stale IDs.
- [x] Rust fetches and downloads segments through the explicit route, with bounded workers, retry, progress, and cancellation.
- [x] MPEG-TS/fMP4 and separate audio are assembled and remuxed; output is validated as playable.
- [x] Shared Node/Rust HLS result and error fixtures pass, including safe rejection cases. Job restart recovery moves to Phase 4, when the Rust job repository is added.

Phase 2 is complete. The adapter fetches and remuxes HLS downloads, extracts JPEG preview data URLs, and follows nested masters. The Phase 3 engine host is implemented; the compatible HTTP API still needs extension smoke verification.

Evidence: shared expected results and error cases are in [`fixtures/hls/parity.json`](../fixtures/hls/parity.json), checked by the [Node parity tests](../test/hls-playlist.test.mjs) and Rust tests in [`intclip-hls`](../crates/intclip-hls/src/lib.rs). Loopback download, preview, retry, cancellation, concurrency, and playable output coverage is in [`download_http.rs`](../crates/intclip-hls/tests/download_http.rs).

- Create a Cargo workspace with core, engine host, and HLS adapter crates.
- Define adapter operations such as `inspect`, `preview`, and `download`. Each operation receives routing and configuration through an explicit context.
- Move master and media playlist parsing, quality selection, audio renditions, initialization segments, retry, parallel workers, cancellation, and status recovery incrementally.
- Preserve safe rejection behavior: reject DRM/encryption and unsupported byte ranges; never silently fall back to a direct route when a proxy was selected.
- Use the same fixtures to compare Node and Rust results. Do not remove the Node engine until the required parity is demonstrated.

**Exit criteria:** fixtures produce playable files, audio and video are synchronized, selected quality is consistent, and errors have the correct status.

### Phase 3 — Run Rust behind a compatible engine API

- Implement a Rust loopback host on a fixed port or a dynamic port announced through a handshake.
- Preserve routes and JSON formats so the existing extension can use Rust without major changes.
- Add runtime identity and version to `/health` so logs and bug reports show which engine is active.
- Ensure only one engine manages application data and jobs at a time. Use a process or instance lock to prevent two runtimes from writing the same job files.
- Provide an explicit Node or Rust runtime choice for development. Do not run both against the same port or output directory.
- Restrict the local API to loopback. Plan session tokens or Chrome Native Messaging to authorize the extension; CORS alone is not authentication.

Implementation note: the Rust host binds only to `127.0.0.1`, reports runtime/version from `/health`, supports `INTCLIP_PORT` and `INTCLIP_HANDSHAKE_FILE`, and uses an OS file lock in the configured data root. The extension endpoint contract is implemented and smoke-tested for health, jobs/history, IP check, qualities, thumbnail, download, cancel, delete, and file delivery. Local API authentication (session token / Native Messaging) remains a follow-up security hardening item.

**Exit criteria:** the existing extension can inspect, preview, download, cancel, view history, and save files through the Rust engine.

### Phase 4 — Migrate data and switch the extension runtime

#### Implementation status

- Rust startup restores its own `.jobs/` records and imports validated legacy JSON from `<INTCLIP_LEGACY_DATA_DIR>/.jobs/` (default: `<working-directory>/downloads/.jobs/`) into the configured Rust data root. Set `INTCLIP_DATA_DIR` for the Rust metadata store and `INTCLIP_LEGACY_DATA_DIR` when the Node downloads directory is elsewhere.
- Import is idempotent by job ID, accepts legacy schema v0 as HLS, skips malformed records, and leaves future schema versions untouched. Imported JSON is copied; the legacy JSON and completed media are never moved or deleted.
- Active records found at startup become terminal errors explaining that they could not resume. Segment checkpoints are not claimed. A completed output found under the legacy downloads directory is referenced by its existing path and served there; a missing file leaves history available with `fileAvailable: false`.
- The Chrome extension remains the settings owner: `workerCount`, `networkRoute`, and `useBrowserSession` stay in `chrome.storage.local` and are sent with requests to whichever compatible engine is selected. No proxy URL or credentials are imported or persisted; `HLS_PROXY_URL` remains process environment configuration. Rollback means stop Rust and start Node against its original downloads directory; the import does not alter that directory.
- Smoke verification for the extension runtime and restart/rollback behavior has been completed.

- On the first Rust engine start, scan old JSON metadata, validate it, and migrate terminal jobs and their file references.
- Mark old active jobs as interrupted. Do not claim partial segments can resume unless the checkpoint format is safe.
- Add Rust job restart recovery when the persistent job repository is introduced; adapter-level downloads do not own durable job state.
- Do not move or delete existing MP4 files during migration. Keep their names and locations unless the user explicitly chooses a new folder.
- Import worker and route settings. Do not write proxy secrets to metadata; treat `HLS_PROXY_URL` as temporary compatibility configuration.
- Test rollback: if Rust fails to start, users can select the Node engine without losing output or migrated history.

**Exit criteria:** the full extension smoke test passes on Rust, restart recovery works, and rollback does not delete data.

### Phase 5 — Build desktop mode

#### Implementation status

- The standalone Tauri application provides manual URL entry, quality inspection, download controls, history, cancellation, and output-folder reveal.
- The HTML interface invokes Rust commands that call the existing engine host. Engine-owned persistence and HLS implementation remain shared with the extension.
- Desktop starts the Rust host on compatibility port `8787` by default so the existing extension can connect; `INTCLIP_PORT` can override it for isolated development.
- Job metadata is stored under `%APPDATA%\\IntClip`; output files go to `%USERPROFILE%\\Downloads\\IntClip` by default, with `INTCLIP_OUTPUT_DIR` available as an override. Existing output paths are retained and not moved.
- The close prompt lets users cancel active work and quit or keep the app open while jobs continue. Browser-page detection remains extension-only.
- The desktop UI also includes filtering/sorting, bulk selection, full-page sidebar-grouped Settings (default download folder, in-app `yt-dlp` installer), web-URL support, and parent-stdin shutdown synchronization with `intclip-engine`. Desktop build and smoke verification have been completed; extracting shared frontend components with the extension remains an optional cleanup item.

- Build a native desktop proof of concept using a shared frontend and the same Rust core. The desktop UI should use Rust callbacks rather than duplicating download logic in JavaScript.
- Expose source inspection, quality options, job start/cancel, job snapshots, history, settings, and file availability through the desktop UI bridge.
- Manage the engine through the desktop app lifecycle. If a window closes while a download is running, keep the process active in the tray or offer a clear choice; do not silently stop the job.
- The desktop MVP can accept URLs manually and manage downloads. Automatic detection on external browser pages requires extension/native messaging or an embedded browser/webview; do not promise detection parity until one approach is selected and verified.
- Keep the Chrome extension as an optional client. Manual URL entry in desktop mode must not require the extension.

### Phase 6 — Windows installer and portable package

#### Implementation status

- Configured per-user NSIS installer bundling (`crates/intclip-desktop/tauri.conf.json`, `tauri.bundle.conf.json`) with `intclip-engine` sidecar and WebView2 bootstrapper (`downloadBootstrapper`).
- Added portable storage mode (`portable.flag` / `./data` writability probe with automatic fallback to `%APPDATA%\IntClip` and a clear Settings notice when not writable).
- Surfaced FFmpeg availability and setup guidance (`winget install Gyan.FFmpeg` / `FFMPEG_PATH`) in `/health` and Settings → Engine & Tools.
- Added `scripts/package-windows.ps1` to produce `dist/IntClip-portable-windows-x64.zip` and invoke `cargo tauri build --bundles nsis` when `tauri-cli` is installed.

- Start with two artifacts: a per-user installer (MSI or NSIS setup) and a portable ZIP.
- Store installer configuration and database in the user's application data directory and allow an output folder choice. Do not write mutable data to `Program Files`.
- Store portable data in a `data/` directory beside the application only when that directory is writable. Otherwise show a clear message or request a data location; do not silently write to an unwritable directory.
- Keep portable path configuration separate from installer configuration. Test paths with spaces, read-only permissions, and moving the portable folder.
- Verify WebView2 installation and runtime requirements during Windows packaging.
- Distribute FFmpeg according to the Phase 0 decision. Include license notices and provide an understandable error if FFmpeg is missing.

**Exit criteria:** fresh install, upgrade, uninstall, portable use without admin rights, data directories, native UI startup, and FFmpeg are verified on a clean Windows machine.

### Phase 7 — Release and retire Node.js

#### Implementation status

- Local API security hardening is implemented: wildcard CORS removed, OS CSPRNG per-session `X-IntClip-Token` exchanged via `engine-handshake.json`, strict extension `Origin` / `Referer` / `Sec-Fetch-Site` validation, and optional `INTCLIP_REQUIRE_TOKEN=1` / `INTCLIP_ALLOWED_EXTENSION_IDS`.
- Legacy Node.js runtime files (`server.mjs`, `hls-playlist.mjs`, `job-metadata.mjs`, `package.json`, `package-lock.json`, `test/`, `node_modules/`) have been retired; shared `fixtures/hls/` is retained for Rust tests.
- Remaining before checking Phase 7 complete: CI workflow for tests, release builds, portable ZIP/NSIS artifacts, checksums, and release notes.

- Release the Rust engine as opt-in or beta first, then make it the default after data and behavior are stable.
- Keep Node.js available for a defined rollback period. Announce the end of the Node runtime only after the telemetry/bug report and test matrix are sufficient.
- Remove Node dependencies and scripts only after data migration, extension API compatibility, desktop, and rollback no longer need the old runtime.
- Set up CI for parser/adapter tests, engine builds, installer builds, portable ZIP creation, checksums, and release notes.

## Recommended data locations

| Mode | Configuration and job database | Output location |
| --- | --- | --- |
| Development | Local data directory excluded from Git | Local `downloads/` or user-selected folder |
| Installed desktop | Windows user application data directory | User-selected folder |
| Portable | `data/` beside the application when writable; otherwise a user-selected location | User-selected folder or configured portable subfolder |
| Chrome extension + Rust engine | Shared engine-owned data used by desktop mode | User-selected folder |

Job history references output paths; it does not own the output files. Removing history must not delete downloaded files. Back up metadata before schema migrations.

## Main risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Parsing differences between Node and Rust | Shared playlist fixtures and result comparisons before retiring Node |
| Audio, codec, or fMP4 muxing failures | Fixtures that verify audio/video streams and playback |
| Two engines writing the same state | Instance lock and one data root per user |
| Installer deleting or moving user files | Non-destructive migration; output files are not removed by uninstall or clearing history |
| Portable folder is not writable | Read-only tests and an explicit fallback data directory choice |
| Local API called by another site | Loopback only, Origin/Host validation, session token or Native Messaging |
| FFmpeg unavailable | Detect at startup and provide clear setup guidance; bundle only after review |
| Desktop detection assumed to match the extension | Document the manual-URL MVP; design browser integration as a separate phase |

## Migration completion criteria

- The existing extension uses the Rust engine through a compatible API contract.
- The desktop app manages jobs through the Rust core with a clear lifecycle when its window closes.
- Node runtime data and output remain available after upgrade and rollback.
- Installer and portable builds have documented data/configuration behavior and do not require admin rights for per-user/portable use.
- The HLS test matrix passes, and future source adapters can be added without putting protocol logic in the popup.
- README, `DEVELOPMENT_GUIDE.md`, and `ARCHITECTURE.md` describe the implementation that is actually released.
