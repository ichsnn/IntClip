const API = "http://127.0.0.1:8787";
const $ = id => document.getElementById(id);
function apiFetch(path, init = {}) {
  return fetch(`${API}${path}`, {
    ...init,
    mode: "cors",
    headers: { "X-IntClip-Client": "extension", ...(init.headers || {}) }
  });
}
let currentTabId = null;
const launching = new Set();
let toastTimer = null;
let streamRefreshPromise = null;
let ytdlpAvailable = null;
let ffmpegAvailable = null;
let sseAbortController = null;
let sseReconnectTimer = null;
let sseConnected = false;
const DEFAULTS = { workerCount: 8, networkRoute: "proxy", useBrowserSession: false };
const UPDATE_INFO_KEY = "extensionUpdateInfo";
const AUTO_UPDATE_KEY = "autoCheckUpdates";
const DISMISSED_UPDATE_KEY = "dismissedExtUpdateVersion";
let extUpdateInfo = null;
const FALLBACK_KEY = "hlsDownloaderState";
const DL_ICON = `<svg class="btn-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3v12"/><path d="m6 11 6 6 6-6"/><path d="M4 21h16"/></svg>`;
const PLAY_ICON = `<svg class="btn-icon" width="11" height="11" viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M4.5 3.6c0-.8.87-1.3 1.56-.88l7.06 4.4c.65.4.65 1.36 0 1.76l-7.06 4.4c-.69.43-1.56-.07-1.56-.88z"/></svg>`;
const FOLDER_ICON = `<svg class="btn-icon" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>`;
const qualityCache = new Map();
const qualityRequests = new Map();
const thumbnailCache = new Map();
const thumbnailRequests = new Map();
const historyThumbCache = new Map();
const historyThumbRequests = new Map();

