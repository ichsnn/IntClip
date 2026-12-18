# IntClip

IntClip is a Chrome Extension with a local Node.js media engine. It is designed to support multiple media source types. The current implementation detects and downloads authorized, unencrypted HLS streams using MPEG-TS or fMP4 segments, including a separate default audio rendition. HTTP/HTTPS and SOCKS5 proxies and system VPN routes are supported.

For the project structure, development workflow, and guidance for adding future media sources, see [the development guide](docs/DEVELOPMENT_GUIDE.md), [architecture overview](docs/ARCHITECTURE.md), and [Rust/desktop migration plan](docs/RUST_DESKTOP_MIGRATION_PLAN.md).

## Rust desktop proof of concept

The Phase 5 desktop shell is under `crates/intclip-desktop/` as a standalone Tauri app. On Windows it uses Microsoft Edge WebView2. It accepts an HLS playlist URL manually, inspects qualities, and manages active jobs and history through the shared Rust engine. Build the engine with `cargo build -p intclip-engine` and the desktop with `cargo build --manifest-path crates/intclip-desktop/Cargo.toml`, then launch the generated `intclip-desktop.exe`. It looks for the engine beside itself and in the repository's `target/debug/` or `target/release/`; set `INTCLIP_ENGINE_BIN` if the engine is elsewhere. Job data is stored under `%APPDATA%\IntClip`; new output files go to `%USERPROFILE%\Downloads\IntClip` by default. Set `INTCLIP_OUTPUT_DIR` to change the output folder. FFmpeg must be available on `PATH`.

When closing with active downloads, choose to cancel them and quit or keep the app open until they finish. Automatic browser-page detection is not part of desktop mode; enter a playlist URL manually.

## Persistent job tracking
The engine exposes `GET /jobs`, `GET /jobs/:id`, `POST /qualities` to list master-playlist renditions, `POST /thumbnail` to extract a preview frame from a short HLS segment, `POST /download`, `POST /jobs/:id/cancel`, `DELETE /jobs/:id` for removing terminal history entries, and `GET /jobs/:id/file`, in addition to `/health` and `/ip-check`. Completed jobs move to the popup's History page, where individual entries or all history metadata can be cleared. **Remove** opens a dialog; downloaded MP4 files are kept by default, and checking “Also delete the MP4 from downloads” removes that file too. Job metadata is saved in `downloads/.jobs/`; active jobs are marked interrupted if the engine restarts because segment work cannot safely resume. Proxy credentials are not written to job metadata. The extension stores tracked job IDs in `chrome.storage.local`, while its MV3 service worker refreshes job snapshots with an alarm. Closing the popup does not stop the download.

Progress is reported by the engine with explicit states (`queued`, `downloading_playlist`, `downloading_segments`, `merging`, `remuxing`, `completed`, `error`, and `cancelled`). The popup restores the last tracked job and provides its filename, phase, percentage, segment counts, speed, elapsed time, error, and completed-file action.

## Requirements
- Node.js 18.17+ (Node 20+ recommended)
- FFmpeg installed and available on PATH
- Chrome / Chromium

## Install
1. Extract the project.
2. In this folder run `npm install`.
3. Start the local engine with `npm start`.
4. Open `chrome://extensions`, enable Developer mode, select **Load unpacked**, and choose `extension/`.

## Proxy configuration
Set a proxy URL in the engine's environment before starting it. Examples:

Linux/macOS:
```bash
HLS_PROXY_URL='socks5h://127.0.0.1:9050' npm start
```

Windows PowerShell:
```powershell
$env:HLS_PROXY_URL='http://127.0.0.1:8080'
npm start
```

Supported URL schemes:
- `http://user:password@host:port`
- `https://user:password@host:port`
- `socks5://user:password@host:port`
- `socks5h://user:password@host:port` (prefer this when supported; hostname resolution is delegated to the proxy)

For each download, the extension offers **Use engine proxy** or **Direct connection**. Direct mode intentionally bypasses the configured proxy; use it only when that is what you want. The proxy URL is never entered into or stored by the extension.

The engine checks its public egress IP through `https://api.ipify.org` using the selected route before starting the job. If proxy mode is selected and that check fails, the job is not started (fail closed). This check is a useful sanity check, not proof against every possible leak or a guarantee of anonymity.

## VPN
A VPN is system-level. Connect it using your VPN provider's app and enable its kill switch. The Node.js engine will use the system network route unless an explicit proxy is selected. The extension popup's IP check shows the route used by the Node engine, not every app or browser request on the computer.

## Important privacy notes
- A website normally sees the public egress IP used by the request. A VPN or proxy changes that visible egress IP; it does not make activity anonymous.
- The proxy provider can see connection metadata and may be able to observe unencrypted traffic. Use a provider you trust.
- This engine routes playlist and segment requests through the same selected route. It does not rotate proxies automatically or attempt to evade rate limits, bans, DRM, authentication, or access controls.
- Avoid putting proxy credentials in shell history on shared machines. Environment variables are convenient but are not a full secrets-management system.
- The local engine binds only to `127.0.0.1`. Do not expose it to the LAN or public internet.

## Supported media
- Supported: ordinary HLS master/media playlists with MPEG-TS or fMP4 (`EXT-X-MAP`) segments, plus a default separate audio rendition declared by the master playlist.
- Not supported: DRM, encrypted HLS (`EXT-X-KEY`), byte-range playlists, playlists that change init segments mid-stream, and live playlists that do not finish.
- Parallel workers are configurable (1–32). More workers do not necessarily improve speed and the source may enforce its own limits.


## Automatic HLS detection
The extension observes playlist requests in the current tab without waiting for an HTML5 video to start playing. Detected `.m3u8` URLs appear as stream cards with a preview frame extracted from a short HLS segment when supported, plus a quality selector populated from the master playlist; use **Download** on a card to start the selected rendition. The output file name is based on the detected video/page title. Worker count, network route, and egress IP check are in the popup settings view.

### Detection permissions and limitations
- The extension requests broad site access (`<all_urls>`) plus `webRequest` so it can observe playlist requests and show an extracted video-frame thumbnail when the HLS playlist format allows it. Chrome will show these permissions during installation.
- Playlist request detection does not depend on video playback, but some sites hide the playlist behind a custom transport or use non-HLS streaming; those streams may not be detected.
- Detection identifies playlist URLs; it does not bypass DRM, encryption, login requirements, paywalls, or other access controls. Use only streams you are authorized to download.
- Keep the extension enabled on the target tab and open its popup to view the detected list.
