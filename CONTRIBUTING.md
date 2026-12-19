# Contributing to IntClip

Thanks for your interest in contributing to **IntClip**! By participating in this repository, you agree to abide by our [Code of Conduct](CODE_OF_CONDUCT.md).

## Helpful Docs

Before opening a large PR, skim:

- [Architecture overview](docs/ARCHITECTURE.md)
- [Design system](docs/DESIGN.md)
- [Development guide](docs/DEVELOPMENT_GUIDE.md)
- [Deployment & release guide](docs/DEPLOYMENT.md)

## Project Boundaries

Please keep these invariants intact in every contribution:

- **No DRM or access-control bypass**: IntClip supports authorized, unencrypted streams only. Do not add code to circumvent DRM, encryption (`EXT-X-KEY`), login walls, paywalls, or anti-bot gates.
- **Fail-closed proxy behavior**: Never silently fall back to direct networking when proxy mode is selected or `HLS_PROXY_URL` is misconfigured.
- **Local API security**: Keep `intclip-engine` bound strictly to `127.0.0.1`, never reintroduce `Access-Control-Allow-Origin: *`, and never log session tokens, source URLs, or proxy credentials.
- **Non-destructive defaults**: Clearing history or uninstalling must never delete downloaded MP4 files unless the user explicitly opts in.
- **Shared fixtures**: Keep `fixtures/hls/` intact — `crates/intclip-hls` tests embed those fixtures.

## Prerequisites

- **Rust** stable toolchain (MSVC target on Windows)
- **Visual Studio 2022** C++ Desktop build tools (Windows)
- **FFmpeg & FFprobe** on `PATH` (or `FFMPEG_PATH`)
- **Node.js** (optional; used only for `node --check` JavaScript syntax checks)
- **Chrome or Edge** (for testing the companion extension)

## Local Setup & Commands

```powershell
# Run Rust tests
cargo test --workspace

# Run desktop unit tests & check compilation
cargo test --manifest-path crates/intclip-desktop/Cargo.toml
cargo check --manifest-path crates/intclip-desktop/Cargo.toml

# Build binaries
cargo build -p intclip-engine
cargo build --manifest-path crates/intclip-desktop/Cargo.toml

# Check JavaScript syntax for extension & desktop frontend
node --check extension/background.js
node --check extension/content.js
node --check extension/popup.js
node --check crates/intclip-desktop/frontend/app.js

# Package Windows portable ZIP, extension ZIP, checksums (and NSIS if cargo-tauri is installed)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

To test the browser extension, open `chrome://extensions` or `edge://extensions`, enable **Developer mode**, load `extension/` unpacked, and click **Reload** (`↻`) after changes.

## Commit & Pull Request Guidelines

- Use [Conventional Commits](https://www.conventionalcommits.org/) for commit subjects, for example:
  - `feat(engine): ...`
  - `fix(extension): ...`
  - `docs: ...`
  - `chore(icons): ...`
  - `ci: ...`
- Keep PRs focused and commit unrelated changes separately.
- Describe **what changed**, **why**, and **how you verified it**.

### PR Checklist

- [ ] Relevant Rust tests pass (`cargo test --workspace`, `cargo test --manifest-path crates/intclip-desktop/Cargo.toml`).
- [ ] `cargo check --manifest-path crates/intclip-desktop/Cargo.toml` passes.
- [ ] Changed JS files pass `node --check`.
- [ ] Desktop UI changes comply with Tauri CSP (no inline `<script>` or `style=""`).
- [ ] Docs are updated if routes, settings, env vars, permissions, or packaging behavior changed.
- [ ] No secrets, tokens, or generated `dist/`/`downloads/` artifacts are committed.

## Reporting Bugs & Suggesting Features

Open an issue on [GitHub Issues](https://github.com/ichsnn/IntClip/issues) with:

- IntClip version & storage mode (`Installed` or `Portable`)
- OS and browser version (if extension-related)
- Steps to reproduce and expected vs actual behavior
- Relevant error message (please strip private URLs, cookies, or proxy credentials)

## License

By contributing, you agree that your contributions will be licensed under the [MIT License](LICENSE).