function loadHistoryThumbnail(jobId, thumbEl) {
  const cached = historyThumbCache.get(jobId);
  if (typeof cached === "string") {
    const img = document.createElement("img");
    img.alt = "";
    img.src = cached;
    img.addEventListener("error", () => {
      img.remove();
      thumbEl.classList.add("no-thumbnail");
    }, { once: true });
    thumbEl.replaceChildren(img);
    return;
  }
  if (cached === null) {
    thumbEl.classList.add("no-thumbnail");
    return;
  }
  thumbEl.classList.add("no-thumbnail");
  if (historyThumbRequests.has(jobId)) return;
  const req = apiFetch(`/jobs/${jobId}/thumbnail`)
    .then(async response => {
      if (!response.ok) throw new Error();
      const blob = await response.blob();
      const objectUrl = URL.createObjectURL(blob);
      historyThumbCache.set(jobId, objectUrl);
      const live = document.querySelector(`.history-thumb[data-job-id="${jobId}"]`);
      if (live) {
        live.classList.remove("no-thumbnail");
        const img = document.createElement("img");
        img.alt = "";
        img.src = objectUrl;
        img.addEventListener("error", () => {
          img.remove();
          live.classList.add("no-thumbnail");
        }, { once: true });
        live.replaceChildren(img);
      }
    })
    .catch(() => {
      historyThumbCache.set(jobId, null);
    })
    .finally(() => {
      historyThumbRequests.delete(jobId);
    });
  historyThumbRequests.set(jobId, req);
}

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
  if (!manual && list.contains(document.activeElement) && document.activeElement.matches(".quality-select, .clip-input, .clip-accurate, .clip-summary")) {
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
        let qualityState = qualityCache.get(item.url);
        if (!qualityState) {
          qualityState = { loading: true, qualities: [], selected: null };
          qualityCache.set(item.url, qualityState);
          loadQualityOptions(item);
        }
        const title = document.createElement("strong"); title.className = "video-title"; title.textContent = qualityState.title || item.title || "HLS video"; title.title = title.textContent;
        const meta = document.createElement("span"); meta.className = "stream-meta"; meta.textContent = hostOf(item.url);
        const url = document.createElement("span"); url.className = "stream-url"; url.textContent = item.url; url.title = item.url;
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
        if (!ytdlpMissing) {
          detail.append(select);
          detail.append(buildClipControls(qualityState));
        }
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
          warning.textContent = "Requires yt-dlp. Open IntClip Desktop → Settings → Engine & Tools → Install.";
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
    const response = await apiFetch("/qualities", {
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
    if (Number.isFinite(Number(data.durationSecs)) && Number(data.durationSecs) > 0) {
      state.durationSecs = Number(data.durationSecs);
    }
    if (typeof data.title === "string" && data.title.trim()) state.title = data.title.trim();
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
    const response = await apiFetch("/thumbnail", {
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
async function loadEngineSettings() {
  try {
    const response = await apiFetch("/settings");
    if (!response.ok) return;
    const data = await response.json();
    if (Number.isInteger(data.maxConcurrentJobs)) {
      $("maxConcurrent").value = String(Math.max(1, Math.min(6, data.maxConcurrentJobs)));
    }
    if (typeof data.speedLimitKBps === "number" && Number.isFinite(data.speedLimitKBps) && document.activeElement !== $("speedLimit")) {
      $("speedLimit").value = String(Math.max(0, Math.min(1_000_000, Math.round(data.speedLimitKBps))));
    }
  } catch { /* Engine may be offline */ }
}

async function saveEngineSetting(patch, okText) {
  try {
    const response = await apiFetch("/settings", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch)
    });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || "Could not update engine setting.");
    if (Number.isInteger(data.maxConcurrentJobs)) {
      $("maxConcurrent").value = String(data.maxConcurrentJobs);
    }
    if (typeof data.speedLimitKBps === "number" && Number.isFinite(data.speedLimitKBps)) {
      $("speedLimit").value = String(Math.round(data.speedLimitKBps));
    }
    $("footerStatus").textContent = okText;
  } catch (error) {
    $("footerStatus").textContent = error.message;
  }
}

$("workers").addEventListener("change", () => localSet({ workerCount: Number($("workers").value) }));
$("maxConcurrent").addEventListener("change", () => {
  const next = Math.max(1, Math.min(6, Math.round(Number($("maxConcurrent").value) || 2)));
  saveEngineSetting({ maxConcurrentJobs: next }, `Max concurrent set to ${next}`);
});
$("speedLimit").addEventListener("change", () => {
  const raw = Math.round(Number($("speedLimit").value));
  const next = Number.isFinite(raw) ? Math.max(0, Math.min(1_000_000, raw)) : 0;
  $("speedLimit").value = String(next);
  saveEngineSetting({ speedLimitKBps: next }, next === 0 ? "Speed limit: unlimited" : `Speed limit: ${next} KB/s`);
});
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
    const response = await apiFetch("/health");
    if (!response.ok) throw new Error();
    const data = await response.json();
    const prevYtdlp = ytdlpAvailable;
    ytdlpAvailable = typeof data.ytdlpAvailable === "boolean" ? data.ytdlpAvailable : null;
    ffmpegAvailable = typeof data.ffmpegAvailable === "boolean" ? data.ffmpegAvailable : null;
    $("connection").textContent = data.proxyConfigured ? "● Connected · Proxy" : "● Connected";
    $("connection").title = data.proxyConfigured ? "Engine connected · Proxy ready" : "Engine connected · Proxy not configured";
    $("connection").classList.add("online");
    $("footerStatus").textContent = "Ready to download";
    loadEngineSettings();
    if (prevYtdlp !== ytdlpAvailable) refreshStreams();
  } catch {
    ytdlpAvailable = null;
    $("connection").textContent = "● Offline";
    $("connection").title = "Engine offline. Start IntClip.";
    $("connection").classList.remove("online");
    $("footerStatus").textContent = "Engine unavailable";
  }
}

async function checkIp() {
  $("ip").textContent = "Checking…";
  try {
    const proxy = $("route").value === "proxy" ? "1" : "0";
    const response = await apiFetch(`/ip-check?proxy=${proxy}`);
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "IP check failed");
    $("ip").textContent = `${data.egressIp} (${data.route})`;
  } catch (error) { $("ip").textContent = `Check failed: ${error.message}`; }
}

