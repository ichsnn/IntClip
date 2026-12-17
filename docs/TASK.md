# Development Plan: HLS Downloader — Persistent Download State

## 1. Project Overview

Develop an improved version of the existing Chrome Extension + Node.js HLS Downloader.

The primary objective is to implement persistent download state so that users can close the Chrome Extension popup, reopen it, and continue monitoring an active download without losing progress information.

### Existing Features to Preserve

- Chrome Extension Manifest V3.
- Node.js local download engine.
- HLS `.m3u8` playlist downloader.
- Parallel segment downloading.
- Configurable worker count.
- Automatic HLS playlist detection.
- Video playback detection.
- HTTP, HTTPS, and SOCKS5 proxy support.
- Direct connection mode.
- Proxy egress IP checking.
- FFmpeg remuxing to MP4.
- Download retry mechanism.

Do not remove or redesign existing features unless necessary for compatibility.

---

## 2. Main Problem

Currently, download state is maintained inside the popup JavaScript using variables such as:

- `activeJob`
- `pollTimer`
- `jobProgress`

Chrome destroys the popup context when it closes.

When users reopen the popup:
- `activeJob` becomes null.
- Progress polling does not resume.
- Progress information disappears.
- Users cannot easily monitor an existing download.

The Node.js download process may still be running, but the popup has lost its reference to the job.

---

## 3. Required Architecture

Implement persistent job tracking using three components.

### A. Node.js Download Engine

Node.js must remain responsible for:
- Executing downloads.
- Managing parallel workers.
- Tracking segment completion.
- Calculating download speed.
- Managing FFmpeg.
- Maintaining job status.

Add or improve these API endpoints:

GET /health

GET /jobs

GET /jobs/:id

POST /download

POST /jobs/:id/cancel

GET /jobs/:id/file

The `GET /jobs` endpoint must return all active jobs and recently completed jobs.

Suggested job response:

{
  "id": "job-123",
  "status": "downloading",
  "phase": "downloading_segments",
  "progress": 65,
  "completedSegments": 650,
  "totalSegments": 1000,
  "speedBytesPerSec": 4404019,
  "fileName": "video.mp4",
  "createdAt": 1790000000000,
  "updatedAt": 1790000100000
}

Persist job metadata on disk so that the engine can recover job information after a restart.

Do not persist sensitive proxy credentials in job metadata.

### B. Chrome Extension Background Service Worker

Use `chrome.storage.local` to persist the currently tracked job ID.

Required behavior:

1. When a download starts, receive the job ID.
2. Save the job ID using `chrome.storage.local`.
3. Maintain job tracking independently of popup lifetime.
4. Restore active job information when the extension service worker wakes up.
5. Query the Node.js engine for current job state.
6. Update stored state when progress changes.
7. Preserve completed and failed job information.

Do not rely on global JavaScript variables for persistent state.

Use Chrome alarms or another MV3-compatible mechanism if background polling is required.

The background service worker must not be responsible for executing the actual download. Node.js owns that process.

### C. Popup UI

On popup initialization:

1. Load the stored job ID.
2. Query Node.js for job status.
3. If an active job exists, restore its progress.
4. Start polling the job API.
5. Display the current status.

The popup must also support restoring a job if the background service worker was suspended.

When the popup closes, only the UI polling should stop. The actual download must continue.

---

## 4. Persistent Download State

Implement the following state machine:

- idle
- queued
- downloading_playlist
- downloading_segments
- merging
- remuxing
- completed
- error
- cancelled

The UI must display the correct state after reopening the popup.

### Progress information

Display:

- Download filename.
- Current phase.
- Percentage.
- Completed segments.
- Total segments.
- Download speed.
- Elapsed time.
- Error message, if applicable.
- Output file availability.

Do not reset progress when the popup is reopened.

Progress should be derived from the Node.js engine, not from a local popup counter.

---

## 5. Multiple Download Support

Prepare the architecture to support multiple simultaneous download jobs.

Requirements:

- Maintain a list of jobs.
- Display all active jobs.
- Allow users to monitor each job.
- Prevent duplicate job creation caused by repeated clicks.
- Preserve individual job progress.
- Allow users to cancel a specific job.

