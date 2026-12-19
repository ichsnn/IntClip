const API = "http://127.0.0.1:8787";
const $ = id => document.getElementById(id);
let currentTabId = null;
const launching = new Set();
let toastTimer = null;
let streamRefreshPromise = null;
let ytdlpAvailable = null;
const DEFAULTS = { workerCount: 8, networkRoute: "proxy", useBrowserSession: false };
const FALLBACK_KEY = "hlsDownloaderState";
const DL_ICON = `<svg class="btn-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3v12"/><path d="m6 11 6 6 6-6"/><path d="M4 21h16"/></svg>`;
const qualityCache = new Map();
const qualityRequests = new Map();
const thumbnailCache = new Map();
const thumbnailRequests = new Map();

async function localGet(keysOrDefaults) {
  if (chrome.storage?.local) return chrome.storage.local.get(keysOrDefaults);
  const saved = JSON.parse(localStorage.getItem(FALLBACK_KEY) || "{}");
  if (Array.isArray(keysOrDefaults)) return Object.fromEntries(keysOrDefaults.filter(key => key in saved).map(key => [key, saved[key]]));
  return Object.fromEntries(Object.entries(keysOrDefaults).map(([key, fallback]) => [key, saved[key] ?? fallback]));
}
async function localSet(values) {
  if (chrome.storage?.local) return chrome.storage.local.set(values);
  const saved = JSON.parse(localStorage.getItem(FALLBACK_KEY) || "{}");
  localStorage.setItem(FALLBACK_KEY, JSON.stringify({ ...saved, ...values }));
}

async function getCurrentTab() {
  const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
  currentTabId = tabs[0]?.id ?? null;
}

function hostOf(rawUrl) {
  try { return new URL(rawUrl).hostname; } catch { return "Detected HLS"; }
}

