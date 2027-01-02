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
let currentTabUrl = "";
const launching = new Set();
let clipDragging = false;
const releaseClipDrag = () => { clipDragging = false; };
window.addEventListener("pointerup", releaseClipDrag);
window.addEventListener("pointercancel", releaseClipDrag);
window.addEventListener("blur", releaseClipDrag);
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
const CLIP_ICON = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="6" cy="6" r="3"/><path d="M8.12 8.12 12 12"/><path d="M20 4 8.12 15.88"/><circle cx="6" cy="18" r="3"/><path d="M14.8 14.8 20 20"/></svg>`;
const CHEVRON_ICON = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>`;
const qualityCache = new Map();
const qualityRequests = new Map();
const thumbnailCache = new Map();
const thumbnailRequests = new Map();
const historyThumbCache = new Map();
const historyThumbRequests = new Map();
const streamCards = new Map();
const activeJobCards = new Map();
const historyJobCards = new Map();
let lastJobStatuses = null;
let pendingStatusSync = null;
let currentPage = "streams";
let lastMainTab = "streams";
let latestActiveJobs = [];

function updateStreamCountBadge(count) {
  const badge = $("streamCount");
  if (!badge) return;
  setText(badge, String(count));
  badge.classList.toggle("hidden", count <= 0);
}

function setText(el, text) {
  const next = String(text ?? "");
  if (el.textContent !== next) el.textContent = next;
}

function renderEmptyState(container, text) {
  const existing = container.childElementCount === 1 && container.firstElementChild?.matches("p.empty")
    ? container.firstElementChild
    : null;
  if (existing) {
    setText(existing, text);
  } else {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = text;
    container.replaceChildren(empty);
  }
}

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
      const live = historyJobCards.get(jobId)?.thumb
        || document.querySelector(`.history-thumb[data-job-id="${CSS.escape(jobId)}"]`);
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

async function sessionGet(key) {
  return chrome.storage?.session ? chrome.storage.session.get(key) : {};
}
async function sessionSet(values) {
  if (chrome.storage?.session) return chrome.storage.session.set(values);
}
async function sessionRemove(key) {
  if (chrome.storage?.session) return chrome.storage.session.remove(key);
}
const popupStateKey = tabId => `popupState:${tabId}`;

function persistTabPopupState() {
  if (currentTabId == null || !currentTabUrl) return;
  const route = $("route")?.value || DEFAULTS.networkRoute;
  const useBrowserSession = Boolean($("useBrowserSession")?.checked);
  const streams = {};
  let count = 0;
  for (const [url, qs] of qualityCache.entries()) {
    if (count >= 30) break;
    const thumb = thumbnailCache.get(url);
    streams[url] = {
      loading: Boolean(qs.loading),
      qualities: Array.isArray(qs.qualities) ? qs.qualities : [],
      selectedId: qs.selectedId ?? null,
      selected: qs.selected ?? null,
      sourceType: qs.sourceType || undefined,
      resolvedUrl: qs.resolvedUrl || undefined,
      isMaster: qs.isMaster === true,
      variantUrls: Array.isArray(qs.variantUrls) ? qs.variantUrls : undefined,
      durationSecs: Number.isFinite(qs.durationSecs) && qs.durationSecs > 0 ? qs.durationSecs : undefined,
      title: qs.title || undefined,
      error: qs.error || undefined,
      clipOpen: Boolean(qs.clipOpen),
      clipStart: typeof qs.clipStart === "string" ? qs.clipStart : "",
      clipEnd: typeof qs.clipEnd === "string" ? qs.clipEnd : "",
      clipAccurate: qs.clipAccurate === true,
      thumbnail: typeof thumb === "string" && thumb.length <= 200_000 ? thumb : undefined
    };
    count++;
  }
  sessionSet({
    [popupStateKey(currentTabId)]: {
      tabUrl: currentTabUrl,
      route,
      useBrowserSession,
      savedAt: Date.now(),
      streams
    }
  }).catch(() => {});
}

async function restoreTabPopupState() {
  if (currentTabId == null || !currentTabUrl) return;
  try {
    const [settings, stored] = await Promise.all([
      localGet(DEFAULTS),
      sessionGet(popupStateKey(currentTabId))
    ]);
    const saved = stored?.[popupStateKey(currentTabId)];
    if (
      !saved ||
      saved.tabUrl !== currentTabUrl ||
      saved.route !== settings.networkRoute ||
      saved.useBrowserSession !== (settings.useBrowserSession === true) ||
      !saved.streams ||
      typeof saved.streams !== "object"
    ) {
      if (saved) sessionRemove(popupStateKey(currentTabId)).catch(() => {});
      return;
    }
    for (const [url, entry] of Object.entries(saved.streams)) {
      if (!entry || typeof entry !== "object") continue;
      const hasLoadedQualities = !entry.loading && Array.isArray(entry.qualities) && entry.qualities.length > 0 && !entry.error;
      const hasUserState = Boolean(entry.clipOpen || entry.clipStart || entry.clipEnd || entry.clipAccurate || entry.selected);
      if (!hasLoadedQualities && !hasUserState) continue;
      if (hasLoadedQualities) {
        qualityCache.set(url, {
          loading: false,
          qualities: entry.qualities,
          selectedId: entry.selectedId ?? null,
          selected: entry.selected ?? null,
          sourceType: entry.sourceType,
          resolvedUrl: typeof entry.resolvedUrl === "string" ? entry.resolvedUrl : undefined,
          isMaster: entry.isMaster === true,
          variantUrls: Array.isArray(entry.variantUrls) ? entry.variantUrls : undefined,
          durationSecs: Number.isFinite(entry.durationSecs) && entry.durationSecs > 0 ? entry.durationSecs : undefined,
          title: entry.title,
          clipOpen: Boolean(entry.clipOpen),
          clipStart: typeof entry.clipStart === "string" ? entry.clipStart : "",
          clipEnd: typeof entry.clipEnd === "string" ? entry.clipEnd : "",
          clipAccurate: entry.clipAccurate === true
        });
      } else {
        qualityCache.set(url, {
          loading: true,
          qualities: [],
          selected: entry.selected ?? null,
          durationSecs: Number.isFinite(entry.durationSecs) && entry.durationSecs > 0 ? entry.durationSecs : undefined,
          clipOpen: Boolean(entry.clipOpen),
          clipStart: typeof entry.clipStart === "string" ? entry.clipStart : "",
          clipEnd: typeof entry.clipEnd === "string" ? entry.clipEnd : "",
          clipAccurate: entry.clipAccurate === true
        });
      }
      if (typeof entry.thumbnail === "string" && entry.thumbnail) {
        thumbnailCache.set(url, entry.thumbnail);
      }
    }
  } catch { /* Ignore corrupt session state */ }
}

async function getCurrentTab() {
  const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
  currentTabId = tabs[0]?.id ?? null;
  currentTabUrl = tabs[0]?.url ?? "";
}

function hostOf(rawUrl) {
  try { return new URL(rawUrl).hostname.replace(/^www\./i, ""); } catch { return "Detected stream"; }
}

function createStreamCardState(item, qualityState) {
  const row = document.createElement("article");
  row.className = "stream-card";
  row.dataset.streamUrl = item.url;

  const thumbnail = document.createElement("div");
  thumbnail.className = "thumbnail no-thumbnail";

  const detail = document.createElement("div");
  detail.className = "card-detail";
  const title = document.createElement("strong");
  title.className = "video-title";
  const metaRow = document.createElement("div");
  metaRow.className = "stream-meta-row";
  const sourceBadge = document.createElement("span");
  sourceBadge.className = "source-badge native";
  const meta = document.createElement("span");
  meta.className = "stream-meta";
  meta.textContent = hostOf(item.url);
  metaRow.append(sourceBadge, meta);
  const url = document.createElement("span");
  url.className = "stream-url";
  url.textContent = item.url;
  url.title = item.url;

  const select = document.createElement("select");
  select.className = "quality-select";

  const action = document.createElement("button");
  action.className = "download-button";

  const state = {
    item,
    qualityState,
    row,
    thumbnail,
    thumbImg: null,
    thumbnailSource: "",
    detail,
    title,
    sourceBadge,
    meta,
    urlEl: url,
    select,
    choicesKey: null,
    action,
    clipControls: null,
    clipQualityState: null,
    clipDur: null,
    warningEl: null
  };

  select.addEventListener("change", () => {
    state.qualityState.selected = select.value;
    persistTabPopupState();
  });
  action.addEventListener("click", () => startDownload(state.item, action));

  detail.append(title, metaRow, url);
  row.append(thumbnail, detail, action);
  return state;
}