Do not make multi-download support mandatory if it requires a major architectural rewrite. The first release must reliably support one persistent job.

---

## 6. Auto HLS Detection

Preserve the existing automatic HLS detection functionality.

Expected behavior:

- Detect `.m3u8` playlist requests.
- Associate detected streams with the active tab.
- Display detected streams in the popup.
- Allow users to select a detected playlist.
- Populate the download URL field.

Important compatibility requirements:

- YouTube may use DASH rather than HLS.
- Do not assume every video has an `.m3u8` URL.
- Do not bypass DRM or protected streaming.
- Do not break normal HTML5 video playback detection.

---

## 7. Proxy and Network Configuration

Preserve both network modes.

### Direct Connection

- No proxy configuration required.
- Use the system network route.
- VPN may be used at operating-system level.

### Proxy Mode

- Read `HLS_PROXY_URL` from the Node.js environment.
- Support HTTP, HTTPS, and SOCKS5 where implemented.
- Fail closed if proxy mode is selected but proxy configuration is missing.
- Never silently fall back to direct connection.

Do not expose proxy passwords in popup logs or persistent job metadata.

---

## 8. Error Handling

Handle these scenarios:

1. Popup closes during download.
2. Popup reopens during download.
3. Chrome service worker is suspended.
4. Node.js engine temporarily becomes unavailable.
5. Node.js restarts.
6. Download fails.
7. Network disconnects.
8. Proxy configuration is invalid.
9. FFmpeg fails.
10. Download completes while popup is closed.

The UI must distinguish between:
- Engine unavailable.
- Download still running.
- Download completed.
- Download failed.
- Job state unavailable after engine restart.

Never display a fabricated progress percentage.

---

## 9. Testing Requirements

The coding agent must perform these tests:

### Test A — Popup Persistence

1. Start an HLS download.
2. Wait until progress reaches approximately 20%.
3. Close the popup.
4. Wait 10 seconds.
5. Reopen the popup.
6. Verify that the same job and updated progress appear.

Expected result: progress is restored.

### Test B — Popup Reopening

1. Start download.
2. Close and reopen popup multiple times.
3. Verify that no duplicate jobs are created.
4. Verify that progress remains accurate.

### Test C — Completion While Popup Is Closed

1. Start a short download.
2. Close popup.
3. Wait until the download finishes.
4. Reopen popup.

Expected result: completed status is displayed and the output file remains available.

### Test D — Engine Restart

1. Start a download.
2. Restart Node.js.
3. Verify job recovery behavior.

If the process cannot safely resume segment downloads, mark the job as interrupted rather than falsely reporting that it is still downloading.

### Test E — Proxy Modes

Test:
- Direct mode.
- Direct mode with Windows VPN active.
- Proxy mode with valid configuration.
- Proxy mode with missing configuration.

### Test F — Regression

Verify:
- HLS detection still works.
- Worker configuration still works.
- FFmpeg remux still works.
- Download output is valid.
- Existing UI controls remain functional.

---

## 10. Deliverables

The coding agent must provide:

1. Updated Chrome Extension source.
2. Updated Node.js engine source.
3. Updated Manifest V3 configuration.
4. Updated README.
5. Installation instructions.
6. Configuration instructions.
7. Test report.
8. Final ZIP package.

Suggested output filename:

hls-parallel-downloader-v2-persistent.zip

---

## 11. Implementation Priority

### Phase 1 — Critical
- Persistent job ID.
- Node.js job listing endpoint.
- Popup state restoration.
- Reliable progress polling.

### Phase 2 — Reliability
- Background service worker integration.
- Job metadata persistence.
- Error recovery.
- Completed job restoration.

### Phase 3 — Improvements
- Multiple download jobs.
- Cancel download.
- Download history.
- Notification when download finishes.

---

## 12. Important Development Instructions

Before modifying the code:

1. Inspect the entire existing project.
2. Read the current README.
3. Understand the existing Node.js API and popup communication.
4. Identify the actual job data structure.
5. Preserve all existing functionality.
6. Avoid rewriting the project unnecessarily.

Do not claim the project is tested unless the tests have actually been executed.

The most important acceptance criterion:

**A user must be able to close the Chrome Extension popup, reopen it at any time, and see the accurate current state of the same download without restarting the download.**