function refreshStreams(manual = false) {
  if (currentTabId == null) return Promise.resolve();
  const list = $("streamList");
  const refreshButton = $("refreshStreams");
  if (!manual && list.contains(document.activeElement) && document.activeElement.matches(".quality-select")) {
    return Promise.resolve();
  }
  if (streamRefreshPromise) {
    if (!manual) return streamRefreshPromise;
    refreshButton.disabled = true;
    refreshButton.classList.add("spinning");
    $("detectState").textContent = "Refreshing…";
    list.classList.add("refreshing");
    const overlay = document.createElement("div"); overlay.className = "refresh-overlay"; overlay.setAttribute("role", "status");
    const spinner = document.createElement("span"); spinner.className = "loading-spinner";
    const label = document.createElement("span"); label.textContent = "Refreshing detected streams…";
    overlay.append(spinner, label); list.replaceChildren(overlay);
    return streamRefreshPromise.finally(() => {
      refreshButton.disabled = false;
      refreshButton.classList.remove("spinning");
      list.classList.remove("refreshing");
      list.querySelector(".refresh-overlay")?.remove();
    });
  }
  if (manual) {
    refreshButton.disabled = true;
    refreshButton.classList.add("spinning");
    $("detectState").textContent = "Refreshing…";
    list.classList.add("refreshing");
    const overlay = document.createElement("div"); overlay.className = "refresh-overlay"; overlay.setAttribute("role", "status");
    const spinner = document.createElement("span"); spinner.className = "loading-spinner";
    const label = document.createElement("span"); label.textContent = "Refreshing detected streams…";
    overlay.append(spinner, label); list.replaceChildren(overlay);
  }
  const request = (async () => {
    try {
      const settings = await localGet(DEFAULTS);
      const data = await chrome.runtime.sendMessage({ type: "GET_STREAMS", tabId: currentTabId, useBrowserSession: settings.useBrowserSession === true });
      if (manual) await new Promise(resolve => setTimeout(resolve, 350));
      list.replaceChildren();
      const streams = data?.streams || [];
      $("detectState").textContent = streams.length ? `${streams.length} found` : "Scanning this tab";
      if (!streams.length) {
        const empty = document.createElement("p");
        empty.className = "empty";
        empty.textContent = "HLS playlists will show up here when this page requests them. Video playback is not required.";
        list.append(empty);
        return;
      }
      for (const [streamIndex, item] of streams.entries()) {
        const row = document.createElement("article"); row.className = "stream-card";
        const thumbnail = document.createElement("div"); thumbnail.className = "thumbnail";
        const preview = thumbnailCache.get(item.url);
        const thumbnailSource = preview || item.thumbnail;
        if (thumbnailSource) {
          const img = document.createElement("img"); img.src = thumbnailSource; img.alt = "Video thumbnail";
          img.onerror = () => {
            img.remove(); thumbnail.classList.add("no-thumbnail");
            if (!thumbnailCache.has(item.url) && !thumbnailRequests.has(item.url) && item.thumbnailKind === "poster" && currentTabId != null) {
              chrome.runtime.sendMessage({ type: "GET_STREAMS", tabId: currentTabId, forceThumbnail: true })
                .then(() => refreshStreams()).catch(() => {});
            }
          };
          thumbnail.append(img);
        } else thumbnail.classList.add("no-thumbnail");
        const detail = document.createElement("div"); detail.className = "card-detail";
        const title = document.createElement("strong"); title.className = "video-title"; title.textContent = item.title || "HLS video"; title.title = title.textContent;
        const meta = document.createElement("span"); meta.className = "stream-meta"; meta.textContent = hostOf(item.url);
        const url = document.createElement("span"); url.className = "stream-url"; url.textContent = item.url; url.title = item.url;
        let qualityState = qualityCache.get(item.url);
        if (!qualityState) {
          qualityState = { loading: true, qualities: [], selected: null };
          qualityCache.set(item.url, qualityState);
          loadQualityOptions(item);
        }
        const needsYtdlp = requiresYtdlp(item, qualityState);
        const ytdlpMissing = needsYtdlp && ytdlpAvailable === false;
        if (streamIndex < 3 && item.sourceType !== "web" && !thumbnailCache.has(item.url) && !thumbnailRequests.has(item.url)) loadPlaylistThumbnail(item);
        const select = document.createElement("select"); select.className = "quality-select";
        const choices = ytdlpMissing && (!qualityState.qualities.length || qualityState.error)
          ? [{ id: "", label: "yt-dlp required" }]
          : qualityState.loading ? [{ id: "", label: "Loading qualities…" }]
          : qualityState.qualities.length ? qualityState.qualities : [{ id: "", label: "Auto · engine default" }];
        for (const quality of choices) {
          const option = document.createElement("option"); option.value = quality.id == null ? "" : String(quality.id); option.textContent = quality.label;
          select.append(option);
        }
        select.value = qualityState.selected ?? (qualityState.selectedId == null ? (choices[0]?.id ?? "") : String(qualityState.selectedId));
        select.disabled = ytdlpMissing || qualityState.loading || choices.length < 2;
        select.addEventListener("change", () => { qualityState.selected = select.value; });
        detail.append(title, meta);
        if (!ytdlpMissing) detail.append(select);
        detail.append(url);
        const action = document.createElement("button"); action.className = "download-button";
        action.innerHTML = launching.has(item.url) ? "Starting…" : `${DL_ICON}<span>Download</span>`;
        action.disabled = launching.has(item.url) || ytdlpMissing;
        if (ytdlpMissing) action.title = "Install yt-dlp in IntClip Desktop Settings to download this video";
        action.addEventListener("click", () => startDownload(item, action));
        row.append(thumbnail, detail, action);
        if (ytdlpMissing) {
          const warning = document.createElement("span");
          warning.className = "ytdlp-warning";
          warning.textContent = "Requires yt-dlp — Open IntClip Desktop → Settings (⚙) → Engine & Tools → Install.";
          row.append(warning);
        }
        list.append(row);
      }
    } catch {
      $("detectState").textContent = "Detection unavailable";
      if (manual) {
        const empty = document.createElement("p"); empty.className = "empty"; empty.textContent = "Could not refresh streams. Check extension and engine."; list.replaceChildren(empty);
      }
    }
  })();
  streamRefreshPromise = request.finally(() => {
    if (manual) {
      refreshButton.disabled = false;
      refreshButton.classList.remove("spinning");
      list.classList.remove("refreshing");
      list.querySelector(".refresh-overlay")?.remove();
    }
    streamRefreshPromise = null;
  });
  return streamRefreshPromise;
}