function parseClipTimestamp(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed) return { value: null };
  if (trimmed.startsWith("-")) return { error: "Timestamp must be non-negative." };
  const parts = trimmed.split(":");
  if (parts.length > 3) return { error: "Use SS, MM:SS, or HH:MM:SS." };
  const parseNum = s => (/^\d+(?:\.\d+)?$/.test(s.trim()) ? Number(s.trim()) : NaN);
  let secs = NaN;
  if (parts.length === 1) {
    secs = parseNum(parts[0]);
  } else if (parts.length === 2) {
    const m = /^\d+$/.test(parts[0].trim()) ? Number(parts[0].trim()) : NaN;
    const s = parseNum(parts[1]);
    if (Number.isFinite(m) && Number.isFinite(s) && s < 60) secs = m * 60 + s;
  } else {
    const h = /^\d+$/.test(parts[0].trim()) ? Number(parts[0].trim()) : NaN;
    const m = /^\d+$/.test(parts[1].trim()) ? Number(parts[1].trim()) : NaN;
    const s = parseNum(parts[2]);
    if (Number.isFinite(h) && Number.isFinite(m) && Number.isFinite(s) && m < 60 && s < 60) secs = h * 3600 + m * 60 + s;
  }
  if (!Number.isFinite(secs) || secs < 0) return { error: "Invalid clip timestamp." };
  return { value: secs };
}

function evaluateClipState(qualityState) {
  const s = parseClipTimestamp(qualityState?.clipStart);
  const e = parseClipTimestamp(qualityState?.clipEnd);
  if (s.error || e.error) return { ok: false, active: true, error: s.error || e.error };
  let start = s.value;
  let end = e.value;
  if (end !== null && end <= 0) return { ok: false, active: true, error: "End must be > 0." };
  if (start !== null && end !== null && start >= end) return { ok: false, active: true, error: "Start must be < End." };
  const dur = Number.isFinite(qualityState?.durationSecs) && qualityState.durationSecs > 0 ? qualityState.durationSecs : null;
  if (dur !== null) {
    if (start !== null && start >= dur) return { ok: false, active: true, error: "Start exceeds duration." };
    if (end !== null && end > dur) end = dur;
    if (start !== null && end !== null && start >= end) return { ok: false, active: true, error: "Start must be < End." };
  }
  const active = end !== null || (start !== null && start > 0);
  if (!active) return { ok: true, active: false };
  if (ffmpegAvailable === false) {
    return { ok: false, active: true, error: "FFmpeg required for trimming (install in Desktop Settings)." };
  }
  const effStart = start ?? 0;
  const effEnd = end ?? dur;
  const label = effEnd !== null ? `${Math.round((effEnd - effStart) * 10) / 10}s clip` : "trimmed to end";
  return { ok: true, active: true, startSeconds: start, endSeconds: end, accurate: qualityState?.clipAccurate === true, label };
}

function buildClipControls(qualityState) {
  const box = document.createElement("details");
  box.className = "clip-box";
  box.open = Boolean(qualityState.clipOpen || qualityState.clipStart || qualityState.clipEnd);
  box.addEventListener("toggle", () => { qualityState.clipOpen = box.open; });

  const summary = document.createElement("summary");
  summary.className = "clip-summary";
  summary.textContent = "Clip range";
  box.append(summary);

  const row = document.createElement("div");
  row.className = "clip-inputs";

  const startInput = document.createElement("input");
  startInput.className = "clip-input";
  startInput.type = "text";
  startInput.placeholder = "Start (0:00)";
  startInput.value = qualityState.clipStart || "";
  startInput.setAttribute("aria-label", "Clip start time");

  const endInput = document.createElement("input");
  endInput.className = "clip-input";
  endInput.type = "text";
  endInput.placeholder = "End";
  endInput.value = qualityState.clipEnd || "";
  endInput.setAttribute("aria-label", "Clip end time");

  const exactLabel = document.createElement("label");
  exactLabel.className = "clip-exact";
  const exactCheck = document.createElement("input");
  exactCheck.className = "clip-accurate";
  exactCheck.type = "checkbox";
  exactCheck.checked = qualityState.clipAccurate === true;
  exactLabel.append(exactCheck, "Exact");

  const note = document.createElement("span");
  note.className = "clip-note";
  const syncNote = () => {
    const st = evaluateClipState(qualityState);
    note.classList.toggle("error", !st.ok);
    note.textContent = !st.ok ? st.error : st.active ? `${st.label}${st.accurate ? " · re-encode" : " · fast copy"}` : "";
  };
  startInput.addEventListener("input", () => { qualityState.clipStart = startInput.value; syncNote(); });
  endInput.addEventListener("input", () => { qualityState.clipEnd = endInput.value; syncNote(); });
  exactCheck.addEventListener("change", () => { qualityState.clipAccurate = exactCheck.checked; syncNote(); });
  syncNote();

  row.append(startInput, endInput, exactLabel);
  box.append(row, note);
  return box;
}

