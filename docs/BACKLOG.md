# IntClip Backlog & Future Improvements

Planned improvements noted for future releases (`v0.3.2` / `v0.4.0+`).

---

## Seamless In-App Update (No Manual Uninstall → Install)

### Problem
- In Installed mode (`currentUser` NSIS bundle in `crates/intclip-desktop/tauri.conf.json`), `install_app_update` (`crates/intclip-desktop/src/main.rs`) currently launches the downloaded `*-setup.exe` without silent/passive flags.
- Tauri v2's default NSIS wizard detects the existing installation and prompts the user to uninstall the previous version and step through the install wizard again on every update.
- By contrast, Portable mode already updates in-place by swapping `intclip-desktop.exe` and `intclip-engine.exe` and relaunching automatically.

### Candidate Solutions
1. **Passive / Silent NSIS upgrade (`/P` or `/S`) + auto-relaunch *(recommended quick win)***
   - Wait for the current `intclip-desktop.exe` PID to exit, run `*-setup.exe /P` (progress-bar only) or `/S` (fully silent), then relaunch `intclip-desktop.exe`.
   - Keeps Windows *Installed Apps* registry version in sync and preserves `%APPDATA%\IntClip` without needing new signing secrets.
2. **In-place binary replacement for Installed mode**
   - Download `IntClip-portable-windows-x64.zip`, replace `intclip-desktop.exe` and `intclip-engine.exe` in `%LOCALAPPDATA%\IntClip` (writable without UAC under `currentUser`), update `DisplayVersion` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\...`, and relaunch.
   - Fastest (~2s) with zero installer UI, though it does not update shortcuts or additional bundle files if introduced later.
3. **Official `tauri-plugin-updater` (Tauri v2)**
   - Generate `latest.json` and minisign `.sig` artifacts in `.github/workflows/release.yml` (requires `TAURI_SIGNING_PRIVATE_KEY` in GitHub Actions Secrets).
   - Provides cryptographic signature verification and built-in passive/quiet NSIS upgrades.