function updateStreamCardState(state, item, qualityState, streamIndex) {
  state.item = item;
  state.qualityState = qualityState;

  const preview = thumbnailCache.get(item.url);
  const thumbnailSource = preview || item.thumbnail || "";
  if (state.thumbnailSource !== thumbnailSource) {
    state.thumbnailSource = thumbnailSource;
    if (thumbnailSource) {
      state.thumbnail.classList.remove("no-thumbnail");
      if (!state.thumbImg) {
        const img = document.createElement("img");
        img.alt = "Video thumbnail";
        img.onerror = () => {
          if (state.thumbImg === img) state.thumbImg = null;
          img.remove();
          state.thumbnail.classList.add("no-thumbnail");
          const cur = state.item;
          if (!thumbnailCache.has(cur.url) && !thumbnailRequests.has(cur.url) && cur.thumbnailKind === "poster" && currentTabId != null) {
            chrome.runtime.sendMessage({ type: "GET_STREAMS", tabId: currentTabId, forceThumbnail: true })
              .then(() => refreshStreams()).catch(() => {});
          }
        };
        state.thumbImg = img;
        state.thumbnail.replaceChildren(img);
      }
      if (state.thumbImg.src !== thumbnailSource) state.thumbImg.src = thumbnailSource;
    } else {
      if (state.thumbImg) {
        state.thumbImg.remove();
        state.thumbImg = null;
      }
      state.thumbnail.classList.add("no-thumbnail");
    }
  }

  const titleText = qualityState.title || item.title || "HLS video";
  setText(state.title, titleText);
  if (state.title.title !== titleText) state.title.title = titleText;

  const needsYtdlp = requiresYtdlp(item, qualityState);
  const ytdlpMissing = needsYtdlp && ytdlpAvailable === false;
  if (streamIndex < 3 && item.sourceType !== "web" && item.sourceType !== "direct" && !thumbnailCache.has(item.url) && !thumbnailRequests.has(item.url)) {
    loadPlaylistThumbnail(item);
  }

  const effectiveSourceType = qualityState?.sourceType || item?.sourceType || "hls";
  const engineMeta = sourceEngineMeta(effectiveSourceType);
  setText(state.sourceBadge, engineMeta.badge);
  state.sourceBadge.className = `source-badge ${engineMeta.kind}`;
  if (state.sourceBadge.title !== engineMeta.title) state.sourceBadge.title = engineMeta.title;
  setText(state.meta, hostOf(item.url));

  const tagOptions = !qualityState.loading && !ytdlpMissing;
  const choices = ytdlpMissing && (!qualityState.qualities.length || qualityState.error)
    ? [{ id: "", label: "Install yt-dlp" }]
    : qualityState.loading ? [{ id: "", label: "Loading…" }]
    : qualityState.qualities.length ? qualityState.qualities : [{ id: "", label: "Auto" }];
  const choicesKey = `${tagOptions ? effectiveSourceType : ""}\x02` + choices.map(q => `${q.id == null ? "" : String(q.id)}\x00${q.label}`).join("\x01");
  if (state.choicesKey !== choicesKey) {
    state.choicesKey = choicesKey;
    const options = choices.map(quality => {
      const option = document.createElement("option");
      option.value = quality.id == null ? "" : String(quality.id);
      option.textContent = tagOptions ? formatCleanQualityLabel(quality.label) : quality.label;
      return option;
    });
    if (tagOptions) {
      const group = document.createElement("optgroup");
      group.label = engineMeta.group;
      group.append(...options);
      state.select.replaceChildren(group);
    } else {
      state.select.replaceChildren(...options);
    }
  }
  const nextVal = String(qualityState.selected ?? (qualityState.selectedId == null ? (choices[0]?.id ?? "") : String(qualityState.selectedId)));
  if (state.select.value !== nextVal) state.select.value = nextVal;
  const nextSelectDisabled = ytdlpMissing || qualityState.loading || choices.length < 2;
  if (state.select.disabled !== nextSelectDisabled) state.select.disabled = nextSelectDisabled;

  const isLaunching = launching.has(item.url);
  const nextActionDisabled = isLaunching || ytdlpMissing;
  if (state.action.disabled !== nextActionDisabled) state.action.disabled = nextActionDisabled;
  const nextActionTitle = ytdlpMissing ? "Install yt-dlp in IntClip Desktop Settings to download this video" : "";
  if (state.action.title !== nextActionTitle) state.action.title = nextActionTitle;
  if (isLaunching) {
    if (state.action.dataset.label !== "Starting…") {
      state.action.dataset.label = "Starting…";
      state.action.textContent = "Starting…";
    }
  } else if ((ytdlpMissing || !state.action.dataset.label) && state.action.dataset.label !== "Download") {
    state.action.dataset.label = "Download";
    state.action.innerHTML = `${DL_ICON}<span>Download</span>`;
  }

  if (ytdlpMissing) {
    if (state.select.parentNode === state.detail) state.select.remove();
    if (state.clipControls) {
      state.clipControls.section.remove();
      state.clipControls = null;
      state.clipQualityState = null;
      state.clipDur = null;
    }
    if (!state.warningEl) {
      state.warningEl = document.createElement("span");
      state.warningEl.className = "ytdlp-warning";
      state.warningEl.textContent = "Requires yt-dlp. Open IntClip Desktop → Settings → Engine & Tools → Install.";
      state.row.append(state.warningEl);
    }
  } else {
    if (state.warningEl) {
      state.warningEl.remove();
      state.warningEl = null;
    }
    if (state.select.parentNode !== state.detail) {
      state.detail.insertBefore(state.select, state.urlEl);
    }
    const dur = Number.isFinite(qualityState.durationSecs) && qualityState.durationSecs > 0 ? qualityState.durationSecs : null;
    if (!state.clipControls || state.clipQualityState !== qualityState || state.clipDur !== dur) {
      if (state.clipControls) {
        state.clipControls.section.remove();
      }
      state.clipControls = buildClipControls(item, qualityState, state.action);
      state.clipQualityState = qualityState;
      state.clipDur = dur;
      state.row.append(state.clipControls.section);
    } else {
      state.clipControls.syncUI();
    }
  }
}

function normalizeStreamUrl(rawUrl) {
  const s = String(rawUrl || "").trim();
  const hashIdx = s.indexOf("#");
  return hashIdx >= 0 ? s.slice(0, hashIdx) : s;
}

function isGenericStreamTitle(title) {
  const t = String(title || "").trim().toLowerCase();
  return !t || t === "hls video" || t === "direct video" || t === "web video" || t === "videoplayback" || t === "get_video";
}

function streamPriority(item, qs, canonicalTarget) {
  let score = 0;
  if (qs?.isMaster === true || (qs?.variantUrls?.length || 0) > 0) score += 100;
  if (qs && !qs.loading && !qs.error && (qs.qualities?.length || 0) > 0) score += 50;
  if ((qs?.clipStart || "").trim() || (qs?.clipEnd || "").trim()) score += 40;
  if ((qs?.sourceType || item.sourceType) !== "web") score += 25;
  if (normalizeStreamUrl(item.url) === canonicalTarget) score += 15;
  score += Math.min(10, qs?.qualities?.length || 0);
  return score;
}

function collectMasterChildMap(rawStreams) {
  const masterChildUrls = new Map();
  for (const item of rawStreams) {
    const qs = qualityCache.get(item.url);
    if (!qs?.isMaster && !(qs?.variantUrls?.length > 0)) continue;
    const masterNorm = normalizeStreamUrl(qs.resolvedUrl || item.url);
    for (const vUrl of qs.variantUrls || []) {
      const childNorm = normalizeStreamUrl(vUrl);
      if (childNorm && childNorm !== masterNorm && !masterChildUrls.has(childNorm)) {
        masterChildUrls.set(childNorm, item);
      }
    }
  }
  return masterChildUrls;
}

function mergeStreamMetadata(winner, loser) {
  if (!loser || loser === winner) return winner;
  const merged = { ...winner };
  if (!merged.thumbnail && loser.thumbnail) {
    merged.thumbnail = loser.thumbnail;
    merged.thumbnailKind = loser.thumbnailKind;
  }
  if (!merged.durationSecs && loser.durationSecs) {
    merged.durationSecs = loser.durationSecs;
  }
  if (isGenericStreamTitle(merged.title) && !isGenericStreamTitle(loser.title)) {
    merged.title = loser.title;
  }
  if (loser.browserHeadersByOrigin && Object.keys(loser.browserHeadersByOrigin).length) {
    merged.browserHeadersByOrigin = {
      ...(loser.browserHeadersByOrigin || {}),
      ...(merged.browserHeadersByOrigin || {})
    };
  }
  return merged;
}