async function startDownload(item, button) {
  if (launching.has(item.url)) return;
  const qualityState = qualityCache.get(item.url);
  if (requiresYtdlp(item, qualityState) && ytdlpAvailable === false) {
    $("footerStatus").textContent = "Requires yt-dlp: open IntClip Desktop → Settings → Engine & Tools → Install.";
    return;
  }
  const clipState = evaluateClipState(qualityState);
  if (!clipState.ok) {
    $("footerStatus").textContent = clipState.error;
    return;
  }
  launching.add(item.url); button.disabled = true; button.textContent = "Starting…";
  try {
    const settings = await localGet(DEFAULTS);
    const qualityId = qualityState?.selected ?? qualityState?.selectedId;
    const selectedChoice = (qualityState?.qualities || []).find(q => String(q.id ?? "") === String(qualityId ?? ""));
    const payload = {
      url: item.url,
      sourceType: qualityState?.sourceType || item.sourceType,
      concurrency: Number(settings.workerCount) || 8,
      outputName: qualityState?.title || item.title || "HLS video",
      qualityId,
      qualityLabel: selectedChoice?.label || undefined,
      useProxy: settings.networkRoute === "proxy",
      browserHeadersByOrigin: settings.useBrowserSession ? item.browserHeadersByOrigin : undefined
    };
    if (clipState.active) {
      if (clipState.startSeconds !== null) payload.clipStartSeconds = clipState.startSeconds;
      if (clipState.endSeconds !== null) payload.clipEndSeconds = clipState.endSeconds;
      payload.clipAccurate = clipState.accurate;
      if (qualityState?.durationSecs) payload.durationSecs = qualityState.durationSecs;
    }
    const response = await apiFetch("/download", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload)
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

function isActiveJob(job) {
  return !["completed", "error", "cancelled", "paused"].includes(job.status);
}

function formatElapsedMs(ms) {
  const elapsed = Math.max(0, Number(ms) || 0);
  return `${Math.floor(elapsed / 60000)}:${String(Math.floor(elapsed / 1000) % 60).padStart(2, "0")}`;
}

function elapsedText(job) {
  if (isActiveJob(job) && job.startedAt) {
    return formatElapsedMs(Date.now() - Number(job.startedAt));
  }
  const elapsed = job.elapsedMs || (job.startedAt && job.finishedAt ? Math.max(0, Number(job.finishedAt) - Number(job.startedAt)) : 0);
  return formatElapsedMs(elapsed);
}

function tickElapsedTimes() {
  document.querySelectorAll("#jobList .elapsed-time[data-started-at]").forEach(el => {
    const startedAt = Number(el.dataset.startedAt);
    if (Number.isFinite(startedAt) && startedAt > 0) {
      el.textContent = `Elapsed ${formatElapsedMs(Date.now() - startedAt)}`;
    }
  });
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
    await apiFetch(`/jobs/${jobId}/cancel`, { method: "POST" });
    await refreshJobs();
  } catch { $("footerStatus").textContent = "Could not cancel download"; }
}

async function pauseJob(jobId) {
  try {
    const response = await apiFetch(`/jobs/${jobId}/pause`, { method: "POST" });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || "Could not pause download.");
    $("footerStatus").textContent = "Download paused";
    await refreshJobs();
  } catch (error) { $("footerStatus").textContent = error.message || "Could not pause download"; }
}

