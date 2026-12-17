# Rust migration continuation notes

Updated: 2026-12-17

## Current checkpoint

- Phase 1 contract and metadata migration are implemented. Local commit: `37abe53` (`feat(migration): establish phase 1 data contract`).
- Phase 1 is checked complete in `RUST_DESKTOP_MIGRATION_PLAN.md` and legacy metadata migration has Node tests.
- Phase 1 was later included in the verified push of `54e6c25` to `origin/master`; there is no outstanding Phase 1 push authorization.
- Phase 2 is in progress and has uncommitted workspace changes. The current working tree contains the Cargo workspace, `intclip-core`, `intclip-hls`, an engine scaffold with `main.rs`, shared playlist/media fixtures, tests, docs, and `.gitignore` updates.
- `.gitignore` excludes Rust `target/` build artifacts. `Cargo.lock` is tracked for reproducible Rust dependency resolution.

## Phase 2 work already present

- Core job schema and lifecycle, camelCase JSON fields, configuration schema version, source adapter trait, explicit routing context, and redacted proxy URL debug output.
- HLS master/media parsing, one nested-master resolution step, Node-compatible quality IDs and labels, default audio group selection (including nested masters), quality ordering, fMP4 init segment handling, and safe rejection of encryption, byte ranges, and playlist init-segment replacement.
- Explicitly routed playlist HTTP and cancellable async segment HTTP, bounded workers, retries, progress counters, cancellation, segment joining, and FFmpeg MP4 remuxing.
- End-to-end fixtures cover MPEG-TS, fMP4, and separate audio; tests use FFprobe to inspect playable output and audio/video duration alignment.
- `intclip-engine` currently only prints that it is a scaffold. The compatible loopback API belongs to Phase 3.

## Next actions

1. Preview extraction is implemented in the adapter: it fetches the highest-ranked variant's first media segment (including fMP4 init data), extracts a scaled JPEG with FFmpeg, and returns the Node-compatible data URL. Loopback tests verify MPEG-TS and fMP4 JPEG data URLs.
2. Active segment requests now use async HTTP and race both request startup and streamed response chunks against the cancellation flag; cancellation drops in-flight requests promptly while preserving the 60-second request timeout. A stalled-body loopback test verifies cancellation completes within four seconds.
3. Retry after an HTTP 503, invalid proxy configuration, concurrency bounds, cancellation during work, core job serialization, HLS inspection serialization, and unsupported session-key/low-latency/init-byte-range cases are covered. Expand the unsupported-playlist matrix as parity work progresses.
4. Parity review fixed the documented timestamp keys (`createdAt`, etc.), `BANDWIDTH=0` fallback, and uppercase `X` in resolution values. Nested-master resolution for downloads and previews, including nested default audio, is covered. Rust deliberately rejects session keys and low-latency parts while the Node media parser currently ignores those tags; continue comparing edge-case errors and nested-master selection fixtures.
5. Phase 0 baseline notes and the initial FFmpeg packaging policy are recorded in `RUST_DESKTOP_MIGRATION_PLAN.md`.
6. Formatting, `cargo test --workspace --offline`, and `npm test` pass. Keep rerunning them after implementation changes; loopback HTTP tests require execution with localhost access in this environment.
7. Update the Phase 2 checklist and architecture/development docs to match verified behavior. Commit Phase 2 when its DoD is complete; then push that phase separately, subject to the same destination approval requirement.

## Verification last completed

- `cargo test --workspace --offline`: all 24 tests passed, including serialization, unsupported playlist cases, Node bandwidth fallback parity, nested-master download/preview, active-request cancellation, retry, concurrency bounds, invalid proxy configuration, MPEG-TS/fMP4 preview extraction, and end-to-end remux tests. The loopback test command requires localhost access because sandboxed localhost access fails.
- `npm test`: all 4 job metadata migration tests passed.
- `cargo run -p intclip-engine --offline`: ran the expected Phase 2 scaffold message.
- `git diff --check`: passed before the latest checkpoint edits.