function loadQualityOptions(item) {
  const url = typeof item === "string" ? item : item.url;
  if (qualityRequests.has(url)) return qualityRequests.get(url);
  const request = (async () => {
    const settings = await localGet(DEFAULTS);
    const response = await fetch(`${API}/qualities`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url, useProxy: settings.networkRoute === "proxy", browserHeadersByOrigin: settings.useBrowserSession ? item.browserHeadersByOrigin : undefined })
    });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "Could not read playlist qualities.");
    const state = qualityCache.get(url);
    if (!state) return;
    state.loading = false;
    state.qualities = data.qualities || [];
    state.selectedId = data.selectedId;
    if (data.sourceType) state.sourceType = data.sourceType;
    if (data.thumbnail && !thumbnailCache.has(url)) thumbnailCache.set(url, data.thumbnail);
  })().catch(error => {
    const state = qualityCache.get(url);
    if (state) { state.loading = false; state.error = error.message; state.qualities = [{ id: "", label: "Auto · engine default" }]; }
  }).finally(() => {
    qualityRequests.delete(url);
    refreshStreams();
  });
  qualityRequests.set(url, request);
  return request;
}

function loadPlaylistThumbnail(item) {
  const url = typeof item === "string" ? item : item.url;
  const request = (async () => {
    const settings = await localGet(DEFAULTS);
    const response = await fetch(`${API}/thumbnail`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url, useProxy: settings.networkRoute === "proxy", browserHeadersByOrigin: settings.useBrowserSession ? item.browserHeadersByOrigin : undefined })
    });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "Preview unavailable");
    thumbnailCache.set(url, data.thumbnail || null);
  })().catch(() => {
    thumbnailCache.set(url, null);
  }).finally(() => {
    thumbnailRequests.delete(url);
    refreshStreams();
  });
  thumbnailRequests.set(url, request);
  return request;
}

async function loadSettings() {
  const saved = await localGet(DEFAULTS);
  $("workers").value = String(saved.workerCount);
  $("route").value = saved.networkRoute;
  $("useBrowserSession").checked = saved.useBrowserSession === true;
  chrome.runtime.sendMessage({ type: "SET_BROWSER_SESSION", enabled: $("useBrowserSession").checked }).catch(() => {});
}
$("workers").addEventListener("change", () => localSet({ workerCount: Number($("workers").value) }));
$("route").addEventListener("change", async () => {
  await localSet({ networkRoute: $("route").value });
  qualityCache.clear(); qualityRequests.clear();
  refreshStreams();
});
$("useBrowserSession").addEventListener("change", async () => {
  const enabled = $("useBrowserSession").checked;
  await localSet({ useBrowserSession: enabled });
  chrome.runtime.sendMessage({ type: "SET_BROWSER_SESSION", enabled }).catch(() => {});
  qualityCache.clear(); qualityRequests.clear();
  if (enabled) $("footerStatus").textContent = "Play or refresh the stream to capture session headers";
  refreshStreams();
});

function requiresYtdlp(item, qualityState) {
  return (qualityState?.sourceType || item?.sourceType) === "web";
}

async function checkEngine() {
  try {
    const response = await fetch(`${API}/health`);
    if (!response.ok) throw new Error();
    const data = await response.json();
    const prevYtdlp = ytdlpAvailable;
    ytdlpAvailable = typeof data.ytdlpAvailable === "boolean" ? data.ytdlpAvailable : null;
    $("connection").textContent = `● Engine connected${data.proxyConfigured ? " · Proxy ready" : " · Proxy not configured"}`;
    $("connection").classList.add("online");
    $("footerStatus").textContent = "Ready to download";
    if (prevYtdlp !== ytdlpAvailable) refreshStreams();
  } catch {
    ytdlpAvailable = null;
    $("connection").textContent = "● Engine offline — start the selected engine";
    $("connection").classList.remove("online");
    $("footerStatus").textContent = "Engine unavailable";
  }
}