async function resumeJob(jobId) {
  try {
    const response = await apiFetch(`/jobs/${jobId}/resume`, { method: "POST" });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || "Could not resume download.");
    $("footerStatus").textContent = "Download resumed";
    await refreshJobs();
  } catch (error) { $("footerStatus").textContent = error.message || "Could not resume download"; }
}

async function retryJob(jobId) {
  try {
    const response = await apiFetch(`/jobs/${jobId}/retry`, { method: "POST" });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error || "Could not retry download.");
    $("footerStatus").textContent = "Download re-queued";
    await refreshJobs();
  } catch (error) { $("footerStatus").textContent = error.message || "Could not retry download"; }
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
    const response = await apiFetch(`/jobs/${jobId}${deleteFile}`, { method: "DELETE" });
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

async function openJobAction(jobId, action, failMessage) {
  try {
    const response = await apiFetch(`/jobs/${jobId}/${action}`, { method: "POST" });
    if (!response.ok) {
      const data = await response.json().catch(() => ({}));
      throw new Error(data.error || failMessage);
    }
  } catch (error) {
    $("footerStatus").textContent = error.message || failMessage;
  }
}

function makeJobCard(job, history = false) {
  const isQueued = !history && job.status === "queued";
  const isPaused = !history && job.status === "paused";
  const row = document.createElement("article"); row.className = history ? "job-card history-card" : "job-card";
  row.dataset.status = history ? "completed" : job.status;
  const detail = document.createElement("div"); detail.className = "job-top";
  const name = document.createElement("strong"); name.className = "video-title"; name.textContent = job.fileName || "HLS video"; name.title = name.textContent;
  const phase = document.createElement("span"); phase.className = "job-phase";
  phase.dataset.status = history ? "completed" : job.status;
  phase.textContent = history ? "completed" : job.status.replaceAll("_", " ");
  detail.append(name, phase);
  const stats = document.createElement("div"); stats.className = "job-stats";
  const progress = document.createElement("span");
  if (history) {
    progress.textContent = [job.qualityLabel || "MP4", job.clipLabel ? `Clip ${job.clipLabel}` : ""].filter(Boolean).join(" · ");
  } else if (isQueued) {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    progress.textContent = pct > 0 ? `Waiting in queue · ${pct}% saved` : "Waiting in queue";
  } else if (isPaused) {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    const segmentsText = job.totalSegments > 0 ? ` · ${job.completedSegments || 0}/${job.totalSegments} segments` : "";
    progress.textContent = `Paused · ${pct}%${segmentsText}`;
  } else {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    const segmentsText = job.totalSegments > 0 ? ` · ${job.completedSegments || 0}/${job.totalSegments} segments` : "";
    progress.textContent = `${job.qualityLabel ? `${job.qualityLabel} · ` : ""}${pct}%${segmentsText}`;
  }
  const isPostProcess = !history && ["merging", "remuxing"].includes(job.status);
  const speed = document.createElement("span"); speed.textContent = history ? (job.fileSize ? `${(job.fileSize / 1_000_000).toFixed(1)} MB` : "Complete") : ((isQueued || isPaused || isPostProcess) ? "" : speedText(job.speedBytesPerSec));
  const elapsed = document.createElement("span"); elapsed.className = "elapsed-time"; elapsed.textContent = isQueued ? "" : `Elapsed ${elapsedText(job)}`;
  if (!history && !isQueued && !isPaused && isActiveJob(job)) {
    const startedAt = Number(job.startedAt || job.createdAt || 0);
    if (startedAt > 0) elapsed.dataset.startedAt = String(startedAt);
  }
  stats.append(progress);
  if (speed.textContent) stats.append(speed);
  if (elapsed.textContent) stats.append(elapsed);
  if (history) {
    const main = document.createElement("div"); main.className = "history-main";
    const thumb = document.createElement("div"); thumb.className = "history-thumb";
    thumb.dataset.jobId = job.id;
    const isAudio = /\.(m4a|mp3)$/i.test(job.fileName || "") || ["m4a", "mp3"].includes(job.outputFormat);
    if (isAudio) {
      thumb.classList.add("audio-thumbnail");
    } else if (job.fileAvailable) {
      loadHistoryThumbnail(job.id, thumb);
    } else {
      thumb.classList.add("no-thumbnail");
    }
    const info = document.createElement("div"); info.className = "history-info";
    info.append(detail, stats);
    if (job.finishedAt) {
      const date = document.createElement("p"); date.className = "history-date"; date.textContent = new Date(job.finishedAt).toLocaleString(); info.append(date);
    }
    main.append(thumb, info);
    row.append(main);
  } else {
    row.append(detail);
    const bar = document.createElement("div"); bar.className = "bar";
    const fill = document.createElement("div"); fill.className = "bar-fill"; fill.style.width = `${Number.isFinite(job.progress) ? job.progress : 0}%`; bar.append(fill);
    row.append(bar, stats);
  }
  if (job.error) { const error = document.createElement("p"); error.className = "job-error"; error.textContent = job.error; row.append(error); }
  const actions = document.createElement("div"); actions.className = "job-actions";
  if (job.status === "completed" && job.fileAvailable) {
    const play = document.createElement("button"); play.className = "download-button"; play.innerHTML = `${PLAY_ICON}<span>Play</span>`;
    play.addEventListener("click", () => openJobAction(job.id, "play", "Could not play video."));
    const folder = document.createElement("button"); folder.className = "folder-button"; folder.innerHTML = `${FOLDER_ICON}<span>Open folder</span>`;
    folder.addEventListener("click", () => openJobAction(job.id, "open-folder", "Could not open folder."));
    actions.append(play, folder);
  } else if (["queued", "downloading_playlist", "downloading_segments", "merging", "remuxing", "running"].includes(job.status)) {
    const pause = document.createElement("button"); pause.className = "pause-button"; pause.textContent = "Pause";
    pause.addEventListener("click", () => pauseJob(job.id));
    const cancel = document.createElement("button"); cancel.className = "cancel-button"; cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => cancelJob(job.id));
    actions.append(pause, cancel);
  } else if (job.status === "paused") {
    if (job.canResume !== false) {
      const resume = document.createElement("button"); resume.className = "resume-button"; resume.textContent = "Resume";
      resume.addEventListener("click", () => resumeJob(job.id));
      actions.append(resume);
    }
    const cancel = document.createElement("button"); cancel.className = "cancel-button"; cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => cancelJob(job.id));
    const remove = document.createElement("button"); remove.className = "remove-button"; remove.textContent = "Remove";
    remove.title = "Remove this paused download and its partial checkpoint.";
    remove.addEventListener("click", () => removeJob(job));
    actions.append(cancel, remove);
  }
  if (["error", "cancelled"].includes(job.status) && job.canRetry !== false) {
    const retry = document.createElement("button"); retry.className = "retry-button"; retry.textContent = "Retry";
    retry.title = "Re-queue this download";
    retry.addEventListener("click", () => retryJob(job.id)); actions.append(retry);
  }
  if (["completed", "error", "cancelled"].includes(job.status)) {
    const remove = document.createElement("button"); remove.className = "remove-button"; remove.textContent = "Remove";
    remove.title = "Remove this item from history. The MP4 file remains in downloads.";
    remove.addEventListener("click", () => removeJob(job)); actions.append(remove);
  }
  if (actions.childElementCount) row.append(actions);
  return row;
}