function dedupeStreams(rawStreams) {
  if (!Array.isArray(rawStreams) || rawStreams.length <= 1) return rawStreams || [];

  // Pass 1: Suppress HLS media/audio/subtitle variants covered by a Master playlist.
  const masterChildUrls = collectMasterChildMap(rawStreams);
  const afterMaster = [];
  for (const item of rawStreams) {
    const qs = qualityCache.get(item.url);
    const parent = masterChildUrls.get(normalizeStreamUrl(item.url))
      || (qs?.resolvedUrl ? masterChildUrls.get(normalizeStreamUrl(qs.resolvedUrl)) : null)
      || (item.redirectTarget ? masterChildUrls.get(normalizeStreamUrl(item.redirectTarget)) : null);
    if (parent && parent.url !== item.url && !qs?.isMaster) {
      if (!parent.durationSecs && item.durationSecs) parent.durationSecs = item.durationSecs;
      if (!parent.thumbnail && item.thumbnail) {
        parent.thumbnail = item.thumbnail;
        parent.thumbnailKind = item.thumbnailKind;
      }
      continue;
    }
    afterMaster.push(item);
  }

  // Pass 2: Merge redirect chains (resolvedUrl / redirectTarget -> canonical target).
  const directTargetOf = new Map();
  for (const item of afterMaster) {
    const qs = qualityCache.get(item.url);
    const target = normalizeStreamUrl(qs?.resolvedUrl || item.redirectTarget || item.url);
    const selfNorm = normalizeStreamUrl(item.url);
    if (target && target !== selfNorm) {
      directTargetOf.set(selfNorm, target);
    }
  }
  const canonicalOf = (rawUrl) => {
    let cur = normalizeStreamUrl(rawUrl);
    const seen = new Set([cur]);
    for (let i = 0; i < 4; i++) {
      const next = directTargetOf.get(cur);
      if (!next || seen.has(next)) break;
      seen.add(next);
      cur = next;
    }
    return cur;
  };

  const groups = new Map();
  for (const item of afterMaster) {
    const key = canonicalOf(item.url);
    let group = groups.get(key);
    if (!group) groups.set(key, group = []);
    group.push(item);
  }

  const deduped = [];
  for (const [canonicalTarget, group] of groups.entries()) {
    if (group.length === 1) {
      deduped.push(group[0]);
      continue;
    }
    let winner = group[0];
    let bestScore = streamPriority(winner, qualityCache.get(winner.url), canonicalTarget);
    for (let i = 1; i < group.length; i++) {
      const candidate = group[i];
      const score = streamPriority(candidate, qualityCache.get(candidate.url), canonicalTarget);
      if (score > bestScore) {
        winner = candidate;
        bestScore = score;
      }
    }
    let mergedWinner = { ...winner };
    for (const item of group) {
      if (item !== winner) {
        mergedWinner = mergeStreamMetadata(mergedWinner, item);
      }
    }
    deduped.push(mergedWinner);
  }
  return deduped;
}

function refreshStreams(manual = false, fromAutoPoll = false) {
  if (currentTabId == null) return Promise.resolve();
  const list = $("streamList");
  const refreshButton = $("refreshStreams");
  if (!manual && (
    clipDragging ||
    (list.contains(document.activeElement) && document.activeElement.matches(".quality-select, .clip-input, .clip-range"))
  )) {
    return Promise.resolve();
  }
  if (streamRefreshPromise) {
    if (!manual) return streamRefreshPromise;
    refreshButton.disabled = true;
    refreshButton.classList.add("spinning");
    $("detectState").textContent = "Refreshing…";
    list.classList.add("refreshing");
    streamCards.clear();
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
    streamCards.clear();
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
      const streams = data?.streams || [];
      if (!streams.length) {
        setText($("detectState"), "Scanning this tab");
        updateStreamCountBadge(0);
        streamCards.clear();
        qualityCache.clear();
        thumbnailCache.clear();
        sessionRemove(popupStateKey(currentTabId)).catch(() => {});
        renderEmptyState(list, "HLS playlists and direct videos will show up here when this page requests them. Video playback is not required.");
        return;
      }
      const liveRawUrls = new Set(streams.map(s => s.url));
      let prunedStale = false;
      for (const cachedUrl of [...qualityCache.keys()]) {
        if (!liveRawUrls.has(cachedUrl)) {
          qualityCache.delete(cachedUrl);
          prunedStale = true;
        }
      }
      for (const cachedUrl of [...thumbnailCache.keys()]) {
        if (!liveRawUrls.has(cachedUrl)) {
          thumbnailCache.delete(cachedUrl);
        }
      }
      if (prunedStale) persistTabPopupState();
      const knownChildren = collectMasterChildMap(streams);
      for (const item of streams) {
        const isKnownChild = knownChildren.has(normalizeStreamUrl(item.url));
        let qualityState = qualityCache.get(item.url);
        if (!qualityState && !isKnownChild) {
          qualityState = { loading: true, qualities: [], selected: null };
          qualityCache.set(item.url, qualityState);
          loadQualityOptions(item);
        } else if (qualityState?.loading && !qualityRequests.has(item.url) && !isKnownChild) {
          loadQualityOptions(item);
        }
        if (qualityState && !qualityState.durationSecs && Number.isFinite(Number(item.durationSecs)) && Number(item.durationSecs) > 0) {
          qualityState.durationSecs = Number(item.durationSecs);
        }
      }
      const visibleStreams = dedupeStreams(streams);
      for (const item of visibleStreams) {
        let qualityState = qualityCache.get(item.url);
        if (!qualityState) {
          qualityState = { loading: true, qualities: [], selected: null };
          qualityCache.set(item.url, qualityState);
          loadQualityOptions(item);
        } else if (qualityState.loading && !qualityRequests.has(item.url)) {
          loadQualityOptions(item);
        }
        if (!qualityState.durationSecs && Number.isFinite(Number(item.durationSecs)) && Number(item.durationSecs) > 0) {
          qualityState.durationSecs = Number(item.durationSecs);
        }
      }
      const readyStreams = visibleStreams.filter(item => qualityCache.get(item.url)?.loading === false);
      const hasLoading = visibleStreams.some(item => qualityCache.get(item.url)?.loading !== false);
      setText($("detectState"), readyStreams.length ? `${readyStreams.length} found` : "Scanning this tab");
      updateStreamCountBadge(readyStreams.length);
      const readyUrls = new Set(readyStreams.map(item => item.url));
      for (const [url, state] of streamCards) {
        if (!readyUrls.has(url)) {
          state.row.remove();
          streamCards.delete(url);
        }
      }
      let skeletonEl = list.querySelector(".stream-skeleton-card");
      for (const child of [...list.children]) {
        if (child === skeletonEl && hasLoading) continue;
        if (!child.classList.contains("stream-card") || !readyUrls.has(child.dataset.streamUrl)) {
          child.remove();
        }
      }
      for (const [streamIndex, item] of readyStreams.entries()) {
        const qualityState = qualityCache.get(item.url);
        let state = streamCards.get(item.url);
        if (!state) {
          state = createStreamCardState(item, qualityState);
          streamCards.set(item.url, state);
        }
        updateStreamCardState(state, item, qualityState, streamIndex);
        const currentAt = list.children[streamIndex] || null;
        if (currentAt !== state.row) {
          list.insertBefore(state.row, currentAt);
        }
      }
      if (hasLoading) {
        if (!skeletonEl) {
          skeletonEl = document.createElement("div");
          skeletonEl.className = "stream-card stream-skeleton-card";
          skeletonEl.setAttribute("role", "status");
          skeletonEl.setAttribute("aria-busy", "true");
          skeletonEl.setAttribute("aria-label", "Loading stream");

          const skelThumb = document.createElement("div");
          skelThumb.className = "skel-thumb skeleton";
          skelThumb.setAttribute("aria-hidden", "true");

          const skelDetail = document.createElement("div");
          skelDetail.className = "skel-detail";
          skelDetail.setAttribute("aria-hidden", "true");
          const skelTitle = document.createElement("div");
          skelTitle.className = "skel-title skeleton";
          const skelMetaRow = document.createElement("div");
          skelMetaRow.className = "skel-meta-row";
          const skelBadge = document.createElement("span");
          skelBadge.className = "skel-badge skeleton";
          const skelHost = document.createElement("span");
          skelHost.className = "skel-host skeleton";
          skelMetaRow.append(skelBadge, skelHost);
          const skelSelect = document.createElement("div");
          skelSelect.className = "skel-select skeleton";
          skelDetail.append(skelTitle, skelMetaRow, skelSelect);

          const skelBtn = document.createElement("div");
          skelBtn.className = "skel-btn skeleton";
          skelBtn.setAttribute("aria-hidden", "true");

          const skelClip = document.createElement("div");
          skelClip.className = "skel-clip skeleton";
          skelClip.setAttribute("aria-hidden", "true");

          skeletonEl.append(skelThumb, skelDetail, skelBtn, skelClip);
        }
        if (skeletonEl.parentNode !== list || list.lastElementChild !== skeletonEl) {
          list.append(skeletonEl);
        }
      } else if (skeletonEl) {
        skeletonEl.remove();
      }
    } catch {
      setText($("detectState"), "Detection unavailable");
      if (manual) {
        streamCards.clear();
        renderEmptyState(list, "Could not refresh streams. Check extension and engine.");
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
      body: JSON.stringify({ url, sourceType: item?.sourceType, useProxy: settings.networkRoute === "proxy", browserHeadersByOrigin: item.browserHeadersByOrigin && Object.keys(item.browserHeadersByOrigin).length ? item.browserHeadersByOrigin : undefined })
    });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "Could not read playlist qualities.");
    const state = qualityCache.get(url);
    if (!state) return;
    state.loading = false;
    state.qualities = data.qualities || [];
    state.selectedId = data.selectedId;
    if (data.sourceType) state.sourceType = data.sourceType;
    if (typeof data.resolvedUrl === "string" && data.resolvedUrl) state.resolvedUrl = data.resolvedUrl;
    if (typeof data.isMaster === "boolean") state.isMaster = data.isMaster;
    if (Array.isArray(data.variantUrls)) state.variantUrls = data.variantUrls;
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
    persistTabPopupState();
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
      body: JSON.stringify({ url, sourceType: item?.sourceType, useProxy: settings.networkRoute === "proxy", browserHeadersByOrigin: item.browserHeadersByOrigin && Object.keys(item.browserHeadersByOrigin).length ? item.browserHeadersByOrigin : undefined })
    });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "Preview unavailable");
    thumbnailCache.set(url, data.thumbnail || null);
  })().catch(() => {
    thumbnailCache.set(url, null);
  }).finally(() => {
    thumbnailRequests.delete(url);
    persistTabPopupState();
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
  qualityCache.clear(); qualityRequests.clear(); thumbnailCache.clear();
  if (currentTabId != null) sessionRemove(popupStateKey(currentTabId)).catch(() => {});
  refreshStreams();
});
$("useBrowserSession").addEventListener("change", async () => {
  const enabled = $("useBrowserSession").checked;
  await localSet({ useBrowserSession: enabled });
  chrome.runtime.sendMessage({ type: "SET_BROWSER_SESSION", enabled }).catch(() => {});
  qualityCache.clear(); qualityRequests.clear(); thumbnailCache.clear();
  if (currentTabId != null) sessionRemove(popupStateKey(currentTabId)).catch(() => {});
  if (enabled) $("footerStatus").textContent = "Play or refresh the stream to capture session headers";
  refreshStreams();
});

