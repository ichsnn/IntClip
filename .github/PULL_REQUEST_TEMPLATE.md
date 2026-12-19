## Summary

<!-- Briefly describe what changed and why. -->

## Linked Issue

<!-- e.g., Fixes #12 -->

## Type of Change

- [ ] Bug fix (`fix`)
- [ ] New feature (`feat`)
- [ ] Refactor / cleanup (`refactor` / `chore`)
- [ ] Documentation (`docs`)
- [ ] CI / Packaging (`ci` / `build`)

## Verification

<!-- Describe the commands and manual checks you ran. -->

- [ ] `cargo test --workspace`
- [ ] `cargo test --manifest-path crates/intclip-desktop/Cargo.toml`
- [ ] `cargo check --manifest-path crates/intclip-desktop/Cargo.toml`
- [ ] `node --check` on modified JavaScript files

## Invariants Checklist

- [ ] Keeps IntClip limited to authorized, unencrypted streams (no DRM/encryption/paywall bypass).
- [ ] Preserves fail-closed proxy behavior (no silent fallback to direct networking).
- [ ] Keeps `intclip-engine` bound to `127.0.0.1` without wildcard CORS (`*`) or logging secrets/source URLs.
- [ ] Desktop UI changes comply with Tauri CSP (no inline `<script>` or `style=""`).
- [ ] Does not delete downloaded MP4 files by default during history clear or uninstall.
- [ ] Updated docs if API routes, settings, env vars, permissions, or packaging changed.