async function applyJobsUpdate(jobs) {
  const listData = Array.isArray(jobs) ? jobs : [];
  const stored = await localGet(["jobStatuses"]);
  const previous = stored.jobStatuses || {};
  const completedNow = listData.filter(job => job.status === "completed" && previous[job.id] && previous[job.id] !== "completed");
  if (completedNow.length) showToast(completedNow);
  const jobStatuses = Object.fromEntries(listData.map(job => [job.id, job.status]));
  await localSet({ jobStatuses });
  const activeJobs = listData.filter(job => job.status !== "completed");
  const history = listData.filter(job => job.status === "completed");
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
}

async function refreshJobs() {
  try {
    const response = await apiFetch("/jobs");
    if (!response.ok) throw new Error();
    const { jobs = [] } = await response.json();
    await applyJobsUpdate(jobs);
  } catch {
    $("jobList").innerHTML = '<p class="empty">Engine unavailable. Job status will return when it reconnects.</p>';
  }
}

function stopEvents() {
  if (sseReconnectTimer) {
    clearTimeout(sseReconnectTimer);
    sseReconnectTimer = null;
  }
  if (sseAbortController) {
    sseAbortController.abort();
    sseAbortController = null;
  }
  sseConnected = false;
}

function scheduleEventsReconnect() {
  if (sseReconnectTimer) return;
  sseReconnectTimer = setTimeout(() => {
    sseReconnectTimer = null;
    connectEvents();
  }, 2000);
}

