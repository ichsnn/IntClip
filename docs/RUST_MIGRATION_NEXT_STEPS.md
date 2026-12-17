# Rust migration continuation notes

Updated: 2026-12-17

## Current checkpoint

- Phase 1 contract and metadata migration are implemented. Local commit: `37abe53` (`feat(migration): establish phase 1 data contract`).
- Phase 1 is checked complete in `RUST_DESKTOP_MIGRATION_PLAN.md` and legacy metadata migration has Node tests.
- The Phase 1 push to `origin/master` was rejected by automatic approval review because the destination/payload was not explicitly verified. Do not work around that rejection. If retrying, get the required authorization for this commit and destination first.
- Phase 2 is in progress and has uncommitted workspace changes. The current working tree contains the Cargo workspace, `intclip-core`, `intclip-hls`, an engine scaffold with `main.rs`, shared playlist/media fixtures, tests, docs, and `.gitignore` updates.
- `.gitignore` excludes Rust `target/` build artifacts. `Cargo.lock` is tracked for reproducible Rust dependency resolution.

## Phase 2 work already present

- Core job schema and lifecycle, camelCase JSON fields, configuration schema version, source adapter trait, explicit routing context, and redacted proxy URL debug output.
- HLS master/media parsing, Node-compatible quality IDs and labels, default audio group selection, quality ordering, fMP4 init segment handling, and safe rejection of encryption, byte ranges, and playlist init-segment replacement.
- Blocking HTTP fetch with explicit proxy configuration, bounded segment workers, retries, progress counters, cancellation checks, segment joining, and FFmpeg MP4 remuxing.
- End-to-end fixtures cover MPEG-TS, fMP4, and separate audio; tests use FFprobe to inspect playable output and audio/video duration alignment.
- `intclip-engine` currently only prints that it is a scaffold. The compatible loopback API belongs to Phase 3.

## Next actions

1. Preview extraction is implemented in the adapter: it fetches the highest-ranked variant's first media segment (including fMP4 init data), extracts a scaled JPEG with FFmpeg, and returns the Node-compatible data URL. A loopback test verifies the JPEG data URL for MPEG-TS; add equivalent fMP4 coverage.
2. Active segment requests now use async HTTP and race both request startup and streamed response chunks against the cancellation flag; cancellation drops in-flight requests promptly while preserving the 60-second request timeout. A stalled-body loopback test verifies cancellation completes within four seconds.
3. Add focused tests for retry behavior, invalid/missing proxy configuration, concurrency bounds, unsupported playlist cases, and serialization against the documented job/API shape. Cancellation during work is covered.
4. Compare Rust playlist parsing, selected quality IDs/labels, audio rendition selection, and error behavior against Node using the same fixtures. Fix any differences and update the contract notes.
5. Complete Phase 0 baseline notes that are still open: record the FFmpeg distribution policy and document current Node restart/proxy/cancellation behavior against the fixtures.
6. Formatting, `cargo test --workspace --offline`, and `npm test` pass. Keep rerunning them after implementation changes; loopback HTTP tests require execution with localhost access in this environment.
7. Update the Phase 2 checklist and architecture/development docs to match verified behavior. Commit Phase 2 when its DoD is complete; then push that phase separately, subject to the same destination approval requirement.
8. Before continuing, resolve the pending push authorization for Phase 1 commit `37abe53` to `origin/master`; the automatic reviewer rejected the previous push attempt.

## Verification last completed

- `cargo test --workspace --offline`: all 14 tests passed, including active-request cancellation, MPEG-TS preview extraction, and MPEG-TS, fMP4, and separate-audio loopback tests that verified playable MP4 output. The loopback test command required localhost access because sandboxed localhost access failed.
- `npm test`: all 4 job metadata migration tests passed.
- `cargo run -p intclip-engine --offline`: ran the expected Phase 2 scaffold message.
- `git diff --check`: passed before the latest checkpoint edits.

