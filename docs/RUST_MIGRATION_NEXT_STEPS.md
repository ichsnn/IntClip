# Rust migration continuation notes

Updated: 2026-12-19

## Current checkpoint

- Phase 1 contract and metadata migration are implemented. Local commit: `37abe53` (`feat(migration): establish phase 1 data contract`).
- Phase 1 is checked complete in `RUST_DESKTOP_MIGRATION_PLAN.md` and legacy metadata migration has Node tests.
- Phase 1 was later included in the verified push of `54e6c25` to `origin/master`; there is no outstanding Phase 1 push authorization.
- Phase 2 implementation is complete and tracked in the commit history; the current turn adds shared cross-language parity fixtures and closes its checklist.
- `.gitignore` excludes Rust `target/` build artifacts. `Cargo.lock` is tracked for reproducible Rust dependency resolution.

## Phase 2 work already present

- Core job schema and lifecycle, camelCase JSON fields, configuration schema version, source adapter trait, explicit routing context, and redacted proxy URL debug output.
- HLS master/media parsing, one nested-master resolution step, Node-compatible quality IDs and labels, default audio group selection (including nested masters), quality ordering, fMP4 init segment handling, and safe rejection of encryption, byte ranges, and playlist init-segment replacement.
- Explicitly routed playlist HTTP and cancellable async segment HTTP, bounded workers, retries, progress counters, cancellation, segment joining, and FFmpeg MP4 remuxing.
- End-to-end fixtures cover MPEG-TS, fMP4, and separate audio; tests use FFprobe to inspect playable output and audio/video duration alignment.
- `intclip-engine` has moved from scaffold to a Rust loopback API host; Phases 3, 4, 5, and 6 are implemented and verified. Next up: Phase 7 (local API security hardening, CI workflows, release packaging automation, and Node.js retirement).

## Phase 3 implementation

- Implemented loopback API routes for health, job listing/detail, IP check, quality inspection, thumbnails, download start, cancellation, deletion, and file delivery.
- Added `INTCLIP_PORT` (defaults to 8787), `INTCLIP_DATA_DIR` (defaults to `./downloads`), and optional `INTCLIP_HANDSHAKE_FILE`; `/health` identifies runtime and engine version.
- Added OS-managed file locking on the data root. The lock file stays in place while the OS lock itself is released at process exit, including crashes.
- Job snapshots persist in `.jobs/`; startup marks active jobs as interrupted. Public job responses omit the source URL, and output files remain when history entries are deleted.
- Compile validation is being completed. The compatibility routes preserve the Node request/response envelopes. API authentication is still not provided; host binding and validation are not an authentication mechanism.
- Runtime selection for development: `npm start` launches Node; `cargo run -p intclip-engine --offline` launches Rust. Do not run both at once against the same port or data directory. Set `INTCLIP_DATA_DIR` when isolating Rust data.
- Verification gate: `cargo check --workspace --offline` and extension/desktop smoke tests pass. Local API authentication (session token / Native Messaging) remains a follow-up security hardening item.

## Next actions

1. Preview extraction is implemented in the adapter: it fetches the highest-ranked variant's first media segment (including fMP4 init data), extracts a scaled JPEG with FFmpeg, and returns the Node-compatible data URL. Loopback tests verify MPEG-TS and fMP4 JPEG data URLs.
2. Active segment requests now use async HTTP and race both request startup and streamed response chunks against the cancellation flag; cancellation drops in-flight requests promptly while preserving the 60-second request timeout. A stalled-body loopback test verifies cancellation completes within four seconds.
3. Error tests cover HTTP status normalization, empty-segment retry exhaustion, source URL validation, stale quality selection, malformed headers/variant URIs, session keys, low-latency parts, byte ranges, init-map errors, proxy errors, and stable user-facing messages.
4. Shared results and deterministic error messages are defined in `fixtures/hls/parity.json` and tested by Node and Rust against the same master, fMP4, and error cases. Node/Rust parity fixes align timestamps, bitrate/resolution parsing, nested masters, source-quality selection, URL validation, playlist header/URI/map errors, encryption/byte-range/low-latency rejection, empty-segment retry handling, proxy validation, FFmpeg errors, and normalized network errors. HTTP response envelopes remain Phase 3 work.
5. Phase 0 baseline notes and the initial FFmpeg packaging policy are recorded in `RUST_DESKTOP_MIGRATION_PLAN.md`.
6. Formatting, `cargo test --workspace --offline`, and `npm test` pass. Keep rerunning them after implementation changes; loopback HTTP tests require execution with localhost access in this environment.
7. Phase 2 DoD and development docs are updated with links to the shared parity fixture and both test suites. Next implement the Rust loopback API for Phase 3.

## Verification last completed

- `cargo test --workspace --offline`: all 31 tests passed, including shared Node/Rust fixture parity, error behavior, serialization, unsupported playlist cases, nested-master download/preview, active-request cancellation, retries, concurrency bounds, proxy validation, and playable remux outputs. Loopback tests require localhost access outside the sandbox.
- `npm test`: all 7 tests passed, including shared master/media/error parity fixtures and the 4 job metadata migration tests.
- `cargo run -p intclip-engine --offline`: ran the expected Phase 2 scaffold message.
- `git diff --check`: passed before the latest checkpoint edits.

