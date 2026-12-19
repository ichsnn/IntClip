# IntClip Development Guide

This guide covers building, testing, and extending IntClip's Rust engine, Tauri desktop app, and browser extension. Read it with [ARCHITECTURE.md](ARCHITECTURE.md), [RUST_DESKTOP_MIGRATION_PLAN.md](RUST_DESKTOP_MIGRATION_PLAN.md), and [README.md](../README.md).

## Project map

| Path | Responsibility |
| --- | --- |
| `crates/intclip-core/` | Generic job model, schema, routing context, and fail-closed proxy config |
| `crates/intclip-hls/` | HLS playlist inspection, preview extraction, parallel segment download, and FFmpeg remuxing |
| `crates/intclip-engine/` | Loopback HTTP API (`127.0.0.1:8787`), SSE `EventHub`, `web.rs` (`yt-dlp` / HTML `.m3u8`), job store, thumbnails, and local API auth |
| `crates/intclip-desktop/` | Standalone Tauri v2 desktop app (excluded from root Cargo workspace) |
| `extension/` | MV3 Chrome/Edge companion extension (`background.js`, `content.js`, `popup.*`, `manifest.json`) |
| `fixtures/hls/` | Shared HLS test fixtures embedded by `intclip-hls` tests |
| `scripts/package-windows.ps1` | Builds release binaries, creates portable ZIP, and runs NSIS installer bundling when `cargo-tauri` is installed |

## Local development

Requirements: Rust stable toolchain (MSVC on Windows), FFmpeg on `PATH` (or `FFMPEG_PATH`), and Chrome/Edge.

Run unit tests (with MSVC env loaded on Windows):

```powershell
cargo test -p intclip-core
cargo test -p intclip-engine
cargo test -p intclip-hls --lib
```

Check and build the desktop app:

```powershell
cargo check --manifest-path crates/intclip-desktop/Cargo.toml
cargo build -p intclip-engine
cargo build --manifest-path crates/intclip-desktop/Cargo.toml
```

Run the engine standalone:

```powershell
cargo run -p intclip-engine --offline
```

Package Windows release artifacts:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

Environment variables supported by `intclip-engine`:
- `INTCLIP_PORT` (default `8787`)
- `INTCLIP_DATA_DIR` / `INTCLIP_OUTPUT_DIR` / `INTCLIP_LEGACY_DATA_DIR`
- `INTCLIP_HANDSHAKE_FILE` (writes `host`, `port`, `runtime`, `version`, and session `token`)
- `INTCLIP_API_TOKEN` (override generated CSPRNG session token)
- `INTCLIP_REQUIRE_TOKEN=1` (require `X-IntClip-Token` for all clients)
- `INTCLIP_ALLOWED_EXTENSION_IDS` (comma-separated extension ID allowlist)
- `INTCLIP_WATCH_PARENT_STDIN=1` (exit cleanly when desktop parent closes stdin)
- `HLS_PROXY_URL` (`http://`, `https://`, `socks5://`, `socks5h://`)
- `FFMPEG_PATH` (override FFmpeg lookup)

## Extension development

Load `extension/` as an unpacked extension from `chrome://extensions` or `edge://extensions`. After editing extension JS/HTML/CSS files, click **Reload** (`↻`) on the extension card and check syntax with:

```powershell
node --check extension/popup.js
node --check extension/background.js
node --check extension/content.js
```

Note: Node.js is **not** required to run IntClip; the legacy Node.js engine (`server.mjs`, `package.json`, `test/`) has been retired.

## Change checklist

- Preserve fail-closed proxy behavior and loopback-only binding (`127.0.0.1`).
- Never reintroduce `Access-Control-Allow-Origin: *` or log session tokens / proxy credentials.
- Keep `fixtures/hls/` intact for `intclip-hls` unit tests.
- Run relevant Rust tests, `cargo check` for `intclip-desktop`, and `node --check` for modified extension or desktop frontend JS.
- Use Conventional Commits (`feat(...)`, `fix(...)`, `docs(...)`, `chore(...)`).
