# IntClip API and Data Contract v1

This document records the Node engine behavior that the Rust engine must preserve during migration. It is a compatibility baseline, not a promise that every future source type is already supported. JSON examples omit volatile IDs, timestamps, and media bytes where noted.

## HTTP API examples

Base URL: `http://127.0.0.1:8787`. JSON responses use `application/json`; errors use `{ "error": "message" }`. `sourceUrl` and proxy credentials are never returned by public job endpoints. Timestamps are Unix milliseconds.

### Health and jobs

```http
GET /health
```
```json
{ "ok": true, "service": "HLS Privacy Engine", "proxyConfigured": false }
```

```http
GET /jobs
GET /jobs/9a4d... 
```
```json
{ "jobs": [{ "id": "9a4d...", "sourceType": "hls", "status": "downloading_segments", "phase": "downloading_segments", "progress": 45, "downloadedBytes": 1200000, "completedSegments": 9, "totalSegments": 20, "speedBytesPerSec": 400000, "elapsedMs": 3000, "error": null, "route": "direct", "egressIp": "203.0.113.4", "fileName": "clip.mp4", "createdAt": 1797490000000, "updatedAt": 1797490003000, "startedAt": 1797490000000, "finishedAt": null, "qualityLabel": "720p", "fileAvailable": false }] }
```
`GET /jobs/:id` returns one job object (same shape as list items), or HTTP 404. `sourceType` is added by contract v1 normalization; older records without it mean `hls` because the legacy engine only implemented HLS. Segment counters are optional for other sources.

### Inspect, preview, and start

```http
POST /qualities
Content-Type: application/json
{ "url": "https://media.example/master.m3u8", "useProxy": false }
```
```json
{ "qualities": [{ "id": "3", "label": "720p · ~1.8 Mbps", "width": 1280, "height": 720, "bandwidth": 1800000 }], "selectedId": "3" }
```

```http
POST /thumbnail
Content-Type: application/json
{ "url": "https://media.example/master.m3u8", "useProxy": false }
```
```json
{ "thumbnail": "data:image/jpeg;base64,..." }
```
`thumbnail` may be `null` if a preview cannot be produced.

```http
POST /download
Content-Type: application/json
{ "url": "https://media.example/master.m3u8", "outputName": "clip", "qualityId": "3", "concurrency": 8, "useProxy": false }
```
```http
HTTP/1.1 202 Accepted
{ "id": "9a4d..." }
```
`concurrency` is clamped to 1–32 (default 8). A selected proxy route fails closed if no proxy is configured. Validation/start errors use `{ "error": "message" }` and HTTP 400.

### Cancel, remove history, and retrieve output

```http
POST /jobs/9a4d.../cancel
```
Returns the updated job object. Missing jobs return 404; already terminal jobs return 409.

```http
DELETE /jobs/9a4d...
DELETE /jobs/9a4d...?deleteFile=1
```
```json
{ "ok": true, "id": "9a4d..." }
```
Only terminal records can be removed; active jobs return 409. By default, removing history retains output media. `?deleteFile=1` also deletes a completed job's MP4; clients should ask the user before sending this option.

```http
GET /jobs/9a4d.../file
```
Returns the completed MP4 as `video/mp4` with attachment filename. Missing/unavailable output returns 404.

`GET /ip-check?proxy=1` returns `{ "route": "proxy", "egressIp": "203.0.113.4" }`; failures return HTTP 502 with an error object. This route is recorded here because it is part of the existing client contract, although Phase 1's compatibility examples above focus on job operations.

## Job and metadata schema

Job metadata is a UTF-8 JSON object, one file per job. `schemaVersion: 1` identifies this persisted representation. The internal record includes private `sourceUrl`; public API snapshots omit it. `configSchemaVersion: 1` is reserved for persisted application configuration. The current Node engine has no standalone configuration file: proxy configuration is environment-only (`HLS_PROXY_URL`) and extension preferences live in Chrome storage. Do not invent a config file or copy proxy secrets into metadata as part of compatibility work.

Generic v1 job fields:

```json
{
  "schemaVersion": 1,
  "id": "9a4d...",
  "sourceType": "hls",
  "status": "completed",
  "phase": "completed",
  "progress": 100,
  "fileName": "clip.mp4",
  "createdAt": 1797490000000,
  "updatedAt": 1797490010000,
  "startedAt": 1797490000000,
  "finishedAt": 1797490010000,
  "speedBytesPerSec": 400000,
  "elapsedMs": 10000,
  "error": null,
  "output": { "path": "downloads/9a4d...-clip.mp4", "sizeBytes": 5242880 },
  "completedSegments": 20,
  "totalSegments": 20,
  "downloadedBytes": 5000000,
  "route": "direct",
  "egressIp": "203.0.113.4",
  "qualityLabel": "720p",
  "sourceUrl": "https://media.example/master.m3u8"
}
```

`completedSegments`, `totalSegments`, `downloadedBytes`, `qualityLabel`, `route`, `egressIp`, and `output` are optional where they do not apply. Output paths are references; job-history deletion does not own or delete a file. The current Node file format has `fileUrl` and `fileSize` instead of `output`; v1 migration maps these into `output` while preserving legacy fields needed by the Node runtime.

Migration rules: a missing `schemaVersion` means legacy version 0; v0 is HLS. Migration fills `sourceType`, wraps `fileUrl`/`fileSize` into `output`, sets `schemaVersion` to 1, and keeps unknown fields. Running it again is a no-op. Unknown future schema versions must be rejected for writing and retained unchanged for recovery/inspection rather than downgraded.

## Data locations and legacy migration

| Data | Current Node location | Contract destination |
| --- | --- | --- |
| Job records | `<repo>/downloads/.jobs/<id>.json` | User application data directory, in an engine-owned versioned jobs store |
| Completed media | `<repo>/downloads/<id>-<fileName>` | Existing location retained; future output location is user-selected |
| Proxy | `HLS_PROXY_URL` environment variable | Secret-bearing runtime configuration only; never in metadata |
| Extension preferences | `chrome.storage.local` | Import applicable worker/route settings during the later runtime switch |

When the Rust app data directory is first established, scan legacy metadata and index existing output files by the recorded job ID/filename. Copy metadata into the new store only after validation and backup; leave legacy JSON and media in place until rollback is no longer needed. A missing media file marks output unavailable but does not invalidate job history. Interrupted active jobs become terminal `error` records with an interruption message; partial segment work is not resumable. These are Phase 4 operations; Phase 1 establishes the schema and migration rules only.

## Phase 1 evidence and DoD

- [x] Existing Node routes, public job shape, persistence location, output behavior, and proxy secrecy documented in this contract.
- [x] Generic job schema and metadata/config schema version policy defined.
- [x] Legacy v0-to-v1 metadata normalization implemented as an idempotent function, applied when loading existing Node records, and covered by tests for legacy, repeated, corrupt, and future-version inputs.
- [x] Data destination and non-destructive legacy migration rules defined.
- [x] Legacy migration behavior is covered by fixture-like test records; real user metadata remains untouched until runtime migration is explicitly implemented.
- [ ] Save representative request/response fixtures for every route and verify Node and Rust against the same fixtures in Phases 2–3.