async function connectEvents() {
  stopEvents();
  const controller = new AbortController();
  sseAbortController = controller;
  try {
    const response = await apiFetch("/events", {
      headers: { Accept: "text/event-stream" },
      signal: controller.signal
    });
    if (!response.ok || !response.body) {
      throw new Error(`HTTP ${response.status}`);
    }
    const wasDisconnected = !sseConnected;
    sseConnected = true;
    if (wasDisconnected) checkEngine();

    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let eventName = "";
    let dataLines = [];

    while (!controller.signal.aborted) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let newlineIdx;
      while ((newlineIdx = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, newlineIdx).replace(/\r$/, "");
        buffer = buffer.slice(newlineIdx + 1);
        if (!line) {
          if (eventName === "jobs" && dataLines.length) {
            try {
              const payload = JSON.parse(dataLines.join("\n"));
              applyJobsUpdate(Array.isArray(payload.jobs) ? payload.jobs : []);
            } catch { /* ignore malformed event */ }
          }
          eventName = "";
          dataLines = [];
        } else if (line.startsWith(":")) {
          continue;
        } else if (line.startsWith("event:")) {
          eventName = line.slice(6).trim();
        } else if (line.startsWith("data:")) {
          const piece = line.slice(5);
          dataLines.push(piece.startsWith(" ") ? piece.slice(1) : piece);
        }
      }
    }
  } catch {
    if (controller.signal.aborted) return;
  }
  if (sseAbortController === controller) {
    sseAbortController = null;
    sseConnected = false;
    scheduleEventsReconnect();
  }
}

window.addEventListener("unload", () => {
  stopEvents();
  for (const url of historyThumbCache.values()) {
    if (typeof url === "string") URL.revokeObjectURL(url);
  }
  historyThumbCache.clear();
});