async function checkIp() {
  $("ip").textContent = "Checking…";
  try {
    const proxy = $("route").value === "proxy" ? "1" : "0";
    const response = await fetch(`${API}/ip-check?proxy=${proxy}`);
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "IP check failed");
    $("ip").textContent = `${data.egressIp} (${data.route})`;
  } catch (error) { $("ip").textContent = `Check failed: ${error.message}`; }
}

async function startDownload(item, button) {
  if (launching.has(item.url)) return;
  if (requiresYtdlp(item, qualityCache.get(item.url)) && ytdlpAvailable === false) {
    $("footerStatus").textContent = "Requires yt-dlp: open IntClip Desktop → Settings (⚙) → Engine & Tools → Install.";
    return;
  }
  launching.add(item.url); button.disabled = true; button.textContent = "Starting…";
  try {
    const settings = await localGet(DEFAULTS);
    const response = await fetch(`${API}/download`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        url: item.url,
        sourceType: qualityCache.get(item.url)?.sourceType || item.sourceType,
        concurrency: Number(settings.workerCount) || 8,
        outputName: item.title || "HLS video",
        qualityId: qualityCache.get(item.url)?.selected ?? qualityCache.get(item.url)?.selectedId,
        useProxy: settings.networkRoute === "proxy",
        browserHeadersByOrigin: settings.useBrowserSession ? item.browserHeadersByOrigin : undefined
      })
    });
    const result = await response.json();
    if (!response.ok) throw new Error(result.error || "Could not start download.");
    const stored = await localGet(["trackedJobIds", "jobStatuses"]);
    await localSet({
      activeJobId: result.id,
      trackedJobIds: [...new Set([...(stored.trackedJobIds || []), result.id])],
      jobStatuses: { ...(stored.jobStatuses || {}), [result.id]: "queued" }
    });
    chrome.runtime.sendMessage({ type: "TRACK_JOB", id: result.id }).catch(() => {});
    $("footerStatus").textContent = "Download started";
    await refreshJobs();
  } catch (error) {
    $("footerStatus").textContent = error.message;
  } finally {
    launching.delete(item.url);
    button.disabled = false; button.innerHTML = `${DL_ICON}<span>Download</span>`;
  }
}

function elapsedText(job) {
  const elapsed = job.elapsedMs || (job.startedAt ? Date.now() - job.startedAt : 0);
  return `${Math.floor(elapsed / 60000)}:${String(Math.floor(elapsed / 1000) % 60).padStart(2, "0")}`;
}

function speedText(bytesPerSecond) {
  const speed = Number(bytesPerSecond) || 0;
  return speed >= 1_000_000
    ? `${(speed / 1_000_000).toFixed(1)} MB/s`
    : speed >= 1_000
      ? `${(speed / 1_000).toFixed(0)} KB/s`
      : `${Math.round(speed)} B/s`;
}

async function cancelJob(jobId) {
  try {
    await fetch(`${API}/jobs/${jobId}/cancel`, { method: "POST" });
    await refreshJobs();
  } catch { $("footerStatus").textContent = "Could not cancel download"; }
}

function confirmRemoveJob(job) {
  const dialog = $("removeDialog");
  const checkbox = $("deleteFileCheckbox");
  const option = $("deleteFileOption");
  $("removeDialogName").textContent = job.fileName || "This download";
  checkbox.checked = false;
  option.hidden = !job.fileAvailable;
  dialog.showModal();
  return new Promise(resolve => dialog.addEventListener("close", () => {
    resolve({ confirmed: dialog.returnValue === "remove", deleteFile: checkbox.checked });
  }, { once: true }));
}

