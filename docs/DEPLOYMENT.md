# IntClip Deployment & Release Guide

This document covers packaging, releasing, verifying, and deploying IntClip for Windows (desktop installer, portable package, and companion browser extension).

## 1. Release Artifacts

Running `scripts/package-windows.ps1` (locally or in GitHub Actions) produces these artifacts in `dist/`:

| Artifact | Purpose |
| --- | --- |
| `IntClip_*_x64-setup.exe` | Per-user NSIS Windows installer (`installMode: "currentUser"`, no admin rights required) with bundled `intclip-engine.exe` sidecar |
| `IntClip-portable-windows-x64.zip` | Portable ZIP containing `intclip-desktop.exe`, `intclip-engine.exe`, `portable.flag`, `data/`, and `README-PORTABLE.txt` |
| `IntClip-extension.zip` | Packaged browser extension (`extension/`) ready to extract and load in Chrome/Edge |
| `SHA256SUMS.txt` | Lowercase SHA-256 checksums for all `.zip` and `.exe` release artifacts |

## 2. Prerequisites

### Build Host (Windows x64)
- Rust stable toolchain (MSVC target)
- Visual Studio 2022 Build Tools / Community with C++ Desktop workload (`vcvars64.bat`)
- FFmpeg & FFprobe on `PATH` (for full loopback integration tests)
- Node.js (used only for `node --check` JS syntax verification in CI)
- Optional for building the NSIS installer locally: `cargo install tauri-cli --version ^2`

### End-User Machine (Windows 10/11 x64)
- **WebView2 Runtime**: Pre-installed on Windows 11 and most Windows 10 systems; the NSIS installer uses `webviewInstallMode: "downloadBootstrapper"` if missing.
- **FFmpeg**: Install directly in-app via the first-run **Setup Media Tools** dialog or **Settings → Engine & Tools** (stored in `<data_dir>/bin/`). Alternatively, provide `ffmpeg.exe` on `PATH` (or via `FFMPEG_PATH`):
  ```powershell
  winget install Gyan.FFmpeg
  ```
- **`yt-dlp` (optional)**: Not bundled; enables downloading from YouTube and 1,000+ other video sites. Users can install it directly inside the app via the first-run onboarding popup or **Settings → Engine & Tools**.

## 3. Local Packaging

Close any running `intclip-desktop.exe` / `intclip-engine.exe` instance first so Windows does not lock the binaries (`os error 5`), then run from a Developer PowerShell or load `vcvars64.bat`:

```powershell
# Full package: workspace tests + release builds + portable ZIP + extension ZIP + NSIS (if cargo-tauri installed) + SHA256SUMS.txt
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1

# Faster rebuild skipping tests and NSIS installer
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1 -SkipTests -SkipInstaller
```

The NSIS configuration lives in:
- [tauri.conf.json](../crates/intclip-desktop/tauri.conf.json) — base bundle settings, icons, WebView2 bootstrapper, and per-user NSIS mode
- [tauri.bundle.conf.json](../crates/intclip-desktop/tauri.bundle.conf.json) — sidecar `externalBin: ["bin/intclip-engine"]` overlay passed only during installer bundling so everyday `cargo check` / `cargo build` does not require a pre-staged `bin/` folder

## 4. GitHub Actions CI/CD

### Continuous Integration ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml))
- **Triggers**: `push` to `master`/`main`, `pull_request`, and `workflow_dispatch`.
- **Runner**: `windows-latest` with Cargo caching for both root workspace and `crates/intclip-desktop`.
- **Steps**: Install FFmpeg → `node --check` on extension & desktop frontend JS → `cargo test --workspace` → `cargo check` desktop → `scripts/package-windows.ps1 -SkipTests -SkipInstaller` → upload `intclip-windows-ci` artifact.

