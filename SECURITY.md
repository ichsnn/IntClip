# Security Policy

## Supported Versions

Security fixes are provided for the latest minor release line:

| Version | Supported |
| --- | --- |
| `0.1.x` | Yes |
| `< 0.1.0` | No |

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues.

Instead, open a private report via **GitHub Security Advisories**:

- [Report a vulnerability privately](https://github.com/ichsnn/IntClip/security/advisories/new)

Include:

- Affected component (`intclip-desktop`, `intclip-engine`, `intclip-hls`, `extension`, or packaging scripts)
- IntClip version and storage mode (`Installed` or `Portable`)
- Steps to reproduce or proof-of-concept
- Potential impact (please strip any private media URLs, tokens, cookies, or proxy credentials)

We aim to acknowledge reports within **72 hours** and coordinate a fix before public disclosure.

## Security Architecture Summary

IntClip is designed with strict local-only defaults:

- **Loopback-only API**: `intclip-engine` binds exclusively to `127.0.0.1` (default port `8787`).
- **No wildcard CORS**: `Access-Control-Allow-Origin: *` is disabled. Requests require either an allowed browser extension origin or the per-session 256-bit CSPRNG token (`X-IntClip-Token` written to `engine-handshake.json`).
- **Optional strict mode**: Set `INTCLIP_REQUIRE_TOKEN=1` to require `X-IntClip-Token` for every client, and `INTCLIP_ALLOWED_EXTENSION_IDS` to restrict allowed extension IDs.
- **Defense in depth**: Browser-origin requests carrying mismatched `Referer` or cross-site `Sec-Fetch-Site` headers are rejected.
- **Fail-closed proxy routing**: When proxy mode is selected, missing/invalid `HLS_PROXY_URL` or failed egress IP verification aborts the operation rather than falling back to direct networking.
- **Secret hygiene**: Proxy credentials remain strictly in the engine environment and are never written to extension storage, job metadata, API responses, or logs.
- **Strict WebView CSP**: The Tauri desktop frontend disallows inline scripts and inline styles.

## Out of Scope

- Requests to bypass DRM, encrypted HLS (`EXT-X-KEY`), authentication walls, paywalls, or anti-bot protections.
- Issues caused by exposing `intclip-engine` beyond `127.0.0.1` (LAN or public internet), which is unsupported.
- Third-party vulnerabilities in user-installed `ffmpeg` or `yt-dlp` binaries (report those upstream and update them).