function sourceEngineMeta(sourceType) {
  if (sourceType === "web") {
    return { badge: "yt-dlp", group: "yt-dlp", kind: "ytdlp", title: "Handled by yt-dlp" };
  }
  if (sourceType === "direct") {
    return { badge: "Native", group: "Native · Direct", kind: "native", title: "Handled by native parallel HTTP downloader" };
  }
  return { badge: "Native", group: "Native · HLS", kind: "native", title: "Handled by native HLS downloader" };
}

function formatCleanQualityLabel(rawLabel) {
  const text = String(rawLabel || "Auto").trim();
  if (/^best available$/i.test(text)) return "Best quality";
  if (/^auto\s*[·-]\s*engine default$/i.test(text)) return "Auto";
  if (/^source playlist quality$/i.test(text)) return "Source quality";
  const audioMatch = /^audio only\s*\((m4a|mp3)\)$/i.exec(text);
  if (audioMatch) return `Audio · ${audioMatch[1].toUpperCase()}`;
  return text.replace(/^direct\s+(?=(?:mp4|webm|mov|mkv|video)\b)/i, "");
}

function requiresYtdlp(item, qualityState) {
  return (qualityState?.sourceType || item?.sourceType) === "web";
}

async function checkEngine() {
  try {
    const response = await apiFetch("/health");
    if (!response.ok) throw new Error();
    const data = await response.json();
    const prevYtdlp = ytdlpAvailable;
    const prevFfmpeg = ffmpegAvailable;
    ytdlpAvailable = typeof data.ytdlpAvailable === "boolean" ? data.ytdlpAvailable : null;
    ffmpegAvailable = typeof data.ffmpegAvailable === "boolean" ? data.ffmpegAvailable : null;
    $("connection").textContent = data.proxyConfigured ? "● Connected · Proxy" : "● Connected";
    $("connection").title = data.proxyConfigured ? "Engine connected · Proxy ready" : "Engine connected · Proxy not configured";
    $("connection").classList.add("online");
    $("footerStatus").textContent = "";
    loadEngineSettings();
    if (prevYtdlp !== ytdlpAvailable || prevFfmpeg !== ffmpegAvailable) refreshStreams();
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

function formatClipTime(rawSeconds) {
  const total = Math.max(0, Number(rawSeconds) || 0);
  const rounded = Math.round(total * 10) / 10;
  const whole = Math.floor(rounded);
  const frac = Math.round((rounded - whole) * 10);
  const h = Math.floor(whole / 3600);
  const m = Math.floor((whole % 3600) / 60);
  const s = whole % 60;
  const secStr = `${String(s).padStart(2, "0")}${frac ? `.${frac}` : ""}`;
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${secStr}` : `${m}:${secStr}`;
}

function formatClipLength(rawSeconds) {
  const total = Math.max(0, Math.round(Number(rawSeconds) || 0));
  if (total < 60) return `${total}s`;
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return s > 0 ? `${h}h ${m}m ${s}s` : m > 0 ? `${h}h ${m}m` : `${h}h`;
  return s > 0 ? `${m}m ${s}s` : `${m}m`;
}

async function getCurrentVideoTime() {
  if (currentTabId == null || !chrome.tabs?.sendMessage) return null;
  try {
    const res = await chrome.tabs.sendMessage(currentTabId, { type: "GET_VIDEO_TIME" });
    if (res && Number.isFinite(res.currentTime)) return res;
  } catch { /* Restricted page or no content script */ }
  return null;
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
  const rangeText = `${formatClipTime(effStart)} – ${effEnd !== null ? formatClipTime(effEnd) : "end"}`;
  const lengthText = effEnd !== null ? formatClipLength(effEnd - effStart) : "to end";
  return {
    ok: true,
    active: true,
    startSeconds: start,
    endSeconds: end,
    accurate: qualityState?.clipAccurate === true,
    rangeText,
    lengthText,
    label: `${rangeText} · ${lengthText}`
  };
}

function buildClipControls(item, qualityState, actionButton) {
  const dur = Number.isFinite(qualityState.durationSecs) && qualityState.durationSecs > 0 ? qualityState.durationSecs : null;
  const isOpen = Boolean(qualityState.clipOpen || qualityState.clipStart || qualityState.clipEnd);
  qualityState.clipOpen = isOpen;

  const section = document.createElement("div");
  section.className = "clip-section";

  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "clip-toggle";
  toggle.setAttribute("aria-expanded", String(isOpen));

  const toggleIcon = document.createElement("span");
  toggleIcon.className = "clip-toggle-icon";
  toggleIcon.setAttribute("aria-hidden", "true");
  toggleIcon.innerHTML = CLIP_ICON;
  const toggleLabel = document.createElement("span");
  toggleLabel.className = "clip-toggle-label";
  toggleLabel.textContent = "Trim clip";
  const toggleBadge = document.createElement("span");
  toggleBadge.className = "clip-toggle-badge";
  const toggleChevron = document.createElement("span");
  toggleChevron.className = "clip-toggle-chevron";
  toggleChevron.setAttribute("aria-hidden", "true");
  toggleChevron.innerHTML = CHEVRON_ICON;
  toggle.append(toggleIcon, toggleLabel, toggleBadge, toggleChevron);

  const drawer = document.createElement("div");
  drawer.className = "clip-drawer";
  drawer.classList.toggle("hidden", !isOpen);
  section.append(toggle, drawer);

  // Header: live status / range summary + Reset button
  const head = document.createElement("div");
  head.className = "clip-drawer-head";
  const statusEl = document.createElement("span");
  statusEl.className = "clip-status";
  const resetBtn = document.createElement("button");
  resetBtn.type = "button";
  resetBtn.className = "clip-reset";
  resetBtn.textContent = "Reset";
  head.append(statusEl, resetBtn);
  drawer.append(head);

  // Dual-handle range slider (shown when total duration is known)
  let startRange = null;
  let endRange = null;
  let trackFill = null;
  const sliderStep = dur !== null && dur < 10 ? 0.5 : 1;
  const sliderMax = dur !== null ? (dur < 10 ? Math.round(dur * 2) / 2 : Math.max(1, Math.floor(dur))) : 0;

  if (dur !== null && sliderMax > 0) {
    const sliderWrap = document.createElement("div");
    sliderWrap.className = "clip-slider-wrap";

    const track = document.createElement("div");
    track.className = "clip-track";
    trackFill = document.createElement("div");
    trackFill.className = "clip-track-fill";
    track.append(trackFill);

    startRange = document.createElement("input");
    startRange.type = "range";
    startRange.className = "clip-range clip-range-start";
    startRange.min = "0";
    startRange.max = String(sliderMax);
    startRange.step = String(sliderStep);
    startRange.setAttribute("aria-label", "Clip start slider");

    endRange = document.createElement("input");
    endRange.type = "range";
    endRange.className = "clip-range clip-range-end";
    endRange.min = "0";
    endRange.max = String(sliderMax);
    endRange.step = String(sliderStep);
    endRange.setAttribute("aria-label", "Clip end slider");

    const trackBox = document.createElement("div");
    trackBox.className = "clip-track-box";
    trackBox.append(track, startRange, endRange);

    const bounds = document.createElement("div");
    bounds.className = "clip-bounds";
    const startBound = document.createElement("span");
    startBound.textContent = "0:00";
    const endBound = document.createElement("span");
    endBound.textContent = formatClipTime(dur);
    bounds.append(startBound, endBound);

    sliderWrap.append(trackBox, bounds);
    drawer.append(sliderWrap);
  }

  // Start & End fields with one-click "Now" capture from the page video
  const fields = document.createElement("div");
  fields.className = "clip-fields";

  const makeField = (labelText, placeholder, ariaLabel, initialValue, onNow) => {
    const wrap = document.createElement("div");
    wrap.className = "clip-field";
    const lbl = document.createElement("span");
    lbl.className = "clip-field-label";
    lbl.textContent = labelText;
    const group = document.createElement("div");
    group.className = "clip-input-group";
    const input = document.createElement("input");
    input.className = "clip-input";
    input.type = "text";
    input.placeholder = placeholder;
    input.value = initialValue;
    input.setAttribute("aria-label", ariaLabel);
    const nowBtn = document.createElement("button");
    nowBtn.type = "button";
    nowBtn.className = "clip-now";
    nowBtn.textContent = "Now";
    nowBtn.title = `Set ${labelText.toLowerCase()} to current video playback time`;
    nowBtn.addEventListener("click", onNow);
    group.append(input, nowBtn);
    wrap.append(lbl, group);
    return { wrap, input, nowBtn };
  };

  let syncUI = () => {};

  const applyNowTime = async (target) => {
    const info = await getCurrentVideoTime();
    if (!info || info.currentTime === null) {
      $("footerStatus").textContent = "No active video player found on this tab";
      return;
    }
    const sec = info.currentTime < 10 ? Math.round(info.currentTime * 10) / 10 : Math.floor(info.currentTime);
    const formatted = formatClipTime(sec);
    if (target === "start") {
      qualityState.clipStart = sec <= 0 ? "" : formatted;
      startField.input.value = qualityState.clipStart;
    } else {
      qualityState.clipEnd = formatted;
      endField.input.value = qualityState.clipEnd;
    }
    if (!qualityState.durationSecs && Number.isFinite(info.duration) && info.duration > 0) {
      qualityState.durationSecs = info.duration;
      persistTabPopupState();
      const cardState = streamCards.get(item.url);
      if (cardState) {
        updateStreamCardState(cardState, cardState.item, qualityState, 0);
      } else {
        refreshStreams(true);
      }
      return;
    }
    persistTabPopupState();
    syncUI();
  };

  const startField = makeField("Start", "0:00", "Clip start time", qualityState.clipStart || "", () => applyNowTime("start"));
  const endField = makeField("End", dur ? formatClipTime(dur) : "End", "Clip end time", qualityState.clipEnd || "", () => applyNowTime("end"));
  fields.append(startField.wrap, endField.wrap);
  drawer.append(fields);

  // Cut mode segmented toggle (Fast keyframe vs Exact re-encode)
  const modeRow = document.createElement("div");
  modeRow.className = "clip-mode-row";
  const modeLabel = document.createElement("span");
  modeLabel.className = "clip-field-label";
  modeLabel.textContent = "Cut mode";
  const modeGroup = document.createElement("div");
  modeGroup.className = "clip-mode-group";
  modeGroup.setAttribute("role", "group");
  modeGroup.setAttribute("aria-label", "Clip cut mode");

  const fastBtn = document.createElement("button");
  fastBtn.type = "button";
  fastBtn.className = "clip-mode-btn";
  fastBtn.textContent = "Fast · keyframe";
  fastBtn.title = "Instant stream copy. Snaps start to nearest keyframe (within ~1–2s).";

  const exactBtn = document.createElement("button");
  exactBtn.type = "button";
  exactBtn.className = "clip-mode-btn";
  exactBtn.textContent = "Exact · re-encode";
  exactBtn.title = "Frame-accurate trim. Re-encodes video, which takes longer.";

  modeGroup.append(fastBtn, exactBtn);
  modeRow.append(modeLabel, modeGroup);
  drawer.append(modeRow);

  syncUI = () => {
    const st = evaluateClipState(qualityState);
    const hasAnyValue = Boolean((qualityState.clipStart || "").trim() || (qualityState.clipEnd || "").trim() || qualityState.clipAccurate);

    section.classList.toggle("active", st.active && st.ok);
    section.classList.toggle("error", !st.ok);
    toggle.setAttribute("aria-expanded", String(Boolean(qualityState.clipOpen)));
    toggle.classList.toggle("active", st.active && st.ok);
    toggle.classList.toggle("error", !st.ok);
    if (!st.ok) {
      toggleBadge.className = "clip-toggle-badge error";
      toggleBadge.textContent = "Invalid range";
    } else if (st.active) {
      toggleBadge.className = "clip-toggle-badge pill";
      toggleBadge.textContent = `${st.rangeText} · ${st.lengthText}`;
    } else {
      toggleBadge.className = "clip-toggle-badge";
      toggleBadge.textContent = dur !== null ? formatClipTime(dur) : "Optional";
    }

    statusEl.classList.toggle("error", !st.ok);
    statusEl.classList.toggle("active", st.ok && st.active);
    if (!st.ok) {
      statusEl.textContent = st.error;
    } else if (st.active) {
      statusEl.textContent = `${st.rangeText} · ${st.lengthText}`;
    } else {
      statusEl.textContent = dur !== null
        ? `Full video (${formatClipTime(dur)}) · drag or type to trim`
        : "Enter Start / End (MM:SS) to trim";
    }
    resetBtn.classList.toggle("hidden", !hasAnyValue);

    const accurate = qualityState.clipAccurate === true;
    fastBtn.classList.toggle("selected", !accurate);
    fastBtn.setAttribute("aria-pressed", String(!accurate));
    exactBtn.classList.toggle("selected", accurate);
    exactBtn.setAttribute("aria-pressed", String(accurate));

    if (startRange && endRange && trackFill && sliderMax > 0) {
      const parsedStart = parseClipTimestamp(qualityState.clipStart);
      const parsedEnd = parseClipTimestamp(qualityState.clipEnd);
      const sVal = parsedStart.value !== null && !parsedStart.error ? Math.max(0, Math.min(sliderMax, parsedStart.value)) : 0;
      const eVal = parsedEnd.value !== null && !parsedEnd.error ? Math.max(0, Math.min(sliderMax, parsedEnd.value)) : sliderMax;
      const clampedStart = Math.min(sVal, eVal);
      const clampedEnd = Math.max(sVal, eVal);
      startRange.value = String(clampedStart);
      endRange.value = String(clampedEnd);
      const leftPct = (clampedStart / sliderMax) * 100;
      const rightPct = (clampedEnd / sliderMax) * 100;
      trackFill.style.left = `${leftPct}%`;
      trackFill.style.width = `${Math.max(0, rightPct - leftPct)}%`;
      startRange.style.zIndex = clampedStart > sliderMax * 0.85 ? "4" : "3";
    }

    if (actionButton && !launching.has(item.url)) {
      const label = st.ok && st.active ? "Download clip" : "Download";
      if (actionButton.dataset.label !== label) {
        actionButton.dataset.label = label;
        actionButton.innerHTML = `${DL_ICON}<span>${label}</span>`;
      }
    }
  };

  toggle.addEventListener("click", () => {
    qualityState.clipOpen = !qualityState.clipOpen;
    drawer.classList.toggle("hidden", !qualityState.clipOpen);
    persistTabPopupState();
    syncUI();
  });

  resetBtn.addEventListener("click", () => {
    qualityState.clipStart = "";
    qualityState.clipEnd = "";
    qualityState.clipAccurate = false;
    startField.input.value = "";
    endField.input.value = "";
    persistTabPopupState();
    syncUI();
  });

  startField.input.addEventListener("input", () => {
    qualityState.clipStart = startField.input.value;
    persistTabPopupState();
    syncUI();
  });
  endField.input.addEventListener("input", () => {
    qualityState.clipEnd = endField.input.value;
    persistTabPopupState();
    syncUI();
  });

  const normalizeOnBlur = (input, key) => {
    const parsed = parseClipTimestamp(input.value);
    if (!parsed.error && parsed.value !== null) {
      const formatted = formatClipTime(parsed.value);
      input.value = formatted;
      qualityState[key] = formatted;
      persistTabPopupState();
      syncUI();
    }
  };
  startField.input.addEventListener("blur", () => normalizeOnBlur(startField.input, "clipStart"));
  endField.input.addEventListener("blur", () => normalizeOnBlur(endField.input, "clipEnd"));

  fastBtn.addEventListener("click", () => { qualityState.clipAccurate = false; persistTabPopupState(); syncUI(); });
  exactBtn.addEventListener("click", () => { qualityState.clipAccurate = true; persistTabPopupState(); syncUI(); });

  if (startRange && endRange) {
    const startDrag = () => { clipDragging = true; };
    const endDrag = () => { clipDragging = false; };
    for (const r of [startRange, endRange]) {
      r.addEventListener("pointerdown", startDrag);
      r.addEventListener("pointerup", endDrag);
      r.addEventListener("pointercancel", endDrag);
      r.addEventListener("change", endDrag);
    }
    startRange.addEventListener("input", () => {
      const endVal = Number(endRange.value);
      const val = Math.min(Number(startRange.value), Math.max(0, endVal - sliderStep));
      startRange.value = String(val);
      qualityState.clipStart = val <= 0 ? "" : formatClipTime(val);
      startField.input.value = qualityState.clipStart;
      persistTabPopupState();
      syncUI();
    });
    endRange.addEventListener("input", () => {
      const startVal = Number(startRange.value);
      const val = Math.max(Number(endRange.value), Math.min(sliderMax, startVal + sliderStep));
      endRange.value = String(val);
      qualityState.clipEnd = val >= sliderMax ? "" : formatClipTime(val);
      endField.input.value = qualityState.clipEnd;
      persistTabPopupState();
      syncUI();
    });
  }

  syncUI();
  return { section, toggle, drawer, syncUI };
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
  launching.add(item.url); button.disabled = true; button.dataset.label = "Starting…"; button.textContent = "Starting…";
  try {
    const settings = await localGet(DEFAULTS);
    const qualityId = qualityState?.selected ?? qualityState?.selectedId;
    const selectedChoice = (qualityState?.qualities || []).find(q => String(q.id ?? "") === String(qualityId ?? ""));
    const payload = {
      url: item.url,
      sourceType: qualityState?.sourceType || item.sourceType,
      concurrency: Number(settings.workerCount) || 8,
      outputName: qualityState?.title || item.title || (item.sourceType === "direct" ? "Direct video" : "HLS video"),
      qualityId,
      qualityLabel: selectedChoice?.label || undefined,
      useProxy: settings.networkRoute === "proxy",
      browserHeadersByOrigin: item.browserHeadersByOrigin && Object.keys(item.browserHeadersByOrigin).length ? item.browserHeadersByOrigin : undefined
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
    if (!result?.id) throw new Error(result?.error || "Engine did not create a download job.");
    const stored = await localGet(["trackedJobIds", "jobStatuses"]);
    const nextJobStatuses = { ...(stored.jobStatuses || {}), [result.id]: "queued" };
    if (lastJobStatuses !== null) lastJobStatuses = { ...lastJobStatuses, [result.id]: "queued" };
    await localSet({
      activeJobId: result.id,
      trackedJobIds: [...new Set([...(stored.trackedJobIds || []), result.id])],
      jobStatuses: nextJobStatuses
    });
    chrome.runtime.sendMessage({ type: "TRACK_JOB", id: result.id }).catch(() => {});
    $("footerStatus").textContent = "Download started";
    await refreshJobs();
  } catch (error) {
    $("footerStatus").textContent = error.message;
  } finally {
    launching.delete(item.url);
    button.disabled = false;
    const latestClip = evaluateClipState(qualityState);
    const label = latestClip.ok && latestClip.active ? "Download clip" : "Download";
    button.dataset.label = label;
    button.innerHTML = `${DL_ICON}<span>${label}</span>`;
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
  const activeStart = isActiveJob(job) ? Number(job.startedAt || job.createdAt || 0) : 0;
  if (activeStart > 0) {
    return formatElapsedMs(Date.now() - activeStart);
  }
  const elapsed = job.elapsedMs || (job.startedAt && job.finishedAt ? Math.max(0, Number(job.finishedAt) - Number(job.startedAt)) : 0);
  return formatElapsedMs(elapsed);
}

function tickElapsedTimes() {
  document.querySelectorAll("#jobList .elapsed-time[data-started-at]").forEach(el => {
    const startedAt = Number(el.dataset.startedAt);
    if (Number.isFinite(startedAt) && startedAt > 0) {
      setText(el, `Elapsed ${formatElapsedMs(Date.now() - startedAt)}`);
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
    if (lastJobStatuses !== null) {
      const next = { ...lastJobStatuses };
      delete next[jobId];
      lastJobStatuses = next;
    }
    await localSet({
      trackedJobIds: (saved.trackedJobIds || []).filter(id => id !== jobId),
      activeJobId: saved.activeJobId === jobId ? null : saved.activeJobId,
      jobStatuses
    });
    await refreshJobs();
  } catch (error) { $("footerStatus").textContent = error.message; }
}

function hideToast() {
  clearTimeout(toastTimer);
  $("toast").classList.add("hidden");
}

function showToast(jobs) {
  const title = jobs.length > 1
    ? `${jobs.length} downloads`
    : (jobs[0].fileName || jobs[0].outputName || "Download");
  setText($("toastText"), title);
  setText($("toastMeta"), "Completed");
  $("toastHistory").title = `${title} — Completed (Open History)`;
  $("toast").classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(hideToast, 6000);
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

function createJobCardState(job, history = false) {
  const row = document.createElement("article");
  row.className = history ? "job-card history-card" : "job-card";
  row.dataset.jobId = job.id;

  const detail = document.createElement("div");
  detail.className = "job-top";
  const name = document.createElement("strong");
  name.className = "video-title";
  const phase = document.createElement("span");
  phase.className = "job-phase";
  detail.append(name, phase);

  const stats = document.createElement("div");
  stats.className = "job-stats";
  const progress = document.createElement("span");
  const speed = document.createElement("span");
  const elapsed = document.createElement("span");
  elapsed.className = "elapsed-time";
  stats.append(progress, speed, elapsed);

  let fill = null;
  let thumb = null;
  let historyInfo = null;

  if (history) {
    const main = document.createElement("div");
    main.className = "history-main";
    thumb = document.createElement("div");
    thumb.className = "history-thumb";
    thumb.dataset.jobId = job.id;
    historyInfo = document.createElement("div");
    historyInfo.className = "history-info";
    historyInfo.append(detail, stats);
    main.append(thumb, historyInfo);
    row.append(main);
  } else {
    const bar = document.createElement("div");
    bar.className = "bar";
    fill = document.createElement("div");
    fill.className = "bar-fill";
    bar.append(fill);
    row.append(detail, bar, stats);
  }

  const actions = document.createElement("div");
  actions.className = "job-actions";

  return {
    job,
    history,
    row,
    name,
    phase,
    progress,
    speed,
    elapsed,
    fill,
    thumb,
    historyInfo,
    dateEl: null,
    errorEl: null,
    actions,
    actionsKey: null,
    thumbMode: null
  };
}

function updateJobCardState(state, job) {
  state.job = job;
  const history = state.history;
  const isQueued = !history && job.status === "queued";
  const isPaused = !history && job.status === "paused";
  const statusVal = history ? "completed" : job.status;

  if (state.row.dataset.status !== statusVal) state.row.dataset.status = statusVal;

  const titleText = job.fileName || "HLS video";
  setText(state.name, titleText);
  if (state.name.title !== titleText) state.name.title = titleText;

  if (state.phase.dataset.status !== statusVal) state.phase.dataset.status = statusVal;
  const phaseText = history ? "completed" : String(job.status || "").replaceAll("_", " ");
  setText(state.phase, phaseText);

  let progressText;
  if (history) {
    progressText = [job.qualityLabel || "MP4", job.clipLabel ? `Clip ${job.clipLabel}` : ""].filter(Boolean).join(" · ");
  } else if (isQueued) {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    progressText = pct > 0 ? `Waiting in queue · ${pct}% saved` : "Waiting in queue";
  } else if (isPaused) {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    const segmentsText = job.totalSegments > 0 ? ` · ${job.completedSegments || 0}/${job.totalSegments} segments` : "";
    progressText = `Paused · ${pct}%${segmentsText}`;
  } else {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    const segmentsText = job.totalSegments > 0 ? ` · ${job.completedSegments || 0}/${job.totalSegments} segments` : "";
    progressText = `${job.qualityLabel ? `${job.qualityLabel} · ` : ""}${pct}%${segmentsText}`;
  }
  setText(state.progress, progressText);

  const isPostProcess = !history && ["merging", "remuxing"].includes(job.status);
  const speedVal = history
    ? (job.fileSize ? `${(job.fileSize / 1_000_000).toFixed(1)} MB` : "Complete")
    : ((isQueued || isPaused || isPostProcess) ? "" : speedText(job.speedBytesPerSec));
  setText(state.speed, speedVal);
  state.speed.classList.toggle("hidden", !speedVal);

  const elapsedVal = isQueued ? "" : `Elapsed ${elapsedText(job)}`;
  setText(state.elapsed, elapsedVal);
  state.elapsed.classList.toggle("hidden", !elapsedVal);
  if (!history && !isQueued && !isPaused && isActiveJob(job)) {
    const startedAt = Number(job.startedAt || job.createdAt || 0);
    if (startedAt > 0) {
      const nextStartedAt = String(startedAt);
      if (state.elapsed.dataset.startedAt !== nextStartedAt) {
        state.elapsed.dataset.startedAt = nextStartedAt;
      }
    } else if ("startedAt" in state.elapsed.dataset) {
      delete state.elapsed.dataset.startedAt;
    }
  } else if ("startedAt" in state.elapsed.dataset) {
    delete state.elapsed.dataset.startedAt;
  }

  if (history) {
    const isAudio = /\.(m4a|mp3)$/i.test(job.fileName || "") || ["m4a", "mp3"].includes(job.outputFormat);
    const nextThumbMode = isAudio ? "audio" : job.fileAvailable ? "available" : "missing";
    if (state.thumbMode !== nextThumbMode) {
      state.thumbMode = nextThumbMode;
      state.thumb.classList.remove("audio-thumbnail", "no-thumbnail");
      if (nextThumbMode === "audio") {
        state.thumb.replaceChildren();
        state.thumb.classList.add("audio-thumbnail");
      } else if (nextThumbMode === "available") {
        loadHistoryThumbnail(job.id, state.thumb);
      } else {
        state.thumb.replaceChildren();
        state.thumb.classList.add("no-thumbnail");
      }
    }
    if (job.finishedAt) {
      const dateText = new Date(job.finishedAt).toLocaleString();
      if (!state.dateEl) {
        state.dateEl = document.createElement("p");
        state.dateEl.className = "history-date";
        state.historyInfo.append(state.dateEl);
      }
      setText(state.dateEl, dateText);
    } else if (state.dateEl) {
      state.dateEl.remove();
      state.dateEl = null;
    }
  } else if (state.fill) {
    const pct = Number.isFinite(job.progress) ? job.progress : 0;
    const widthVal = `${pct}%`;
    if (state.fill.style.width !== widthVal) state.fill.style.width = widthVal;
  }

  if (job.error) {
    if (!state.errorEl) {
      state.errorEl = document.createElement("p");
      state.errorEl.className = "job-error";
      if (state.actions.parentNode === state.row) {
        state.row.insertBefore(state.errorEl, state.actions);
      } else {
        state.row.append(state.errorEl);
      }
    }
    setText(state.errorEl, job.error);
  } else if (state.errorEl) {
    state.errorEl.remove();
    state.errorEl = null;
  }

  const canPlay = job.status === "completed" && Boolean(job.fileAvailable);
  const isRunning = ["queued", "downloading_playlist", "downloading_segments", "downloading_media", "merging", "remuxing", "running"].includes(job.status);
  const isPausedStatus = job.status === "paused";
  const canResume = isPausedStatus && job.canResume !== false;
  const canRetry = ["error", "cancelled"].includes(job.status) && job.canRetry !== false;
  const canRemoveHistory = ["completed", "error", "cancelled"].includes(job.status);
  const actionsKey = `${canPlay}|${isRunning}|${isPausedStatus}|${canResume}|${canRetry}|${canRemoveHistory}`;

  if (state.actionsKey !== actionsKey) {
    state.actionsKey = actionsKey;
    const buttons = [];
    if (canPlay) {
      const play = document.createElement("button");
      play.className = "download-button";
      play.innerHTML = `${PLAY_ICON}<span>Play</span>`;
      play.addEventListener("click", () => openJobAction(state.job.id, "play", "Could not play video."));
      const folder = document.createElement("button");
      folder.className = "folder-button";
      folder.innerHTML = `${FOLDER_ICON}<span>Open folder</span>`;
      folder.addEventListener("click", () => openJobAction(state.job.id, "open-folder", "Could not open folder."));
      buttons.push(play, folder);
    } else if (isRunning) {
      const pause = document.createElement("button");
      pause.className = "pause-button";
      pause.textContent = "Pause";
      pause.addEventListener("click", () => pauseJob(state.job.id));
      const cancel = document.createElement("button");
      cancel.className = "cancel-button";
      cancel.textContent = "Cancel";
      cancel.addEventListener("click", () => cancelJob(state.job.id));
      buttons.push(pause, cancel);
    } else if (isPausedStatus) {
      if (canResume) {
        const resume = document.createElement("button");
        resume.className = "resume-button";
        resume.textContent = "Resume";
        resume.addEventListener("click", () => resumeJob(state.job.id));
        buttons.push(resume);
      }
      const cancel = document.createElement("button");
      cancel.className = "cancel-button";
      cancel.textContent = "Cancel";
      cancel.addEventListener("click", () => cancelJob(state.job.id));
      const remove = document.createElement("button");
      remove.className = "remove-button";
      remove.textContent = "Remove";
      remove.title = "Remove this paused download and its partial checkpoint.";
      remove.addEventListener("click", () => removeJob(state.job));
      buttons.push(cancel, remove);
    }
    if (canRetry) {
      const retry = document.createElement("button");
      retry.className = "retry-button";
      retry.textContent = "Retry";
      retry.title = "Re-queue this download";
      retry.addEventListener("click", () => retryJob(state.job.id));
      buttons.push(retry);
    }
    if (canRemoveHistory) {
      const remove = document.createElement("button");
      remove.className = "remove-button";
      remove.textContent = "Remove";
      remove.title = "Remove this item from history. The MP4 file remains in downloads.";
      remove.addEventListener("click", () => removeJob(state.job));
      buttons.push(remove);
    }
    state.actions.replaceChildren(...buttons);
    if (buttons.length) {
      if (state.actions.parentNode !== state.row) state.row.append(state.actions);
    } else if (state.actions.parentNode === state.row) {
      state.actions.remove();
    }
  }
}

function reconcileJobList(container, cardMap, items, history, emptyText) {
  if (!items.length) {
    cardMap.clear();
    renderEmptyState(container, emptyText);
    return;
  }
  const nextIds = new Set(items.map(job => job.id));
  for (const [id, state] of cardMap) {
    if (!nextIds.has(id)) {
      state.row.remove();
      cardMap.delete(id);
    }
  }
  for (const child of [...container.children]) {
    if (!child.classList.contains("job-card") || !nextIds.has(child.dataset.jobId)) {
      child.remove();
    }
  }
  items.forEach((job, index) => {
    let state = cardMap.get(job.id);
    if (!state) {
      state = createJobCardState(job, history);
      cardMap.set(job.id, state);
    }
    updateJobCardState(state, job);
    const currentAt = container.children[index] || null;
    if (currentAt !== state.row) {
      container.insertBefore(state.row, currentAt);
    }
  });
}

function syncJobStatuses(listData) {
  if (lastJobStatuses === null) {
    pendingStatusSync = listData;
    return;
  }
  const previous = lastJobStatuses;
  const completedNow = listData.filter(
    job => job.status === "completed" && previous[job.id] && previous[job.id] !== "completed"
  );
  if (completedNow.length) showToast(completedNow);
  const nextStatuses = Object.fromEntries(listData.map(job => [job.id, job.status]));
  const prevKeys = Object.keys(previous);
  const nextKeys = Object.keys(nextStatuses);
  const changed =
    prevKeys.length !== nextKeys.length ||
    nextKeys.some(id => previous[id] !== nextStatuses[id]);
  lastJobStatuses = nextStatuses;
  if (changed) localSet({ jobStatuses: nextStatuses }).catch(() => {});
}

localGet(["jobStatuses"])
  .then(stored => {
    lastJobStatuses = stored.jobStatuses || {};
    if (pendingStatusSync) {
      const latest = pendingStatusSync;
      pendingStatusSync = null;
      syncJobStatuses(latest);
    }
  })
  .catch(() => {
    lastJobStatuses = {};
  });

function updateActiveDownloadBar(activeJobs) {
  latestActiveJobs = Array.isArray(activeJobs) ? activeJobs : [];
  const badge = $("jobCount");
  const running = latestActiveJobs.filter(j => !["queued", "paused", "error", "cancelled"].includes(j.status));
  const queued = latestActiveJobs.filter(j => j.status === "queued");
  const paused = latestActiveJobs.filter(j => j.status === "paused");
  const errored = latestActiveJobs.filter(j => j.status === "error");
  const dominantState = running.length
    ? "downloading"
    : queued.length
      ? "queued"
      : paused.length
        ? "paused"
        : errored.length
          ? "error"
          : "";

  if (badge) {
    setText(badge, String(latestActiveJobs.length));
    badge.classList.remove("downloading", "queued", "paused", "error");
    if (dominantState) badge.classList.add(dominantState);
    badge.classList.toggle("hidden", latestActiveJobs.length <= 0);
  }

  const bar = $("activeDownloadBar");
  if (!bar) return;
  const shouldShow = latestActiveJobs.length > 0 && currentPage !== "downloads" && currentPage !== "settings";
  bar.classList.toggle("hidden", !shouldShow);
  if (!shouldShow) return;

  bar.dataset.state = dominantState || "downloading";
  const fill = $("activeDlFill");
  if (latestActiveJobs.length === 1) {
    const job = latestActiveJobs[0];
    const pct = Number.isFinite(job.progress) ? Math.max(0, Math.min(100, job.progress)) : 0;
    setText($("activeDlTitle"), job.fileName || job.outputName || "Download");
    let meta;
    if (job.status === "paused") {
      meta = `Paused · ${pct}%`;
    } else if (job.status === "queued") {
      meta = pct > 0 ? `Queued · ${pct}%` : "Queued";
    } else if (job.status === "error") {
      meta = "Failed";
    } else if (["merging", "remuxing"].includes(job.status)) {
      meta = job.status === "merging" ? "Merging…" : "Remuxing…";
    } else {
      const spd = speedText(job.speedBytesPerSec);
      meta = spd ? `${pct}% · ${spd}` : `${pct}%`;
    }
    setText($("activeDlMeta"), meta);
    if (fill) fill.style.width = `${pct}%`;
  } else {
    const avgPct = Math.round(
      latestActiveJobs.reduce((sum, j) => sum + (Number.isFinite(j.progress) ? j.progress : 0), 0) / latestActiveJobs.length
    );
    const totalSpeed = running.reduce((sum, j) => sum + (Number(j.speedBytesPerSec) || 0), 0);
    setText(
      $("activeDlTitle"),
      running.length ? `${running.length} downloading` : `${latestActiveJobs.length} downloads`
    );
    const spd = totalSpeed > 0 ? speedText(totalSpeed) : "";
    setText($("activeDlMeta"), spd ? `${avgPct}% · ${spd}` : `${avgPct}%`);
    if (fill) fill.style.width = `${avgPct}%`;
  }
}

function applyJobsUpdate(jobs) {
  const listData = Array.isArray(jobs) ? jobs : [];
  syncJobStatuses(listData);
  const activeJobs = listData.filter(job => job.status !== "completed");
  const history = listData.filter(job => job.status === "completed");
  updateActiveDownloadBar(activeJobs);
  reconcileJobList($("jobList"), activeJobCards, activeJobs, false, "No active downloads.");
  const historyBadge = $("historyTabCount");
  if (historyBadge) {
    setText(historyBadge, String(history.length));
    historyBadge.classList.toggle("hidden", history.length <= 0);
  }
  const historyBar = $("historyBar");
  if (historyBar) historyBar.classList.toggle("hidden", history.length <= 0);
  setText($("historyCount"), `${history.length} completed`);
  reconcileJobList($("historyList"), historyJobCards, history, true, "Completed downloads will appear here.");
}

async function refreshJobs() {
  try {
    const response = await apiFetch("/jobs");
    if (!response.ok) throw new Error();
    const { jobs = [] } = await response.json();
    applyJobsUpdate(jobs);
  } catch {
    activeJobCards.clear();
    renderEmptyState($("jobList"), "Engine unavailable. Job status will return when it reconnects.");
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
      let latestJobsPayload = null;
      while ((newlineIdx = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, newlineIdx).replace(/\r$/, "");
        buffer = buffer.slice(newlineIdx + 1);
        if (!line) {
          if (eventName === "jobs" && dataLines.length) {
            try {
              const payload = JSON.parse(dataLines.join("\n"));
              latestJobsPayload = Array.isArray(payload.jobs) ? payload.jobs : [];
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
      if (latestJobsPayload !== null) {
        applyJobsUpdate(latestJobsPayload);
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

window.addEventListener("pagehide", () => {
  persistTabPopupState();
});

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
  const target = page === "home" ? lastMainTab : page;
  currentPage = target;
  if (target !== "settings") lastMainTab = target;
  $("streamsView").classList.toggle("hidden", target !== "streams");
  $("downloadsView").classList.toggle("hidden", target !== "downloads");
  $("historyView").classList.toggle("hidden", target !== "history");
  $("settingsView").classList.toggle("hidden", target !== "settings");
  $("popupTabs").classList.toggle("hidden", target === "settings");
  for (const [id, tabName] of [["tabStreams", "streams"], ["tabDownloads", "downloads"], ["tabHistory", "history"]]) {
    const tab = $(id);
    if (!tab) continue;
    const isActive = target === tabName;
    tab.classList.toggle("active", isActive);
    tab.setAttribute("aria-selected", String(isActive));
  }
  $("openSettings").classList.toggle("active", target === "settings");
  $("refreshStreams").classList.toggle("hidden", target !== "streams");
  const body = $("popupBody");
  if (body) body.scrollTop = 0;
  updateActiveDownloadBar(latestActiveJobs);
}

$("tabStreams").addEventListener("click", () => showPage("streams"));
$("tabDownloads").addEventListener("click", () => showPage("downloads"));
$("tabHistory").addEventListener("click", () => showPage("history"));
$("activeDownloadBar").addEventListener("click", () => showPage("downloads"));
$("openSettings").addEventListener("click", () => {
  if (currentPage === "settings") {
    showPage(lastMainTab);
  } else {
    showPage("settings");
    loadEngineSettings();
  }
});
$("backHome").addEventListener("click", () => showPage(lastMainTab));
$("clearHistory").addEventListener("click", clearHistory);
$("toastHistory").addEventListener("click", () => { hideToast(); showPage("history"); });
$("toastDismiss").addEventListener("click", hideToast);
$("checkIp").addEventListener("click", checkIp);
$("refreshStreams").addEventListener("click", () => {
  thumbnailCache.clear();
  refreshStreams(true);
});

async function renderExtUpdateInfo(info) {
  extUpdateInfo = info || null;
  const manifest = chrome.runtime?.getManifest?.();
  const manifestVersion = manifest?.version_name || manifest?.version || "0.4.0-rc.1";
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

initExtUpdates(); checkEngine(); setInterval(() => { if (!sseConnected) checkEngine(); }, 5000);
Promise.all([loadSettings(), getCurrentTab()])
  .then(() => restoreTabPopupState())
  .then(() => {
    refreshStreams();
    setInterval(() => refreshStreams(false, true), 1800);
  });
connectEvents(); refreshJobs(); setInterval(() => { if (!sseConnected) refreshJobs(); }, 4000);
setInterval(tickElapsedTimes, 1000);