async function removeJob(job) {
  const hasCompletedFile = job.status === "completed" && job.fileAvailable;
  const choice = hasCompletedFile
    ? await confirmRemoveJob(job)
    : { confirmed: true, deleteFile: false };
  if (!choice.confirmed) return;
  const jobId = job.id;
  try {
    const deleteFile = choice.deleteFile ? "?deleteFile=1" : "";
    const response = await fetch(`${API}/jobs/${jobId}${deleteFile}`, { method: "DELETE" });
    const result = await response.json();
    if (!response.ok) throw new Error(result.error || "Could not remove download record.");
    const saved = await localGet(["trackedJobIds", "activeJobId", "jobStatuses"]);
    const jobStatuses = { ...(saved.jobStatuses || {}) }; delete jobStatuses[jobId];
    await localSet({
      trackedJobIds: (saved.trackedJobIds || []).filter(id => id !== jobId),
      activeJobId: saved.activeJobId === jobId ? null : saved.activeJobId,
      jobStatuses
    });
    await refreshJobs();
  } catch (error) { $("footerStatus").textContent = error.message; }
}

function showToast(jobs) {
  $("toastText").textContent = jobs.length > 1 ? `${jobs.length} downloads completed` : `${jobs[0].fileName || "Download"} completed`;
  $("toast").classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => $("toast").classList.add("hidden"), 6000);
}

function makeJobCard(job, history = false) {
  const row = document.createElement("article"); row.className = "job-card";
  const detail = document.createElement("div"); detail.className = "job-top";
  const name = document.createElement("strong"); name.className = "video-title"; name.textContent = job.fileName || "HLS video"; name.title = name.textContent;
  const phase = document.createElement("span"); phase.className = "job-phase";
  phase.textContent = history ? "completed" : job.status.replaceAll("_", " ");
  detail.append(name, phase);
  const bar = document.createElement("div"); bar.className = "bar";
  const fill = document.createElement("div"); fill.className = "bar-fill"; fill.style.width = `${Number.isFinite(job.progress) ? job.progress : 0}%`; bar.append(fill);
  const stats = document.createElement("div"); stats.className = "job-stats";
  const progress = document.createElement("span"); progress.textContent = `${job.qualityLabel ? `${job.qualityLabel} · ` : ""}${Number.isFinite(job.progress) ? job.progress : 0}% · ${job.completedSegments || 0}/${job.totalSegments || 0} segments`;
  const speed = document.createElement("span"); speed.textContent = history ? (job.fileSize ? `${(job.fileSize / 1_000_000).toFixed(1)} MB` : "Complete") : speedText(job.speedBytesPerSec);
  const elapsed = document.createElement("span"); elapsed.className = "elapsed-time"; elapsed.textContent = `Elapsed ${elapsedText(job)}`;
  stats.append(progress, speed, elapsed);
  row.append(detail, bar, stats);
  if (history && job.finishedAt) {
    const date = document.createElement("p"); date.className = "history-date"; date.textContent = new Date(job.finishedAt).toLocaleString(); row.append(date);
  }
  if (job.error) { const error = document.createElement("p"); error.className = "job-error"; error.textContent = job.error; row.append(error); }
  const actions = document.createElement("div"); actions.className = "job-actions";
  if (job.status === "completed" && job.fileAvailable) {
    const save = document.createElement("button"); save.className = "download-button"; save.innerHTML = `${DL_ICON}<span>Save MP4</span>`;
    save.addEventListener("click", () => chrome.downloads.download({ url: `${API}/jobs/${job.id}/file`, filename: job.fileName, saveAs: true })); actions.append(save);
  } else if (["queued", "downloading_playlist", "downloading_segments", "merging", "remuxing", "running"].includes(job.status)) {
    const cancel = document.createElement("button"); cancel.className = "cancel-button"; cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => cancelJob(job.id)); actions.append(cancel);
  }
  if (["completed", "error", "cancelled"].includes(job.status)) {
    const remove = document.createElement("button"); remove.className = "remove-button"; remove.textContent = "Remove";
    remove.title = "Remove this item from history. The MP4 file remains in downloads.";
    remove.addEventListener("click", () => removeJob(job)); actions.append(remove);
  }
  if (actions.childElementCount) row.append(actions);
  return row;
}