async function clearHistory() {
  try {
    const response = await apiFetch("/jobs");
    const { jobs = [] } = await response.json();
    const completed = jobs.filter(job => job.status === "completed");
    if (!completed.length) return;
    if (!confirm(`Remove ${completed.length} history item(s)? Downloaded MP4 files will remain in the downloads folder.`)) return;
    const results = await Promise.all(completed.map(job => apiFetch(`/jobs/${job.id}`, { method: "DELETE" })));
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
}

$("openSettings").addEventListener("click", () => { showPage("settings"); loadEngineSettings(); });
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

async function renderExtUpdateInfo(info) {
  extUpdateInfo = info || null;
  const manifestVersion = chrome.runtime?.getManifest?.().version || "0.2.0";
  $("extUpdateVersion").textContent = `v${info?.currentVersion || manifestVersion}`;
  const pill = $("extUpdateStatus");
  const installBtn = $("installExtUpdate");
  const banner = $("updateBanner");
  pill.classList.remove("ok", "warn");
  if (!info) {
    pill.textContent = "Not checked";
    installBtn.classList.add("hidden");
    banner.classList.add("hidden");
    return;
  }
  if (info.error) {
    pill.textContent = "Check failed";
    pill.classList.add("warn");
    installBtn.classList.add("hidden");
    banner.classList.add("hidden");
    return;
  }
  if (info.noReleaseYet) {
    pill.textContent = "No releases yet";
    installBtn.classList.add("hidden");
    banner.classList.add("hidden");
    return;
  }
  if (info.updateAvailable) {
    pill.textContent = `v${info.latestVersion} available`;
    pill.classList.add("warn");
    installBtn.classList.remove("hidden");
    const saved = await localGet([DISMISSED_UPDATE_KEY]);
    if (saved[DISMISSED_UPDATE_KEY] !== info.latestVersion) {
      $("updateBannerText").textContent = `Update v${info.latestVersion} available`;
      banner.classList.remove("hidden");
    } else {
      banner.classList.add("hidden");
    }
  } else {
    pill.textContent = "Up to date";
    pill.classList.add("ok");
    installBtn.classList.add("hidden");
    banner.classList.add("hidden");
  }
}

async function initExtUpdates() {
  const saved = await localGet({ [AUTO_UPDATE_KEY]: true, [UPDATE_INFO_KEY]: null });
  $("autoCheckExtUpdates").checked = saved[AUTO_UPDATE_KEY] !== false;
  await renderExtUpdateInfo(saved[UPDATE_INFO_KEY]);
}

async function triggerExtUpdateCheck() {
  const btn = $("checkExtUpdate");
  btn.disabled = true;
  btn.textContent = "Checking…";
  try {
    const info = await chrome.runtime.sendMessage({ type: "CHECK_EXTENSION_UPDATE", manual: true });
    await renderExtUpdateInfo(info);
    if (info?.updateAvailable) {
      $("footerStatus").textContent = `Update v${info.latestVersion} available`;
    } else if (info?.noReleaseYet) {
      $("footerStatus").textContent = "No published releases yet";
    } else if (info?.error) {
      $("footerStatus").textContent = `Update check failed: ${info.error}`;
    } else {
      $("footerStatus").textContent = "Extension is up to date";
    }
  } catch {
    $("footerStatus").textContent = "Could not check for extension updates";
  } finally {
    btn.disabled = false;
    btn.textContent = "Check for updates";
  }
}

function downloadExtUpdate() {
  if (!extUpdateInfo) return;
  if (extUpdateInfo.extensionAssetUrl && chrome.downloads?.download) {
    chrome.downloads.download({
      url: extUpdateInfo.extensionAssetUrl,
      filename: "IntClip-extension.zip",
      saveAs: true
    });
    $("footerStatus").textContent = "Downloading IntClip-extension.zip. Extract and click Reload.";
  } else if (extUpdateInfo.releaseUrl) {
    chrome.tabs?.create?.({ url: extUpdateInfo.releaseUrl });
  }
}

$("checkExtUpdate").addEventListener("click", triggerExtUpdateCheck);
$("installExtUpdate").addEventListener("click", downloadExtUpdate);
$("downloadExtUpdate").addEventListener("click", downloadExtUpdate);
$("dismissUpdateBanner").addEventListener("click", async () => {
  $("updateBanner").classList.add("hidden");
  if (extUpdateInfo?.latestVersion) {
    await localSet({ [DISMISSED_UPDATE_KEY]: extUpdateInfo.latestVersion });
  }
});
$("autoCheckExtUpdates").addEventListener("change", event => {
  localSet({ [AUTO_UPDATE_KEY]: event.target.checked });
});

loadSettings(); initExtUpdates(); checkEngine(); setInterval(() => { if (!sseConnected) checkEngine(); }, 5000); getCurrentTab().then(() => { refreshStreams(); setInterval(refreshStreams, 1800); });
connectEvents(); refreshJobs(); setInterval(() => { if (!sseConnected) refreshJobs(); }, 4000);
setInterval(tickElapsedTimes, 1000);