### Release Pipeline ([`.github/workflows/release.yml`](../.github/workflows/release.yml))
- **Triggers**: Pushing a semantic version tag matching `v*.*.*` or manual `workflow_dispatch`.
- **Runner**: `windows-latest` with `permissions: contents: write`, `cargo-binstall` via `taiki-e/install-action@v2`, and `tauri-cli` installed via `cargo binstall tauri-cli --version "^2" --no-confirm`.
- **Steps**: Install `cargo-binstall` & Tauri CLI → install FFmpeg → JS syntax checks → `cargo test --workspace` → `scripts/package-windows.ps1 -SkipTests` → upload `intclip-windows-release` artifact → extract matching version section from `CHANGELOG.md` into `dist/RELEASE_NOTES.md` and publish GitHub Release (`softprops/action-gh-release@v2`) on tag pushes. Tags containing `-rc`, `-beta`, or `-alpha` are automatically published as GitHub **Pre-releases** (`prerelease: true`, `make_latest: false`) so stable installations do not auto-update to release candidates.
- **In-app Windows upgrades**: Installed mode downloads the new NSIS setup executable, exits the running app, executes `/P /UPDATE` passively, and relaunches `intclip-desktop.exe` automatically; Portable mode swaps `intclip-desktop.exe` and `intclip-engine.exe` in place while preserving `data\` and `downloads\`.

### GitHub Pages Landing Page ([`.github/workflows/pages.yml`](../.github/workflows/pages.yml))
- **Triggers**: `push` to `master`/`main` touching `website/**` or `.github/workflows/pages.yml`, plus manual `workflow_dispatch`.
- **Setup**: Repository **Settings → Pages → Source** must be set to **GitHub Actions** (once per repository; GitHub Pages requires a public repo on free plans).
- **Behavior**: Publishes `website/` to `https://ichsnn.github.io/IntClip/`. `website/app.js` dynamically queries the latest GitHub Release API to keep download buttons, version badges, file sizes, and `SHA256SUMS.txt` links current.

## 5. Release Versioning Checklist

Before cutting a release tag, keep versions aligned across:

1. `Cargo.toml` (`[workspace.package] version`)
2. `crates/intclip-desktop/Cargo.toml` (`[package] version`)
3. `crates/intclip-desktop/tauri.conf.json` (`version`)
4. `extension/manifest.json` (`version`)

Then commit, tag, and push:

```powershell
git tag v0.3.0
git push origin master --tags
```

## 6. Deployment Modes & Runtime Configuration

| Mode | Trigger | Data, Logs, FFmpeg & `yt-dlp` | Default Downloads |
| --- | --- | --- | --- |
| **Installed** | Default (no `portable.flag` / `data\` beside exe) | `%APPDATA%\IntClip` | `%USERPROFILE%\Downloads\IntClip` |
| **Portable** | `portable.flag` or `data\` beside exe, or `INTCLIP_PORTABLE=1` | `.\data\` (when writable) | `.\downloads\` |
| **Portable fallback** | Portable requested, but `.\data\` is not writable | `%APPDATA%\IntClip` (notice shown in Settings) | `%USERPROFILE%\Downloads\IntClip` |

Key environment variables (set before launching IntClip or `intclip-engine`):

| Variable | Purpose |
| --- | --- |
| `HLS_PROXY_URL` | Fail-closed proxy URL (`http://`, `https://`, `socks5://`, `socks5h://`) |
| `FFMPEG_PATH` | Explicit path to `ffmpeg.exe` if not on `PATH` |
| `INTCLIP_PORT` | Override loopback port (default `8787`) |
| `INTCLIP_OUTPUT_DIR` | Override default download directory |
| `INTCLIP_PORTABLE=1` | Force portable mode |
| `INTCLIP_API_TOKEN` | Override auto-generated 256-bit CSPRNG session token |
| `INTCLIP_REQUIRE_TOKEN=1` | Require `X-IntClip-Token` for every API client |
| `INTCLIP_ALLOWED_EXTENSION_IDS` | Comma-separated allowlist of allowed browser extension IDs |

## 7. Extension Deployment & Verification

### Installing the Extension (Unpacked)
1. Extract `IntClip-extension.zip` to a permanent folder.
2. Open `chrome://extensions` or `edge://extensions` and enable **Developer mode**.
3. Click **Load unpacked** and select the extracted folder.

### Browser Extension Store Distribution (Optional)
Before submitting `IntClip-extension.zip` to the Chrome Web Store or Microsoft Edge Add-ons:
- **Icons & metadata**: `extension/manifest.json` includes `icons` (`16`, `32`, `48`, `128`), `action.default_icon`, and `homepage_url` pointing to the landing page.
- **Permission justifications**:
  - `webRequest` + `<all_urls>`: detect supported HLS/video URLs on the active tab for local download inspection.
  - `tabs`: associate detected streams with the current tab and display metadata in the popup.
  - `storage`: persist user UI preferences and update check state locally.
  - `alarms`: schedule periodic release update checks against GitHub Releases.
  - `downloads`: save fallback/exported items when requested by the user.
  - `http://127.0.0.1:8787/*`: communicate strictly with the local `intclip-engine` loopback API.
- **Privacy disclosure**: State clearly that IntClip collects zero telemetry, does not transmit browsing history to third-party servers, and talks only to the local engine on `127.0.0.1` (plus GitHub Releases API for optional update checks).
- **Store assets**: Prepare a 128×128 icon (`extension/icons/icon128.png`), popup screenshots (1280×800 or 640×400), and a note explaining that the extension requires the companion IntClip Windows desktop app / local engine.

### Verifying Checksums (PowerShell)
```powershell
Get-Content dist\SHA256SUMS.txt
Get-FileHash dist\IntClip-portable-windows-x64.zip -Algorithm SHA256
```

### Post-Release Smoke Checklist
- [ ] Desktop app starts cleanly, connects to `intclip-engine`, and shows `FFmpeg` / `ffmpegSource` / `storageMode` accurately in **Settings → Engine & Tools**.
- [ ] In-app FFmpeg installer downloads and extracts `ffmpeg.exe` and `ffprobe.exe` into `<data_dir>/bin/` (works in both Installed and Portable modes).
- [ ] Queue scheduler enforces `maxConcurrentJobs`, per-download `speedLimitKBps` throttles active jobs, and 1-click **Retry** re-queues failed/cancelled downloads.
- [ ] System tray displays live active/queued count, opt-in minimize-to-tray keeps `intclip-engine` and extension SSE alive, **Quit** terminates both cleanly, and native Windows toast notifications fire when backgrounded.
- [ ] Audio-only **M4A** / **MP3** exports and **Batch URLs** queueing produce valid media files with collision-safe naming.
- [ ] Portable build writes metadata into `.\data\` and falls back cleanly with a notice when extracted to a read-only folder.
- [ ] Extension connects over streaming SSE (`GET /events`) with zero idle `jobs`/`health` polling, detects HLS & web videos accurately without false positives, and plays/opens completed History items with thumbnails.
- [ ] Closing the desktop app (with minimize-to-tray disabled) shuts down `intclip-engine.exe` cleanly (no orphaned background process).
- [ ] Uninstalling or clearing history never deletes downloaded media files unless explicitly checked.