async function refreshJobs() {
  try {
    const response = await fetch(`${API}/jobs`);
    if (!response.ok) throw new Error();
    const { jobs = [] } = await response.json();
    const stored = await localGet(["jobStatuses"]);
    const previous = stored.jobStatuses || {};
    const completedNow = jobs.filter(job => job.status === "completed" && previous[job.id] && previous[job.id] !== "completed");
    if (completedNow.length) showToast(completedNow);
    const jobStatuses = Object.fromEntries(jobs.map(job => [job.id, job.status]));
    await localSet({ jobStatuses });
    const activeJobs = jobs.filter(job => job.status !== "completed");
    const history = jobs.filter(job => job.status === "completed");
    const list = $("jobList"); list.replaceChildren();
    $("jobCount").textContent = String(activeJobs.length);
    if (!activeJobs.length) {
      const empty = document.createElement("p"); empty.className = "empty"; empty.textContent = "No active downloads."; list.append(empty);
    } else activeJobs.forEach(job => list.append(makeJobCard(job)));
    const historyList = $("historyList"); historyList.replaceChildren();
    $("historyCount").textContent = `${history.length} completed`;
    if (!history.length) {
      const empty = document.createElement("p"); empty.className = "empty"; empty.textContent = "Completed downloads will appear here."; historyList.append(empty);
    } else history.forEach(job => historyList.append(makeJobCard(job, true)));
  } catch {
    $("jobList").innerHTML = '<p class="empty">Engine unavailable. Job status will return when it reconnects.</p>';
  }
}

async function clearHistory() {
  try {
    const response = await fetch(`${API}/jobs`);
    const { jobs = [] } = await response.json();
    const completed = jobs.filter(job => job.status === "completed");
    if (!completed.length) return;
    if (!confirm(`Remove ${completed.length} history item(s)? Downloaded MP4 files will remain in the downloads folder.`)) return;
    const results = await Promise.all(completed.map(job => fetch(`${API}/jobs/${job.id}`, { method: "DELETE" })));
    const failed = results.filter(result => !result.ok).length;
    $("footerStatus").textContent = failed ? `Could not remove ${failed} item(s)` : "History cleared · MP4 files kept";
    await refreshJobs();
  } catch { $("footerStatus").textContent = "Could not clear history. Check engine connection."; }
}

function showPage(page) {
  $("homeView").classList.toggle("hidden", page !== "home");
  $("historyView").classList.toggle("hidden", page !== "history");
  $("settingsView").classList.toggle("hidden", page !== "settings");
  $("openHistory").classList.toggle("hidden", page === "history");
  $("openSettings").classList.toggle("hidden", page === "settings");
  $("refreshStreams").classList.toggle("hidden", page !== "home");
  $("subtitle").textContent = page === "settings" ? "Workers, network, and IP check"
    : page === "history" ? "Completed downloads"
      : "Detected streams on this tab";
}

$("openSettings").addEventListener("click", () => showPage("settings"));
$("backHome").addEventListener("click", () => showPage("home"));
$("openHistory").addEventListener("click", () => showPage("history"));
$("historyBack").addEventListener("click", () => showPage("home"));
$("clearHistory").addEventListener("click", clearHistory);
$("toastHistory").addEventListener("click", () => { $("toast").classList.add("hidden"); showPage("history"); });
$("checkIp").addEventListener("click", checkIp);
$("refreshStreams").addEventListener("click", () => {
  thumbnailCache.clear();
  refreshStreams(true);
});

loadSettings(); checkEngine(); setInterval(checkEngine, 5000); getCurrentTab().then(() => { refreshStreams(); setInterval(refreshStreams, 1800); });
refreshJobs(); setInterval(refreshJobs, 1500);
