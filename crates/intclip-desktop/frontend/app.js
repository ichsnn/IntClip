const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const byId = id => document.getElementById(id);
const SETTINGS_KEY = "intclipDesktopSettings";
const FILTER_KEY = "intclipDesktopFilters";
const COLLAPSED_GROUPS_KEY = "intclipDesktopCollapsedGroups";
const DEFAULT_SETTINGS = {
  workerCount: 8,
  defaultRoute: "direct",
  rememberFilters: true,
  autoSelectNew: true,
  autoCheckUpdates: true,
  watchClipboard: false,
  viewMode: "grouped"
};

let online = false;
let proxyConfigured = false;
let proxyUrl = "";
let proxySource = "unconfigured";
let proxyEnvOverride = null;
let proxyAuthHasCreds = false;
let proxyAuthUsername = "";
let ytdlpAvailable = null;
let ffmpegAvailable = null;
let ffmpegSource = "missing";
let installingYtdlp = false;
let installingFfmpeg = false;
let checkingUpdate = false;
let installingUpdate = false;
let updateInfo = null;
let toolsUpdateInfo = null;
let checkingToolsUpdate = false;
let updatingToolsFromBanner = false;
let dismissedAppUpdateVersion = null;
let dismissedToolsUpdateKey = null;
let engineHealth = null;
let engineUrl = "";
let settings = loadSettings();
let jobs = [];
let polling = false;
let sseConnected = false;
let closing = false;
let selectedId = null;
let settingsOpen = false;
let activeSettingsTab = "downloads";
let downloadDir = "";
let maxConcurrentJobs = 2;
let speedLimitKBps = 0;
let filenameTemplate = "{title}";
let groupSubfolders = true;
let audioSubfolders = false;
let audioSubfolderName = "Audio";
let embedMetadata = false;
let postprocessJobId = null;
let partialCacheBytes = 0;
let partialCacheCount = 0;
let addMode = "single";
let desktopPrefs = {
  minimizeToTray: false,
  notificationsEnabled: true,
  autoUpdateYtdlp: false,
  startWithWindows: false
};
let deleteIds = [];
let lastCheckedId = null;
let addFetchSeq = 0;
let addStream = null;
let addNameEdited = false;
let playlistFetchSeq = 0;
let playlistState = null;
let playlistEntries = [];
const playlistSelected = new Set();
let playlistPickerOpen = false;
let playlistOnlySelected = false;
let playlistLastCheckedUrl = null;
const playlistThumbCache = new Map();
const playlistThumbPending = new Set();
const playlistThumbQueue = [];
let playlistThumbWorkers = 0;
let playlistThumbObserver = null;
let dragDepth = 0;
let clipboardCandidateUrl = null;
let lastSeenClipboardUrl = null;
let clipboardChecking = false;
const checkedIds = new Set();
const rows = new Map();
const groupRows = new Map();
const collapsedGroups = loadCollapsedGroups();
let groupDialogState = null;
let duplicateResolver = null;
let draggingJobIds = [];
let pointerDrag = null;
let suppressClickAfterDragUntil = 0;
let inlineRenamingGroupId = null;
const thumbnails = new Map();
const thumbnailQueue = [];
let thumbnailWorkers = 0;

const call = (method, path, body = null) =>
  invoke("engine_request", { method, path, body });

let activeTooltipTarget = null;
let tooltipShowTimer = 0;
let tooltipHideTimer = 0;
let lastTooltipHiddenAt = 0;

function openTooltipPopover(tip) {
  if (!tip) return;
  tip.hidden = false;
  if (typeof tip.showPopover === "function") {
    try {
      if (!tip.matches(":popover-open")) tip.showPopover();
    } catch { /* Ignore popover state errors */ }
  }
}

function closeTooltipPopover(tip) {
  if (!tip) return;
  if (typeof tip.hidePopover === "function") {
    try {
      if (tip.matches(":popover-open")) tip.hidePopover();
    } catch { /* Ignore popover state errors */ }
  }
  tip.hidden = true;
}

function promoteRawTitle(el) {
  if (!(el instanceof Element) || !el.hasAttribute("title")) return;
  const raw = el.getAttribute("title");
  el.removeAttribute("title");
  if (raw && !el.dataset.tooltip) el.dataset.tooltip = raw;
}

function findTooltipTrigger(startNode) {
  let cur = startNode instanceof Element ? startNode : startNode?.parentElement;
  while (cur && cur !== document.documentElement) {
    if (cur.hasAttribute("title")) promoteRawTitle(cur);
    if (cur.dataset?.tooltip) {
      if (cur.matches(":disabled") || cur.hidden || cur.getAttribute("aria-hidden") === "true") {
        cur = cur.parentElement;
        continue;
      }
      if (cur.dataset.tooltipTruncate === "true" && cur.scrollWidth <= cur.clientWidth + 1) {
        cur = cur.parentElement;
        continue;
      }
      return cur;
    }
    cur = cur.parentElement;
  }
  return null;
}

function positionAndShowTooltip(target) {
  const tip = byId("ui-tooltip");
  const textEl = byId("ui-tooltip-text");
  const kbdEl = byId("ui-tooltip-kbd");
  if (!tip || !textEl || !kbdEl) return;
  if (!target || !target.isConnected || pointerDrag?.active) {
    hideTooltip(true);
    return;
  }

  const text = target.dataset.tooltip || "";
  if (!text) {
    hideTooltip(true);
    return;
  }

  const wasVisible = tip.classList.contains("is-visible");
  textEl.textContent = text;
  const kbd = target.dataset.tooltipKbd || "";
  kbdEl.textContent = kbd;
  kbdEl.hidden = !kbd;

  clearTimeout(tooltipHideTimer);
  openTooltipPopover(tip);
  tip.setAttribute("aria-hidden", "false");

  const rect = target.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) {
    hideTooltip(true);
    return;
  }
  const tipRect = tip.getBoundingClientRect();
  const preferred = target.dataset.tooltipPos === "bottom" ? "bottom" : "top";
  const gap = 9;
  const margin = 8;
  const fitsTop = rect.top - tipRect.height - gap >= margin;
  const fitsBottom = rect.bottom + gap + tipRect.height <= window.innerHeight - margin;
  let placement = preferred;
  if (preferred === "top" && !fitsTop && fitsBottom) placement = "bottom";
  else if (preferred === "bottom" && !fitsBottom && fitsTop) placement = "top";

  const rawTop = placement === "top" ? rect.top - tipRect.height - gap : rect.bottom + gap;
  const top = Math.max(margin, Math.min(window.innerHeight - tipRect.height - margin, rawTop));
  const targetCenterX = rect.left + rect.width / 2;
  const left = Math.max(
    margin,
    Math.min(window.innerWidth - tipRect.width - margin, targetCenterX - tipRect.width / 2)
  );
  const arrowX = Math.max(12, Math.min(tipRect.width - 12, targetCenterX - left));

  tip.dataset.placement = placement;
  tip.style.left = `${Math.round(left)}px`;
  tip.style.top = `${Math.round(top)}px`;
  tip.style.setProperty("--tip-arrow-x", `${Math.round(arrowX)}px`);

  if (wasVisible) {
    tip.classList.add("is-visible");
  } else {
    tip.classList.remove("is-visible");
    requestAnimationFrame(() => {
      if (activeTooltipTarget === target) tip.classList.add("is-visible");
    });
  }
}

function hideTooltip(immediate = false) {
  clearTimeout(tooltipShowTimer);
  activeTooltipTarget = null;
  const tip = byId("ui-tooltip");
  if (!tip) return;
  if (tip.classList.contains("is-visible")) lastTooltipHiddenAt = Date.now();
  tip.classList.remove("is-visible");
  tip.setAttribute("aria-hidden", "true");
  clearTimeout(tooltipHideTimer);
  if (immediate) {
    closeTooltipPopover(tip);
  } else {
    tooltipHideTimer = setTimeout(() => {
      if (!activeTooltipTarget) closeTooltipPopover(tip);
    }, 110);
  }
}

function scheduleTooltip(target, immediate = false) {
  clearTimeout(tooltipShowTimer);
  activeTooltipTarget = target;
  const tip = byId("ui-tooltip");
  const warm = immediate
    || (tip && tip.classList.contains("is-visible"))
    || (Date.now() - lastTooltipHiddenAt < 240);
  if (warm) {
    positionAndShowTooltip(target);
  } else {
    tooltipShowTimer = setTimeout(() => {
      if (activeTooltipTarget === target) positionAndShowTooltip(target);
    }, 320);
  }
}

function initTooltipController() {
  document.addEventListener("pointerover", event => {
    if (pointerDrag?.active) return;
    const trigger = findTooltipTrigger(event.target);
    if (trigger === activeTooltipTarget) return;
    if (!trigger) {
      if (activeTooltipTarget) hideTooltip(false);
      return;
    }
    scheduleTooltip(trigger, false);
  });
  document.addEventListener("pointerleave", () => hideTooltip(false));
  document.addEventListener("pointerdown", () => hideTooltip(true), true);
  document.addEventListener("focusin", event => {
    const el = event.target;
    if (!(el instanceof Element) || !el.matches(":focus-visible")) return;
    const trigger = findTooltipTrigger(el);
    if (trigger) scheduleTooltip(trigger, true);
  });
  document.addEventListener("focusout", () => hideTooltip(false));
  window.addEventListener("scroll", () => { if (activeTooltipTarget) hideTooltip(true); }, true);
  window.addEventListener("blur", () => hideTooltip(true));
  document.addEventListener("keydown", () => { if (activeTooltipTarget) hideTooltip(true); }, true);
}

function setTooltip(el, text, opts = {}) {
  if (!el) return;
  if (el.hasAttribute("title")) el.removeAttribute("title");
  if (!text) {
    delete el.dataset.tooltip;
    delete el.dataset.tooltipKbd;
    delete el.dataset.tooltipTruncate;
    delete el.dataset.tooltipPos;
    if (el === activeTooltipTarget) hideTooltip(true);
    return;
  }
  el.dataset.tooltip = String(text);
  if (opts.kbd) el.dataset.tooltipKbd = String(opts.kbd);
  else delete el.dataset.tooltipKbd;
  if (opts.truncate) el.dataset.tooltipTruncate = "true";
  else delete el.dataset.tooltipTruncate;
  if (opts.pos) el.dataset.tooltipPos = String(opts.pos);
  else delete el.dataset.tooltipPos;
  if (el === activeTooltipTarget && byId("ui-tooltip")?.classList.contains("is-visible")) {
    positionAndShowTooltip(el);
  }
}

const message = (text, kind = "error") => {
  const node = byId("message");
  const value = String(text || "");
  node.textContent = value;
  setTooltip(node, value, { truncate: true });
  node.classList.toggle("ok", kind === "ok");
  node.classList.toggle("info", kind === "info");
};

const active = job => !["completed", "error", "cancelled", "paused"].includes(job.status);
const isPaused = job => job.status === "paused";
const canPause = job => active(job) && job.canPause !== false;
const canResume = job => isPaused(job) && job.canResume !== false;
const canRetry = job => ["error", "cancelled"].includes(job.status) && job.canRetry !== false;
const isAudioOnlyJob = job => /\.(m4a|mp3)$/i.test(job?.fileName || "") || ["m4a", "mp3"].includes(job?.outputFormat);

async function retryJob(id) {
  if (!id) return;
  try {
    await call("POST", `/jobs/${id}/retry`, {});
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

async function pauseJob(id) {
  if (!id) return;
  try {
    await call("POST", `/jobs/${id}/pause`, {});
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

async function resumeJob(id) {
  if (!id) return;
  try {
    await call("POST", `/jobs/${id}/resume`, {});
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

async function moveJobToTop(id) {
  if (!id || !online) return;
  try {
    await call("POST", `/jobs/${id}/move-top`, {});
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

function currentQueuedOrder() {
  return jobs
    .filter(j => j.status === "queued" && Number.isFinite(j.queuePosition))
    .sort((a, b) => a.queuePosition - b.queuePosition)
    .map(j => j.id);
}

async function moveJobsToTop(jobIds) {
  const ids = Array.isArray(jobIds) ? jobIds.filter(Boolean) : [];
  if (!ids.length || !online) return;
  const current = currentQueuedOrder();
  const idSet = new Set(ids);
  const nextOrder = [
    ...current.filter(id => idSet.has(id)),
    ...ids.filter(id => !current.includes(id)),
    ...current.filter(id => !idSet.has(id))
  ];
  try {
    await call("POST", "/queue/reorder", { jobIds: nextOrder });
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

async function reorderQueueRelative(draggedIds, targetJobId, position) {
  const ids = Array.isArray(draggedIds) ? draggedIds.filter(Boolean) : [];
  if (!ids.length || !targetJobId || !online) return;
  const current = currentQueuedOrder();
  const idSet = new Set(ids);
  const moving = current.filter(id => idSet.has(id));
  if (!moving.length) return;
  const rest = current.filter(id => !idSet.has(id));
  const targetIdx = rest.indexOf(targetJobId);
  if (targetIdx === -1) return;
  const insertIdx = position === "after" ? targetIdx + 1 : targetIdx;
  const nextOrder = [
    ...rest.slice(0, insertIdx),
    ...moving,
    ...rest.slice(insertIdx)
  ];
  try {
    await call("POST", "/queue/reorder", { jobIds: nextOrder });
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function createThumbPlaceholder(isAudio, size = 16) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("aria-hidden", "true");
  if (isAudio) {
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "2");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    const stem = document.createElementNS(ns, "path");
    stem.setAttribute("d", "M9 18V5l12-2v13");
    const c1 = document.createElementNS(ns, "circle");
    c1.setAttribute("cx", "6");
    c1.setAttribute("cy", "18");
    c1.setAttribute("r", "3");
    const c2 = document.createElementNS(ns, "circle");
    c2.setAttribute("cx", "18");
    c2.setAttribute("cy", "16");
    c2.setAttribute("r", "3");
    svg.append(stem, c1, c2);
  } else {
    svg.setAttribute("fill", "currentColor");
    const tri = document.createElementNS(ns, "path");
    tri.setAttribute("d", "M7 4.5v15l12-7.5z");
    svg.append(tri);
  }
  return svg;
}

function formatSize(value) {
  if (value == null || !Number.isFinite(Number(value))) return "—";
  let n = Math.max(0, Number(value)), unit = 0;
  const units = ["B", "KB", "MB", "GB", "TB"];
  while (n >= 1024 && unit < units.length - 1) { n /= 1024; unit++; }
  return `${n.toFixed(unit ? 1 : 0)} ${units[unit]}`;
}

function formatDateShort(iso) {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });
}

function formatStatus(status) {
  return String(status || "unknown").replaceAll("_", " ");
}

function jobCategory(job) {
  if (job.status === "completed") return job.fileAvailable ? "completed" : "missing";
  if (job.status === "paused") return "paused";
  if (job.status === "error") return "failed";
  if (active(job)) return "uncompleted";
  return "other";
}

function displayStatus(job) {
  return jobCategory(job) === "missing" ? "missing" : job.status;
}

function jobSize(job) {
  const value = job.fileSize ?? job.output?.sizeBytes;
  const num = Number(value);
  return value != null && Number.isFinite(num) ? num : null;
}

const statusRank = { uncompleted: 0, paused: 1, completed: 2, missing: 3, failed: 4, other: 5 };
const statusOptionLabels = [
  ["all", "All statuses"],
  ["completed", "Completed"],
  ["uncompleted", "Uncompleted"],
  ["paused", "Paused"],
  ["failed", "Failed"],
  ["missing", "Missing"],
  ["other", "Other"]
];

function jobTime(job) {
  const value = job.createdAt;
  if (typeof value === "number" && Number.isFinite(value)) return value;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

function compareJobs(a, b, mode) {
  const nameA = a.fileName || "Download";
  const nameB = b.fileName || "Download";
  const timeA = jobTime(a);
  const timeB = jobTime(b);
  switch (mode) {
    case "oldest":
      return timeA - timeB;
    case "name-asc":
      return nameA.localeCompare(nameB, undefined, { numeric: true, sensitivity: "base" });
    case "name-desc":
      return nameB.localeCompare(nameA, undefined, { numeric: true, sensitivity: "base" });
    case "size-desc": {
      const sA = jobSize(a), sB = jobSize(b);
      if (sA == null && sB == null) return timeB - timeA;
      if (sA == null) return 1;
      if (sB == null) return -1;
      return sB - sA || timeB - timeA;
    }
    case "size-asc": {
      const sA = jobSize(a), sB = jobSize(b);
      if (sA == null && sB == null) return timeB - timeA;
      if (sA == null) return 1;
      if (sB == null) return -1;
      return sA - sB || timeB - timeA;
    }
    case "status": {
      const rA = statusRank[jobCategory(a)] ?? 9;
      const rB = statusRank[jobCategory(b)] ?? 9;
      if (rA !== rB) return rA - rB;
      if (a.status === "queued" && b.status === "queued") {
        return (a.queuePosition ?? 999999) - (b.queuePosition ?? 999999);
      }
      if (a.status === "queued" && active(b)) return 1;
      if (b.status === "queued" && active(a)) return -1;
      return timeB - timeA;
    }
    case "newest":
    default:
      if (a.status === "queued" && b.status === "queued"
        && Number.isFinite(a.queuePosition) && Number.isFinite(b.queuePosition)) {
        return a.queuePosition - b.queuePosition;
      }
      return timeB - timeA;
  }
}

function updateFilterCounts() {
  const counts = { all: jobs.length, completed: 0, uncompleted: 0, paused: 0, failed: 0, missing: 0, other: 0 };
  for (const job of jobs) counts[jobCategory(job)]++;
  const select = byId("status-filter");
  for (const [value, label] of statusOptionLabels) {
    const option = select.querySelector(`option[value="${value}"]`);
    if (!option) continue;
    const next = jobs.length ? `${label} (${counts[value]})` : label;
    if (option.textContent !== next) option.textContent = next;
  }
}

function pluralFiles(count) {
  return `${count} ${count === 1 ? "file" : "files"}`;
}

function buildRowSubtitle(job) {
  if (job.status === "queued") {
    const pct = Math.max(0, Math.min(100, Math.round(Number(job.progress) || 0)));
    const qLabel = job.queuePosition === 1
      ? "Next in queue"
      : (Number.isFinite(job.queuePosition) && job.queuePosition > 1
        ? `Queue #${job.queuePosition}`
        : "Waiting in queue…");
    return { text: pct > 0 ? `${qLabel} · ${pct}% saved` : qLabel, isError: false };
  }
  if (job.status === "paused") {
    const pct = Math.max(0, Math.min(100, Math.round(Number(job.progress) || 0)));
    const parts = [`Paused · ${pct}%`];
    if (job.totalSegments > 0) parts.push(`${job.completedSegments || 0}/${job.totalSegments} segs`);
    else if (job.downloadedBytes > 0) parts.push(formatSize(job.downloadedBytes));
    return { text: parts.join(" · "), isError: false };
  }
  if (job.status === "merging") {
    const pct = Math.max(0, Math.min(100, Math.round(Number(job.progress) || 90)));
    const parts = [`Merging segments…`, `${pct}%`];
    if (job.totalSegments > 0) parts.push(`${job.completedSegments || 0}/${job.totalSegments} segs`);
    return { text: parts.join(" · "), isError: false };
  }
  if (job.status === "remuxing") {
    const pct = Math.max(0, Math.min(100, Math.round(Number(job.progress) || 95)));
    return { text: `Remuxing video… · ${pct}%`, isError: false };
  }
  if (active(job)) {
    const pct = Math.max(0, Math.min(100, Math.round(Number(job.progress) || 0)));
    const parts = [`${pct}%`];
    if (job.speedBytesPerSec > 0) parts.push(`${formatSize(job.speedBytesPerSec)}/s`);
    if (job.totalSegments > 0) parts.push(`${job.completedSegments || 0}/${job.totalSegments} segs`);
    return { text: parts.join(" · "), isError: false };
  }
  if (job.status === "error" && job.error) {
    return { text: job.error, isError: true };
  }
  if (jobCategory(job) === "missing") {
    return { text: "File not found on disk", isError: false };
  }
  const parts = [];
  if (job.qualityLabel) parts.push(job.qualityLabel);
  if (job.clipLabel) parts.push(`Clip ${job.clipLabel}`);
  const date = formatDateShort(job.createdAt);
  if (date) parts.push(date);
  return { text: parts.join(" · "), isError: false };
}

function paintThumbnail(box, id) {
  const src = thumbnails.get(id);
  if (typeof src !== "string" || box.dataset.image === src) return;
  const img = element("img");
  img.alt = "";
  img.src = src;
  box.replaceChildren(img);
  box.dataset.image = src;
}

function pumpThumbnails() {
  while (thumbnailWorkers < 2 && thumbnailQueue.length) {
    const id = thumbnailQueue.shift();
    thumbnailWorkers++;
    invoke("job_thumbnail", { id }).then(bytes => {
      let binary = "";
      for (let i = 0; i < bytes.length; i += 8192)
        binary += String.fromCharCode(...bytes.slice(i, i + 8192));
      thumbnails.set(id, `data:image/jpeg;base64,${btoa(binary)}`);
      const row = rows.get(id);
      if (row) paintThumbnail(row.querySelector(".thumbnail"), id);
      if (selectedId === id) paintThumbnail(byId("detail-thumbnail"), id);
    }).catch(() => thumbnails.set(id, false)).finally(() => {
      thumbnailWorkers--;
      pumpThumbnails();
    });
  }
}

function queueThumbnail(job) {
  if (!job.fileAvailable || isAudioOnlyJob(job) || thumbnails.has(job.id)) return;
  thumbnails.set(job.id, null);
  thumbnailQueue.push(job.id);
  pumpThumbnails();
}

const thumbnailObserver = new IntersectionObserver(entries => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    const job = jobs.find(item => item.id === entry.target.dataset.id);
    if (job) queueThumbnail(job);
  }
}, { root: document.querySelector(".list-pane"), rootMargin: "80px" });

function selectJob(id) {
  selectedId = id;
  renderSelection();
  for (const [key, row] of rows) {
    const selected = key === id;
    row.dataset.selected = String(selected);
    row.querySelector(".file-cell").setAttribute("aria-pressed", String(selected));
  }
}

const iconPaths = {
  play: "M8 5l12 7-12 7z",
  resume: "M8 5l12 7-12 7z",
  pause: "M6.5 4.5h3.75v15H6.5zM13.75 4.5h3.75v15h-3.75z",
  retry: "M21 12a9 9 0 1 1-2.64-6.36L21 8M21 3v5h-5",
  folder: "M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
  delete: "M4 7h16M9 7V4h6v3m3 0-1 13H7L6 7m4 4v5m4-5v5",
  edit: "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z",
  ungroup: "M15 7h2a5 5 0 0 1 0 10h-2m-6 0H7A5 5 0 0 1 7 7h2",
  group: "M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 11v6M9 14h6",
  "move-top": "M5 5h14M12 19V9M7 14l5-5 5 5"
};

function loadCollapsedGroups() {
  try {
    const arr = JSON.parse(localStorage.getItem(COLLAPSED_GROUPS_KEY) || "[]");
    return new Set(Array.isArray(arr) ? arr.filter(x => typeof x === "string" && x) : []);
  } catch {
    return new Set();
  }
}

function saveCollapsedGroups() {
  try {
    localStorage.setItem(COLLAPSED_GROUPS_KEY, JSON.stringify([...collapsedGroups]));
  } catch { /* ignore */ }
}

function generateGroupId(prefix = "grp") {
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

function getExistingGroups() {
  const map = new Map();
  for (const job of jobs) {
    const gid = typeof job.groupId === "string" ? job.groupId.trim() : "";
    if (!gid) continue;
    let entry = map.get(gid);
    if (!entry) {
      entry = {
        groupId: gid,
        groupTitle: job.groupTitle || "Group",
        groupSource: job.groupSource || "manual",
        count: 0,
        latestTime: 0
      };
      map.set(gid, entry);
    }
    entry.count++;
    entry.latestTime = Math.max(entry.latestTime, jobTime(job));
    if (job.groupTitle) entry.groupTitle = job.groupTitle;
  }
  return [...map.values()].sort((a, b) => b.latestTime - a.latestTime);
}

function parentDir(filePath) {
  const raw = String(filePath || "").trim();
  if (!raw) return "";
  const idx = Math.max(raw.lastIndexOf("\\"), raw.lastIndexOf("/"));
  if (idx <= 0) return "";
  if (idx === 2 && raw[1] === ":") return raw.slice(0, 3);
  return raw.slice(0, idx);
}

function resolveGroupFolder(groupJobs) {
  for (const job of groupJobs) {
    if (job.status === "completed" && job.fileAvailable && job.output?.path) {
      const dir = parentDir(job.output.path);
      if (dir) return dir;
    }
  }
  for (const job of groupJobs) {
    if (job.output?.path) {
      const dir = parentDir(job.output.path);
      if (dir) return dir;
    }
  }
  for (const job of groupJobs) {
    if (typeof job.outputDir === "string" && job.outputDir.trim()) {
      return job.outputDir.trim();
    }
  }
  return downloadDir || null;
}

function syncExistingGroupsDatalist() {
  const dl = byId("existing-groups-datalist");
  if (!dl) return;
  const groups = getExistingGroups();
  dl.replaceChildren(...groups.map(g => {
    const opt = document.createElement("option");
    opt.value = g.groupTitle;
    return opt;
  }));
}

async function assignJobsToGroup(jobIds, opts = {}) {
  const ids = Array.isArray(jobIds) ? jobIds.filter(Boolean) : [];
  if (!ids.length || !online) return;
  const moveFiles = opts.moveFiles !== undefined ? Boolean(opts.moveFiles) : groupSubfolders === true;
  const payload = {
    jobIds: ids,
    moveFiles
  };
  if (opts.groupId) payload.groupId = opts.groupId;
  if (opts.groupTitle) payload.groupTitle = opts.groupTitle;
  if (opts.groupSource) payload.groupSource = opts.groupSource;
  try {
    const res = await call("PATCH", "/jobs/group", payload);
    if (Array.isArray(res?.moveWarnings) && res.moveWarnings.length) {
      message(`Group updated (${res.movedCount || 0} moved; ${res.moveWarnings[0]})`, "error");
    } else if (res?.movedCount > 0) {
      message(`Moved ${res.movedCount} file${res.movedCount === 1 ? "" : "s"} into group folder.`, "ok");
    } else if (res?.groupTitle) {
      message(`Added ${res.updatedCount || ids.length} to "${res.groupTitle}".`, "ok");
    }
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

function rowAction(kind, label, handler, kbd = "") {
  const button = element("button", undefined, `row-action ${kind}`);
  button.type = "button";
  setTooltip(button, label, kbd ? { kbd } : undefined);
  button.setAttribute("aria-label", kbd ? `${label} (${kbd})` : label);
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "15");
  svg.setAttribute("height", "15");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", iconPaths[kind]);
  const isFilled = kind === "play" || kind === "resume" || kind === "pause";
  path.setAttribute("fill", isFilled ? "currentColor" : "none");
  path.setAttribute("stroke", isFilled ? "none" : "currentColor");
  if (!isFilled) {
    path.setAttribute("stroke-width", "1.75");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
  }
  svg.append(path);
  button.append(svg);
  button.addEventListener("click", async () => {
    try { await handler(); } catch (error) { message(error); }
  });
  return button;
}

function openDelete(ids) {
  const list = Array.isArray(ids) ? ids : [ids];
  const targets = list
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && !active(job));
  if (!targets.length) return;
  deleteIds = targets.map(job => job.id);
  const availableCount = targets.filter(job => job.fileAvailable).length;
  if (targets.length === 1) {
    byId("delete-title").textContent = "Delete download?";
    byId("delete-name").textContent = targets[0].fileName || "Download";
    byId("delete-description").textContent = "Remove this entry from download history.";
    byId("delete-file-label").textContent = "Also delete the video file from disk";
    byId("delete-confirm").textContent = "Delete";
  } else {
    byId("delete-title").textContent = `Delete ${targets.length} downloads?`;
    byId("delete-name").textContent = targets
      .slice(0, 3)
      .map(job => job.fileName || "Download")
      .join("\n") + (targets.length > 3 ? `\n…and ${targets.length - 3} more` : "");
    byId("delete-description").textContent = "Remove these entries from download history.";
    byId("delete-file-label").textContent = availableCount === targets.length
      ? `Also delete ${availableCount} video files from disk`
      : `Also delete available video files from disk (${availableCount} of ${targets.length})`;
    byId("delete-confirm").textContent = `Delete ${targets.length}`;
  }
  byId("delete-file-option").hidden = availableCount === 0;
  byId("delete-file").checked = false;
  byId("delete-error").hidden = true;
  byId("delete-dialog").showModal();
}

function getVisibleIds() {
  const visibleIds = [];
  for (const row of byId("jobs").children) {
    if (row.classList.contains("job-row") && !row.hidden && row.dataset.id) {
      visibleIds.push(row.dataset.id);
    }
  }
  return visibleIds;
}

function syncSelectionUI() {
  const visibleIds = getVisibleIds();
  const visibleChecked = visibleIds.filter(id => checkedIds.has(id)).length;
  const selectAll = byId("select-all");
  selectAll.disabled = visibleIds.length === 0;
  selectAll.checked = visibleIds.length > 0 && visibleChecked === visibleIds.length;
  selectAll.indeterminate = visibleChecked > 0 && visibleChecked < visibleIds.length;

  for (const [id, row] of rows) {
    const isChecked = checkedIds.has(id);
    row.dataset.checked = String(isChecked);
    const box = row.querySelector(".item-check");
    if (box) box.checked = isChecked;
  }

  for (const [, gRow] of groupRows) {
    if (!gRow.isConnected) continue;
    const childIds = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
    const box = gRow.querySelector(".item-check");
    if (!box) continue;
    const countChecked = childIds.filter(id => checkedIds.has(id)).length;
    box.disabled = childIds.length === 0;
    box.checked = childIds.length > 0 && countChecked === childIds.length;
    box.indeterminate = countChecked > 0 && countChecked < childIds.length;
    gRow.dataset.checked = String(countChecked > 0);
  }

  const totalChecked = checkedIds.size;
  const bulkBar = byId("bulk-bar");
  bulkBar.hidden = settingsOpen || totalChecked === 0;
  if (totalChecked === 0) return;

  const hiddenChecked = totalChecked - visibleChecked;
  byId("bulk-count").textContent = hiddenChecked > 0
    ? `${totalChecked} selected (${hiddenChecked} hidden)`
    : `${totalChecked} selected`;

  const selectedJobs = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(Boolean);
  const activeCount = selectedJobs.filter(active).length;
  const pausableCount = selectedJobs.filter(canPause).length;
  const resumableCount = selectedJobs.filter(canResume).length;
  const cancellableCount = selectedJobs.filter(job => active(job) || isPaused(job)).length;
  const retryableCount = selectedJobs.filter(canRetry).length;
  const deletableCount = selectedJobs.length - activeCount;
  const groupedCount = selectedJobs.filter(job => Boolean(job.groupId)).length;

  byId("bulk-group").hidden = selectedJobs.length === 0;
  const ungroupBtn = byId("bulk-ungroup");
  ungroupBtn.hidden = groupedCount === 0;
  ungroupBtn.textContent = groupedCount === 1 ? "Ungroup (1)" : `Ungroup (${groupedCount})`;

  const queuedSelected = selectedJobs.filter(j => j.status === "queued");
  const moveTopBtn = byId("bulk-move-top");
  if (moveTopBtn) {
    const alreadyTopOnly = queuedSelected.length === 1 && queuedSelected[0].queuePosition === 1;
    moveTopBtn.hidden = queuedSelected.length === 0 || alreadyTopOnly;
    moveTopBtn.textContent = queuedSelected.length === 1
      ? "Download next"
      : `Download next (${queuedSelected.length})`;
  }

  const resumeBtn = byId("bulk-resume");
  resumeBtn.hidden = resumableCount === 0;
  resumeBtn.textContent = resumableCount === 1 ? "Resume (1)" : `Resume (${resumableCount})`;

  const pauseBtn = byId("bulk-pause");
  pauseBtn.hidden = pausableCount === 0;
  pauseBtn.textContent = pausableCount === 1 ? "Pause (1)" : `Pause (${pausableCount})`;

  const retryBtn = byId("bulk-retry");
  retryBtn.hidden = retryableCount === 0;
  retryBtn.textContent = retryableCount === 1 ? "Retry (1)" : `Retry (${retryableCount})`;

  const cancelBtn = byId("bulk-cancel");
  cancelBtn.hidden = cancellableCount === 0;
  cancelBtn.textContent = cancellableCount === 1 ? "Cancel (1)" : `Cancel (${cancellableCount})`;

  const deleteBtn = byId("bulk-delete");
  deleteBtn.hidden = deletableCount === 0;
  deleteBtn.textContent = deletableCount === 1 ? "Delete (1)" : `Delete (${deletableCount})`;
}

function renderSelection() {
  const job = settingsOpen ? null : jobs.find(item => item.id === selectedId);
  const panel = byId("details");
  const isOpen = !!job;
  panel.classList.toggle("open", isOpen);
  panel.setAttribute("aria-hidden", String(!isOpen));
  if (isOpen) panel.removeAttribute("inert");
  else panel.setAttribute("inert", "");
  byId("detail-content").hidden = !isOpen;
  byId("detail-actions").hidden = !isOpen;
  if (!job) return;

  const box = byId("detail-thumbnail");
  const isAudio = isAudioOnlyJob(job);
  box.classList.toggle("audio-thumb", isAudio);
  if (box.dataset.id !== job.id || box.dataset.audio !== String(isAudio)) {
    box.replaceChildren(createThumbPlaceholder(isAudio, 24));
    box.dataset.id = job.id;
    box.dataset.audio = String(isAudio);
    delete box.dataset.image;
  }
  if (!isAudio) {
    paintThumbnail(box, job.id);
    queueThumbnail(job);
  }

  byId("detail-name").textContent = job.fileName || "Download";
  const viewStatus = displayStatus(job);
  const isActive = active(job);
  const paused = isPaused(job);
  const isQueued = job.status === "queued";
  const status = byId("detail-status");
  status.textContent = formatStatus(viewStatus);
  status.dataset.status = viewStatus;
  status.dataset.active = String(isActive && !isQueued);

  const groupBtn = byId("detail-group-btn");
  if (groupBtn) {
    const hasGroup = Boolean(job.groupId && job.groupTitle);
    groupBtn.textContent = hasGroup ? job.groupTitle : "+ Add to group";
    groupBtn.dataset.grouped = String(hasGroup);
    setTooltip(groupBtn, hasGroup ? `Group: ${job.groupTitle}` : "Assign to group", { kbd: "G" });
  }

  const pct = Math.max(0, Math.min(100, Number(job.progress) || 0));
  const progress = byId("detail-progress");
  progress.value = pct;
  progress.dataset.status = viewStatus;
  byId("detail-progress-value").textContent = `${Math.round(pct)}%`;
  const isPostProcess = job.status === "merging" || job.status === "remuxing";
  byId("detail-progress-label").textContent = viewStatus === "missing"
    ? "File missing"
    : paused ? "Paused"
    : isQueued ? "Queued"
    : job.status === "merging" ? "Merging"
    : job.status === "remuxing" ? "Remuxing"
    : job.status === "completed" ? "Completed" : "Progress";

  const date = job.createdAt ? new Date(job.createdAt).toLocaleString() : "—";
  const fields = [
    ["Added", date],
    ["Size", formatSize(job.fileSize ?? job.output?.sizeBytes)],
    ["Downloaded", formatSize(job.downloadedBytes)],
    ["Speed", isActive && !isQueued && !isPostProcess ? `${formatSize(job.speedBytesPerSec || 0)}/s` : "—"],
    ["Segments", job.sourceType !== "hls" && !job.totalSegments ? "—" : `${job.completedSegments || 0} / ${job.totalSegments || 0}`],
    ["Quality", job.qualityLabel || "—"],
    ...(isQueued && Number.isFinite(job.queuePosition)
      ? [["Queue", job.queuePosition === 1 ? "#1 (Next)" : `#${job.queuePosition}`]]
      : []),
    ...(job.audioTrackLabel ? [["Audio", job.audioTrackLabel]] : []),
    ...(job.metadataWarning ? [["Metadata", job.metadataWarning]] : []),
    ...(job.clipLabel ? [["Clip", job.clipAccurate ? `${job.clipLabel} (exact)` : job.clipLabel]] : []),
    ...(job.subtitleLabel || job.subtitleLanguages?.length ? [[
      "Subtitles",
      `${job.subtitleLabel || job.subtitleLanguages.join(", ")}${Array.isArray(job.subtitleFiles) && job.subtitleFiles.length ? ` (${job.subtitleFiles.length} file${job.subtitleFiles.length === 1 ? "" : "s"})` : ""}`
    ]] : []),
    ["Connection", job.route || "—"],
    ["Location", job.output?.path || job.outputDir || downloadDir || "—", "path-value"]
  ];
  byId("detail-fields").replaceChildren(...fields.map(([label, value, cls]) => {
    const line = element("div", undefined, "field-line");
    line.append(element("dt", label), element("dd", value, cls));
    return line;
  }));

  byId("detail-error").hidden = !job.error;
  byId("detail-error").textContent = job.error || "";

  const retryable = canRetry(job);
  const pausable = canPause(job);
  const resumable = canResume(job);
  const detailMoveTop = byId("detail-move-top");
  if (detailMoveTop) detailMoveTop.hidden = !(isQueued && job.queuePosition !== 1);
  byId("detail-resume").hidden = !resumable;
  byId("detail-pause").hidden = !pausable;
  byId("detail-retry").hidden = !retryable;
  byId("detail-play").hidden = !job.fileAvailable;
  byId("show-folder").hidden = !job.fileAvailable;
  byId("detail-delete").hidden = isActive;
  byId("cancel-job").hidden = !(isActive || paused);

  const localTools = byId("detail-local-tools");
  const extractBtn = byId("detail-extract-audio");
  const retrimBtn = byId("detail-retrim");
  const localNote = byId("detail-local-ffmpeg-note");
  if (localTools) {
    const canLocal = job.status === "completed" && job.fileAvailable;
    localTools.hidden = !canLocal;
    if (canLocal) {
      const noFfmpeg = ffmpegAvailable === false;
      const isAnim = /\.(gif|webp)$/i.test(job.fileName || "") || ["gif", "webp"].includes(job.outputFormat);
      if (extractBtn) {
        extractBtn.disabled = noFfmpeg || isAudio || isAnim;
        setTooltip(
          extractBtn,
          noFfmpeg
            ? "Install FFmpeg in Settings → Engine & Tools first"
            : isAudio || isAnim
              ? "Audio extraction applies to video files"
              : "Extract M4A or MP3 audio locally without re-downloading"
        );
      }
      if (retrimBtn) {
        retrimBtn.disabled = noFfmpeg || isAnim;
        setTooltip(
          retrimBtn,
          noFfmpeg
            ? "Install FFmpeg in Settings → Engine & Tools first"
            : isAnim
              ? "Source is already an animated clip"
              : "Trim a clip or export GIF / WebP locally without re-downloading"
        );
      }
      if (localNote) localNote.hidden = !noFfmpeg;
    }
  }
}

function ensureJobRow(job) {
  let row = rows.get(job.id);
  if (row) return row;

  row = element("div", undefined, "job-row");
  row.dataset.id = job.id;

  const checkCell = element("div", undefined, "check-cell");
  const check = document.createElement("input");
  check.type = "checkbox";
  check.className = "item-check";
  check.addEventListener("click", event => {
    event.stopPropagation();
    const visibleIds = getVisibleIds();
    if (event.shiftKey && lastCheckedId && visibleIds.includes(lastCheckedId)) {
      const from = visibleIds.indexOf(lastCheckedId);
      const to = visibleIds.indexOf(job.id);
      const [start, end] = from < to ? [from, to] : [to, from];
      for (let i = start; i <= end; i++) {
        if (check.checked) checkedIds.add(visibleIds[i]);
        else checkedIds.delete(visibleIds[i]);
      }
    } else {
      if (check.checked) checkedIds.add(job.id);
      else checkedIds.delete(job.id);
    }
    lastCheckedId = job.id;
    syncSelectionUI();
  });
  checkCell.addEventListener("click", event => event.stopPropagation());
  checkCell.append(check);

  const cell = element("button", undefined, "file-cell");
  cell.type = "button";
  const thumb = element("span", undefined, "thumbnail");
  thumb.append(createThumbPlaceholder(false, 14));
  const meta = element("div", undefined, "file-meta");
  const name = element("span", "", "file-name");
  const sub = element("span", "", "file-sub");
  const prog = document.createElement("progress");
  prog.className = "row-progress";
  prog.max = 100;
  prog.value = 0;
  prog.hidden = true;
  meta.append(name, sub, prog);
  cell.append(thumb, meta);

  const statusCell = element("div", undefined, "status-cell");
  const pill = element("span", "", "status-pill");
  statusCell.append(pill);

  const size = element("span", "", "size");

  const actions = element("div", undefined, "row-actions");
  actions.append(
    rowAction("move-top", "Move to top of queue", () => moveJobToTop(job.id)),
    rowAction("pause", "Pause download", () => pauseJob(job.id)),
    rowAction("resume", "Resume download", () => resumeJob(job.id)),
    rowAction("retry", "Retry download", () => retryJob(job.id)),
    rowAction("play", "Play video", () => invoke("play_job", { id: job.id })),
    rowAction("folder", "Show in folder", () => invoke("show_in_folder", { id: job.id })),
    rowAction("group", "Assign to group", () => openGroupPicker([job.id]), "G"),
    rowAction("delete", "Delete download", () => openDelete(job.id))
  );

  row.addEventListener("pointerdown", event => {
    if (event.button !== 0 || event.isPrimary === false) return;
    if (!online || hasOpenDialog() || inlineRenamingGroupId) return;
    if (event.target.closest("input, .check-cell, .row-actions, .row-action")) return;
    const id = row.dataset.id;
    if (!id) return;
    pointerDrag = {
      jobId: id,
      startX: event.clientX,
      startY: event.clientY,
      clientX: event.clientX,
      clientY: event.clientY,
      active: false,
      targetGroupId: null,
      targetJobId: null,
      targetUngroup: false,
      targetReorder: null,
      scrollRaf: 0
    };
  });

  row.append(checkCell, cell, statusCell, size, actions);
  actions.addEventListener("click", event => event.stopPropagation());
  row.addEventListener("click", () => selectJob(selectedId === job.id ? null : job.id));
  rows.set(job.id, row);
  thumbnailObserver.observe(row);
  return row;
}

function updateJobRow(row, job, inGroup, showGroupTag, isGroupLast = false) {
  const isActive = active(job);
  const paused = isPaused(job);
  const fileName = job.fileName || "Download";
  row.classList.toggle("in-group", inGroup);
  row.classList.toggle("group-last", Boolean(inGroup && isGroupLast));
  row.dataset.status = job.status;
  row.dataset.selected = String(selectedId === job.id);
  row.querySelector(".file-cell").setAttribute("aria-pressed", String(selectedId === job.id));

  const pausable = canPause(job);
  const resumable = canResume(job);
  const retryable = canRetry(job);
  const isQueued = job.status === "queued";
  const moveTopBtn = row.querySelector(".row-action.move-top");
  const pauseBtn = row.querySelector(".row-action.pause");
  const resumeBtn = row.querySelector(".row-action.resume");
  const retryBtn = row.querySelector(".row-action.retry");
  const playBtn = row.querySelector(".row-action.play");
  const folderBtn = row.querySelector(".row-action.folder");
  const deleteBtn = row.querySelector(".row-action.delete");
  if (moveTopBtn) {
    moveTopBtn.hidden = !isQueued;
    moveTopBtn.disabled = job.queuePosition === 1;
    setTooltip(moveTopBtn, job.queuePosition === 1 ? "Already next in queue" : "Move to top of queue");
  }
  pauseBtn.hidden = !pausable;
  resumeBtn.hidden = !resumable;
  retryBtn.hidden = !retryable;
  playBtn.hidden = pausable || resumable || retryable;
  folderBtn.hidden = pausable || resumable || retryable;
  playBtn.disabled = folderBtn.disabled = !job.fileAvailable;
  deleteBtn.disabled = isActive;

  const nameEl = row.querySelector(".file-name");
  nameEl.textContent = fileName;
  setTooltip(nameEl, fileName, { truncate: true });

  row.querySelector(".item-check").setAttribute("aria-label", `Select ${fileName}`);

  const sub = buildRowSubtitle(job);
  const subEl = row.querySelector(".file-sub");
  if (showGroupTag && job.groupTitle) {
    const tag = element("span", job.groupTitle, "group-tag-pill");
    setTooltip(tag, job.groupTitle, { truncate: true });
    if (sub.text) {
      subEl.replaceChildren(tag, document.createTextNode(sub.text));
    } else {
      subEl.replaceChildren(tag);
    }
    subEl.hidden = false;
  } else {
    subEl.textContent = sub.text;
    subEl.hidden = !sub.text;
  }
  subEl.classList.toggle("error-text", sub.isError);

  const progEl = row.querySelector(".row-progress");
  const showProgress = (isActive && !isQueued) || paused;
  progEl.hidden = !showProgress;
  if (showProgress) {
    progEl.value = Math.max(0, Math.min(100, Number(job.progress) || 0));
    progEl.dataset.status = paused ? "paused" : job.status;
  }

  const viewStatus = displayStatus(job);
  const pill = row.querySelector(".status-pill");
  pill.textContent = formatStatus(viewStatus);
  pill.dataset.status = viewStatus;
  pill.dataset.active = String(isActive && !isQueued);

  row.querySelector(".size").textContent = formatSize(job.fileSize ?? job.output?.sizeBytes);
  const rowThumb = row.querySelector(".thumbnail");
  const isAudio = isAudioOnlyJob(job);
  rowThumb.classList.toggle("audio-thumb", isAudio);
  if (isAudio) {
    if (rowThumb.dataset.audio !== "true") {
      rowThumb.replaceChildren(createThumbPlaceholder(true, 14));
      rowThumb.dataset.audio = "true";
      delete rowThumb.dataset.image;
    }
  } else {
    if (rowThumb.dataset.audio === "true") {
      rowThumb.replaceChildren(createThumbPlaceholder(false, 14));
      rowThumb.dataset.audio = "false";
    }
    paintThumbnail(rowThumb, job.id);
  }
}

function createGroupChevronSvg() {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "group-chevron");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "16");
  svg.setAttribute("height", "16");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "2.2");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", "m6 9 6 6 6-6");
  svg.append(path);
  return svg;
}

function createGroupFolderSvg() {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.9");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", iconPaths.folder);
  svg.append(path);
  return svg;
}

async function batchGroupAction(jobList, actionPath, label) {
  if (!jobList.length) return;
  const errors = [];
  for (const job of jobList) {
    try {
      await call("POST", `/jobs/${job.id}/${actionPath}`, {});
    } catch (error) {
      errors.push(String(error));
    }
  }
  if (errors.length) message(`${label}: ${errors[0]}`);
  await refreshJobs();
}

async function ungroupTarget(payload) {
  try {
    await call("PATCH", "/jobs/group", { action: "ungroup", ...payload });
    await refreshJobs();
  } catch (error) {
    message(error);
  }
}

function openGroupPicker(jobIds) {
  const ids = Array.isArray(jobIds) ? jobIds.filter(Boolean) : [];
  if (!ids.length) return;
  groupDialogState = { jobIds: ids };

  const dialog = byId("group-dialog");
  const titleEl = byId("group-dialog-title");
  const descEl = byId("group-dialog-desc");
  const inputEl = byId("group-dialog-input");
  const moveFilesCheck = byId("group-dialog-move-files");
  const ungroupBtn = byId("group-dialog-ungroup");
  const errEl = byId("group-dialog-error");

  titleEl.textContent = ids.length === 1 ? "Move to group" : `Group ${ids.length} downloads`;
  descEl.textContent = "Click an existing group or type a new name and press Enter.";
  inputEl.value = "";
  if (moveFilesCheck) moveFilesCheck.checked = groupSubfolders === true;
  const anyGrouped = ids.some(id => Boolean(jobs.find(j => j.id === id)?.groupId));
  ungroupBtn.hidden = !anyGrouped;
  errEl.hidden = true;
  errEl.textContent = "";

  renderGroupPickerList();
  dialog.showModal();
  inputEl.focus();
}

function renderGroupPickerList() {
  if (!groupDialogState) return;
  const listEl = byId("group-dialog-list");
  const inputEl = byId("group-dialog-input");
  const confirmBtn = byId("group-dialog-confirm");
  const query = inputEl.value.trim();
  const queryLower = query.toLowerCase();
  const groups = getExistingGroups();
  const filtered = queryLower
    ? groups.filter(g => g.groupTitle.toLowerCase().includes(queryLower))
    : groups;
  const exactMatch = groups.find(g => g.groupTitle.toLowerCase() === queryLower);

  const nodes = [];
  if (query && !exactMatch) {
    const createBtn = element("button", undefined, "group-picker-item is-create");
    createBtn.type = "button";
    createBtn.setAttribute("role", "option");
    createBtn.append(element("span", `+ Create "${query}"`, "group-picker-name"));
    createBtn.addEventListener("click", async () => {
      const ids = groupDialogState?.jobIds || [];
      const moveFiles = byId("group-dialog-move-files")?.checked === true;
      byId("group-dialog").close();
      await assignJobsToGroup(ids, { groupTitle: query, groupSource: "manual", moveFiles });
    });
    nodes.push(createBtn);
  }

  for (const g of filtered) {
    const btn = element("button", undefined, "group-picker-item");
    btn.type = "button";
    btn.setAttribute("role", "option");
    const nameEl = element("span", g.groupTitle, "group-picker-name");
    const countEl = element("span", String(g.count), "group-count-badge");
    btn.append(nameEl, countEl);
    btn.addEventListener("click", async () => {
      const ids = groupDialogState?.jobIds || [];
      const moveFiles = byId("group-dialog-move-files")?.checked === true;
      byId("group-dialog").close();
      await assignJobsToGroup(ids, { groupId: g.groupId, moveFiles });
    });
    nodes.push(btn);
  }

  if (!nodes.length) {
    nodes.push(element("div", "Type a name above to create your first group.", "group-picker-empty"));
  }
  listEl.replaceChildren(...nodes);

  if (exactMatch) {
    confirmBtn.disabled = false;
    confirmBtn.textContent = `Move to "${exactMatch.groupTitle}"`;
  } else if (query) {
    confirmBtn.disabled = false;
    confirmBtn.textContent = "Create";
  } else {
    confirmBtn.disabled = true;
    confirmBtn.textContent = "Create";
  }
}

function startInlineGroupRename(groupId, gRow) {
  if (!gRow || !online) return;
  const titleEl = gRow.querySelector(".group-title");
  const inputEl = gRow.querySelector(".group-title-input");
  if (!titleEl || !inputEl) return;

  const original = gRow.dataset.groupTitle || titleEl.textContent || "";
  inlineRenamingGroupId = groupId;
  titleEl.hidden = true;
  inputEl.hidden = false;
  inputEl.value = original;
  inputEl.focus();
  inputEl.select();

  let done = false;
  const cleanup = () => {
    inlineRenamingGroupId = null;
    inputEl.hidden = true;
    titleEl.hidden = false;
    inputEl.onkeydown = null;
    inputEl.onblur = null;
  };
  const commit = async () => {
    if (done) return;
    done = true;
    const nextTitle = inputEl.value.trim();
    cleanup();
    if (!nextTitle || nextTitle === original) return;
    try {
      const res = await call("PATCH", "/jobs/group", {
        action: "rename",
        groupId,
        groupTitle: nextTitle,
        moveFiles: groupSubfolders === true
      });
      if (Array.isArray(res?.moveWarnings) && res.moveWarnings.length) {
        message(`Renamed (${res.movedCount || 0} moved; ${res.moveWarnings[0]})`, "error");
      } else if (res?.movedCount > 0) {
        message(`Renamed group and moved ${res.movedCount} file${res.movedCount === 1 ? "" : "s"}.`, "ok");
      }
      await refreshJobs();
    } catch (error) {
      message(error);
    }
  };
  inputEl.onkeydown = event => {
    if (event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
      commit();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      done = true;
      cleanup();
    }
  };
  inputEl.onblur = () => {
    commit();
  };
}

function ensureGroupRow(groupId) {
  let gRow = groupRows.get(groupId);
  if (gRow) return gRow;

  gRow = element("div", undefined, "group-row");
  gRow.dataset.groupId = groupId;

  const checkCell = element("div", undefined, "check-cell");
  const check = document.createElement("input");
  check.type = "checkbox";
  check.className = "item-check";
  check.addEventListener("click", event => {
    event.stopPropagation();
    const childIds = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
    for (const id of childIds) {
      if (check.checked) checkedIds.add(id);
      else checkedIds.delete(id);
    }
    syncSelectionUI();
  });
  checkCell.addEventListener("click", event => event.stopPropagation());
  checkCell.append(check);

  const cell = element("button", undefined, "group-cell");
  cell.type = "button";
  const chevron = createGroupChevronSvg();
  const icon = element("span", undefined, "group-icon");
  icon.append(createGroupFolderSvg());
  const meta = element("div", undefined, "group-meta");
  const titleLine = element("div", undefined, "group-title-line");
  const title = element("span", "", "group-title");
  title.addEventListener("dblclick", event => {
    event.stopPropagation();
    startInlineGroupRename(groupId, gRow);
  });
  const titleInput = element("input", undefined, "group-title-input");
  titleInput.type = "text";
  titleInput.hidden = true;
  titleInput.setAttribute("aria-label", "Edit group name");
  titleInput.addEventListener("click", event => event.stopPropagation());
  const countBadge = element("span", "0", "group-count-badge");
  const sourceTag = element("span", "", "group-source-tag");
  titleLine.append(title, titleInput, countBadge, sourceTag);
  const sub = element("span", "", "group-sub");
  const prog = document.createElement("progress");
  prog.className = "group-progress";
  prog.max = 100;
  prog.value = 0;
  prog.hidden = true;
  meta.append(titleLine, sub, prog);
  cell.append(chevron, icon, meta);

  const statusCell = element("div", undefined, "status-cell");
  const pill = element("span", "", "status-pill");
  statusCell.append(pill);

  const size = element("span", "", "size");

  const actions = element("div", undefined, "group-actions");
  actions.append(
    rowAction("pause", "Pause all in group", () => {
      const ids = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
      const targets = ids.map(id => jobs.find(j => j.id === id)).filter(j => j && canPause(j));
      return batchGroupAction(targets, "pause", "Pause group");
    }),
    rowAction("resume", "Resume all in group", () => {
      const ids = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
      const targets = ids.map(id => jobs.find(j => j.id === id)).filter(j => j && canResume(j));
      return batchGroupAction(targets, "resume", "Resume group");
    }),
    rowAction("folder", "Open group folder", () => {
      const ids = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
      const gJobs = ids.map(id => jobs.find(j => j.id === id)).filter(Boolean);
      const dir = resolveGroupFolder(gJobs);
      return invoke("open_download_folder", { path: dir });
    }),
    rowAction("edit", "Rename group", () => {
      startInlineGroupRename(groupId, gRow);
    }),
    rowAction("ungroup", "Ungroup downloads", () => ungroupTarget({ groupId })),
    rowAction("delete", "Delete group downloads", () => {
      const ids = (gRow.dataset.jobIds || "").split(",").filter(Boolean);
      const targets = ids.filter(id => {
        const j = jobs.find(item => item.id === id);
        return j && !active(j);
      });
      if (targets.length) openDelete(targets);
    })
  );

  gRow.append(checkCell, cell, statusCell, size, actions);
  actions.addEventListener("click", event => event.stopPropagation());
  gRow.addEventListener("click", () => {
    if (inlineRenamingGroupId === groupId || gRow.dataset.forcedExpand === "true") return;
    if (collapsedGroups.has(groupId)) collapsedGroups.delete(groupId);
    else collapsedGroups.add(groupId);
    saveCollapsedGroups();
    renderJobs();
  });

  groupRows.set(groupId, gRow);
  return gRow;
}

function updateGroupRow(gRow, group, collapsed, forcedExpand) {
  const { groupId, groupTitle, groupSource, items } = group;
  gRow.dataset.groupId = groupId;
  gRow.dataset.groupTitle = groupTitle;
  gRow.dataset.jobIds = items.map(j => j.id).join(",");
  gRow.dataset.collapsed = String(collapsed);
  gRow.dataset.forcedExpand = String(forcedExpand);

  gRow.querySelector(".item-check").setAttribute("aria-label", `Select group ${groupTitle}`);
  gRow.querySelector(".group-cell").setAttribute("aria-expanded", String(!collapsed));

  const titleEl = gRow.querySelector(".group-title");
  if (inlineRenamingGroupId !== groupId) {
    titleEl.textContent = groupTitle;
    setTooltip(titleEl, groupTitle, { truncate: true });
  }
  gRow.querySelector(".group-count-badge").textContent = String(items.length);

  const sourceEl = gRow.querySelector(".group-source-tag");
  const sourceLabel = groupSource === "playlist" ? "Playlist" : groupSource === "batch" ? "Batch" : "";
  sourceEl.textContent = sourceLabel;
  sourceEl.hidden = !sourceLabel;

  let completedCount = 0;
  let missingCount = 0;
  let activeCount = 0;
  let downloadingCount = 0;
  let queuedCount = 0;
  let pausedCount = 0;
  let errorCount = 0;
  let cancelledCount = 0;
  let totalSpeed = 0;
  let totalBytes = 0;
  let hasBytes = false;
  let progressSum = 0;
  let pausableCount = 0;
  let resumableCount = 0;
  let deletableCount = 0;

  for (const job of items) {
    if (job.status === "completed") {
      if (job.fileAvailable === false) missingCount++;
      else completedCount++;
      progressSum += 100;
    } else if (active(job)) {
      activeCount++;
      if (job.status === "queued") queuedCount++;
      else downloadingCount++;
      progressSum += Math.max(0, Math.min(100, Number(job.progress) || 0));
      totalSpeed += Number(job.speedBytesPerSec) || 0;
    } else if (isPaused(job)) {
      pausedCount++;
      progressSum += Math.max(0, Math.min(100, Number(job.progress) || 0));
    } else if (job.status === "error") {
      errorCount++;
    } else if (job.status === "cancelled") {
      cancelledCount++;
    }
    if (canPause(job)) pausableCount++;
    if (canResume(job)) resumableCount++;
    if (!active(job)) deletableCount++;
    const sz = jobSize(job);
    if (sz != null) {
      totalBytes += sz;
      hasBytes = true;
    }
  }

  const progEl = gRow.querySelector(".group-progress");
  const showProg = activeCount > 0 || pausedCount > 0;
  const groupPct = Math.round(progressSum / Math.max(1, items.length));
  progEl.hidden = !showProg;
  if (showProg) {
    progEl.value = groupPct;
    progEl.dataset.status = activeCount === 0 && pausedCount > 0 ? "paused" : "active";
  }

  const parts = [];
  if (showProg) parts.push(`${groupPct}%`);
  if (completedCount > 0) parts.push(`${completedCount}/${items.length} completed`);
  if (downloadingCount > 0) parts.push(`${downloadingCount} downloading`);
  if (queuedCount > 0) parts.push(`${queuedCount} queued`);
  if (pausedCount > 0) parts.push(`${pausedCount} paused`);
  if (errorCount > 0) parts.push(`${errorCount} failed`);
  if (missingCount > 0) parts.push(`${missingCount} missing`);
  if (cancelledCount > 0) parts.push(`${cancelledCount} cancelled`);
  if (totalSpeed > 0) parts.push(`${formatSize(totalSpeed)}/s`);
  if (!parts.length) parts.push(`${items.length} ${items.length === 1 ? "item" : "items"}`);
  gRow.querySelector(".group-sub").textContent = parts.join(" · ");

  let groupStatus;
  let pillLabel;
  let pillActive = false;
  if (activeCount > 0 && queuedCount === activeCount) {
    groupStatus = "queued";
    pillLabel = "Queued";
  } else if (activeCount > 0) {
    groupStatus = "downloading_segments";
    pillLabel = "Downloading";
    pillActive = true;
  } else if (pausedCount > 0) {
    groupStatus = "paused";
    pillLabel = "Paused";
  } else if (errorCount > 0) {
    groupStatus = "error";
    pillLabel = completedCount > 0 ? "Partial" : "Error";
  } else if (missingCount > 0) {
    groupStatus = "missing";
    pillLabel = "Missing";
  } else if (completedCount === items.length) {
    groupStatus = "completed";
    pillLabel = "Completed";
  } else if (cancelledCount > 0 && completedCount === 0) {
    groupStatus = "cancelled";
    pillLabel = "Cancelled";
  } else {
    groupStatus = "completed";
    pillLabel = "Partial";
  }
  gRow.dataset.groupStatus = groupStatus;
  const pill = gRow.querySelector(".status-pill");
  pill.textContent = pillLabel;
  pill.dataset.status = groupStatus;
  pill.dataset.active = String(pillActive);

  gRow.querySelector(".size").textContent = hasBytes ? formatSize(totalBytes) : "—";

  const pauseBtn = gRow.querySelector(".group-actions .row-action.pause");
  const resumeBtn = gRow.querySelector(".group-actions .row-action.resume");
  const deleteBtn = gRow.querySelector(".group-actions .row-action.delete");
  pauseBtn.hidden = pausableCount === 0;
  resumeBtn.hidden = pausableCount > 0 || resumableCount === 0;
  deleteBtn.disabled = deletableCount === 0;
}

function syncViewModeUI() {
  const btn = byId("view-mode-toggle");
  if (!btn) return;
  const isGrouped = settings.viewMode !== "flat";
  btn.setAttribute("aria-pressed", String(isGrouped));
  const label = btn.querySelector(".view-mode-label");
  if (label) label.textContent = isGrouped ? "Grouped" : "Flat";
  setTooltip(btn, isGrouped ? "Switch to flat list view" : "Switch to grouped list view", { pos: "bottom" });
}

function renderJobs() {
  const container = byId("jobs");
  const query = byId("search").value.trim().toLocaleLowerCase();
  const statusFilter = byId("status-filter").value;
  const sortMode = byId("sort-by").value;
  const hasFilter = !!query || statusFilter !== "all";
  const isGroupedView = settings.viewMode !== "flat";
  syncViewModeUI();

  const ids = new Set(jobs.map(job => job.id));
  for (const [id, row] of rows) {
    if (!ids.has(id)) {
      thumbnailObserver.unobserve(row);
      row.remove();
      rows.delete(id);
      thumbnails.delete(id);
      checkedIds.delete(id);
    }
  }
  if (lastCheckedId && !ids.has(lastCheckedId)) lastCheckedId = null;
  updateFilterCounts();

  const matchingJobs = [];
  for (const job of jobs) {
    const fileName = (job.fileName || "Download").toLocaleLowerCase();
    const groupTitle = (job.groupTitle || "").toLocaleLowerCase();
    const matchesQuery = !query || fileName.includes(query) || groupTitle.includes(query);
    const matchesStatus = statusFilter === "all" || jobCategory(job) === statusFilter;
    if (matchesQuery && matchesStatus) {
      matchingJobs.push(job);
    }
  }

  const desiredDomOrder = [];
  const activeGroupIds = new Set();

  if (!isGroupedView) {
    const ordered = [...matchingJobs].sort((a, b) => compareJobs(a, b, sortMode));
    for (const job of ordered) {
      const row = ensureJobRow(job);
      updateJobRow(row, job, false, true);
      row.hidden = false;
      desiredDomOrder.push(row);
    }
  } else {
    const groupedMap = new Map();
    const ungrouped = [];
    for (const job of matchingJobs) {
      const gid = typeof job.groupId === "string" ? job.groupId.trim() : "";
      if (gid) {
        let entry = groupedMap.get(gid);
        if (!entry) {
          entry = {
            kind: "group",
            groupId: gid,
            groupTitle: job.groupTitle || "Group",
            groupSource: job.groupSource || "manual",
            items: []
          };
          groupedMap.set(gid, entry);
        }
        entry.items.push(job);
        if (job.groupTitle) entry.groupTitle = job.groupTitle;
      } else {
        ungrouped.push({ kind: "job", job });
      }
    }

    const entries = [];
    for (const group of groupedMap.values()) {
      group.items.sort((a, b) => {
        if ((sortMode === "newest" || sortMode === "oldest")
          && a.status === "queued" && b.status === "queued"
          && Number.isFinite(a.queuePosition) && Number.isFinite(b.queuePosition)) {
          return a.queuePosition - b.queuePosition;
        }
        if ((sortMode === "newest" || sortMode === "oldest")
          && Number.isFinite(a.groupIndex)
          && Number.isFinite(b.groupIndex)
          && a.groupIndex !== b.groupIndex) {
          return a.groupIndex - b.groupIndex;
        }
        return compareJobs(a, b, sortMode);
      });
      entries.push(group);
    }
    for (const u of ungrouped) entries.push(u);

    const entryTime = entry => entry.kind === "job"
      ? jobTime(entry.job)
      : Math.max(...entry.items.map(jobTime));
    const entryName = entry => entry.kind === "job"
      ? (entry.job.fileName || "Download")
      : entry.groupTitle;
    const entrySize = entry => {
      if (entry.kind === "job") return jobSize(entry.job);
      let sum = 0;
      let any = false;
      for (const j of entry.items) {
        const s = jobSize(j);
        if (s != null) { sum += s; any = true; }
      }
      return any ? sum : null;
    };
    const entryStatusRank = entry => entry.kind === "job"
      ? (statusRank[jobCategory(entry.job)] ?? 9)
      : Math.min(...entry.items.map(j => statusRank[jobCategory(j)] ?? 9));

    entries.sort((a, b) => {
      switch (sortMode) {
        case "oldest":
          return entryTime(a) - entryTime(b);
        case "name-asc":
          return entryName(a).localeCompare(entryName(b), undefined, { numeric: true, sensitivity: "base" });
        case "name-desc":
          return entryName(b).localeCompare(entryName(a), undefined, { numeric: true, sensitivity: "base" });
        case "size-desc": {
          const sA = entrySize(a), sB = entrySize(b);
          if (sA == null && sB == null) return entryTime(b) - entryTime(a);
          if (sA == null) return 1;
          if (sB == null) return -1;
          return sB - sA || entryTime(b) - entryTime(a);
        }
        case "size-asc": {
          const sA = entrySize(a), sB = entrySize(b);
          if (sA == null && sB == null) return entryTime(b) - entryTime(a);
          if (sA == null) return 1;
          if (sB == null) return -1;
          return sA - sB || entryTime(b) - entryTime(a);
        }
        case "status":
          return entryStatusRank(a) - entryStatusRank(b) || entryTime(b) - entryTime(a);
        case "newest":
        default:
          return entryTime(b) - entryTime(a);
      }
    });

    for (const entry of entries) {
      if (entry.kind === "job") {
        const row = ensureJobRow(entry.job);
        updateJobRow(row, entry.job, false, false, false);
        row.hidden = false;
        desiredDomOrder.push(row);
      } else {
        activeGroupIds.add(entry.groupId);
        const collapsed = !hasFilter && collapsedGroups.has(entry.groupId);
        const gRow = ensureGroupRow(entry.groupId);
        updateGroupRow(gRow, entry, collapsed, hasFilter);
        gRow.hidden = false;
        desiredDomOrder.push(gRow);
        entry.items.forEach((job, idx) => {
          const row = ensureJobRow(job);
          updateJobRow(row, job, true, false, idx === entry.items.length - 1);
          row.hidden = collapsed;
          desiredDomOrder.push(row);
        });
      }
    }
  }

  for (const [gid, gRow] of groupRows) {
    if (!activeGroupIds.has(gid)) {
      gRow.remove();
      groupRows.delete(gid);
    }
  }

  const desiredSet = new Set(desiredDomOrder);
  for (const [, row] of rows) {
    if (!desiredSet.has(row)) {
      row.hidden = true;
    }
  }

  desiredDomOrder.forEach((node, idx) => {
    if (container.children[idx] !== node) {
      container.insertBefore(node, container.children[idx] || null);
    }
  });

  const visible = matchingJobs.length;
  const visibleSelectedRow = selectedId ? rows.get(selectedId) : null;
  if (selectedId && (!ids.has(selectedId) || !visibleSelectedRow || !desiredSet.has(visibleSelectedRow) || visibleSelectedRow.hidden)) {
    selectJob(null);
  } else {
    renderSelection();
  }
  syncSelectionUI();

  byId("list-header").hidden = visible === 0;
  const collapseAllBtn = byId("toggle-collapse-all");
  if (collapseAllBtn) {
    const showCollapse = isGroupedView && activeGroupIds.size > 0;
    collapseAllBtn.hidden = !showCollapse;
    if (showCollapse) {
      const allCollapsed = [...activeGroupIds].every(gid => collapsedGroups.has(gid));
      collapseAllBtn.dataset.allCollapsed = String(allCollapsed);
      const label = allCollapsed ? "Expand all groups" : "Collapse all groups";
      setTooltip(collapseAllBtn, label, { pos: "bottom" });
      collapseAllBtn.setAttribute("aria-label", label);
    }
  }
  byId("empty").hidden = visible > 0;
  byId("reset-filters").hidden = !hasFilter;
  if (hasFilter) {
    const label = statusOptionLabels.find(([v]) => v === statusFilter)?.[1] || statusFilter;
    byId("empty-title").textContent = statusFilter !== "all"
      ? `No ${label.toLocaleLowerCase()} downloads`
      : "No matching downloads";
    byId("empty-hint").textContent = query && statusFilter !== "all"
      ? "Try a different search keyword or status filter."
      : query
        ? "Try searching with a different keyword."
        : "Change the status filter to view other downloads.";
  } else {
    byId("empty-title").textContent = "No downloads yet";
    byId("empty-hint").textContent = "Videos you download from the IntClip browser extension will appear here.";
  }

  byId("list-count").textContent = hasFilter
    ? `${visible} of ${pluralFiles(jobs.length)}`
    : pluralFiles(jobs.length);

  if (pointerDrag?.active) {
    for (const dragId of draggingJobIds) {
      rows.get(dragId)?.classList.add("dragging");
    }
    updatePointerDragPosition(pointerDrag.clientX, pointerDrag.clientY);
  }
}

function applyJobsUpdate(nextJobs) {
  byId("engine-status").textContent = "Engine connected";
  setTooltip(byId("engine-status"), engineUrl);
  byId("engine-status").classList.add("online");
  jobs = Array.isArray(nextJobs) ? nextJobs : [];
  renderJobs();
}

async function refreshJobs(manual = false) {
  if (!online || polling) return;
  polling = true;
  const refreshBtn = byId("refresh");
  if (manual) refreshBtn.classList.add("spinning");
  try {
    const data = await call("GET", "/jobs");
    applyJobsUpdate(data.jobs);
  } catch (error) {
    byId("engine-status").textContent = "Engine unavailable";
    byId("engine-status").classList.remove("online");
    message(error);
  } finally {
    polling = false;
    if (manual) setTimeout(() => refreshBtn.classList.remove("spinning"), 350);
  }
}

function suggestFileName(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    const segment = decodeURIComponent(parsed.pathname.split("/").filter(Boolean).pop() || "");
    const base = segment.replace(/\.(m3u8|mp4|ts|m4s)$/i, "").trim();
    if (base && !/^(index|master|playlist|manifest|stream|video)$/i.test(base)) {
      return base.replace(/[_-]+/g, " ").trim();
    }
    return parsed.hostname.replace(/^www\./, "") || "hls-video";
  } catch {
    return "hls-video";
  }
}

function validateStreamUrl(rawUrl) {
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return { ok: false, error: "Please enter a valid HTTP or HTTPS URL." };
  }
  if (!["http:", "https:"].includes(parsed.protocol)) {
    return { ok: false, error: "Only HTTP and HTTPS URLs are supported." };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, error: "URLs with embedded credentials are not supported." };
  }
  return { ok: true, parsed };
}

function updateAddRouteHint() {
  const hint = byId("add-route-hint");
  const useProxy = byId("add-route").value === "proxy";
  const show = useProxy && !proxyConfigured;
  hint.hidden = !show;
  hint.textContent = show ? "Proxy is not configured on the engine. Switch to Direct if fetching fails." : "";
}

function loadSettings() {
  try {
    const raw = JSON.parse(localStorage.getItem(SETTINGS_KEY) || "{}");
    const workerCount = [2, 4, 8, 12, 16, 24, 32].includes(Number(raw.workerCount))
      ? Number(raw.workerCount)
      : DEFAULT_SETTINGS.workerCount;
    const defaultRoute = raw.defaultRoute === "proxy" ? "proxy" : "direct";
    const rememberFilters = raw.rememberFilters !== false;
    const autoSelectNew = raw.autoSelectNew !== false;
    const autoCheckUpdates = raw.autoCheckUpdates !== false;
    const watchClipboard = raw.watchClipboard === true;
    const viewMode = raw.viewMode === "flat" ? "flat" : "grouped";
    return { workerCount, defaultRoute, rememberFilters, autoSelectNew, autoCheckUpdates, watchClipboard, viewMode };
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

function saveSettings() {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings)); } catch { /* ignore */ }
}

function loadSavedFilters() {
  if (!settings.rememberFilters) return;
  try {
    const raw = JSON.parse(localStorage.getItem(FILTER_KEY) || "{}");
    if (typeof raw.status === "string" && byId("status-filter").querySelector(`option[value="${raw.status}"]`)) {
      byId("status-filter").value = raw.status;
    }
    if (typeof raw.sort === "string" && byId("sort-by").querySelector(`option[value="${raw.sort}"]`)) {
      byId("sort-by").value = raw.sort;
    }
  } catch { /* ignore */ }
}

function saveFilters() {
  if (!settings.rememberFilters) {
    try { localStorage.removeItem(FILTER_KEY); } catch { /* ignore */ }
    return;
  }
  try {
    localStorage.setItem(FILTER_KEY, JSON.stringify({
      status: byId("status-filter").value,
      sort: byId("sort-by").value
    }));
  } catch { /* ignore */ }
}

function setDiagPill(el, text, variant) {
  el.textContent = text;
  el.classList.remove("ok", "warn");
  if (variant) el.classList.add(variant);
}

function setSettingsTab(tab) {
  activeSettingsTab = tab || "downloads";
  document.querySelectorAll(".settings-nav-item").forEach(btn => {
    const active = btn.dataset.settingsTab === activeSettingsTab;
    btn.classList.toggle("active", active);
    if (active) {
      btn.setAttribute("aria-current", "page");
    } else {
      btn.removeAttribute("aria-current");
    }
  });
  document.querySelectorAll(".settings-panel").forEach(panel => {
    panel.hidden = panel.dataset.settingsPanel !== activeSettingsTab;
  });
}

function setDirFeedback(text, variant) {
  const el = byId("setting-dir-feedback");
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function ffmpegStatusLabel() {
  if (!ffmpegAvailable) return "Missing";
  switch (ffmpegSource) {
    case "managed": return "Available (Managed)";
    case "env": return "Available (FFMPEG_PATH)";
    case "path": return "Available (System PATH)";
    default: return "Available";
  }
}

async function refreshHealth() {
  if (!online) return null;
  const health = await call("GET", "/health");
  engineHealth = health;
  proxyConfigured = health?.proxyConfigured === true;
  ytdlpAvailable = health?.ytdlpAvailable === true;
  ffmpegAvailable = health?.ffmpegAvailable === true;
  ffmpegSource = typeof health?.ffmpegSource === "string"
    ? health.ffmpegSource
    : (ffmpegAvailable ? "path" : "missing");
  return health;
}

function setQueueFeedback(text, variant) {
  const el = byId("setting-queue-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function setTemplateFeedback(text, variant) {
  const el = byId("setting-template-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function applyEngineSettingsSnapshot(data) {
  if (!data) return;
  if (typeof data.outputDir === "string" && data.outputDir) {
    downloadDir = data.outputDir;
  }
  if (Number.isInteger(data.maxConcurrentJobs)) {
    maxConcurrentJobs = Math.max(1, Math.min(6, data.maxConcurrentJobs));
  }
  if (typeof data.speedLimitKBps === "number" && Number.isFinite(data.speedLimitKBps)) {
    speedLimitKBps = Math.max(0, Math.min(1_000_000, Math.round(data.speedLimitKBps)));
  }
  if (typeof data.filenameTemplate === "string" && data.filenameTemplate) {
    filenameTemplate = data.filenameTemplate;
  }
  if (typeof data.groupSubfolders === "boolean") {
    groupSubfolders = data.groupSubfolders;
  }
  if (typeof data.audioSubfolders === "boolean") {
    audioSubfolders = data.audioSubfolders;
  }
  if (typeof data.audioSubfolderName === "string" && data.audioSubfolderName.trim()) {
    audioSubfolderName = data.audioSubfolderName.trim();
  }
  if (typeof data.embedMetadata === "boolean") {
    embedMetadata = data.embedMetadata;
  }
  if (typeof data.partialCacheBytes === "number" && Number.isFinite(data.partialCacheBytes)) {
    partialCacheBytes = Math.max(0, Math.round(data.partialCacheBytes));
  }
  if (typeof data.partialCacheCount === "number" && Number.isFinite(data.partialCacheCount)) {
    partialCacheCount = Math.max(0, Math.round(data.partialCacheCount));
  }
  if ("proxyUrl" in data) {
    proxyUrl = typeof data.proxyUrl === "string" ? data.proxyUrl : "";
  }
  if (typeof data.proxyConfigured === "boolean") {
    proxyConfigured = data.proxyConfigured;
  }
  if (typeof data.proxySource === "string") {
    proxySource = data.proxySource;
  }
  if ("proxyEnvOverride" in data) {
    proxyEnvOverride = typeof data.proxyEnvOverride === "string" ? data.proxyEnvOverride : null;
  }
  if (typeof data.proxyAuthConfigured === "boolean") {
    proxyAuthHasCreds = data.proxyAuthConfigured;
  }
}

function setProxyFeedback(text, variant) {
  const el = byId("setting-proxy-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

async function refreshProxyAuthStatus() {
  try {
    const info = await invoke("get_proxy_auth_status");
    proxyAuthHasCreds = info?.hasCredentials === true;
    proxyAuthUsername = typeof info?.username === "string" ? info.username : "";
  } catch {
    proxyAuthHasCreds = false;
    proxyAuthUsername = "";
  }
}

function setGroupSubfolderFeedback(text, variant) {
  const el = byId("setting-group-subfolder-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function setAudioSubfolderFeedback(text, variant) {
  const el = byId("setting-audio-subfolder-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function setEmbedMetadataFeedback(text, variant) {
  const el = byId("setting-embed-metadata-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function setPartialFeedback(text, variant) {
  const el = byId("setting-partial-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

async function refreshEngineSettings() {
  if (!online) return null;
  const data = await call("GET", "/settings");
  applyEngineSettingsSnapshot(data);
  return data;
}

async function updateQueueSettings(patch, okMessage) {
  if (!online) return;
  try {
    const res = await call("POST", "/settings", patch);
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setQueueFeedback(okMessage, "ok");
  } catch (error) {
    syncSettingsUI();
    setQueueFeedback(String(error), "error");
  }
}

function setDesktopPrefsFeedback(text, variant) {
  const el = byId("setting-desktop-prefs-feedback");
  if (!el) return;
  if (!text) {
    el.hidden = true;
    el.textContent = "";
    el.classList.remove("ok", "error");
    return;
  }
  el.textContent = text;
  el.classList.remove("ok", "error");
  if (variant) el.classList.add(variant);
  el.hidden = false;
}

function applyDesktopPrefsSnapshot(data) {
  if (!data) return;
  desktopPrefs = {
    minimizeToTray: data.minimizeToTray === true,
    notificationsEnabled: data.notificationsEnabled !== false,
    autoUpdateYtdlp: data.autoUpdateYtdlp === true,
    startWithWindows: data.startWithWindows === true
  };
  if (data.appVersion) {
    const versionEl = byId("setting-app-version");
    if (versionEl) versionEl.textContent = `v${data.appVersion}`;
  }
}

async function refreshDesktopPrefs() {
  try {
    const data = await invoke("get_desktop_prefs");
    applyDesktopPrefsSnapshot(data);
  } catch { /* keep previous defaults */ }
}

async function updateDesktopPrefs(patch, okMessage) {
  try {
    const data = await invoke("set_desktop_prefs", patch);
    applyDesktopPrefsSnapshot(data);
    syncSettingsUI();
    setDesktopPrefsFeedback(okMessage, "ok");
  } catch (error) {
    syncSettingsUI();
    setDesktopPrefsFeedback(String(error), "error");
  }
}

function syncSettingsUI() {
  byId("setting-workers").value = String(settings.workerCount);
  const tplSelect = byId("setting-filename-template");
  if (tplSelect) {
    tplSelect.value = filenameTemplate;
    tplSelect.disabled = !online;
  }
  byId("setting-max-concurrent").value = String(maxConcurrentJobs);
  byId("setting-max-concurrent").disabled = !online;
  const speedInput = byId("setting-speed-limit");
  if (document.activeElement !== speedInput) {
    speedInput.value = String(speedLimitKBps);
  }
  speedInput.disabled = !online;
  document.querySelectorAll(".speed-preset-btn").forEach(btn => {
    const preset = Number(btn.dataset.speedPreset);
    btn.classList.toggle("active", preset === speedLimitKBps);
    btn.disabled = !online;
  });
  byId("setting-route").value = settings.defaultRoute;
  byId("setting-remember-filters").checked = settings.rememberFilters;
  byId("setting-auto-select").checked = settings.autoSelectNew;
  byId("setting-watch-clipboard").checked = settings.watchClipboard === true;
  byId("setting-auto-check-updates").checked = settings.autoCheckUpdates;
  byId("setting-minimize-to-tray").checked = desktopPrefs.minimizeToTray;
  byId("setting-start-with-windows").checked = desktopPrefs.startWithWindows;
  byId("setting-notifications").checked = desktopPrefs.notificationsEnabled;
  const autoYtdlpEl = byId("setting-auto-update-ytdlp");
  if (autoYtdlpEl) autoYtdlpEl.checked = desktopPrefs.autoUpdateYtdlp;
  const dirInput = byId("setting-download-dir");
  if (document.activeElement !== dirInput) {
    dirInput.value = downloadDir || engineHealth?.outputDir || "";
  }
  byId("setting-browse-dir").disabled = !online;
  byId("setting-open-dir").disabled = !online && !downloadDir;
  dirInput.disabled = !online;
  const partialCacheEl = byId("setting-partial-cache");
  const clearPartialBtn = byId("setting-clear-partial");
  if (partialCacheEl) {
    partialCacheEl.textContent = online
      ? (partialCacheCount > 0
        ? `${formatSize(partialCacheBytes)} (${partialCacheCount} ${partialCacheCount === 1 ? "item" : "items"})`
        : "Empty (0 B)")
      : "—";
  }
  if (clearPartialBtn) {
    clearPartialBtn.disabled = !online || (partialCacheCount === 0 && partialCacheBytes === 0);
  }
  const groupSubfoldersEl = byId("setting-group-subfolders");
  if (groupSubfoldersEl) {
    groupSubfoldersEl.checked = groupSubfolders === true;
    groupSubfoldersEl.disabled = !online;
  }
  const audioSubfoldersEl = byId("setting-audio-subfolders");
  if (audioSubfoldersEl) {
    audioSubfoldersEl.checked = audioSubfolders === true;
    audioSubfoldersEl.disabled = !online;
  }
  const audioSubRow = byId("setting-audio-subfolder-row");
  if (audioSubRow) audioSubRow.hidden = !audioSubfolders;
  const audioSubNameEl = byId("setting-audio-subfolder-name");
  if (audioSubNameEl) {
    if (document.activeElement !== audioSubNameEl) {
      audioSubNameEl.value = audioSubfolderName || "Audio";
    }
    audioSubNameEl.disabled = !online;
  }
  const audioSubSaveBtn = byId("setting-audio-subfolder-save");
  if (audioSubSaveBtn) audioSubSaveBtn.disabled = !online;
  const embedMetaEl = byId("setting-embed-metadata");
  if (embedMetaEl) {
    embedMetaEl.checked = embedMetadata === true;
    embedMetaEl.disabled = !online;
  }
  const embedMetaWarn = byId("setting-embed-metadata-warn");
  if (embedMetaWarn) {
    embedMetaWarn.hidden = !(embedMetadata && ffmpegAvailable === false);
  }

  if (online && engineHealth) {
    const name = engineHealth.engine || "IntClip Rust Engine";
    const version = engineHealth.version ? ` v${engineHealth.version}` : "";
    byId("setting-engine-info").textContent = `${name}${version}`;
    setTooltip(byId("setting-engine-info"), engineUrl);
    const modeMap = {
      installed: "Installed (%APPDATA%)",
      portable: "Portable (./data)",
      "portable-fallback": "Portable fallback (%APPDATA%)",
      standalone: "Standalone"
    };
    byId("setting-storage-mode").textContent = modeMap[engineHealth.storageMode] || engineHealth.storageMode || "Unknown";
    byId("setting-data-dir").textContent = engineHealth.dataDir || "—";
    const portableWarn = byId("setting-portable-warning");
    if (engineHealth.portableWarning) {
      portableWarn.textContent = engineHealth.portableWarning;
      portableWarn.hidden = false;
    } else {
      portableWarn.hidden = true;
    }
  } else if (online) {
    byId("setting-engine-info").textContent = "Connected";
    byId("setting-storage-mode").textContent = "Unknown";
    byId("setting-data-dir").textContent = "—";
    byId("setting-portable-warning").hidden = true;
  } else {
    byId("setting-engine-info").textContent = "Offline";
    byId("setting-storage-mode").textContent = "Unknown";
    byId("setting-data-dir").textContent = "—";
    byId("setting-portable-warning").hidden = true;
  }

  if (online) {
    const isEnv = proxySource === "env";
    const statusLabel = isEnv
      ? "Env override"
      : proxySource === "settings" && proxyConfigured
        ? "Saved in settings"
        : "Not configured";
    setDiagPill(
      byId("setting-proxy-status"),
      statusLabel,
      proxyConfigured ? "ok" : "warn"
    );
    byId("setting-proxy-source").textContent = proxySource || "unconfigured";
    const envNote = byId("setting-proxy-env-note");
    if (isEnv) {
      envNote.textContent = proxyEnvOverride
        ? `Managed by HLS_PROXY_URL environment variable (${proxyEnvOverride}). In-app proxy fields are read-only while this override is active.`
        : "Managed by HLS_PROXY_URL environment variable. In-app proxy fields are read-only while this override is active.";
      envNote.hidden = false;
    } else {
      envNote.hidden = true;
      envNote.textContent = "";
    }
    const urlInput = byId("setting-proxy-url");
    if (document.activeElement !== urlInput) {
      urlInput.value = proxyUrl || "";
    }
    urlInput.disabled = isEnv;
    byId("setting-proxy-save").disabled = isEnv;
    byId("setting-proxy-clear").disabled = isEnv || !proxyUrl;

    const userInput = byId("setting-proxy-user");
    const passInput = byId("setting-proxy-pass");
    if (document.activeElement !== userInput) {
      userInput.value = proxyAuthUsername || "";
    }
    passInput.placeholder = proxyAuthHasCreds ? "•••••••• (saved)" : "Proxy password";
    userInput.disabled = isEnv;
    passInput.disabled = isEnv;
    byId("setting-proxy-auth-save").disabled = isEnv;
    byId("setting-proxy-auth-clear").disabled = isEnv || !proxyAuthHasCreds;
    setDiagPill(
      byId("setting-proxy-auth-status"),
      proxyAuthHasCreds ? "Stored in Credential Manager" : "None",
      proxyAuthHasCreds ? "ok" : null
    );
    byId("setting-test-proxy").disabled = false;

    const ffmpegUpdate = ffmpegAvailable && toolsUpdateInfo?.ffmpeg?.updateAvailable;
    setDiagPill(
      byId("setting-ffmpeg-status"),
      ffmpegUpdate ? `Update available (${toolsUpdateInfo.ffmpeg.latestVersion})` : ffmpegStatusLabel(),
      ffmpegUpdate ? "warn" : (ffmpegAvailable ? "ok" : "warn")
    );
    const ytdlpUpdate = ytdlpAvailable && toolsUpdateInfo?.ytdlp?.updateAvailable;
    setDiagPill(
      byId("setting-ytdlp-status"),
      ytdlpUpdate
        ? `Update available (${toolsUpdateInfo.ytdlp.latestVersion})`
        : (ytdlpAvailable ? "Available" : "Not installed"),
      ytdlpUpdate ? "warn" : (ytdlpAvailable ? "ok" : "warn")
    );
  } else {
    setDiagPill(byId("setting-proxy-status"), "Unknown", null);
    byId("setting-proxy-source").textContent = "—";
    byId("setting-proxy-env-note").hidden = true;
    byId("setting-proxy-url").disabled = true;
    byId("setting-proxy-save").disabled = true;
    byId("setting-proxy-clear").disabled = true;
    byId("setting-proxy-user").disabled = true;
    byId("setting-proxy-pass").disabled = true;
    byId("setting-proxy-auth-save").disabled = true;
    byId("setting-proxy-auth-clear").disabled = true;
    setDiagPill(byId("setting-proxy-auth-status"), "Unknown", null);
    byId("setting-test-proxy").disabled = true;
    setDiagPill(byId("setting-ffmpeg-status"), "Unknown", null);
    setDiagPill(byId("setting-ytdlp-status"), "Unknown", null);
  }
  const installFfmpegBtn = byId("setting-install-ffmpeg");
  if (!installingFfmpeg) {
    const ffmpegUpdate = ffmpegAvailable && toolsUpdateInfo?.ffmpeg?.updateAvailable;
    installFfmpegBtn.disabled = false;
    installFfmpegBtn.textContent = ffmpegAvailable === false
      ? "Install FFmpeg"
      : ffmpegUpdate
        ? "Update"
        : (ffmpegSource === "managed" ? "Reinstall" : "Install managed");
    installFfmpegBtn.classList.toggle("primary", ffmpegAvailable === false || Boolean(ffmpegUpdate));
  }
  byId("setting-ffmpeg-note").hidden = ffmpegAvailable !== false;
  const installBtn = byId("setting-install-ytdlp");
  if (!installingYtdlp) {
    const ytdlpUpdate = ytdlpAvailable && toolsUpdateInfo?.ytdlp?.updateAvailable;
    installBtn.disabled = false;
    installBtn.textContent = ytdlpAvailable ? "Update" : "Install";
    installBtn.classList.toggle("primary", ytdlpAvailable === false || Boolean(ytdlpUpdate));
  }
  byId("setting-ytdlp-note").hidden = ytdlpAvailable !== false;
}

function formatEta(seconds) {
  if (seconds == null || !Number.isFinite(Number(seconds))) return "";
  const total = Math.max(0, Math.round(Number(seconds)));
  if (total < 60) return `~${total}s left`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `~${m}m ${s}s left`;
}

function applyToolProgressTo(prefix, payload) {
  const box = byId(`${prefix}-progress-box`);
  if (!box) return;
  box.hidden = false;
  const progress = byId(`${prefix}-progress`);
  if (payload.phase === "extracting") {
    progress.removeAttribute("value");
    byId(`${prefix}-pct`).textContent = "…";
    byId(`${prefix}-stats`).textContent = "Extracting ffmpeg.exe and ffprobe.exe…";
    return;
  }
  if (payload.phase === "verifying") {
    progress.removeAttribute("value");
    byId(`${prefix}-pct`).textContent = "…";
    byId(`${prefix}-stats`).textContent = "Verifying FFmpeg…";
    return;
  }
  const downloaded = Number(payload.downloaded) || 0;
  const total = Number(payload.total) || 0;
  const speed = Number(payload.speed) || 0;
  const pct = total > 0 ? Math.max(0, Math.min(100, Math.round(Number(payload.percent) || 0))) : 0;

  if (total > 0) {
    progress.max = 100;
    progress.value = pct;
    byId(`${prefix}-pct`).textContent = `${pct}%`;
  } else {
    progress.removeAttribute("value");
    byId(`${prefix}-pct`).textContent = formatSize(downloaded);
  }

  const parts = [];
  parts.push(total > 0 ? `${formatSize(downloaded)} / ${formatSize(total)}` : formatSize(downloaded));
  if (speed > 0) parts.push(`${formatSize(speed)}/s`);
  const eta = formatEta(payload.etaSeconds);
  if (eta) parts.push(eta);
  byId(`${prefix}-stats`).textContent = parts.join(" · ");
}

function formatBannerToolProgress(toolName, payload) {
  if (!payload) return `Updating ${toolName}…`;
  if (payload.phase === "extracting") return `Extracting ${toolName}…`;
  if (payload.phase === "verifying") return `Verifying ${toolName}…`;
  const total = Number(payload.total) || 0;
  const downloaded = Number(payload.downloaded) || 0;
  if (total > 0) {
    const pct = Math.max(0, Math.min(100, Math.round(Number(payload.percent) || 0)));
    return `Downloading ${toolName}… ${pct}% (${formatSize(downloaded)} / ${formatSize(total)})`;
  }
  return downloaded > 0 ? `Downloading ${toolName}… ${formatSize(downloaded)}` : `Downloading ${toolName}…`;
}

function updateFfmpegProgress(payload) {
  if (!installingFfmpeg || !payload) return;
  applyToolProgressTo("setting-ffmpeg", payload);
  if (byId("tools-onboarding-dialog").open) {
    applyToolProgressTo("onboarding-ffmpeg", payload);
  }
  if (!byId("tools-update-banner").hidden) {
    byId("tools-update-banner-desc").textContent = formatBannerToolProgress("FFmpeg", payload);
  }
}

function updateYtdlpProgress(payload) {
  if (!installingYtdlp || !payload) return;
  applyToolProgressTo("setting-ytdlp", payload);
  if (byId("tools-onboarding-dialog").open) {
    applyToolProgressTo("onboarding-ytdlp", payload);
  }
  if (!byId("tools-update-banner").hidden) {
    byId("tools-update-banner-desc").textContent = formatBannerToolProgress("yt-dlp", payload);
  }
}

function hasMissingRequiredTools() {
  return ffmpegAvailable === false || ytdlpAvailable === false;
}

function syncToolsOnboardingUI() {
  const dialog = byId("tools-onboarding-dialog");
  if (!dialog) return;
  const busy = installingFfmpeg || installingYtdlp;
  const missingFfmpeg = ffmpegAvailable === false;
  const missingYtdlp = ytdlpAvailable === false;
  const missingAny = missingFfmpeg || missingYtdlp;

  setDiagPill(
    byId("onboarding-ffmpeg-status"),
    ffmpegAvailable ? ffmpegStatusLabel() : "Missing",
    ffmpegAvailable ? "ok" : "warn"
  );
  setDiagPill(
    byId("onboarding-ytdlp-status"),
    ytdlpAvailable ? "Available" : "Not installed",
    ytdlpAvailable ? "ok" : "warn"
  );

  const ffmpegBtn = byId("onboarding-ffmpeg-install");
  if (!installingFfmpeg) {
    ffmpegBtn.disabled = busy || !missingFfmpeg;
    ffmpegBtn.textContent = missingFfmpeg ? "Install" : "Installed";
  }
  const ytdlpBtn = byId("onboarding-ytdlp-install");
  if (!installingYtdlp) {
    ytdlpBtn.disabled = busy || !missingYtdlp;
    ytdlpBtn.textContent = missingYtdlp ? "Install" : "Installed";
  }

  const closeBtn = byId("onboarding-tools-close");
  closeBtn.hidden = busy || missingAny;
  closeBtn.disabled = busy || missingAny;

  const recheckBtn = byId("onboarding-tools-recheck");
  recheckBtn.hidden = !missingAny;
  recheckBtn.disabled = busy;

  const actionBtn = byId("onboarding-tools-action");
  if (busy) {
    actionBtn.disabled = true;
    actionBtn.textContent = installingFfmpeg ? "Installing FFmpeg…" : "Installing yt-dlp…";
  } else if (missingFfmpeg && missingYtdlp) {
    actionBtn.disabled = false;
    actionBtn.textContent = "Install both";
    actionBtn.dataset.mode = "both";
  } else if (missingFfmpeg) {
    actionBtn.disabled = false;
    actionBtn.textContent = "Install FFmpeg";
    actionBtn.dataset.mode = "ffmpeg";
  } else if (missingYtdlp) {
    actionBtn.disabled = false;
    actionBtn.textContent = "Install yt-dlp";
    actionBtn.dataset.mode = "ytdlp";
  } else {
    actionBtn.disabled = false;
    actionBtn.textContent = "Done";
    actionBtn.dataset.mode = "done";
  }
}

function maybeShowToolsOnboarding() {
  if (!online || !hasMissingRequiredTools()) return;
  if (byId("close-dialog").open) return;
  const dialog = byId("tools-onboarding-dialog");
  if (!dialog.open) {
    byId("onboarding-ffmpeg-progress-box").hidden = true;
    byId("onboarding-ffmpeg-feedback").hidden = true;
    byId("onboarding-ytdlp-progress-box").hidden = true;
    byId("onboarding-ytdlp-feedback").hidden = true;
    syncToolsOnboardingUI();
    dialog.showModal();
  }
}

async function recheckMediaTools() {
  if (installingFfmpeg || installingYtdlp) return;
  const btn = byId("onboarding-tools-recheck");
  btn.disabled = true;
  btn.textContent = "Checking…";
  try {
    await refreshHealth();
  } catch { /* keep previous state */ } finally {
    btn.textContent = "Re-check";
    syncSettingsUI();
    syncToolsOnboardingUI();
  }
}

async function installFfmpeg(source = "settings") {
  if (installingFfmpeg) return false;
  installingFfmpeg = true;
  const isOnboarding = source === "onboarding";
  const prefix = isOnboarding ? "onboarding-ffmpeg" : "setting-ffmpeg";
  const btn = byId(isOnboarding ? "onboarding-ffmpeg-install" : "setting-install-ffmpeg");
  const feedback = byId(`${prefix}-feedback`);
  const progressBox = byId(`${prefix}-progress-box`);
  btn.disabled = true;
  btn.textContent = "Installing…";
  feedback.classList.remove("ok", "error");
  feedback.hidden = true;
  byId(`${prefix}-progress`).value = 0;
  byId(`${prefix}-pct`).textContent = "0%";
  byId(`${prefix}-stats`).textContent = "Resolving FFmpeg release…";
  progressBox.hidden = false;
  if (isOnboarding) syncToolsOnboardingUI();
  let ok = false;
  try {
    const res = await invoke("install_ffmpeg", {
      useProxy: settings.defaultRoute === "proxy"
    });
    if (online) {
      try {
        await refreshHealth();
      } catch {
        ffmpegAvailable = true;
        ffmpegSource = "managed";
      }
    } else {
      ffmpegAvailable = true;
      ffmpegSource = "managed";
    }
    const sizeText = res?.sizeBytes ? ` (${formatSize(res.sizeBytes)})` : "";
    feedback.classList.add("ok");
    feedback.textContent = `FFmpeg installed successfully${sizeText}. MP4 remuxing and thumbnails are ready.`;
    feedback.hidden = false;
    byId("add-ffmpeg-hint").hidden = true;
    if (toolsUpdateInfo?.ffmpeg) {
      toolsUpdateInfo.ffmpeg.updateAvailable = false;
      if (toolsUpdateInfo.ffmpeg.latestVersion) {
        toolsUpdateInfo.ffmpeg.currentVersion = toolsUpdateInfo.ffmpeg.latestVersion;
      }
      toolsUpdateInfo.anyUpdateAvailable = Boolean(toolsUpdateInfo?.ytdlp?.updateAvailable);
    }
    syncUpdateDots();
    renderUpdateBanners();
    if (source === "banner") {
      message(`FFmpeg updated successfully${sizeText}.`, "ok");
    }
    // Retry any previously failed video thumbnails now that FFmpeg is installed.
    for (const [id, value] of thumbnails) {
      if (value === false) thumbnails.delete(id);
    }
    renderJobs();
    ok = true;
  } catch (error) {
    feedback.classList.add("error");
    feedback.textContent = String(error);
    feedback.hidden = false;
    if (source === "banner") {
      message(String(error), "error");
    }
  } finally {
    installingFfmpeg = false;
    progressBox.hidden = true;
    syncSettingsUI();
    renderUpdateBanners();
    if (byId("tools-onboarding-dialog").open) syncToolsOnboardingUI();
  }
  return ok;
}

async function installYtdlp(source = "settings") {
  if (installingYtdlp) return false;
  installingYtdlp = true;
  const isOnboarding = source === "onboarding";
  const isAuto = source === "auto";
  const prefix = isOnboarding ? "onboarding-ytdlp" : "setting-ytdlp";
  const btn = byId(isOnboarding ? "onboarding-ytdlp-install" : "setting-install-ytdlp");
  const feedback = byId(`${prefix}-feedback`);
  const progressBox = byId(`${prefix}-progress-box`);
  btn.disabled = true;
  btn.textContent = isAuto ? "Auto-updating…" : "Installing…";
  feedback.classList.remove("ok", "error");
  feedback.hidden = true;
  byId(`${prefix}-progress`).value = 0;
  byId(`${prefix}-pct`).textContent = "0%";
  byId(`${prefix}-stats`).textContent = "Connecting to GitHub releases…";
  progressBox.hidden = false;
  if (isOnboarding) syncToolsOnboardingUI();
  let ok = false;
  try {
    const res = await invoke("install_ytdlp", {
      useProxy: settings.defaultRoute === "proxy"
    });
    if (online) {
      try {
        await refreshHealth();
      } catch {
        ytdlpAvailable = true;
      }
    } else {
      ytdlpAvailable = true;
    }
    const sizeText = res?.sizeBytes ? ` (${formatSize(res.sizeBytes)})` : "";
    const verText = res?.version ? ` to ${res.version}` : "";
    feedback.classList.add("ok");
    feedback.textContent = isAuto
      ? `yt-dlp auto-updated${verText}${sizeText}.`
      : `yt-dlp installed successfully${sizeText}. Ready to fetch YouTube and web URLs.`;
    feedback.hidden = false;
    byId("add-ytdlp-hint").hidden = true;
    if (toolsUpdateInfo?.ytdlp) {
      toolsUpdateInfo.ytdlp.updateAvailable = false;
      if (res?.version) {
        toolsUpdateInfo.ytdlp.currentVersion = res.version;
      } else if (toolsUpdateInfo.ytdlp.latestVersion) {
        toolsUpdateInfo.ytdlp.currentVersion = toolsUpdateInfo.ytdlp.latestVersion;
      }
      toolsUpdateInfo.anyUpdateAvailable = Boolean(toolsUpdateInfo?.ffmpeg?.updateAvailable);
    }
    syncUpdateDots();
    renderUpdateBanners();
    if (source === "banner" || isAuto) {
      message(
        isAuto
          ? `yt-dlp auto-updated${verText}${sizeText}.`
          : `yt-dlp updated successfully${sizeText}.`,
        "ok"
      );
    }
    ok = true;
  } catch (error) {
    feedback.classList.add("error");
    feedback.textContent = String(error);
    feedback.hidden = false;
    if (source === "banner") {
      message(String(error), "error");
    }
  } finally {
    installingYtdlp = false;
    progressBox.hidden = true;
    syncSettingsUI();
    renderUpdateBanners();
    if (byId("tools-onboarding-dialog").open) syncToolsOnboardingUI();
  }
  return ok;
}

async function maybeAutoUpdateYtdlp() {
  if (!desktopPrefs.autoUpdateYtdlp) return false;
  if (installingYtdlp) return false;
  const yt = toolsUpdateInfo?.ytdlp;
  if (!yt?.installed || yt?.source !== "managed" || yt?.updateAvailable !== true) {
    return false;
  }
  if (jobs.some(j => active(j) && j.sourceType === "web")) {
    return false;
  }
  return installYtdlp("auto");
}

async function installAllMissingTools() {
  const mode = byId("onboarding-tools-action").dataset.mode;
  if (mode === "done") {
    if (!hasMissingRequiredTools()) {
      const dialog = byId("tools-onboarding-dialog");
      if (dialog.open) dialog.close();
    }
    return;
  }
  if (mode === "both" || mode === "ffmpeg") {
    await installFfmpeg("onboarding");
  }
  if (mode === "both" || mode === "ytdlp") {
    if (ytdlpAvailable === false) {
      await installYtdlp("onboarding");
    }
  }
}

async function openSettingsView() {
  settingsOpen = true;
  byId("toolbar").hidden = true;
  byId("update-banners").hidden = true;
  byId("downloads-view").hidden = true;
  byId("bulk-bar").hidden = true;
  byId("settings-view").hidden = false;
  setSettingsTab(activeSettingsTab);
  setDirFeedback("");
  setQueueFeedback("");
  setTemplateFeedback("");
  setPartialFeedback("");
  setGroupSubfolderFeedback("");
  setDesktopPrefsFeedback("");
  setProxyFeedback("");
  renderSelection();
  const prefsPromise = refreshDesktopPrefs();
  const proxyAuthPromise = refreshProxyAuthStatus();
  if (online) {
    try {
      const [health, engineSettings] = await Promise.all([
        refreshHealth(),
        refreshEngineSettings().catch(() => null),
        prefsPromise,
        proxyAuthPromise
      ]);
      downloadDir = engineSettings?.outputDir || health?.outputDir || downloadDir;
    } catch { /* keep previous state */ }
  } else {
    await Promise.all([prefsPromise, proxyAuthPromise]);
  }
  syncSettingsUI();
  if (!installingFfmpeg) byId("setting-ffmpeg-feedback").hidden = true;
  if (!installingYtdlp) byId("setting-ytdlp-feedback").hidden = true;
}

async function applyDownloadDir(nextDir) {
  if (!online) return;
  const trimmed = (nextDir || "").trim();
  if (!trimmed) {
    byId("setting-download-dir").value = downloadDir;
    return;
  }
  if (trimmed === downloadDir) {
    setDirFeedback("");
    return;
  }
  try {
    const res = await call("POST", "/settings", { outputDir: trimmed });
    downloadDir = res?.outputDir || trimmed;
    byId("setting-download-dir").value = downloadDir;
    setDirFeedback("Default download folder updated.", "ok");
  } catch (error) {
    byId("setting-download-dir").value = downloadDir;
    setDirFeedback(String(error), "error");
  }
}

async function browseDownloadFolder() {
  if (!online) return;
  try {
    const chosen = await invoke("pick_download_folder", {
      initialDir: downloadDir || byId("setting-download-dir").value || null
    });
    if (chosen) {
      await applyDownloadDir(chosen);
    }
  } catch (error) {
    setDirFeedback(String(error), "error");
  }
}

async function openDownloadFolder() {
  try {
    await invoke("open_download_folder", {
      path: downloadDir || byId("setting-download-dir").value || null
    });
  } catch (error) {
    setDirFeedback(String(error), "error");
  }
}

function closeSettingsView() {
  if (!settingsOpen) return;
  settingsOpen = false;
  byId("settings-view").hidden = true;
  byId("toolbar").hidden = false;
  byId("downloads-view").hidden = false;
  renderUpdateBanners();
  syncSelectionUI();
  renderSelection();
}

async function checkEngineIp() {
  const ipEl = byId("setting-ip");
  const btn = byId("setting-check-ip");
  if (!online) {
    ipEl.textContent = "Engine offline";
    return;
  }
  btn.disabled = true;
  ipEl.textContent = "Checking…";
  try {
    const proxy = byId("setting-route").value === "proxy" ? "1" : "0";
    const data = await call("GET", `/ip-check?proxy=${proxy}`);
    ipEl.textContent = `${data.egressIp} (${data.route})`;
  } catch (error) {
    ipEl.textContent = String(error);
  } finally {
    btn.disabled = false;
  }
}

function parseBatchUrls(rawText) {
  const lines = String(rawText || "").split(/\r?\n/);
  const valid = [];
  const invalid = [];
  const seen = new Set();
  for (const raw of lines) {
    const line = raw.trim();
    if (!line) continue;
    const check = validateStreamUrl(line);
    if (check.ok) {
      if (!seen.has(line)) {
        seen.add(line);
        valid.push({ url: line, parsed: check.parsed });
      }
    } else {
      invalid.push(line);
    }
  }
  return { valid, invalid };
}

function updateBatchRouteHint() {
  const hint = byId("add-batch-route-hint");
  if (!hint) return;
  const useProxy = byId("add-batch-route").value === "proxy";
  const show = useProxy && !proxyConfigured;
  hint.hidden = !show;
  hint.textContent = show ? "Proxy is not configured on the engine. Switch to Direct if downloads fail." : "";
}

function updateBatchSummary() {
  const { valid, invalid } = parseBatchUrls(byId("add-batch-urls").value);
  const summary = byId("add-batch-count");
  if (!valid.length && !invalid.length) {
    summary.textContent = "Paste one or more HTTP/HTTPS URLs to queue.";
    summary.classList.remove("warn");
  } else if (invalid.length) {
    summary.textContent = `${valid.length} valid URL${valid.length === 1 ? "" : "s"} ready · ${invalid.length} invalid line${invalid.length === 1 ? "" : "s"} will be skipped`;
    summary.classList.add("warn");
  } else {
    summary.textContent = `${valid.length} valid URL${valid.length === 1 ? "" : "s"} ready to queue.`;
    summary.classList.remove("warn");
  }
  if (addMode === "batch") {
    byId("add-start").disabled = !online || valid.length === 0;
    byId("add-start-label").textContent = valid.length > 0 ? `Queue all (${valid.length})` : "Queue all";
  }
}

function setAddMode(mode) {
  addMode = mode === "batch" ? "batch" : mode === "playlist" ? "playlist" : "single";
  const isSingle = addMode === "single";
  const isBatch = addMode === "batch";
  const isPlaylist = addMode === "playlist";
  byId("add-dialog").classList.toggle("playlist-mode", isPlaylist);
  byId("add-mode-single").classList.toggle("active", isSingle);
  byId("add-mode-single").setAttribute("aria-selected", String(isSingle));
  byId("add-mode-batch").classList.toggle("active", isBatch);
  byId("add-mode-batch").setAttribute("aria-selected", String(isBatch));
  byId("add-mode-playlist").classList.toggle("active", isPlaylist);
  byId("add-mode-playlist").setAttribute("aria-selected", String(isPlaylist));
  byId("add-single-pane").hidden = !isSingle;
  byId("add-batch-pane").hidden = !isBatch;
  byId("add-playlist-pane").hidden = !isPlaylist;
  byId("add-error").hidden = true;
  if (isBatch) {
    updateBatchRouteHint();
    updateBatchSummary();
    byId("add-batch-urls").focus();
  } else if (isPlaylist) {
    updatePlaylistRouteHint();
    updatePlaylistSubtitleUI();
    updatePlaylistSummary();
    byId("add-playlist-url").focus();
  } else {
    byId("add-start").disabled = !addStream;
    byId("add-start-label").textContent = "Download";
    byId("add-url").focus();
  }
}

function resetPlaylistState() {
  playlistFetchSeq++;
  playlistState = null;
  playlistEntries = [];
  playlistSelected.clear();
  playlistPickerOpen = false;
  playlistOnlySelected = false;
  playlistLastCheckedUrl = null;
  playlistThumbQueue.length = 0;
  if (playlistThumbObserver) {
    playlistThumbObserver.disconnect();
    playlistThumbObserver = null;
  }
  byId("add-playlist-url").value = "";
  byId("add-playlist-fetch").disabled = false;
  byId("add-playlist-fetch").textContent = "Load";
  byId("add-playlist-loading").hidden = true;
  byId("add-playlist-results").hidden = true;
  byId("add-playlist-title").textContent = "Playlist";
  byId("add-playlist-meta").textContent = "";
  byId("add-playlist-group-title").value = "";
  byId("add-playlist-group-subfolder").checked = groupSubfolders === true;
  const summaryEl = byId("add-playlist-selection-summary");
  summaryEl.textContent = "All videos selected";
  summaryEl.classList.remove("is-custom", "is-empty");
  const pickerToggle = byId("add-playlist-toggle-picker");
  pickerToggle.textContent = "Select videos";
  pickerToggle.classList.remove("active");
  pickerToggle.setAttribute("aria-expanded", "false");
  byId("add-playlist-picker").hidden = true;
  byId("add-playlist-filter").value = "";
  const onlySelectedBtn = byId("add-playlist-only-selected");
  onlySelectedBtn.textContent = "Selected (0)";
  onlySelectedBtn.classList.remove("active");
  onlySelectedBtn.setAttribute("aria-pressed", "false");
  byId("add-playlist-range").value = "";
  byId("add-playlist-range-error").hidden = true;
  byId("add-playlist-range-error").textContent = "";
  byId("add-playlist-list").replaceChildren();
  byId("add-playlist-more-row").hidden = true;
  byId("add-playlist-load-more").disabled = false;
  byId("add-playlist-load-more").textContent = "Load more";
  byId("add-playlist-preset").value = "best";
  byId("add-playlist-sub-mode").value = "none";
  byId("add-playlist-sub-langs").value = "en";
  byId("add-playlist-sub-langs-wrap").hidden = true;
  byId("add-playlist-sub-audio-note").hidden = true;
  byId("add-playlist-sub-ffmpeg-warn").hidden = true;
  byId("add-playlist-route").value = settings.defaultRoute;
  byId("add-playlist-workers").value = String(settings.workerCount);
  updatePlaylistRouteHint();
}

function resetAddDialog() {
  addFetchSeq++;
  addStream = null;
  addNameEdited = false;
  addMode = "single";
  byId("add-dialog").classList.remove("playlist-mode");
  byId("add-mode-single").classList.add("active");
  byId("add-mode-single").setAttribute("aria-selected", "true");
  byId("add-mode-batch").classList.remove("active");
  byId("add-mode-batch").setAttribute("aria-selected", "false");
  byId("add-mode-playlist").classList.remove("active");
  byId("add-mode-playlist").setAttribute("aria-selected", "false");
  byId("add-single-pane").hidden = false;
  byId("add-batch-pane").hidden = true;
  byId("add-playlist-pane").hidden = true;
  resetPlaylistState();
  byId("add-url").value = "";
  byId("add-batch-urls").value = "";
  byId("add-batch-preset").value = "best";
  byId("add-batch-route").value = settings.defaultRoute;
  byId("add-batch-workers").value = String(settings.workerCount);
  syncExistingGroupsDatalist();
  syncAddGroupInput("single", true);
  syncAddGroupInput("batch", true);
  for (const mode of ["single", "batch", "playlist"]) {
    const input = byId(`add-${mode}-output-dir`);
    const clearBtn = byId(`add-${mode}-output-clear`);
    if (input) {
      input.value = "";
      input.placeholder = downloadDir ? `Default (${downloadDir})` : "Default download folder";
    }
    if (clearBtn) clearBtn.hidden = true;
  }
  byId("add-batch-count").textContent = "Paste one or more HTTP/HTTPS URLs to queue.";
  byId("add-batch-count").classList.remove("warn");
  byId("add-name").value = "";
  byId("add-quality").replaceChildren();
  byId("add-thumbnail").replaceChildren(createThumbPlaceholder(false, 18));
  byId("add-host").textContent = "";
  const badgeEl = byId("add-engine-badge");
  if (badgeEl) {
    badgeEl.hidden = true;
    badgeEl.textContent = "";
    badgeEl.className = "engine-badge";
  }
  byId("add-quality-summary").textContent = "";
  byId("add-loading").hidden = true;
  byId("add-preview").hidden = true;
  byId("add-error").hidden = true;
  byId("add-error").textContent = "";
  byId("add-fetch").disabled = false;
  byId("add-fetch").textContent = "Fetch";
  byId("add-start").disabled = true;
  byId("add-start-label").textContent = "Download";
  byId("add-route").value = settings.defaultRoute;
  byId("add-workers").value = String(settings.workerCount);
  byId("add-clip-details").open = false;
  byId("add-clip-start").value = "";
  byId("add-clip-end").value = "";
  byId("add-clip-end").placeholder = "End of video";
  byId("add-clip-accurate").checked = false;
  byId("add-clip-badge").hidden = true;
  byId("add-clip-badge").textContent = "";
  byId("add-clip-ffmpeg-warn").hidden = true;
  const clipSummary = byId("add-clip-summary");
  clipSummary.textContent = "Leave blank to download the full video. Accepts SS, MM:SS, or HH:MM:SS.";
  clipSummary.classList.remove("ok", "error");
  byId("add-sub-details").hidden = true;
  byId("add-sub-details").open = false;
  byId("add-sub-mode").value = "none";
  byId("add-sub-mode").disabled = false;
  byId("add-sub-langs").replaceChildren();
  byId("add-sub-badge").hidden = true;
  byId("add-sub-badge").textContent = "";
  byId("add-sub-audio-note").hidden = true;
  byId("add-sub-ffmpeg-warn").hidden = true;
  byId("add-sub-clear").disabled = false;
  updateAddRouteHint();
  updateBatchRouteHint();
}

function parseTimestampInput(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed) return { empty: true, value: null };
  if (trimmed.startsWith("-")) return { empty: false, error: "Timestamp must be non-negative." };
  const parts = trimmed.split(":");
  if (parts.length > 3) return { empty: false, error: "Use SS, MM:SS, or HH:MM:SS." };
  const num = s => {
    const t = s.trim();
    if (!t || !/^\d+(?:\.\d+)?$/.test(t)) return NaN;
    return Number(t);
  };
  let seconds = 0;
  if (parts.length === 1) {
    seconds = num(parts[0]);
  } else if (parts.length === 2) {
    const m = /^\d+$/.test(parts[0].trim()) ? Number(parts[0].trim()) : NaN;
    const s = num(parts[1]);
    if (!Number.isFinite(m) || !Number.isFinite(s) || s >= 60) {
      return { empty: false, error: "Use valid MM:SS (seconds < 60)." };
    }
    seconds = m * 60 + s;
  } else {
    const h = /^\d+$/.test(parts[0].trim()) ? Number(parts[0].trim()) : NaN;
    const m = /^\d+$/.test(parts[1].trim()) ? Number(parts[1].trim()) : NaN;
    const s = num(parts[2]);
    if (!Number.isFinite(h) || !Number.isFinite(m) || !Number.isFinite(s) || m >= 60 || s >= 60) {
      return { empty: false, error: "Use valid HH:MM:SS (min/sec < 60)." };
    }
    seconds = h * 3600 + m * 60 + s;
  }
  if (!Number.isFinite(seconds) || seconds < 0) {
    return { empty: false, error: "Invalid timestamp." };
  }
  return { empty: false, value: seconds };
}

function formatClipDuration(seconds) {
  const total = Math.max(0, Number(seconds) || 0);
  const rounded = Math.round(total * 10) / 10;
  const h = Math.floor(rounded / 3600);
  const m = Math.floor((rounded % 3600) / 60);
  const s = Math.round((rounded % 60) * 10) / 10;
  const parts = [];
  if (h > 0) parts.push(`${h}h`);
  if (m > 0) parts.push(`${m}m`);
  if (s > 0 || !parts.length) parts.push(`${s}s`);
  return parts.join(" ");
}

function evaluateAddClipState() {
  const startRaw = byId("add-clip-start").value;
  const endRaw = byId("add-clip-end").value;
  const accurate = byId("add-clip-accurate").checked;
  const summaryEl = byId("add-clip-summary");
  const badgeEl = byId("add-clip-badge");
  const warnEl = byId("add-clip-ffmpeg-warn");
  const durationSecs = Number.isFinite(addStream?.durationSecs) && addStream.durationSecs > 0
    ? addStream.durationSecs
    : null;

  summaryEl.classList.remove("ok", "error");
  warnEl.hidden = true;

  const sParsed = parseTimestampInput(startRaw);
  const eParsed = parseTimestampInput(endRaw);
  if (sParsed.error || eParsed.error) {
    const err = sParsed.error || eParsed.error;
    summaryEl.textContent = err;
    summaryEl.classList.add("error");
    badgeEl.hidden = true;
    if (addMode === "single") byId("add-start").disabled = true;
    return { ok: false, active: true, error: err };
  }

  let start = sParsed.value;
  let end = eParsed.value;
  if (end !== null && end <= 0) {
    const err = "End time must be greater than 0.";
    summaryEl.textContent = err;
    summaryEl.classList.add("error");
    badgeEl.hidden = true;
    if (addMode === "single") byId("add-start").disabled = true;
    return { ok: false, active: true, error: err };
  }
  if (start !== null && end !== null && start >= end) {
    const err = "Start time must be less than end time.";
    summaryEl.textContent = err;
    summaryEl.classList.add("error");
    badgeEl.hidden = true;
    if (addMode === "single") byId("add-start").disabled = true;
    return { ok: false, active: true, error: err };
  }
  if (durationSecs !== null) {
    if (start !== null && start >= durationSecs) {
      const err = `Start time exceeds video duration (${formatDuration(durationSecs)}).`;
      summaryEl.textContent = err;
      summaryEl.classList.add("error");
      badgeEl.hidden = true;
      if (addMode === "single") byId("add-start").disabled = true;
      return { ok: false, active: true, error: err };
    }
    if (end !== null && end > durationSecs) {
      end = durationSecs;
    }
    if (start !== null && end !== null && start >= end) {
      const err = "Start time must be less than end time.";
      summaryEl.textContent = err;
      summaryEl.classList.add("error");
      badgeEl.hidden = true;
      if (addMode === "single") byId("add-start").disabled = true;
      return { ok: false, active: true, error: err };
    }
  }

  const activeClip = end !== null || (start !== null && start > 0);
  if (!activeClip) {
    summaryEl.textContent = "Leave blank to download the full video. Accepts SS, MM:SS, or HH:MM:SS.";
    badgeEl.hidden = true;
    if (addMode === "single") byId("add-start").disabled = !addStream;
    return { ok: true, active: false };
  }

  const missingFfmpeg = ffmpegAvailable === false;
  warnEl.hidden = !missingFfmpeg;
  const effStart = start ?? 0;
  const effEnd = end ?? durationSecs;
  const modeText = accurate ? "exact cut" : "fast copy";
  if (effEnd !== null) {
    const clipDur = Math.max(0, effEnd - effStart);
    summaryEl.textContent = `Clip duration: ${formatClipDuration(clipDur)} · ${modeText}`;
    badgeEl.textContent = formatClipDuration(clipDur);
  } else {
    summaryEl.textContent = `From ${formatDuration(effStart) || "0:00"} to end · ${modeText}`;
    badgeEl.textContent = `from ${formatDuration(effStart) || "0:00"}`;
  }
  summaryEl.classList.add("ok");
  badgeEl.hidden = false;
  if (addMode === "single") {
    byId("add-start").disabled = !addStream || missingFfmpeg;
  }
  return {
    ok: !missingFfmpeg,
    active: true,
    startSeconds: start,
    endSeconds: end,
    accurate
  };
}

function formatDuration(seconds) {
  const total = Math.floor(Number(seconds) || 0);
  if (total <= 0) return "";
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return h > 0
    ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`
    : `${m}:${String(s).padStart(2, "0")}`;
}

function syncAddGroupInput(prefix, reset = false) {
  const inputEl = byId(`add-${prefix}-group-input`);
  const subWrap = byId(`add-${prefix}-subfolder-wrap`);
  const subCheck = byId(`add-${prefix}-group-subfolder`);
  if (!inputEl) return;
  if (reset) inputEl.value = "";
  const hasVal = Boolean(inputEl.value.trim());
  if (subWrap) subWrap.hidden = !hasVal;
  if (subCheck && (reset || !hasVal)) {
    subCheck.checked = groupSubfolders === true;
  }
}

function resolveAddGroupInput(prefix, defaultSource) {
  const inputEl = byId(`add-${prefix}-group-input`);
  const subCheck = byId(`add-${prefix}-group-subfolder`);
  if (!inputEl) return {};
  const title = inputEl.value.trim();
  if (!title) return {};
  const useSub = subCheck ? subCheck.checked === true : groupSubfolders === true;
  const existing = getExistingGroups().find(
    g => g.groupTitle.toLowerCase() === title.toLowerCase()
  );
  return {
    groupId: existing ? existing.groupId : generateGroupId(defaultSource === "batch" ? "batch" : "grp"),
    groupTitle: existing ? existing.groupTitle : title,
    groupSource: defaultSource,
    groupSubfolder: useSub
  };
}

function checkAndConfirmDuplicates(items) {
  if (!Array.isArray(items) || !items.length || !online) return Promise.resolve(items);
  return call("POST", "/jobs/duplicates", { urls: items.map(i => i.url) })
    .then(res => {
      const dups = Array.isArray(res?.duplicates) ? res.duplicates : [];
      if (!dups.length) return items;

      const dupIndices = new Set(dups.map(d => d.index));
      const dialog = byId("duplicate-dialog");
      const desc = byId("duplicate-dialog-desc");
      const list = byId("duplicate-list");
      desc.textContent = dups.length === 1
        ? "This URL matches an existing download in your queue or history."
        : `${dups.length} of ${items.length} URLs match existing downloads in your queue or history.`;

      list.replaceChildren(...dups.map(d => {
        const item = items[d.index];
        const firstMatch = Array.isArray(d.matches) && d.matches[0] ? d.matches[0] : {};
        const row = element("div", undefined, "duplicate-item");
        row.setAttribute("role", "listitem");
        const title = element("span", item?.title || firstMatch.fileName || "Download", "duplicate-item-title");
        const metaParts = [`Matches: ${firstMatch.fileName || "existing job"} (${formatStatus(firstMatch.status)})`];
        if (firstMatch.groupTitle) metaParts.push(`Group: ${firstMatch.groupTitle}`);
        const meta = element("span", metaParts.join(" · "), "duplicate-item-meta");
        row.append(title, meta);
        return row;
      }));

      const skipBtn = byId("duplicate-skip");
      const nonDupCount = items.length - dupIndices.size;
      skipBtn.hidden = nonDupCount === 0;
      skipBtn.textContent = nonDupCount > 0 ? `Skip duplicates (${nonDupCount} left)` : "Skip duplicates";
      byId("duplicate-anyway").classList.toggle("primary", nonDupCount === 0);

      return new Promise(resolve => {
        duplicateResolver = choice => {
          duplicateResolver = null;
          if (choice === "cancel") resolve(null);
          else if (choice === "skip") resolve(items.filter((_, idx) => !dupIndices.has(idx)));
          else resolve(items);
        };
        dialog.showModal();
      });
    })
    .catch(() => items);
}

function openAddDialog() {
  resetAddDialog();
  syncExistingGroupsDatalist();
  syncAddGroupInput("single", true);
  syncAddGroupInput("batch", true);
  for (const mode of ["single", "batch", "playlist"]) {
    const input = byId(`add-${mode}-output-dir`);
    const clearBtn = byId(`add-${mode}-output-clear`);
    if (input) {
      input.value = "";
      input.placeholder = downloadDir ? `Default (${downloadDir})` : "Default download folder";
    }
    if (clearBtn) clearBtn.hidden = true;
  }
  byId("add-ffmpeg-hint").hidden = ffmpegAvailable !== false;
  byId("add-ytdlp-hint").hidden = ytdlpAvailable !== false;
  byId("add-dialog").showModal();
  byId("add-url").focus();
}

function sourceEngineMeta(sourceType) {
  if (sourceType === "web") {
    return { badge: "yt-dlp", group: "yt-dlp", kind: "ytdlp" };
  }
  if (sourceType === "direct") {
    return { badge: "Native · Direct", group: "Native · Direct", kind: "native" };
  }
  return { badge: "Native · HLS", group: "Native · HLS", kind: "native" };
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

async function fetchStreamInfo() {
  const url = byId("add-url").value.trim();
  const check = validateStreamUrl(url);
  if (!check.ok) {
    byId("add-error").textContent = check.error;
    byId("add-error").hidden = false;
    byId("add-preview").hidden = true;
    byId("add-start").disabled = true;
    return;
  }
  if (!online) {
    byId("add-error").textContent = "Engine is offline. Wait for it to connect and try again.";
    byId("add-error").hidden = false;
    return;
  }

  const seq = ++addFetchSeq;
  const useProxy = byId("add-route").value === "proxy";
  addStream = null;
  byId("add-error").hidden = true;
  byId("add-preview").hidden = true;
  byId("add-loading").hidden = false;
  byId("add-fetch").disabled = true;
  byId("add-fetch").textContent = "Fetching…";
  byId("add-start").disabled = true;

  try {
    const data = (await call("POST", "/qualities", { url, useProxy })) || {};
    if (seq !== addFetchSeq) return;

    const sourceType = data.sourceType === "web" ? "web" : data.sourceType === "direct" ? "direct" : "hls";
    const resolvedUrl = typeof data.resolvedUrl === "string" && data.resolvedUrl ? data.resolvedUrl : url;
    let thumbData = typeof data.thumbnail === "string" && data.thumbnail.startsWith("data:image/")
      ? data.thumbnail
      : null;

    if (!thumbData && sourceType === "hls") {
      try {
        const thumbRes = await call("POST", "/thumbnail", { url: resolvedUrl, useProxy });
        if (seq !== addFetchSeq) return;
        if (typeof thumbRes?.thumbnail === "string" && thumbRes.thumbnail.startsWith("data:image/")) {
          thumbData = thumbRes.thumbnail;
        }
      } catch { /* Preview is optional. */ }
    }

    const qualities = Array.isArray(data.qualities) && data.qualities.length
      ? data.qualities
      : [{ id: sourceType === "web" ? "web-best" : "source", label: "Auto · engine default" }];
    const defaultQualityId = data.selectedId != null ? String(data.selectedId) : String(qualities[0].id ?? "");

    const thumbBox = byId("add-thumbnail");
    if (thumbData) {
      const img = element("img");
      img.alt = "Stream preview";
      img.src = thumbData;
      thumbBox.replaceChildren(img);
    } else {
      thumbBox.replaceChildren(createThumbPlaceholder(false, 18));
    }

    const engineMeta = sourceEngineMeta(sourceType);
    const badgeEl = byId("add-engine-badge");
    if (badgeEl) {
      badgeEl.textContent = engineMeta.badge;
      badgeEl.className = `engine-badge engine-badge--${engineMeta.kind}`;
      badgeEl.hidden = false;
    }

    const select = byId("add-quality");
    const group = element("optgroup");
    group.label = engineMeta.group;
    for (const q of qualities) {
      const rawLabel = q.label || q.id || "Auto";
      const opt = element("option", formatCleanQualityLabel(rawLabel));
      opt.dataset.rawLabel = rawLabel;
      opt.value = q.id == null ? "" : String(q.id);
      group.append(opt);
    }
    select.replaceChildren(group);
    select.value = defaultQualityId;
    select.disabled = qualities.length < 2;

    if (!addNameEdited || !byId("add-name").value.trim()) {
      byId("add-name").value = (typeof data.title === "string" && data.title.trim())
        ? data.title.trim()
        : suggestFileName(url);
      addNameEdited = false;
    }

    byId("add-host").textContent = data.extractor
      ? `${data.extractor} · ${check.parsed.hostname}`
      : check.parsed.hostname;
    const summaryParts = [];
    const duration = formatDuration(data.durationSecs);
    if (duration) summaryParts.push(duration);
    summaryParts.push(
      qualities.length === 1
        ? formatCleanQualityLabel(qualities[0].label || "Source playlist")
        : `${qualities.length} qualities available`
    );
    byId("add-quality-summary").textContent = summaryParts.join(" · ");

    const durationSecs = Number.isFinite(Number(data.durationSecs)) && Number(data.durationSecs) > 0
      ? Number(data.durationSecs)
      : null;
    const subtitles = Array.isArray(data.subtitles) ? data.subtitles.filter(s => s && typeof s.lang === "string" && s.lang.trim()) : [];
    const audioTracks = Array.isArray(data.audioTracks) ? data.audioTracks.filter(t => t && typeof t.id === "string" && t.id.trim()) : [];
    addStream = { url, resolvedUrl, sourceType, host: check.parsed.hostname, durationSecs, subtitles, audioTracks };
    byId("add-clip-end").placeholder = durationSecs ? formatDuration(durationSecs) : "End of video";
    renderAddSubtitles(subtitles);
    renderAddAudioTracks(audioTracks);
    byId("add-preview").hidden = false;
    byId("add-start").disabled = false;
    updateAddRouteHint();
    evaluateAddClipState();
    evaluateAddSubtitleState();
    evaluateAddAudioState();
  } catch (error) {
    if (seq !== addFetchSeq) return;
    byId("add-error").textContent = String(error);
    byId("add-error").hidden = false;
  } finally {
    if (seq === addFetchSeq) {
      byId("add-loading").hidden = true;
      byId("add-fetch").disabled = false;
      byId("add-fetch").textContent = "Fetch";
    }
  }
}

async function submitBatchDownloads() {
  const { valid } = parseBatchUrls(byId("add-batch-urls").value);
  if (!valid.length) return;
  const groupCfg = resolveAddGroupInput("batch", "batch");
  const startBtn = byId("add-start");
  const preset = byId("add-batch-preset").value;
  const useProxy = byId("add-batch-route").value === "proxy";
  const concurrency = Number(byId("add-batch-workers").value) || 8;
  const qualityId = preset === "best" ? undefined : preset;
  const presetLabels = {
    "web-h1080": "1080p",
    "web-h720": "720p",
    "audio-m4a": "M4A",
    "audio-mp3": "MP3"
  };
  const qualityLabel = presetLabels[preset] || undefined;

  startBtn.disabled = true;
  byId("add-start-label").textContent = "Checking…";
  byId("add-error").hidden = true;

  const itemsToQueue = await checkAndConfirmDuplicates(
    valid.map(item => ({ ...item, title: suggestFileName(item.url) }))
  );
  if (!itemsToQueue || !itemsToQueue.length) {
    startBtn.disabled = false;
    updateBatchSummary();
    return;
  }

  byId("add-start-label").textContent = "Queuing…";
  let queued = 0;
  let lastId = null;
  const errors = [];
  for (let idx = 0; idx < itemsToQueue.length; idx++) {
    const item = itemsToQueue[idx];
    const isM3u8 = /\.m3u8(?:$|[?#])/i.test(item.url);
    const isDirectMedia = /\.(?:mp4|webm|m4v|mov|mkv)(?:$|[?#])/i.test(item.url);
    const sourceType = isM3u8 ? "hls" : isDirectMedia ? "direct" : "web";
    const outputName = suggestFileName(item.url);
    const payload = {
      url: item.url,
      sourceType,
      concurrency,
      outputName,
      qualityId,
      qualityLabel,
      useProxy
    };
    if (groupCfg.groupId) {
      payload.groupId = groupCfg.groupId;
      if (groupCfg.groupTitle) payload.groupTitle = groupCfg.groupTitle;
      payload.groupSource = groupCfg.groupSource;
      payload.groupIndex = idx + 1;
      payload.groupSubfolder = groupCfg.groupSubfolder;
    }
    const batchOutDir = byId("add-batch-output-dir")?.value.trim();
    if (batchOutDir) payload.outputDir = batchOutDir;
    try {
      const result = await call("POST", "/download", payload);
      queued++;
      if (result?.id) lastId = result.id;
    } catch (error) {
      errors.push(`${item.parsed.hostname}: ${error}`);
    }
  }
  await refreshJobs();
  if (errors.length) {
    byId("add-error").textContent = queued > 0
      ? `Queued ${queued} of ${itemsToQueue.length}. First error: ${errors[0]}`
      : errors[0];
    byId("add-error").hidden = false;
    startBtn.disabled = false;
    updateBatchSummary();
  } else {
    byId("add-dialog").close();
    message(`Queued ${queued} download${queued === 1 ? "" : "s"}.`, "ok");
    if (lastId && settings.autoSelectNew) selectJob(lastId);
  }
}

function renderAddSubtitles(subtitles) {
  const details = byId("add-sub-details");
  const list = byId("add-sub-langs");
  const modeEl = byId("add-sub-mode");
  list.replaceChildren();
  modeEl.value = "none";
  details.open = false;
  if (!Array.isArray(subtitles) || !subtitles.length) {
    details.hidden = true;
    return;
  }
  details.hidden = false;
  for (const sub of subtitles) {
    const label = element("label", undefined, "sub-lang-item");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.value = sub.lang;
    checkbox.dataset.default = String(sub.isDefault === true);
    const name = element("span", sub.label || sub.lang, "sub-lang-name");
    const tag = element("span", sub.lang, "sub-lang-tag");
    const srcText = sub.source === "auto" ? "auto" : sub.source === "hls" ? "hls" : "manual";
    const badge = element("span", srcText, "sub-source-badge");
    badge.dataset.source = srcText;
    label.append(checkbox, name, tag, badge);
    list.append(label);
  }
}

function getSelectedSubtitleLanguages() {
  return [...document.querySelectorAll("#add-sub-langs input[type=checkbox]:checked")]
    .map(cb => cb.value)
    .filter(Boolean);
}

function evaluateAddSubtitleState() {
  const details = byId("add-sub-details");
  const modeEl = byId("add-sub-mode");
  const badgeEl = byId("add-sub-badge");
  const audioNote = byId("add-sub-audio-note");
  const warnEl = byId("add-sub-ffmpeg-warn");
  const clearBtn = byId("add-sub-clear");
  if (!addStream || !Array.isArray(addStream.subtitles) || !addStream.subtitles.length || details.hidden) {
    return { ok: true, active: false, mode: "none", languages: [] };
  }
  const qVal = byId("add-quality").value || "";
  const isAudioOnly = qVal === "audio-m4a" || qVal === "audio-mp3";
  audioNote.hidden = !isAudioOnly;
  modeEl.disabled = isAudioOnly;
  clearBtn.disabled = isAudioOnly;
  document.querySelectorAll("#add-sub-langs input[type=checkbox]").forEach(cb => {
    cb.disabled = isAudioOnly;
  });
  warnEl.hidden = true;
  if (isAudioOnly) {
    badgeEl.hidden = true;
    return { ok: true, active: false, mode: "none", languages: [] };
  }
  const mode = modeEl.value || "none";
  const languages = getSelectedSubtitleLanguages();
  const active = mode !== "none" && languages.length > 0;
  if (!active) {
    badgeEl.hidden = true;
    return { ok: true, active: false, mode: "none", languages: [] };
  }
  const shortMode = mode === "embed-mp4" ? "Embed" : mode === "sidecar-srt" ? "SRT" : "VTT";
  badgeEl.textContent = languages.length === 1 ? `${shortMode} · ${languages[0]}` : `${shortMode} · ${languages.length} langs`;
  badgeEl.hidden = false;
  const needsFfmpeg = mode === "sidecar-srt" || mode === "embed-mp4";
  if (needsFfmpeg && ffmpegAvailable === false) {
    warnEl.hidden = false;
    if (addMode === "single") byId("add-start").disabled = true;
    return { ok: false, active: true, mode, languages, error: "FFmpeg is required for SRT conversion or embedding subtitles into MP4." };
  }
  const clipStateOk = !byId("add-clip-summary").classList.contains("error") && byId("add-clip-ffmpeg-warn").hidden;
  if (addMode === "single" && clipStateOk && online) byId("add-start").disabled = false;
  return { ok: true, active: true, mode, languages };
}

function renderAddAudioTracks(audioTracks) {
  const details = byId("add-audio-details");
  const list = byId("add-audio-list");
  if (!details || !list) return;
  list.replaceChildren();
  details.open = false;
  if (!Array.isArray(audioTracks) || audioTracks.length < 2) {
    details.hidden = true;
    return;
  }
  details.hidden = false;
  for (const track of audioTracks) {
    const label = element("label", undefined, "sub-lang-item");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.value = track.id;
    checkbox.checked = track.isDefault === true;
    checkbox.dataset.label = track.label || track.lang || track.id;
    const name = element("span", track.label || track.lang || track.id, "sub-lang-name");
    const tag = element("span", track.lang || "und", "sub-lang-tag");
    const badgeText = track.isDefault ? "default" : (track.source === "hls" ? "hls" : "yt-dlp");
    const badge = element("span", badgeText, "sub-source-badge");
    badge.dataset.source = track.isDefault ? "manual" : "hls";
    label.append(checkbox, name, tag, badge);
    list.append(label);
  }
}

function getSelectedAudioTracks() {
  return [...document.querySelectorAll("#add-audio-list input[type=checkbox]:checked")]
    .map(cb => ({ id: cb.value, label: cb.dataset.label || cb.value }))
    .filter(t => Boolean(t.id));
}

function evaluateAddAudioState() {
  const details = byId("add-audio-details");
  const badgeEl = byId("add-audio-badge");
  const noteEl = byId("add-audio-note");
  if (!details || !badgeEl) return { ids: [], label: "" };
  if (!addStream || !Array.isArray(addStream.audioTracks) || addStream.audioTracks.length < 2 || details.hidden) {
    badgeEl.hidden = true;
    badgeEl.textContent = "";
    return { ids: [], label: "" };
  }
  const qVal = byId("add-quality").value || "";
  const isAudioOnly = qVal === "audio-m4a" || qVal === "audio-mp3";
  if (noteEl) {
    noteEl.textContent = isAudioOnly
      ? "For audio-only exports, the first selected audio track is used."
      : "Select one or more audio tracks to mux into MP4 (or leave default).";
  }
  const selected = getSelectedAudioTracks();
  if (!selected.length) {
    badgeEl.textContent = "Default";
    badgeEl.hidden = false;
    return { ids: [], label: "" };
  }
  const label = selected.map(s => s.label).join(", ");
  badgeEl.textContent = selected.length === 1 ? selected[0].label : `${selected.length} tracks`;
  badgeEl.hidden = false;
  return { ids: selected.map(s => s.id), label };
}

function updatePlaylistRouteHint() {
  const hint = byId("add-playlist-route-hint");
  if (!hint) return;
  const useProxy = byId("add-playlist-route").value === "proxy";
  const show = useProxy && !proxyConfigured;
  hint.hidden = !show;
  hint.textContent = show ? "Proxy is not configured on the engine. Switch to Direct if playlist loading fails." : "";
}

function parsePlaylistSubtitleLangs() {
  return String(byId("add-playlist-sub-langs").value || "")
    .split(/[\s,]+/)
    .map(s => s.trim())
    .filter(Boolean);
}

function updatePlaylistSubtitleUI() {
  const preset = byId("add-playlist-preset").value;
  const isAudioOnly = preset === "audio-m4a" || preset === "audio-mp3";
  const modeEl = byId("add-playlist-sub-mode");
  const langsWrap = byId("add-playlist-sub-langs-wrap");
  const audioNote = byId("add-playlist-sub-audio-note");
  const warnEl = byId("add-playlist-sub-ffmpeg-warn");
  modeEl.disabled = isAudioOnly;
  audioNote.hidden = !isAudioOnly;
  const mode = isAudioOnly ? "none" : (modeEl.value || "none");
  langsWrap.hidden = isAudioOnly || mode === "none";
  const needsFfmpeg = mode === "sidecar-srt" || mode === "embed-mp4";
  const missingFfmpeg = needsFfmpeg && ffmpegAvailable === false;
  warnEl.hidden = !missingFfmpeg;
  return { ok: !missingFfmpeg, mode, languages: parsePlaylistSubtitleLangs(), isAudioOnly };
}

function getTitleFilteredPlaylistEntries() {
  const query = byId("add-playlist-filter").value.trim().toLowerCase();
  if (!query) return playlistEntries;
  return playlistEntries.filter(entry =>
    String(entry.title || "").toLowerCase().includes(query)
  );
}

function getFilteredPlaylistEntries() {
  const matches = getTitleFilteredPlaylistEntries();
  if (!playlistOnlySelected) return matches;
  return matches.filter(entry => playlistSelected.has(entry.url));
}

function setPlaylistPickerOpen(open) {
  playlistPickerOpen = Boolean(open);
  byId("add-playlist-picker").hidden = !playlistPickerOpen;
  const toggleBtn = byId("add-playlist-toggle-picker");
  toggleBtn.textContent = playlistPickerOpen ? "Hide videos" : "Select videos";
  toggleBtn.classList.toggle("active", playlistPickerOpen);
  toggleBtn.setAttribute("aria-expanded", String(playlistPickerOpen));
  if (playlistPickerOpen) {
    renderPlaylistEntries();
  }
}

function parsePlaylistRangeSpec(rawText, entries) {
  const cleaned = String(rawText || "").trim();
  if (!cleaned) {
    return { ok: false, error: "Enter video numbers or ranges, e.g. 1-5, 8, 12-15." };
  }
  const tokens = cleaned.split(/[\s,;]+/).filter(Boolean);
  const ranges = [];
  for (const token of tokens) {
    const single = token.match(/^(\d+)$/);
    if (single) {
      const n = Number(single[1]);
      if (n < 1) return { ok: false, error: `Invalid index "${token}". Use positive numbers.` };
      ranges.push([n, n]);
      continue;
    }
    const pair = token.match(/^(\d+)-(\d+)$/);
    if (pair) {
      const a = Number(pair[1]);
      const b = Number(pair[2]);
      if (a < 1 || b < 1) return { ok: false, error: `Invalid range "${token}". Use positive numbers.` };
      ranges.push(a <= b ? [a, b] : [b, a]);
      continue;
    }
    return { ok: false, error: `Invalid range syntax "${token}". Example: 1-5, 8, 12-15.` };
  }
  const matched = new Set();
  for (const entry of entries) {
    const idx = Number(entry.index);
    if (!Number.isFinite(idx)) continue;
    if (ranges.some(([lo, hi]) => idx >= lo && idx <= hi)) {
      matched.add(entry.url);
    }
  }
  if (!matched.size) {
    return { ok: false, error: "No loaded videos match that range." };
  }
  return { ok: true, urls: matched };
}

function applyPlaylistRangeSelection() {
  const input = byId("add-playlist-range");
  const errEl = byId("add-playlist-range-error");
  const parsed = parsePlaylistRangeSpec(input.value, playlistEntries);
  if (!parsed.ok) {
    errEl.textContent = parsed.error;
    errEl.hidden = false;
    return;
  }
  errEl.hidden = true;
  errEl.textContent = "";
  playlistSelected.clear();
  for (const url of parsed.urls) playlistSelected.add(url);
  playlistLastCheckedUrl = null;
  renderPlaylistEntries();
}

function updatePlaylistSummary() {
  if (addMode !== "playlist") return;
  const sub = updatePlaylistSubtitleUI();
  const count = playlistSelected.size;
  const total = playlistEntries.length;
  const unavailableCount = playlistEntries.filter(entry => entry.unavailable === true).length;
  const playableCount = total - unavailableCount;
  const summaryEl = byId("add-playlist-selection-summary");
  if (summaryEl) {
    summaryEl.classList.remove("is-custom", "is-empty");
    const unavailableSuffix = unavailableCount > 0 ? ` · ${unavailableCount} unavailable` : "";
    if (total === 0) {
      summaryEl.textContent = "No videos loaded";
    } else if (unavailableCount > 0 && count === playableCount && count > 0) {
      summaryEl.textContent = `${count} playable selected${unavailableSuffix}`;
    } else if (count === total) {
      summaryEl.textContent = `All ${total} video${total === 1 ? "" : "s"} selected${unavailableSuffix}`;
    } else if (count === 0) {
      summaryEl.textContent = `0 of ${total} videos selected${unavailableSuffix}`;
      summaryEl.classList.add("is-empty");
    } else {
      summaryEl.textContent = `${count} of ${total} videos selected${unavailableSuffix}`;
      summaryEl.classList.add("is-custom");
    }
  }
  const onlySelectedBtn = byId("add-playlist-only-selected");
  if (onlySelectedBtn) {
    onlySelectedBtn.textContent = `Selected (${count})`;
    onlySelectedBtn.classList.toggle("active", playlistOnlySelected);
    onlySelectedBtn.setAttribute("aria-pressed", String(playlistOnlySelected));
  }
  byId("add-start").disabled = !online || count === 0 || !sub.ok;
  byId("add-start-label").textContent = count > 0 ? `Queue selected (${count})` : "Queue selected";
}

function enqueuePlaylistThumb(thumbBox, imageUrl, useProxy) {
  if (!imageUrl || !thumbBox) return;
  if (playlistThumbCache.has(imageUrl)) {
    const cached = playlistThumbCache.get(imageUrl);
    if (cached) {
      const img = document.createElement("img");
      img.src = cached;
      img.alt = "";
      thumbBox.replaceChildren(img);
    }
    return;
  }
  const key = `${useProxy ? "1" : "0"}|${imageUrl}`;
  if (playlistThumbPending.has(key)) return;
  playlistThumbPending.add(key);
  playlistThumbQueue.push({ thumbBox, imageUrl, useProxy, key });
  pumpPlaylistThumbQueue();
}

function pumpPlaylistThumbQueue() {
  while (playlistThumbWorkers < 3 && playlistThumbQueue.length > 0) {
    const job = playlistThumbQueue.shift();
    playlistThumbWorkers++;
    call("POST", "/thumbnail", { imageUrl: job.imageUrl, useProxy: job.useProxy })
      .then(res => {
        const dataUrl = typeof res?.thumbnail === "string" && res.thumbnail.startsWith("data:image/")
          ? res.thumbnail
          : null;
        playlistThumbCache.set(job.imageUrl, dataUrl);
        if (dataUrl && job.thumbBox.isConnected) {
          const img = document.createElement("img");
          img.src = dataUrl;
          img.alt = "";
          job.thumbBox.replaceChildren(img);
        }
      })
      .catch(() => {
        playlistThumbCache.set(job.imageUrl, null);
      })
      .finally(() => {
        playlistThumbPending.delete(job.key);
        playlistThumbWorkers--;
        pumpPlaylistThumbQueue();
      });
  }
}

function renderPlaylistEntries() {
  const list = byId("add-playlist-list");
  list.replaceChildren();
  if (playlistThumbObserver) {
    playlistThumbObserver.disconnect();
    playlistThumbObserver = null;
  }
  const visible = getFilteredPlaylistEntries();
  if (!visible.length) {
    const emptyMsg = !playlistEntries.length
      ? "No playable entries found."
      : playlistOnlySelected && playlistSelected.size === 0
      ? "No videos selected. Turn off Selected filter or choose videos."
      : "No entries match your filter.";
    list.append(element("div", emptyMsg, "playlist-empty"));
    updatePlaylistSummary();
    return;
  }

  const useProxy = byId("add-playlist-route").value === "proxy";
  if (typeof IntersectionObserver === "function") {
    playlistThumbObserver = new IntersectionObserver(entries => {
      for (const item of entries) {
        if (!item.isIntersecting) continue;
        const box = item.target;
        playlistThumbObserver?.unobserve(box);
        const imageUrl = box.dataset.thumbUrl;
        if (imageUrl) enqueuePlaylistThumb(box, imageUrl, useProxy);
      }
    }, { root: list, rootMargin: "80px" });
  }

  const visibleUrls = visible.map(e => e.url);
  for (const entry of visible) {
    const row = document.createElement("label");
    const isChecked = playlistSelected.has(entry.url);
    const isUnavailable = entry.unavailable === true;
    row.className = "playlist-item";
    if (isChecked) row.classList.add("is-selected");
    if (isUnavailable) {
      row.classList.add("is-unavailable");
      setTooltip(row, "This video is private or unavailable on YouTube and may fail to download.");
    }
    row.setAttribute("role", "listitem");

    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    checkbox.checked = isChecked;
    checkbox.addEventListener("click", event => {
      if (event.shiftKey && playlistLastCheckedUrl && visibleUrls.includes(playlistLastCheckedUrl)) {
        const from = visibleUrls.indexOf(playlistLastCheckedUrl);
        const to = visibleUrls.indexOf(entry.url);
        const [start, end] = from < to ? [from, to] : [to, from];
        for (let i = start; i <= end; i++) {
          if (checkbox.checked) playlistSelected.add(visibleUrls[i]);
          else playlistSelected.delete(visibleUrls[i]);
        }
        playlistLastCheckedUrl = entry.url;
        renderPlaylistEntries();
        return;
      }
      if (checkbox.checked) playlistSelected.add(entry.url);
      else playlistSelected.delete(entry.url);
      playlistLastCheckedUrl = entry.url;
      row.classList.toggle("is-selected", checkbox.checked);
      if (playlistOnlySelected && !checkbox.checked) {
        renderPlaylistEntries();
      } else {
        updatePlaylistSummary();
      }
    });

    const thumbBox = element("div", undefined, "playlist-thumb");
    thumbBox.append(createThumbPlaceholder(false, 12));
    if (entry.thumbnailUrl) {
      thumbBox.dataset.thumbUrl = entry.thumbnailUrl;
      if (playlistThumbCache.has(entry.thumbnailUrl)) {
        enqueuePlaylistThumb(thumbBox, entry.thumbnailUrl, useProxy);
      } else if (playlistThumbObserver) {
        playlistThumbObserver.observe(thumbBox);
      } else {
        enqueuePlaylistThumb(thumbBox, entry.thumbnailUrl, useProxy);
      }
    }

    const body = element("div", undefined, "playlist-item-body");
    const title = element("span", entry.title || `Video ${entry.index}`, "playlist-item-title");
    setTooltip(title, entry.title || "", { truncate: true });
    const metaParts = [`#${entry.index}`];
    if (Number.isFinite(entry.durationSeconds) && entry.durationSeconds > 0) {
      const durText = formatDuration(entry.durationSeconds);
      if (durText) metaParts.push(durText);
    }
    const meta = element("span", undefined, "playlist-item-meta");
    meta.append(document.createTextNode(metaParts.join(" · ")));
    if (isUnavailable) {
      meta.append(element("span", "Unavailable / Private", "playlist-item-badge"));
    }
    body.append(title, meta);

    row.append(checkbox, thumbBox, body);
    list.append(row);
  }
  updatePlaylistSummary();
}

async function fetchPlaylistEntries(append = false) {
  const inputUrl = byId("add-playlist-url").value.trim();
  const check = validateStreamUrl(inputUrl);
  if (!check.ok) {
    byId("add-error").textContent = check.error;
    byId("add-error").hidden = false;
    return;
  }
  const useProxy = byId("add-playlist-route").value === "proxy";
  const offset = append && playlistState ? Number(playlistState.nextOffset) || playlistEntries.length : 0;
  const seq = ++playlistFetchSeq;
  byId("add-error").hidden = true;
  if (append) {
    byId("add-playlist-load-more").disabled = true;
    byId("add-playlist-load-more").textContent = "Loading…";
  } else {
    byId("add-playlist-loading").hidden = false;
    byId("add-playlist-results").hidden = true;
    byId("add-playlist-fetch").disabled = true;
    byId("add-playlist-fetch").textContent = "Loading…";
    playlistState = null;
    playlistEntries = [];
    playlistSelected.clear();
  }
  try {
    const res = await call("POST", "/playlist", {
      url: inputUrl,
      useProxy,
      offset,
      limit: 100
    });
    if (seq !== playlistFetchSeq) return;
    const incoming = Array.isArray(res?.entries) ? res.entries : [];
    const totalSkipped = (append && playlistState ? Number(playlistState.skippedCount) || 0 : 0)
      + (Number(res?.skippedCount) || 0);
    let addedCount = 0;
    if (!append) {
      playlistEntries = incoming;
      playlistSelected.clear();
      playlistOnlySelected = false;
      playlistLastCheckedUrl = null;
      byId("add-playlist-range").value = "";
      byId("add-playlist-range-error").hidden = true;
      for (const item of incoming) {
        if (item?.url) {
          if (!item.unavailable) playlistSelected.add(item.url);
          addedCount++;
        }
      }
    } else {
      const playableBefore = playlistEntries.filter(e => !e.unavailable);
      const wasAllPlayableSelected = playableBefore.length > 0
        && playableBefore.every(e => playlistSelected.has(e.url));
      const seen = new Set(playlistEntries.map(e => e.url));
      for (const item of incoming) {
        if (item?.url && !seen.has(item.url)) {
          seen.add(item.url);
          playlistEntries.push(item);
          addedCount++;
          if (wasAllPlayableSelected && !item.unavailable) playlistSelected.add(item.url);
        }
      }
    }
    playlistState = {
      title: res?.title || check.parsed.hostname,
      totalCount: res?.totalCount ?? null,
      nextOffset: Number(res?.nextOffset) || playlistEntries.length,
      hasMore: res?.hasMore === true && (!append || addedCount > 0),
      skippedCount: totalSkipped
    };
    byId("add-playlist-title").textContent = playlistState.title;
    if (!append) {
      byId("add-playlist-group-title").value = playlistState.title;
      byId("add-playlist-group-subfolder").checked = groupSubfolders === true;
    }
    const metaParts = [`${playlistEntries.length} loaded`];
    if (playlistState.totalCount) metaParts.push(`${playlistState.totalCount} total`);
    if (playlistState.skippedCount > 0) metaParts.push(`${playlistState.skippedCount} skipped`);
    byId("add-playlist-meta").textContent = metaParts.join(" · ");
    byId("add-playlist-more-row").hidden = !playlistState.hasMore;
    byId("add-playlist-results").hidden = false;
    if (!append) {
      setPlaylistPickerOpen(false);
      updatePlaylistSummary();
    } else if (playlistPickerOpen) {
      renderPlaylistEntries();
    } else {
      updatePlaylistSummary();
    }
  } catch (error) {
    if (seq !== playlistFetchSeq) return;
    byId("add-error").textContent = String(error);
    byId("add-error").hidden = false;
  } finally {
    if (seq === playlistFetchSeq) {
      byId("add-playlist-loading").hidden = true;
      byId("add-playlist-fetch").disabled = false;
      byId("add-playlist-fetch").textContent = "Load";
      byId("add-playlist-load-more").disabled = false;
      byId("add-playlist-load-more").textContent = "Load more";
      updatePlaylistSummary();
    }
  }
}

async function submitPlaylistDownloads() {
  const selected = playlistEntries.filter(entry => playlistSelected.has(entry.url));
  if (!selected.length) return;
  const sub = updatePlaylistSubtitleUI();
  if (!sub.ok) {
    byId("add-error").textContent = "FFmpeg is required for SRT conversion or embedding subtitles into MP4.";
    byId("add-error").hidden = false;
    return;
  }
  const startBtn = byId("add-start");
  const preset = byId("add-playlist-preset").value;
  const useProxy = byId("add-playlist-route").value === "proxy";
  const concurrency = Number(byId("add-playlist-workers").value) || 8;
  const qualityId = preset === "best" ? undefined : preset;
  const presetLabels = {
    "web-h1080": "1080p",
    "web-h720": "720p",
    "audio-m4a": "M4A",
    "audio-mp3": "MP3"
  };
  const qualityLabel = presetLabels[preset] || undefined;
  const useSubs = !sub.isAudioOnly && sub.mode !== "none" && sub.languages.length > 0;

  startBtn.disabled = true;
  byId("add-start-label").textContent = "Checking…";
  byId("add-error").hidden = true;

  const entriesToQueue = await checkAndConfirmDuplicates(
    selected.map(entry => ({ ...entry, title: entry.title || `Video ${entry.index}` }))
  );
  if (!entriesToQueue || !entriesToQueue.length) {
    startBtn.disabled = false;
    updatePlaylistSummary();
    return;
  }

  const groupTitle = byId("add-playlist-group-title").value.trim();
  const groupId = groupTitle ? generateGroupId("pl") : null;
  const groupSubfolder = byId("add-playlist-group-subfolder").checked === true;

  byId("add-start-label").textContent = "Queuing…";
  let queued = 0;
  let lastId = null;
  const errors = [];
  for (let idx = 0; idx < entriesToQueue.length; idx++) {
    const entry = entriesToQueue[idx];
    const isM3u8 = /\.m3u8(?:$|[?#])/i.test(entry.url);
    const isDirectMedia = /\.(?:mp4|webm|m4v|mov|mkv)(?:$|[?#])/i.test(entry.url);
    const sourceType = isM3u8 ? "hls" : isDirectMedia ? "direct" : "web";
    const payload = {
      url: entry.url,
      sourceType,
      concurrency,
      outputName: entry.title || suggestFileName(entry.url),
      qualityId,
      qualityLabel,
      useProxy
    };
    if (groupId && groupTitle) {
      payload.groupId = groupId;
      payload.groupTitle = groupTitle;
      payload.groupSource = "playlist";
      payload.groupIndex = Number.isFinite(entry.index) ? entry.index : (idx + 1);
      payload.groupSubfolder = groupSubfolder;
    }
    const playlistOutDir = byId("add-playlist-output-dir")?.value.trim();
    if (playlistOutDir) payload.outputDir = playlistOutDir;
    if (useSubs) {
      payload.subtitleMode = sub.mode;
      payload.subtitleLanguages = sub.languages;
    }
    try {
      const result = await call("POST", "/download", payload);
      queued++;
      if (result?.id) lastId = result.id;
    } catch (error) {
      errors.push(`${entry.title || entry.index}: ${error}`);
    }
  }
  await refreshJobs();
  if (errors.length) {
    byId("add-error").textContent = queued > 0
      ? `Queued ${queued} of ${entriesToQueue.length}. First error: ${errors[0]}`
      : errors[0];
    byId("add-error").hidden = false;
    startBtn.disabled = false;
    updatePlaylistSummary();
  } else {
    byId("add-dialog").close();
    message(`Queued ${queued} playlist download${queued === 1 ? "" : "s"}.`, "ok");
    if (lastId && settings.autoSelectNew) selectJob(lastId);
  }
}

async function submitAddDownload() {
  if (addMode === "batch") {
    return submitBatchDownloads();
  }
  if (addMode === "playlist") {
    return submitPlaylistDownloads();
  }
  if (!addStream) return;
  const startBtn = byId("add-start");
  const url = addStream.resolvedUrl || byId("add-url").value.trim();
  const outputName = byId("add-name").value.trim() || suggestFileName(url);
  const qualitySelect = byId("add-quality");
  const qualityId = qualitySelect.value || undefined;
  const selectedOpt = qualitySelect.selectedOptions?.[0];
  const qualityLabel = selectedOpt?.dataset?.rawLabel || selectedOpt?.textContent?.trim() || undefined;
  const useProxy = byId("add-route").value === "proxy";
  const concurrency = Number(byId("add-workers").value) || 8;

  const clipState = evaluateAddClipState();
  if (!clipState.ok) {
    byId("add-error").textContent = clipState.error || "FFmpeg is required for clip trimming.";
    byId("add-error").hidden = false;
    return;
  }
  const subState = evaluateAddSubtitleState();
  if (!subState.ok) {
    byId("add-error").textContent = subState.error || "FFmpeg is required for the selected subtitle mode.";
    byId("add-error").hidden = false;
    return;
  }
  const groupCfg = resolveAddGroupInput("single", "manual");

  startBtn.disabled = true;
  byId("add-start-label").textContent = "Checking…";
  byId("add-error").hidden = true;
  const confirmed = await checkAndConfirmDuplicates([{ url, title: outputName }]);
  if (!confirmed || !confirmed.length) {
    startBtn.disabled = false;
    byId("add-start-label").textContent = "Download";
    return;
  }

  byId("add-start-label").textContent = "Starting…";
  try {
    const body = {
      url,
      sourceType: addStream.sourceType,
      concurrency,
      outputName,
      qualityId,
      qualityLabel,
      useProxy
    };
    if (groupCfg.groupId) {
      body.groupId = groupCfg.groupId;
      if (groupCfg.groupTitle) body.groupTitle = groupCfg.groupTitle;
      body.groupSource = groupCfg.groupSource;
      body.groupSubfolder = groupCfg.groupSubfolder;
    }
    const singleOutDir = byId("add-single-output-dir")?.value.trim();
    if (singleOutDir) body.outputDir = singleOutDir;
    if (clipState.active) {
      if (clipState.startSeconds !== null) body.clipStartSeconds = clipState.startSeconds;
      if (clipState.endSeconds !== null) body.clipEndSeconds = clipState.endSeconds;
      body.clipAccurate = clipState.accurate === true;
      if (addStream.durationSecs) body.durationSecs = addStream.durationSecs;
    }
    if (subState.active) {
      body.subtitleMode = subState.mode;
      body.subtitleLanguages = subState.languages;
    }
    const audioState = evaluateAddAudioState();
    if (audioState.ids.length) {
      body.audioTrackIds = audioState.ids;
      if (audioState.label) body.audioTrackLabel = audioState.label;
    }
    const result = await call("POST", "/download", body);
    byId("add-dialog").close();
    await refreshJobs();
    if (result?.id && settings.autoSelectNew) selectJob(result.id);
  } catch (error) {
    byId("add-error").textContent = String(error);
    byId("add-error").hidden = false;
    startBtn.disabled = false;
    byId("add-start-label").textContent = "Download";
  }
}

byId("refresh").addEventListener("click", () => refreshJobs(true));
byId("settings-open").addEventListener("click", openSettingsView);
byId("settings-back").addEventListener("click", closeSettingsView);
document.querySelectorAll(".settings-nav-item").forEach(btn => {
  btn.addEventListener("click", () => setSettingsTab(btn.dataset.settingsTab));
});
byId("setting-browse-dir").addEventListener("click", browseDownloadFolder);
byId("setting-open-dir").addEventListener("click", openDownloadFolder);
byId("setting-group-subfolders").addEventListener("change", async event => {
  if (!online) return;
  const checked = event.target.checked === true;
  try {
    const res = await call("POST", "/settings", { groupSubfolders: checked });
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setGroupSubfolderFeedback(
      checked
        ? "Grouped downloads will be saved into <output_dir>/<group_title>/."
        : "Grouped downloads will be saved directly in the output folder.",
      "ok"
    );
  } catch (error) {
    syncSettingsUI();
    setGroupSubfolderFeedback(String(error), "error");
  }
});
byId("setting-audio-subfolders").addEventListener("change", async event => {
  if (!online) return;
  const checked = event.target.checked === true;
  try {
    const res = await call("POST", "/settings", { audioSubfolders: checked });
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setAudioSubfolderFeedback(
      checked
        ? `Audio-only downloads will be saved into <output_dir>/${audioSubfolderName || "Audio"}/.`
        : "Audio-only downloads will use the default output folder.",
      "ok"
    );
  } catch (error) {
    syncSettingsUI();
    setAudioSubfolderFeedback(String(error), "error");
  }
});
async function saveAudioSubfolderNameSetting() {
  if (!online) return;
  const raw = byId("setting-audio-subfolder-name")?.value.trim() || "Audio";
  try {
    const res = await call("POST", "/settings", { audioSubfolderName: raw });
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setAudioSubfolderFeedback(`Audio subfolder set to "${audioSubfolderName}".`, "ok");
  } catch (error) {
    syncSettingsUI();
    setAudioSubfolderFeedback(String(error), "error");
  }
}
byId("setting-audio-subfolder-save").addEventListener("click", saveAudioSubfolderNameSetting);
byId("setting-audio-subfolder-name").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    saveAudioSubfolderNameSetting();
  }
});
byId("setting-embed-metadata").addEventListener("change", async event => {
  if (!online) return;
  const checked = event.target.checked === true;
  try {
    const res = await call("POST", "/settings", { embedMetadata: checked });
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setEmbedMetadataFeedback(
      checked
        ? (ffmpegAvailable === false
            ? "Enabled (FFmpeg is missing — embedding will be skipped until installed)."
            : "Metadata, chapters, and cover art will be embedded when supported.")
        : "Automatic metadata and cover art embedding disabled.",
      "ok"
    );
  } catch (error) {
    syncSettingsUI();
    setEmbedMetadataFeedback(String(error), "error");
  }
});
byId("setting-clear-partial").addEventListener("click", async () => {
  if (!online) return;
  const btn = byId("setting-clear-partial");
  btn.disabled = true;
  try {
    const res = await call("POST", "/partial-cache/clear", {});
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    const removed = Number(res?.removedEntries) || 0;
    const freed = Number(res?.freedBytes) || 0;
    setPartialFeedback(
      removed > 0
        ? `Cleared ${removed} partial ${removed === 1 ? "entry" : "entries"} (${formatSize(freed)} freed).`
        : "No inactive partial cache entries to clear.",
      "ok"
    );
    await refreshJobs();
  } catch (error) {
    syncSettingsUI();
    setPartialFeedback(String(error), "error");
  }
});
byId("setting-download-dir").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    event.target.blur();
  }
});
byId("setting-download-dir").addEventListener("change", event => {
  applyDownloadDir(event.target.value);
});
byId("setting-workers").addEventListener("change", event => {
  settings.workerCount = Number(event.target.value) || DEFAULT_SETTINGS.workerCount;
  saveSettings();
});
byId("setting-filename-template").addEventListener("change", async event => {
  if (!online) return;
  const next = event.target.value;
  try {
    const res = await call("POST", "/settings", { filenameTemplate: next });
    applyEngineSettingsSnapshot(res);
    syncSettingsUI();
    setTemplateFeedback("Filename template updated.", "ok");
  } catch (error) {
    syncSettingsUI();
    setTemplateFeedback(String(error), "error");
  }
});
byId("setting-max-concurrent").addEventListener("change", event => {
  const next = Math.max(1, Math.min(6, Math.round(Number(event.target.value) || 2)));
  updateQueueSettings({ maxConcurrentJobs: next }, `Max concurrent downloads set to ${next}.`);
});
byId("setting-speed-limit").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    event.target.blur();
  }
});
byId("setting-speed-limit").addEventListener("change", event => {
  const raw = Math.round(Number(event.target.value));
  const next = Number.isFinite(raw) ? Math.max(0, Math.min(1_000_000, raw)) : speedLimitKBps;
  event.target.value = String(next);
  updateQueueSettings(
    { speedLimitKBps: next },
    next === 0 ? "Speed limit removed (unlimited)." : `Speed limit set to ${next} KB/s per download.`
  );
});
document.querySelectorAll(".speed-preset-btn").forEach(btn => {
  btn.addEventListener("click", () => {
    const next = Math.max(0, Math.min(1_000_000, Number(btn.dataset.speedPreset) || 0));
    updateQueueSettings(
      { speedLimitKBps: next },
      next === 0 ? "Speed limit removed (unlimited)." : `Speed limit set to ${next} KB/s per download.`
    );
  });
});
byId("setting-route").addEventListener("change", event => {
  settings.defaultRoute = event.target.value === "proxy" ? "proxy" : "direct";
  byId("setting-ip").textContent = "Not checked";
  saveSettings();
});
byId("setting-remember-filters").addEventListener("change", event => {
  settings.rememberFilters = event.target.checked;
  saveSettings();
  saveFilters();
});
byId("setting-auto-select").addEventListener("change", event => {
  settings.autoSelectNew = event.target.checked;
  saveSettings();
});
byId("setting-watch-clipboard").addEventListener("change", event => {
  settings.watchClipboard = event.target.checked === true;
  saveSettings();
  if (!settings.watchClipboard) {
    hideClipboardBanner(false);
    lastSeenClipboardUrl = null;
  } else {
    checkClipboardForUrl();
  }
});
byId("setting-minimize-to-tray").addEventListener("change", event => {
  const checked = event.target.checked;
  updateDesktopPrefs(
    { minimizeToTray: checked },
    checked
      ? "Closing the window will minimize IntClip to the system tray."
      : "Closing the window will exit IntClip and stop the engine."
  );
});
byId("setting-start-with-windows").addEventListener("change", event => {
  const checked = event.target.checked;
  updateDesktopPrefs(
    { startWithWindows: checked },
    checked ? "IntClip will start with Windows." : "Start with Windows disabled."
  );
});
byId("setting-notifications").addEventListener("change", event => {
  const checked = event.target.checked;
  updateDesktopPrefs(
    { notificationsEnabled: checked },
    checked ? "Background notifications enabled." : "Background notifications disabled."
  );
});
function applyUpdateProgress(payload) {
  if (!installingUpdate || !payload) return;
  applyToolProgressTo("setting-update", payload);
  if (!byId("app-update-banner").hidden) {
    const total = Number(payload.total) || 0;
    const downloaded = Number(payload.downloaded) || 0;
    const pct = total > 0 ? Math.max(0, Math.min(100, Math.round(Number(payload.percent) || 0))) : null;
    byId("app-update-banner-desc").textContent = pct != null
      ? `Downloading update… ${pct}% (${formatSize(downloaded)} / ${formatSize(total)})`
      : (downloaded > 0 ? `Downloading update… ${formatSize(downloaded)}` : "Downloading update…");
  }
}

function hasAvailableToolUpdates() {
  return toolsUpdateInfo?.ytdlp?.updateAvailable === true || toolsUpdateInfo?.ffmpeg?.updateAvailable === true;
}

function toolsUpdateSignature() {
  const yt = toolsUpdateInfo?.ytdlp?.updateAvailable ? toolsUpdateInfo.ytdlp.latestVersion : "";
  const ff = toolsUpdateInfo?.ffmpeg?.updateAvailable ? toolsUpdateInfo.ffmpeg.latestVersion : "";
  return `${yt}|${ff}`;
}

function syncUpdateDots() {
  const hasApp = updateInfo?.updateAvailable === true;
  const hasTools = hasAvailableToolUpdates();
  byId("settings-update-dot").hidden = !(hasApp || hasTools);
  byId("sidebar-update-dot").hidden = !hasApp;
  byId("sidebar-engine-dot").hidden = !hasTools;
}

function renderUpdateBanners() {
  const container = byId("update-banners");
  const appBanner = byId("app-update-banner");
  const toolsBanner = byId("tools-update-banner");
  if (!container || !appBanner || !toolsBanner) return;

  const showApp = !settingsOpen
    && updateInfo?.updateAvailable === true
    && (installingUpdate || dismissedAppUpdateVersion !== updateInfo.latestVersion);
  appBanner.hidden = !showApp;
  if (showApp) {
    byId("app-update-banner-title").textContent = `IntClip v${updateInfo.latestVersion} is available`;
    if (!installingUpdate) {
      const sizeNote = updateInfo.assetSize ? ` · ${formatSize(updateInfo.assetSize)}` : "";
      byId("app-update-banner-desc").textContent = `Current v${updateInfo.currentVersion || "0.4.0-rc.1"}${sizeNote}`;
    }
    byId("app-update-banner-notes").hidden = !updateInfo.releaseUrl;
    const actionBtn = byId("app-update-banner-action");
    actionBtn.disabled = installingUpdate;
    actionBtn.textContent = installingUpdate
      ? "Updating…"
      : (updateInfo.assetUrl && updateInfo.assetName ? "Update now" : "View release");
    byId("app-update-banner-dismiss").hidden = installingUpdate;
  }

  const toolsBusy = updatingToolsFromBanner || installingYtdlp || installingFfmpeg;
  const showTools = !settingsOpen
    && (hasAvailableToolUpdates() || updatingToolsFromBanner)
    && (toolsBusy || dismissedToolsUpdateKey !== toolsUpdateSignature());
  toolsBanner.hidden = !showTools;
  if (showTools) {
    const yt = toolsUpdateInfo?.ytdlp;
    const ff = toolsUpdateInfo?.ffmpeg;
    const ytUp = yt?.updateAvailable === true;
    const ffUp = ff?.updateAvailable === true;
    const names = [];
    const details = [];
    if (ytUp) {
      names.push("yt-dlp");
      details.push(`yt-dlp ${yt.currentVersion} → ${yt.latestVersion}`);
    }
    if (ffUp) {
      names.push("FFmpeg");
      details.push(`FFmpeg ${ff.currentVersion} → ${ff.latestVersion}`);
    }
    byId("tools-update-banner-title").textContent = names.length > 1
      ? "Media tools updates available (yt-dlp & FFmpeg)"
      : `${names[0] || "Media tools"} update available`;
    if (!toolsBusy) {
      byId("tools-update-banner-desc").textContent = details.join(" · ");
    }
    const actionBtn = byId("tools-update-banner-action");
    actionBtn.disabled = toolsBusy;
    actionBtn.textContent = toolsBusy
      ? "Updating…"
      : (ytUp && ffUp ? "Update all" : (ytUp ? "Update yt-dlp" : "Update FFmpeg"));
    byId("tools-update-banner-dismiss").hidden = toolsBusy;
  }

  container.hidden = appBanner.hidden && toolsBanner.hidden;
}

async function checkMediaToolsUpdates(silent = false, options = {}) {
  if (checkingToolsUpdate) return;
  checkingToolsUpdate = true;
  const force = options.force ?? !silent;
  const btn = byId("setting-check-tools-update");
  const feedback = byId("setting-tools-update-feedback");
  if (btn) {
    btn.disabled = true;
    btn.textContent = "Checking…";
  }
  if (!silent && feedback) {
    feedback.classList.remove("ok", "error");
    feedback.hidden = true;
  }
  try {
    const info = await invoke("check_media_tools_updates", {
      force,
      useProxy: settings.defaultRoute === "proxy"
    });
    toolsUpdateInfo = info;
    syncUpdateDots();
    syncSettingsUI();
    renderUpdateBanners();
    if (options.allowAutoUpdate && desktopPrefs.autoUpdateYtdlp) {
      await maybeAutoUpdateYtdlp();
    }
    if (!silent && feedback) {
      const updates = [];
      if (info?.ytdlp?.updateAvailable) {
        updates.push(`yt-dlp ${info.ytdlp.currentVersion} → ${info.ytdlp.latestVersion}`);
      }
      if (info?.ffmpeg?.updateAvailable) {
        updates.push(`FFmpeg ${info.ffmpeg.currentVersion} → ${info.ffmpeg.latestVersion}`);
      }
      if (updates.length) {
        feedback.classList.remove("error");
        feedback.classList.add("ok");
        feedback.textContent = `Updates available: ${updates.join(", ")}.`;
        feedback.hidden = false;
      } else {
        const errors = [info?.ytdlp?.error, info?.ffmpeg?.error].filter(Boolean);
        if (errors.length) {
          feedback.classList.remove("ok");
          feedback.classList.add("error");
          feedback.textContent = errors.join(" · ");
          feedback.hidden = false;
        } else {
          feedback.classList.remove("error");
          feedback.classList.add("ok");
          feedback.textContent = "Installed media tools are up to date.";
          feedback.hidden = false;
        }
      }
    }
  } catch (error) {
    if (!silent && feedback) {
      feedback.classList.remove("ok");
      feedback.classList.add("error");
      feedback.textContent = String(error);
      feedback.hidden = false;
    }
  } finally {
    checkingToolsUpdate = false;
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Check updates";
    }
  }
}

async function updateToolsFromBanner() {
  if (updatingToolsFromBanner || installingYtdlp || installingFfmpeg) return;
  updatingToolsFromBanner = true;
  renderUpdateBanners();
  try {
    if (toolsUpdateInfo?.ytdlp?.updateAvailable) {
      await installYtdlp("banner");
    }
    if (toolsUpdateInfo?.ffmpeg?.updateAvailable) {
      await installFfmpeg("banner");
    }
  } finally {
    updatingToolsFromBanner = false;
    syncUpdateDots();
    syncSettingsUI();
    renderUpdateBanners();
  }
}

async function checkAppUpdate(silent = false) {
  if (checkingUpdate || installingUpdate) return;
  checkingUpdate = true;
  const checkBtn = byId("setting-check-update");
  const installBtn = byId("setting-install-update");
  const notesBtn = byId("setting-release-notes");
  const feedback = byId("setting-update-feedback");
  const statusPill = byId("setting-update-status");
  checkBtn.disabled = true;
  checkBtn.textContent = "Checking…";
  if (!silent) {
    feedback.classList.remove("ok", "error");
    feedback.hidden = true;
    setDiagPill(statusPill, "Checking…", null);
  }
  try {
    const info = await invoke("check_app_update", {
      useProxy: settings.defaultRoute === "proxy"
    });
    updateInfo = info;
    if (info?.currentVersion) {
      byId("setting-app-version").textContent = `v${info.currentVersion}`;
    }
    notesBtn.hidden = !info?.releaseUrl;
    if (info?.noReleaseYet) {
      syncUpdateDots();
      installBtn.hidden = true;
      setDiagPill(statusPill, "No releases yet", null);
      if (!silent) {
        feedback.classList.remove("ok", "error");
        feedback.textContent = "No published GitHub releases found yet.";
        feedback.hidden = false;
      }
    } else if (info?.updateAvailable) {
      syncUpdateDots();
      setDiagPill(statusPill, `v${info.latestVersion} available`, "warn");
      if (info.assetUrl && info.assetName) {
        installBtn.hidden = false;
        installBtn.disabled = false;
        installBtn.textContent = `Update to v${info.latestVersion}`;
      } else {
        installBtn.hidden = true;
      }
      feedback.classList.remove("error");
      feedback.classList.add("ok");
      feedback.textContent = `IntClip v${info.latestVersion} is ready to download${info.assetSize ? ` (${formatSize(info.assetSize)})` : ""}.`;
      feedback.hidden = false;
    } else {
      syncUpdateDots();
      installBtn.hidden = true;
      setDiagPill(statusPill, "Up to date", "ok");
      if (!silent) {
        feedback.classList.remove("error");
        feedback.classList.add("ok");
        feedback.textContent = `You are running the latest version (v${info.currentVersion || "0.4.0-rc.1"}).`;
        feedback.hidden = false;
      }
    }
    renderUpdateBanners();
  } catch (error) {
    if (!silent) {
      setDiagPill(statusPill, "Check failed", "warn");
      feedback.classList.remove("ok");
      feedback.classList.add("error");
      feedback.textContent = String(error);
      feedback.hidden = false;
    }
  } finally {
    checkingUpdate = false;
    checkBtn.disabled = false;
    checkBtn.textContent = "Check for updates";
  }
}

async function installAppUpdate() {
  if (installingUpdate || !updateInfo?.assetUrl || !updateInfo?.assetName) return;
  installingUpdate = true;
  renderUpdateBanners();
  const checkBtn = byId("setting-check-update");
  const installBtn = byId("setting-install-update");
  const feedback = byId("setting-update-feedback");
  const progressBox = byId("setting-update-progress-box");
  checkBtn.disabled = true;
  installBtn.disabled = true;
  installBtn.textContent = "Downloading…";
  feedback.classList.remove("ok", "error");
  feedback.hidden = true;
  byId("setting-update-progress").value = 0;
  byId("setting-update-pct").textContent = "0%";
  byId("setting-update-stats").textContent = "Connecting to GitHub releases…";
  progressBox.hidden = false;
  try {
    await invoke("install_app_update", {
      assetUrl: updateInfo.assetUrl,
      assetName: updateInfo.assetName,
      useProxy: settings.defaultRoute === "proxy"
    });
    feedback.classList.add("ok");
    feedback.textContent = "Update downloaded. IntClip will restart to finish installing…";
    feedback.hidden = false;
    if (!byId("app-update-banner").hidden) {
      byId("app-update-banner-desc").textContent = "Update downloaded. IntClip will restart to finish installing…";
    }
  } catch (error) {
    installingUpdate = false;
    progressBox.hidden = true;
    checkBtn.disabled = false;
    installBtn.disabled = false;
    installBtn.textContent = `Update to v${updateInfo.latestVersion}`;
    feedback.classList.add("error");
    feedback.textContent = String(error);
    feedback.hidden = false;
    renderUpdateBanners();
  }
}

async function saveProxyUrlSetting(clear = false) {
  if (!online) return;
  const raw = clear ? null : byId("setting-proxy-url").value.trim();
  const saveBtn = byId("setting-proxy-save");
  const clearBtn = byId("setting-proxy-clear");
  saveBtn.disabled = true;
  clearBtn.disabled = true;
  try {
    const res = await call("POST", "/settings", { proxyUrl: raw || null });
    applyEngineSettingsSnapshot(res);
    await refreshHealth().catch(() => null);
    syncSettingsUI();
    updateAddRouteHint();
    updateBatchRouteHint();
    updatePlaylistRouteHint();
    setProxyFeedback(clear ? "Proxy endpoint cleared." : "Proxy endpoint saved.", "ok");
  } catch (error) {
    syncSettingsUI();
    setProxyFeedback(String(error), "error");
  }
}

async function saveProxyAuthCredentials() {
  const username = byId("setting-proxy-user").value.trim();
  const password = byId("setting-proxy-pass").value;
  if (!username || !password) {
    setProxyFeedback("Enter both proxy username and password.", "error");
    return;
  }
  const btn = byId("setting-proxy-auth-save");
  btn.disabled = true;
  try {
    const res = await invoke("save_proxy_credentials", { username, password });
    proxyAuthHasCreds = res?.hasCredentials === true;
    proxyAuthUsername = typeof res?.username === "string" ? res.username : username;
    byId("setting-proxy-pass").value = "";
    syncSettingsUI();
    setProxyFeedback("Proxy credentials saved in Windows Credential Manager.", "ok");
  } catch (error) {
    syncSettingsUI();
    setProxyFeedback(String(error), "error");
  }
}

async function clearProxyAuthCredentials() {
  const btn = byId("setting-proxy-auth-clear");
  btn.disabled = true;
  try {
    await invoke("clear_proxy_credentials");
    proxyAuthHasCreds = false;
    proxyAuthUsername = "";
    byId("setting-proxy-user").value = "";
    byId("setting-proxy-pass").value = "";
    syncSettingsUI();
    setProxyFeedback("Proxy credentials cleared from Windows Credential Manager.", "ok");
  } catch (error) {
    syncSettingsUI();
    setProxyFeedback(String(error), "error");
  }
}

async function testProxyConnection() {
  const resultEl = byId("setting-proxy-test-result");
  const btn = byId("setting-test-proxy");
  if (!online) {
    resultEl.textContent = "Engine offline";
    return;
  }
  btn.disabled = true;
  resultEl.textContent = "Testing proxy…";
  setProxyFeedback("");
  try {
    const data = await call("GET", "/ip-check?proxy=1");
    resultEl.textContent = `Egress IP: ${data.egressIp} (${data.route})`;
    setProxyFeedback("Proxy connection succeeded.", "ok");
  } catch (error) {
    resultEl.textContent = "Proxy check failed";
    setProxyFeedback(String(error), "error");
  } finally {
    btn.disabled = false;
  }
}

byId("setting-check-ip").addEventListener("click", checkEngineIp);
byId("setting-proxy-save").addEventListener("click", () => saveProxyUrlSetting(false));
byId("setting-proxy-clear").addEventListener("click", () => saveProxyUrlSetting(true));
byId("setting-proxy-url").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    saveProxyUrlSetting(false);
  }
});
byId("setting-proxy-auth-save").addEventListener("click", saveProxyAuthCredentials);
byId("setting-proxy-auth-clear").addEventListener("click", clearProxyAuthCredentials);
byId("setting-test-proxy").addEventListener("click", testProxyConnection);
byId("setting-check-update").addEventListener("click", () => checkAppUpdate(false));
byId("setting-install-update").addEventListener("click", installAppUpdate);
byId("setting-release-notes").addEventListener("click", () => {
  if (updateInfo?.releaseUrl) {
    invoke("open_external_url", { url: updateInfo.releaseUrl }).catch(message);
  }
});
byId("setting-auto-check-updates").addEventListener("change", event => {
  settings.autoCheckUpdates = event.target.checked;
  saveSettings();
});
byId("setting-install-ffmpeg").addEventListener("click", () => installFfmpeg("settings"));
byId("setting-install-ytdlp").addEventListener("click", () => installYtdlp("settings"));
byId("setting-check-tools-update").addEventListener("click", () => checkMediaToolsUpdates(false, { force: true }));
byId("setting-auto-update-ytdlp").addEventListener("change", async event => {
  const enabled = event.target.checked;
  await updateDesktopPrefs(
    { autoUpdateYtdlp: enabled },
    enabled ? "Auto-update for managed yt-dlp enabled." : "Auto-update for yt-dlp disabled."
  );
  if (enabled) {
    if (toolsUpdateInfo?.ytdlp) {
      await maybeAutoUpdateYtdlp();
    } else {
      await checkMediaToolsUpdates(true, { force: false, allowAutoUpdate: true });
    }
  }
});
byId("app-update-banner-action").addEventListener("click", () => {
  if (updateInfo?.assetUrl && updateInfo?.assetName) {
    installAppUpdate();
  } else if (updateInfo?.releaseUrl) {
    invoke("open_external_url", { url: updateInfo.releaseUrl }).catch(message);
  }
});
byId("app-update-banner-notes").addEventListener("click", () => {
  if (updateInfo?.releaseUrl) {
    invoke("open_external_url", { url: updateInfo.releaseUrl }).catch(message);
  }
});
byId("app-update-banner-dismiss").addEventListener("click", () => {
  dismissedAppUpdateVersion = updateInfo?.latestVersion || "__dismissed__";
  renderUpdateBanners();
});
byId("tools-update-banner-action").addEventListener("click", updateToolsFromBanner);
byId("tools-update-banner-settings").addEventListener("click", () => {
  activeSettingsTab = "engine";
  openSettingsView();
});
byId("tools-update-banner-dismiss").addEventListener("click", () => {
  dismissedToolsUpdateKey = toolsUpdateSignature();
  renderUpdateBanners();
});
byId("onboarding-tools-close").addEventListener("click", () => {
  if (!installingFfmpeg && !installingYtdlp && !hasMissingRequiredTools()) {
    const dialog = byId("tools-onboarding-dialog");
    if (dialog.open) dialog.close();
  }
});
byId("onboarding-tools-recheck").addEventListener("click", recheckMediaTools);
byId("onboarding-ffmpeg-install").addEventListener("click", () => installFfmpeg("onboarding"));
byId("onboarding-ytdlp-install").addEventListener("click", () => installYtdlp("onboarding"));
byId("onboarding-tools-action").addEventListener("click", installAllMissingTools);
byId("tools-onboarding-dialog").addEventListener("cancel", event => {
  if (installingFfmpeg || installingYtdlp || hasMissingRequiredTools()) {
    event.preventDefault();
  }
});
byId("settings-reset").addEventListener("click", async () => {
  settings = { ...DEFAULT_SETTINGS };
  saveSettings();
  saveFilters();
  byId("setting-ip").textContent = "Not checked";
  setDirFeedback("");
  setQueueFeedback("");
  setTemplateFeedback("");
  setPartialFeedback("");
  setGroupSubfolderFeedback("");
  setDesktopPrefsFeedback("");
  try {
    const res = await invoke("set_desktop_prefs", {
      minimizeToTray: false,
      notificationsEnabled: true,
      autoUpdateYtdlp: false,
      startWithWindows: false
    });
    applyDesktopPrefsSnapshot(res);
  } catch (error) {
    setDesktopPrefsFeedback(String(error), "error");
  }
  if (online) {
    try {
      const res = await call("POST", "/settings", {
        outputDir: null,
        maxConcurrentJobs: 2,
        speedLimitKBps: 0,
        filenameTemplate: "{title}",
        groupSubfolders: true
      });
      applyEngineSettingsSnapshot(res);
    } catch (error) {
      setDirFeedback(String(error), "error");
    }
  }
  syncSettingsUI();
  syncViewModeUI();
  renderJobs();
});
byId("add-open").addEventListener("click", openAddDialog);
byId("add-mode-single").addEventListener("click", () => setAddMode("single"));
byId("add-mode-batch").addEventListener("click", () => setAddMode("batch"));
byId("add-mode-playlist").addEventListener("click", () => setAddMode("playlist"));
byId("add-playlist-fetch-form").addEventListener("submit", event => {
  event.preventDefault();
  fetchPlaylistEntries(false);
});
byId("add-playlist-toggle-picker").addEventListener("click", () => {
  setPlaylistPickerOpen(!playlistPickerOpen);
});
byId("add-playlist-filter").addEventListener("input", renderPlaylistEntries);
byId("add-playlist-select-all").addEventListener("click", () => {
  for (const entry of getTitleFilteredPlaylistEntries()) playlistSelected.add(entry.url);
  byId("add-playlist-range-error").hidden = true;
  renderPlaylistEntries();
});
byId("add-playlist-select-none").addEventListener("click", () => {
  for (const entry of getTitleFilteredPlaylistEntries()) playlistSelected.delete(entry.url);
  byId("add-playlist-range-error").hidden = true;
  renderPlaylistEntries();
});
byId("add-playlist-only-selected").addEventListener("click", () => {
  playlistOnlySelected = !playlistOnlySelected;
  renderPlaylistEntries();
});
byId("add-playlist-apply-range").addEventListener("click", applyPlaylistRangeSelection);
byId("add-playlist-range").addEventListener("input", () => {
  byId("add-playlist-range-error").hidden = true;
});
byId("add-playlist-range").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    applyPlaylistRangeSelection();
  }
});
byId("add-playlist-load-more").addEventListener("click", () => fetchPlaylistEntries(true));
byId("add-playlist-preset").addEventListener("change", updatePlaylistSummary);
byId("add-playlist-sub-mode").addEventListener("change", updatePlaylistSummary);
byId("add-playlist-sub-langs").addEventListener("input", updatePlaylistSummary);
byId("add-playlist-route").addEventListener("change", updatePlaylistRouteHint);
byId("add-batch-urls").addEventListener("input", () => {
  byId("add-error").hidden = true;
  updateBatchSummary();
});
byId("add-batch-route").addEventListener("change", updateBatchRouteHint);
byId("add-close").addEventListener("click", () => byId("add-dialog").close());
byId("add-cancel").addEventListener("click", () => byId("add-dialog").close());
byId("add-dialog").addEventListener("close", resetAddDialog);
byId("add-fetch-form").addEventListener("submit", event => {
  event.preventDefault();
  fetchStreamInfo();
});
byId("add-url").addEventListener("input", () => {
  if (addStream && byId("add-url").value.trim() !== addStream.url) {
    addFetchSeq++;
    addStream = null;
    byId("add-preview").hidden = true;
    byId("add-start").disabled = true;
  }
  byId("add-error").hidden = true;
});
byId("add-name").addEventListener("input", () => { addNameEdited = true; });
byId("add-route").addEventListener("change", () => {
  updateAddRouteHint();
  if (byId("add-url").value.trim() && (addStream || !byId("add-error").hidden)) {
    fetchStreamInfo();
  }
});
byId("add-clip-start").addEventListener("input", () => {
  byId("add-error").hidden = true;
  evaluateAddClipState();
});
byId("add-clip-end").addEventListener("input", () => {
  byId("add-error").hidden = true;
  evaluateAddClipState();
});
byId("add-clip-accurate").addEventListener("change", evaluateAddClipState);
byId("add-clip-reset").addEventListener("click", () => {
  byId("add-clip-start").value = "";
  byId("add-clip-end").value = "";
  byId("add-clip-accurate").checked = false;
  byId("add-error").hidden = true;
  evaluateAddClipState();
  evaluateAddSubtitleState();
});
byId("add-quality").addEventListener("change", () => {
  evaluateAddSubtitleState();
  evaluateAddAudioState();
});
byId("add-audio-list").addEventListener("change", () => {
  evaluateAddAudioState();
});
byId("add-sub-mode").addEventListener("change", () => {
  const mode = byId("add-sub-mode").value;
  if (mode !== "none" && !getSelectedSubtitleLanguages().length) {
    const boxes = [...document.querySelectorAll("#add-sub-langs input[type=checkbox]")];
    const def = boxes.find(cb => cb.dataset.default === "true") || boxes[0];
    if (def) def.checked = true;
  }
  byId("add-error").hidden = true;
  evaluateAddSubtitleState();
});
byId("add-sub-langs").addEventListener("change", () => {
  byId("add-error").hidden = true;
  evaluateAddSubtitleState();
});
byId("add-sub-clear").addEventListener("click", () => {
  document.querySelectorAll("#add-sub-langs input[type=checkbox]").forEach(cb => { cb.checked = false; });
  byId("add-sub-mode").value = "none";
  byId("add-error").hidden = true;
  evaluateAddSubtitleState();
});
byId("add-start").addEventListener("click", submitAddDownload);
byId("add-single-group-input").addEventListener("input", () => syncAddGroupInput("single"));
byId("add-batch-group-input").addEventListener("input", () => syncAddGroupInput("batch"));
function initAddOutputDirPicker(mode) {
  const input = byId(`add-${mode}-output-dir`);
  const browseBtn = byId(`add-${mode}-output-browse`);
  const clearBtn = byId(`add-${mode}-output-clear`);
  if (!input) return;
  const syncClear = () => {
    if (clearBtn) clearBtn.hidden = !input.value.trim();
  };
  input.addEventListener("input", syncClear);
  if (browseBtn) {
    browseBtn.addEventListener("click", async () => {
      try {
        const chosen = await invoke("pick_download_folder", {
          initialDir: input.value.trim() || downloadDir || null
        });
        if (typeof chosen === "string" && chosen.trim()) {
          input.value = chosen.trim();
          syncClear();
        }
      } catch (error) {
        byId("add-error").textContent = String(error);
        byId("add-error").hidden = false;
      }
    });
  }
  if (clearBtn) {
    clearBtn.addEventListener("click", () => {
      input.value = "";
      syncClear();
    });
  }
}
initAddOutputDirPicker("single");
initAddOutputDirPicker("batch");
initAddOutputDirPicker("playlist");
byId("view-mode-toggle").addEventListener("click", () => {
  settings.viewMode = settings.viewMode === "flat" ? "grouped" : "flat";
  saveSettings();
  renderJobs();
});
byId("toggle-collapse-all").addEventListener("click", () => {
  const allCollapsed = byId("toggle-collapse-all").dataset.allCollapsed === "true";
  for (const [gid] of groupRows) {
    if (allCollapsed) collapsedGroups.delete(gid);
    else collapsedGroups.add(gid);
  }
  saveCollapsedGroups();
  renderJobs();
});
byId("jobs").addEventListener("dragstart", event => event.preventDefault());

function activatePointerDrag() {
  if (!pointerDrag) return;
  const ids = (checkedIds.has(pointerDrag.jobId) && checkedIds.size > 1)
    ? [...checkedIds]
    : [pointerDrag.jobId];
  const hasVisibleGroup = [...groupRows.values()].some(g => !g.hidden);
  const anyGrouped = ids.some(dragId => Boolean(jobs.find(j => j.id === dragId)?.groupId));
  const allDraggedQueued = ids.every(dragId => jobs.find(j => j.id === dragId)?.status === "queued");
  const hasOtherVisibleQueued = allDraggedQueued && [...rows.entries()].some(
    ([rowId, r]) => !r.hidden && !ids.includes(rowId) && jobs.find(j => j.id === rowId)?.status === "queued"
  );
  const hasOtherVisibleUngrouped = [...rows.entries()].some(
    ([rowId, r]) => !r.hidden && !ids.includes(rowId) && !jobs.find(j => j.id === rowId)?.groupId
  );
  if (!hasVisibleGroup && !anyGrouped && !hasOtherVisibleUngrouped && !hasOtherVisibleQueued) {
    pointerDrag = null;
    return;
  }

  pointerDrag.active = true;
  draggingJobIds = ids;
  hideTooltip(true);
  window.getSelection?.()?.removeAllRanges?.();
  document.body.classList.add("is-dragging-jobs");
  for (const dragId of ids) {
    rows.get(dragId)?.classList.add("dragging");
  }
  const dropZone = byId("ungroup-drop-zone");
  if (dropZone) dropZone.hidden = !anyGrouped;

  const labelEl = byId("drag-ghost-label");
  const badgeEl = byId("drag-ghost-badge");
  const ghostEl = byId("drag-ghost");
  if (labelEl) {
    if (ids.length === 1) {
      const job = jobs.find(j => j.id === ids[0]);
      labelEl.textContent = job?.fileName || "Download";
    } else {
      labelEl.textContent = `${ids.length} downloads`;
    }
  }
  if (badgeEl) {
    badgeEl.textContent = "";
    badgeEl.hidden = true;
  }
  if (ghostEl) {
    ghostEl.classList.remove("is-ungroup", "is-create");
    ghostEl.hidden = false;
  }
  tickPointerDragAutoScroll();
}

function updatePointerDragPosition(clientX, clientY) {
  if (!pointerDrag?.active) return;
  pointerDrag.clientX = clientX;
  pointerDrag.clientY = clientY;

  const ghost = byId("drag-ghost");
  if (ghost) {
    const gx = Math.min(window.innerWidth - 180, Math.max(8, clientX + 14));
    const gy = Math.min(window.innerHeight - 44, Math.max(8, clientY + 14));
    ghost.style.transform = `translate3d(${gx}px, ${gy}px, 0)`;
  }

  let targetGroupId = null;
  let targetJobId = null;
  let targetUngroup = false;
  let targetReorder = null;
  const anyGrouped = draggingJobIds.some(dragId => Boolean(jobs.find(j => j.id === dragId)?.groupId));
  const allDraggedQueued = draggingJobIds.every(dragId => jobs.find(j => j.id === dragId)?.status === "queued");
  const firstDraggedJob = jobs.find(j => j.id === draggingJobIds[0]);
  const stack = document.elementsFromPoint(clientX, clientY);
  for (const el of stack) {
    if (el.id === "ungroup-drop-zone" && !el.hidden && anyGrouped) {
      targetUngroup = true;
      break;
    }
    const gRow = el.closest?.(".group-row");
    if (gRow && !gRow.hidden && gRow.dataset.groupId) {
      targetGroupId = gRow.dataset.groupId;
      break;
    }
    const jRow = el.closest?.(".job-row");
    if (jRow && !jRow.hidden && jRow.dataset.id) {
      const hitJob = jobs.find(j => j.id === jRow.dataset.id);
      if (allDraggedQueued && hitJob?.status === "queued" && !draggingJobIds.includes(hitJob.id)) {
        const jRect = jRow.getBoundingClientRect();
        const relY = (clientY - jRect.top) / Math.max(1, jRect.height);
        const sameGroupOrFlat = settings.viewMode === "flat"
          || (hitJob.groupId || "") === (firstDraggedJob?.groupId || "");
        if (sameGroupOrFlat || (!hitJob.groupId && (relY < 0.28 || relY > 0.72))) {
          const position = relY < 0.5 ? "before" : "after";
          const current = currentQueuedOrder();
          const rest = current.filter(id => !draggingJobIds.includes(id));
          const targetIdx = rest.indexOf(hitJob.id);
          const previewPos = targetIdx >= 0
            ? (position === "after" ? targetIdx + 2 : targetIdx + 1)
            : 1;
          targetReorder = { jobId: hitJob.id, position, previewPos };
          break;
        }
      }
      if (hitJob?.groupId) {
        targetGroupId = hitJob.groupId;
        break;
      }
      if (!draggingJobIds.includes(jRow.dataset.id)) {
        targetJobId = jRow.dataset.id;
        break;
      }
    }
  }

  if (targetGroupId) {
    const wouldMove = draggingJobIds.some(dragId => jobs.find(j => j.id === dragId)?.groupId !== targetGroupId);
    if (!wouldMove) targetGroupId = null;
  }

  pointerDrag.targetGroupId = targetGroupId;
  pointerDrag.targetJobId = targetJobId;
  pointerDrag.targetUngroup = targetUngroup;
  pointerDrag.targetReorder = targetReorder;

  for (const [, r] of rows) r.classList.remove("drop-target", "drop-before", "drop-after");
  for (const [, gRow] of groupRows) gRow.classList.remove("drop-target");
  const dropZone = byId("ungroup-drop-zone");
  if (dropZone) dropZone.classList.remove("drop-target");

  if (targetReorder) {
    rows.get(targetReorder.jobId)?.classList.add(
      targetReorder.position === "before" ? "drop-before" : "drop-after"
    );
  } else if (targetGroupId) {
    groupRows.get(targetGroupId)?.classList.add("drop-target");
  } else if (targetJobId) {
    rows.get(targetJobId)?.classList.add("drop-target");
  } else if (targetUngroup && dropZone) {
    dropZone.classList.add("drop-target");
  }

  const badgeEl = byId("drag-ghost-badge");
  if (ghost && badgeEl) {
    if (targetReorder) {
      badgeEl.textContent = targetReorder.previewPos === 1
        ? "Next in queue"
        : `Queue #${targetReorder.previewPos}`;
      badgeEl.hidden = false;
      ghost.classList.remove("is-ungroup", "is-create");
    } else if (targetGroupId) {
      const title = groupRows.get(targetGroupId)?.dataset.groupTitle || "Group";
      badgeEl.textContent = `+ ${title}`;
      badgeEl.hidden = false;
      ghost.classList.remove("is-ungroup", "is-create");
    } else if (targetJobId) {
      badgeEl.textContent = `+ New group (${draggingJobIds.length + 1})`;
      badgeEl.hidden = false;
      ghost.classList.add("is-create");
      ghost.classList.remove("is-ungroup");
    } else if (targetUngroup) {
      badgeEl.textContent = "Ungroup";
      badgeEl.hidden = false;
      ghost.classList.add("is-ungroup");
      ghost.classList.remove("is-create");
    } else {
      badgeEl.hidden = true;
      ghost.classList.remove("is-ungroup", "is-create");
    }
  }
}

function tickPointerDragAutoScroll() {
  if (!pointerDrag?.active) return;
  const view = byId("downloads-view");
  if (view) {
    const rect = view.getBoundingClientRect();
    const edge = 44;
    let delta = 0;
    if (pointerDrag.clientY < rect.top + edge) {
      delta = -Math.ceil(((rect.top + edge - pointerDrag.clientY) / edge) * 14);
    } else if (pointerDrag.clientY > rect.bottom - edge) {
      delta = Math.ceil(((pointerDrag.clientY - (rect.bottom - edge)) / edge) * 14);
    }
    if (delta !== 0) {
      const prev = view.scrollTop;
      view.scrollTop += delta;
      if (view.scrollTop !== prev) {
        updatePointerDragPosition(pointerDrag.clientX, pointerDrag.clientY);
      }
    }
  }
  pointerDrag.scrollRaf = requestAnimationFrame(tickPointerDragAutoScroll);
}

async function finishPointerDrag(commit) {
  if (!pointerDrag) return;
  const { active, targetGroupId, targetJobId, targetUngroup, targetReorder, scrollRaf } = pointerDrag;
  const ids = [...draggingJobIds];
  if (scrollRaf) cancelAnimationFrame(scrollRaf);
  pointerDrag = null;
  draggingJobIds = [];

  document.body.classList.remove("is-dragging-jobs");
  for (const [, r] of rows) r.classList.remove("dragging", "drop-target", "drop-before", "drop-after");
  for (const [, g] of groupRows) g.classList.remove("drop-target");
  const dropZone = byId("ungroup-drop-zone");
  if (dropZone) {
    dropZone.hidden = true;
    dropZone.classList.remove("drop-target");
  }
  const ghost = byId("drag-ghost");
  if (ghost) {
    ghost.hidden = true;
    ghost.classList.remove("is-ungroup", "is-create");
  }

  if (!active) return;
  suppressClickAfterDragUntil = Date.now() + 250;

  if (commit && targetReorder) {
    await reorderQueueRelative(ids, targetReorder.jobId, targetReorder.position);
  } else if (commit && targetGroupId) {
    const toMove = ids.filter(dragId => jobs.find(j => j.id === dragId)?.groupId !== targetGroupId);
    if (toMove.length) {
      await assignJobsToGroup(toMove, { groupId: targetGroupId });
    }
  } else if (commit && targetJobId) {
    const combinedIds = [...new Set([...ids, targetJobId])];
    openGroupPicker(combinedIds);
  } else if (commit && targetUngroup) {
    const groupedIds = ids.filter(id => Boolean(jobs.find(j => j.id === id)?.groupId));
    if (groupedIds.length) {
      await ungroupTarget({ jobIds: groupedIds });
      message(`Removed ${groupedIds.length} download${groupedIds.length === 1 ? "" : "s"} from group.`, "ok");
    }
  }
}

window.addEventListener("click", event => {
  if (event.target?.closest?.("#group-dialog")) return;
  if (Date.now() < suppressClickAfterDragUntil) {
    event.preventDefault();
    event.stopPropagation();
  }
}, true);

window.addEventListener("pointermove", event => {
  if (!pointerDrag) return;
  if ((event.buttons & 1) === 0) {
    finishPointerDrag(false);
    return;
  }
  pointerDrag.clientX = event.clientX;
  pointerDrag.clientY = event.clientY;
  if (!pointerDrag.active) {
    if (Math.hypot(event.clientX - pointerDrag.startX, event.clientY - pointerDrag.startY) < 6) return;
    activatePointerDrag();
  }
  if (pointerDrag?.active) {
    updatePointerDragPosition(event.clientX, event.clientY);
  }
});

window.addEventListener("pointerup", event => {
  if (!pointerDrag) return;
  if (pointerDrag.active) {
    updatePointerDragPosition(event.clientX, event.clientY);
    finishPointerDrag(true);
  } else {
    pointerDrag = null;
  }
});

window.addEventListener("pointercancel", () => {
  if (pointerDrag) finishPointerDrag(false);
});
byId("detail-group-btn").addEventListener("click", () => {
  if (selectedId) openGroupPicker([selectedId]);
});
byId("bulk-group").addEventListener("click", () => {
  if (!checkedIds.size) return;
  openGroupPicker([...checkedIds]);
});
byId("bulk-ungroup").addEventListener("click", async () => {
  const ids = [...checkedIds].filter(id => jobs.find(j => j.id === id)?.groupId);
  if (!ids.length) return;
  await ungroupTarget({ jobIds: ids });
});
byId("group-dialog-input").addEventListener("input", () => {
  byId("group-dialog-error").hidden = true;
  renderGroupPickerList();
});
byId("group-dialog-ungroup").addEventListener("click", async () => {
  const ids = groupDialogState?.jobIds || [];
  if (!ids.length) return;
  byId("group-dialog").close();
  await ungroupTarget({ jobIds: ids });
});
byId("group-dialog-cancel").addEventListener("click", () => byId("group-dialog").close());
byId("group-dialog").addEventListener("close", () => { groupDialogState = null; });
byId("group-dialog-confirm").addEventListener("click", async () => {
  if (!groupDialogState || !online) return;
  const ids = groupDialogState.jobIds || [];
  const query = byId("group-dialog-input").value.trim();
  const moveFiles = byId("group-dialog-move-files")?.checked === true;
  const groups = getExistingGroups();
  const exactMatch = groups.find(g => g.groupTitle.toLowerCase() === query.toLowerCase());
  const filtered = query
    ? groups.filter(g => g.groupTitle.toLowerCase().includes(query.toLowerCase()))
    : groups;

  if (exactMatch) {
    byId("group-dialog").close();
    await assignJobsToGroup(ids, { groupId: exactMatch.groupId, moveFiles });
    return;
  }
  if (query) {
    byId("group-dialog").close();
    await assignJobsToGroup(ids, { groupTitle: query, groupSource: "manual", moveFiles });
    return;
  }
  if (filtered.length === 1) {
    byId("group-dialog").close();
    await assignJobsToGroup(ids, { groupId: filtered[0].groupId, moveFiles });
    return;
  }
  const errEl = byId("group-dialog-error");
  errEl.textContent = "Type a group name or click an existing group.";
  errEl.hidden = false;
});
byId("group-dialog-input").addEventListener("keydown", event => {
  if (event.key === "Enter") {
    event.preventDefault();
    byId("group-dialog-confirm").click();
  }
});
byId("duplicate-cancel").addEventListener("click", () => {
  const resolve = duplicateResolver;
  byId("duplicate-dialog").close();
  if (resolve) resolve("cancel");
});
byId("duplicate-skip").addEventListener("click", () => {
  const resolve = duplicateResolver;
  byId("duplicate-dialog").close();
  if (resolve) resolve("skip");
});
byId("duplicate-anyway").addEventListener("click", () => {
  const resolve = duplicateResolver;
  byId("duplicate-dialog").close();
  if (resolve) resolve("all");
});
byId("duplicate-dialog").addEventListener("cancel", () => {
  if (duplicateResolver) duplicateResolver("cancel");
});
byId("search").addEventListener("input", renderJobs);
byId("status-filter").addEventListener("change", () => {
  saveFilters();
  renderJobs();
});
byId("sort-by").addEventListener("change", () => {
  saveFilters();
  renderJobs();
});
byId("reset-filters").addEventListener("click", () => {
  byId("search").value = "";
  byId("status-filter").value = "all";
  saveFilters();
  renderJobs();
});
byId("select-all").addEventListener("change", event => {
  const checked = event.target.checked;
  for (const id of getVisibleIds()) {
    if (checked) checkedIds.add(id);
    else checkedIds.delete(id);
  }
  lastCheckedId = null;
  syncSelectionUI();
});
byId("bulk-clear").addEventListener("click", () => {
  checkedIds.clear();
  lastCheckedId = null;
  syncSelectionUI();
});
byId("bulk-delete").addEventListener("click", () => {
  openDelete([...checkedIds]);
});
byId("bulk-move-top").addEventListener("click", async () => {
  const targets = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && job.status === "queued")
    .map(job => job.id);
  if (!targets.length) return;
  const btn = byId("bulk-move-top");
  btn.disabled = true;
  try { await moveJobsToTop(targets); }
  finally { btn.disabled = false; }
});
byId("bulk-resume").addEventListener("click", async () => {
  const targets = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && canResume(job));
  if (!targets.length) return;
  const btn = byId("bulk-resume");
  btn.disabled = true;
  const errors = [];
  for (const job of targets) {
    try { await call("POST", `/jobs/${job.id}/resume`, {}); }
    catch (error) { errors.push(String(error)); }
  }
  btn.disabled = false;
  if (errors.length) message(errors[0]);
  await refreshJobs();
});
byId("bulk-pause").addEventListener("click", async () => {
  const targets = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && canPause(job));
  if (!targets.length) return;
  const btn = byId("bulk-pause");
  btn.disabled = true;
  const errors = [];
  for (const job of targets) {
    try { await call("POST", `/jobs/${job.id}/pause`, {}); }
    catch (error) { errors.push(String(error)); }
  }
  btn.disabled = false;
  if (errors.length) message(errors[0]);
  await refreshJobs();
});
byId("bulk-retry").addEventListener("click", async () => {
  const targets = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && canRetry(job));
  if (!targets.length) return;
  const btn = byId("bulk-retry");
  btn.disabled = true;
  const errors = [];
  for (const job of targets) {
    try { await call("POST", `/jobs/${job.id}/retry`, {}); }
    catch (error) { errors.push(String(error)); }
  }
  btn.disabled = false;
  if (errors.length) message(errors[0]);
  await refreshJobs();
});
byId("bulk-cancel").addEventListener("click", async () => {
  const targets = [...checkedIds]
    .map(id => jobs.find(item => item.id === id))
    .filter(job => job && (active(job) || isPaused(job)));
  if (!targets.length) return;
  const btn = byId("bulk-cancel");
  btn.disabled = true;
  const errors = [];
  for (const job of targets) {
    try { await call("POST", `/jobs/${job.id}/cancel`, {}); }
    catch (error) { errors.push(String(error)); }
  }
  btn.disabled = false;
  if (errors.length) message(errors[0]);
  await refreshJobs();
});
byId("delete-dismiss").addEventListener("click", () => byId("delete-dialog").close());
byId("delete-dialog").addEventListener("close", () => { deleteIds = []; });
byId("delete-confirm").addEventListener("click", async () => {
  const ids = [...deleteIds];
  if (!ids.length) return;
  const deleteFile = byId("delete-file").checked;
  byId("delete-confirm").disabled = true;
  const errors = [];
  for (const id of ids) {
    try {
      await invoke("delete_job", { id, deleteFile });
      checkedIds.delete(id);
    } catch (error) {
      errors.push(String(error));
    }
  }
  byId("delete-confirm").disabled = false;
  if (errors.length) {
    byId("delete-error").textContent = errors.length === 1
      ? errors[0]
      : `${errors.length} failed: ${errors[0]}`;
    byId("delete-error").hidden = false;
    await refreshJobs();
  } else {
    byId("delete-dialog").close();
    await refreshJobs();
  }
});

byId("close-details").addEventListener("click", () => selectJob(null));
byId("detail-move-top").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  const btn = byId("detail-move-top");
  btn.disabled = true;
  try { await moveJobToTop(id); }
  finally { btn.disabled = false; }
});
function openExtractAudioDialog(jobId) {
  const job = jobs.find(j => j.id === jobId);
  if (!job) return;
  postprocessJobId = job.id;
  byId("extract-audio-source").textContent = job.fileName || "Download";
  byId("extract-audio-format").value = "m4a";
  byId("extract-audio-name").value = "";
  byId("extract-audio-error").hidden = true;
  byId("extract-audio-confirm").disabled = false;
  byId("extract-audio-confirm").textContent = "Extract";
  byId("extract-audio-dialog").showModal();
  byId("extract-audio-format").focus();
}

function openRetrimDialog(jobId) {
  const job = jobs.find(j => j.id === jobId);
  if (!job) return;
  postprocessJobId = job.id;
  byId("retrim-source").textContent = job.fileName || "Download";
  byId("retrim-format").value = "mp4";
  byId("retrim-start").value = "";
  byId("retrim-end").value = "";
  byId("retrim-accurate").checked = false;
  byId("retrim-name").value = "";
  byId("retrim-error").hidden = true;
  byId("retrim-confirm").disabled = false;
  byId("retrim-confirm").textContent = "Export Clip";
  syncRetrimFormatUI();
  byId("retrim-dialog").showModal();
  byId("retrim-start").focus();
}

function syncRetrimFormatUI() {
  const fmt = byId("retrim-format").value;
  const isAnim = fmt === "gif" || fmt === "webp";
  byId("retrim-accurate-wrap").hidden = isAnim || fmt === "mp3";
  byId("retrim-anim-note").hidden = !isAnim;
}

byId("detail-extract-audio").addEventListener("click", () => {
  if (selectedId) openExtractAudioDialog(selectedId);
});
byId("detail-retrim").addEventListener("click", () => {
  if (selectedId) openRetrimDialog(selectedId);
});
byId("extract-audio-close").addEventListener("click", () => byId("extract-audio-dialog").close());
byId("extract-audio-cancel").addEventListener("click", () => byId("extract-audio-dialog").close());
byId("extract-audio-confirm").addEventListener("click", async () => {
  if (!postprocessJobId || !online) return;
  const btn = byId("extract-audio-confirm");
  const errEl = byId("extract-audio-error");
  btn.disabled = true;
  btn.textContent = "Extracting…";
  errEl.hidden = true;
  try {
    const payload = { format: byId("extract-audio-format").value };
    const name = byId("extract-audio-name").value.trim();
    if (name) payload.outputName = name;
    const created = await call("POST", `/jobs/${postprocessJobId}/extract-audio`, payload);
    byId("extract-audio-dialog").close();
    await refreshJobs();
    if (created?.id) selectJob(created.id);
    message(`Extracted ${created?.fileName || "audio"} locally.`, "ok");
  } catch (error) {
    errEl.textContent = String(error);
    errEl.hidden = false;
    btn.disabled = false;
    btn.textContent = "Extract";
  }
});
byId("retrim-format").addEventListener("change", syncRetrimFormatUI);
byId("retrim-close").addEventListener("click", () => byId("retrim-dialog").close());
byId("retrim-cancel").addEventListener("click", () => byId("retrim-dialog").close());
byId("retrim-confirm").addEventListener("click", async () => {
  if (!postprocessJobId || !online) return;
  const btn = byId("retrim-confirm");
  const errEl = byId("retrim-error");
  const startRaw = byId("retrim-start").value.trim();
  const endRaw = byId("retrim-end").value.trim();
  const startSecs = startRaw ? parseClipTimestamp(startRaw) : null;
  const endSecs = endRaw ? parseClipTimestamp(endRaw) : null;
  if (startRaw && startSecs === null) {
    errEl.textContent = "Invalid Start timestamp. Use SS, MM:SS, or HH:MM:SS.";
    errEl.hidden = false;
    return;
  }
  if (endRaw && endSecs === null) {
    errEl.textContent = "Invalid End timestamp. Use SS, MM:SS, or HH:MM:SS.";
    errEl.hidden = false;
    return;
  }
  btn.disabled = true;
  btn.textContent = "Exporting…";
  errEl.hidden = true;
  try {
    const payload = {
      format: byId("retrim-format").value,
      clipAccurate: byId("retrim-accurate").checked === true
    };
    if (startSecs !== null) payload.clipStartSeconds = startSecs;
    if (endSecs !== null) payload.clipEndSeconds = endSecs;
    const name = byId("retrim-name").value.trim();
    if (name) payload.outputName = name;
    const created = await call("POST", `/jobs/${postprocessJobId}/retrim`, payload);
    byId("retrim-dialog").close();
    await refreshJobs();
    if (created?.id) selectJob(created.id);
    message(`Exported ${created?.fileName || "clip"} locally.`, "ok");
  } catch (error) {
    errEl.textContent = String(error);
    errEl.hidden = false;
    btn.disabled = false;
    btn.textContent = "Export Clip";
  }
});

byId("detail-resume").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  const btn = byId("detail-resume");
  btn.disabled = true;
  try { await resumeJob(id); }
  finally { btn.disabled = false; }
});
byId("detail-pause").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  const btn = byId("detail-pause");
  btn.disabled = true;
  try { await pauseJob(id); }
  finally { btn.disabled = false; }
});
byId("detail-retry").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  const btn = byId("detail-retry");
  btn.disabled = true;
  try { await retryJob(id); }
  finally { btn.disabled = false; }
});
byId("detail-play").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  try { await invoke("play_job", { id }); }
  catch (error) { message(error); }
});
byId("show-folder").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  try { await invoke("show_in_folder", { id }); }
  catch (error) { message(error); }
});
byId("detail-delete").addEventListener("click", () => {
  if (selectedId) openDelete(selectedId);
});
byId("cancel-job").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  byId("cancel-job").disabled = true;
  try {
    await call("POST", `/jobs/${id}/cancel`, {});
    await refreshJobs();
  } catch (error) { message(error); }
  finally { byId("cancel-job").disabled = false; }
});

function hasOpenDialog() {
  return (
    byId("delete-dialog").open
    || byId("close-dialog").open
    || byId("add-dialog").open
    || byId("group-dialog").open
    || byId("duplicate-dialog").open
    || byId("tools-onboarding-dialog").open
    || byId("extract-audio-dialog").open
    || byId("retrim-dialog").open
  );
}

function isEditableTarget(target) {
  if (!target) return false;
  const tag = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  return Boolean(target.isContentEditable);
}

function extractDroppedUrls(dataTransfer) {
  if (!dataTransfer) return [];
  const rawChunks = [];
  const uriList = dataTransfer.getData("text/uri-list");
  if (uriList) rawChunks.push(uriList);
  const plain = dataTransfer.getData("text/plain");
  if (plain) rawChunks.push(plain);
  const seen = new Set();
  const valid = [];
  for (const chunk of rawChunks) {
    for (const rawLine of String(chunk).split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line || line.startsWith("#")) continue;
      const check = validateStreamUrl(line);
      if (check.ok && !seen.has(line)) {
        seen.add(line);
        valid.push(line);
      }
    }
  }
  return valid;
}

function isLikelyPlaylistUrl(url) {
  try {
    const parsed = new URL(url);
    return /youtube\.com$/i.test(parsed.hostname)
      && parsed.pathname === "/playlist"
      && Boolean(parsed.searchParams.get("list"));
  } catch {
    return false;
  }
}

function openAddWithUrls(urls) {
  if (!Array.isArray(urls) || !urls.length) {
    message("No valid HTTP/HTTPS URLs found in dropped text.");
    return;
  }
  if (settingsOpen) closeSettingsView();
  openAddDialog();
  if (urls.length === 1) {
    const url = urls[0];
    if (isLikelyPlaylistUrl(url)) {
      setAddMode("playlist");
      byId("add-playlist-url").value = url;
      fetchPlaylistEntries(false);
    } else {
      setAddMode("single");
      byId("add-url").value = url;
      fetchStreamInfo();
    }
  } else {
    setAddMode("batch");
    byId("add-batch-urls").value = urls.join("\n");
    updateBatchSummary();
  }
}

const CLIPBOARD_MEDIA_HOSTS = [
  "youtube.com",
  "youtu.be",
  "vimeo.com",
  "twitch.tv",
  "dailymotion.com",
  "bilibili.com",
  "tiktok.com",
  "x.com",
  "twitter.com",
  "instagram.com",
  "facebook.com",
  "fb.watch",
  "reddit.com",
  "v.redd.it",
  "soundcloud.com",
  "rumble.com",
  "odysee.com",
  "kick.com",
  "loom.com",
  "streamable.com"
];

function detectClipboardMediaUrl(rawText) {
  const trimmed = String(rawText || "").trim();
  if (!trimmed || trimmed.length > 2048 || /[\r\n\s]/.test(trimmed)) return null;
  const check = validateStreamUrl(trimmed);
  if (!check.ok) return null;
  const host = check.parsed.hostname.toLowerCase();
  if (host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "[::1]") {
    return null;
  }
  const path = check.parsed.pathname.toLowerCase();
  if (/\.(m3u8|mpd|mp4)(?:$|[?#])/i.test(trimmed)) return trimmed;
  if (CLIPBOARD_MEDIA_HOSTS.some(domain => host === domain || host.endsWith(`.${domain}`))) {
    return trimmed;
  }
  if (/^\/(?:watch|playlist|videos?|embed)\b/i.test(path)) return trimmed;
  return null;
}

function showClipboardBanner(url) {
  clipboardCandidateUrl = url;
  const urlEl = byId("clipboard-banner-url");
  urlEl.textContent = url;
  setTooltip(urlEl, url, { truncate: true });
  byId("clipboard-banner").hidden = false;
}

function hideClipboardBanner(markSeen = false) {
  if (markSeen && clipboardCandidateUrl) {
    lastSeenClipboardUrl = clipboardCandidateUrl;
  }
  clipboardCandidateUrl = null;
  byId("clipboard-banner").hidden = true;
}

async function checkClipboardForUrl() {
  if (
    !settings.watchClipboard
    || !online
    || hasOpenDialog()
    || clipboardChecking
    || document.visibilityState !== "visible"
  ) {
    return;
  }
  clipboardChecking = true;
  try {
    let rawText = null;
    try {
      rawText = await invoke("read_clipboard_text");
    } catch {
      if (navigator.clipboard?.readText) {
        rawText = await navigator.clipboard.readText().catch(() => null);
      }
    }
    const detected = detectClipboardMediaUrl(rawText);
    if (detected && detected !== lastSeenClipboardUrl && detected !== clipboardCandidateUrl) {
      showClipboardBanner(detected);
    }
  } finally {
    clipboardChecking = false;
  }
}

byId("clipboard-banner-dismiss").addEventListener("click", () => {
  hideClipboardBanner(true);
});
byId("clipboard-banner-add").addEventListener("click", () => {
  const url = clipboardCandidateUrl;
  hideClipboardBanner(true);
  if (url) openAddWithUrls([url]);
});

function hasDropTextType(dataTransfer) {
  const types = Array.from(dataTransfer?.types || []);
  return types.includes("text/plain") || types.includes("text/uri-list");
}

window.addEventListener("dragenter", event => {
  if (draggingJobIds.length > 0 || hasOpenDialog() || !hasDropTextType(event.dataTransfer)) return;
  event.preventDefault();
  dragDepth++;
  byId("drop-overlay").hidden = false;
});
window.addEventListener("dragover", event => {
  if (draggingJobIds.length > 0 || hasOpenDialog() || !hasDropTextType(event.dataTransfer)) return;
  event.preventDefault();
  if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  byId("drop-overlay").hidden = false;
});
window.addEventListener("dragleave", () => {
  if (dragDepth > 0) dragDepth--;
  if (dragDepth === 0) byId("drop-overlay").hidden = true;
});
window.addEventListener("drop", event => {
  if (draggingJobIds.length > 0 || !hasDropTextType(event.dataTransfer)) return;
  event.preventDefault();
  dragDepth = 0;
  byId("drop-overlay").hidden = true;
  if (hasOpenDialog()) return;
  const urls = extractDroppedUrls(event.dataTransfer);
  openAddWithUrls(urls);
});
window.addEventListener("blur", () => {
  dragDepth = 0;
  byId("drop-overlay").hidden = true;
  if (pointerDrag) finishPointerDrag(false);
});
window.addEventListener("focus", () => {
  checkClipboardForUrl();
});

document.addEventListener("keydown", event => {
  const mod = event.ctrlKey || event.metaKey;
  const key = event.key.toLowerCase();

  if (mod && !event.altKey && !event.shiftKey) {
    if (key === "n" && !hasOpenDialog()) {
      event.preventDefault();
      openAddDialog();
      return;
    }
    if (key === "f" && !hasOpenDialog()) {
      event.preventDefault();
      if (settingsOpen) closeSettingsView();
      const search = byId("search");
      search.focus();
      search.select();
      return;
    }
    if (event.key === "," && !hasOpenDialog()) {
      event.preventDefault();
      if (settingsOpen) closeSettingsView();
      else openSettingsView();
      return;
    }
  }

  if (event.key === "Escape") {
    if (pointerDrag?.active) {
      event.preventDefault();
      finishPointerDrag(false);
      return;
    }
    if (hasOpenDialog()) return;
    if (!byId("clipboard-banner").hidden) {
      hideClipboardBanner(true);
    } else if (settingsOpen) {
      closeSettingsView();
    } else if (selectedId) {
      selectJob(null);
    }
    return;
  }

  if (hasOpenDialog() || settingsOpen || isEditableTarget(event.target)) return;

  if ((event.key === " " || event.key === "Enter") && !mod && !event.altKey) {
    if (event.target?.closest?.("button, a, summary, [role='button']")) return;
    const job = jobs.find(item => item.id === selectedId);
    if (!job) return;
    if (job.status === "completed" && job.fileAvailable) {
      event.preventDefault();
      invoke("play_job", { id: job.id }).catch(message);
    } else if (canPause(job)) {
      event.preventDefault();
      pauseJob(job.id);
    } else if (canResume(job)) {
      event.preventDefault();
      resumeJob(job.id);
    }
    return;
  }

  if (key === "g" && !mod && !event.altKey && !event.shiftKey) {
    const targets = checkedIds.size > 0
      ? [...checkedIds]
      : (selectedId ? [selectedId] : []);
    if (targets.length) {
      event.preventDefault();
      openGroupPicker(targets);
    }
    return;
  }

  if (event.key === "Delete" && !mod && !event.altKey) {
    const targets = checkedIds.size > 0
      ? [...checkedIds].filter(id => {
          const j = jobs.find(item => item.id === id);
          return j && !active(j);
        })
      : (selectedId && (() => {
          const j = jobs.find(item => item.id === selectedId);
          return j && !active(j) ? [selectedId] : [];
        })()) || [];
    if (targets.length) {
      event.preventDefault();
      openDelete(targets);
    }
  }
});

byId("stay").addEventListener("click", () => byId("close-dialog").close());
byId("quit").addEventListener("click", () => quit(true));

async function quit(cancel) {
  if (closing) return;
  closing = true;
  try {
    await invoke("quit_app", { cancel });
  } catch (error) {
    closing = false;
    if (String(error).includes("still active") || String(error).includes("Engine unavailable")) {
      await refreshJobs();
      const unavailable = String(error).includes("Engine unavailable");
      byId("close-dialog").querySelector("p").textContent = unavailable
        ? "The engine is unavailable. Quit and stop the engine process?"
        : "Downloads are active. Keep the app open or cancel them before quitting.";
      if (!byId("close-dialog").open) byId("close-dialog").showModal();
    } else {
      if (byId("close-dialog").open) byId("close-dialog").close();
      message(error);
    }
  }
}

function initWindowControls() {
  const shell = byId("window-shell");
  const minBtn = byId("win-minimize");
  const maxBtn = byId("win-maximize");
  const closeBtn = byId("win-close");
  const maxIcon = byId("win-icon-max");
  const restoreIcon = byId("win-icon-restore");

  if (shell) {
    const syncFocus = () => {
      shell.dataset.focused = document.hasFocus() ? "true" : "false";
    };
    window.addEventListener("focus", () => { shell.dataset.focused = "true"; });
    window.addEventListener("blur", () => { shell.dataset.focused = "false"; });
    syncFocus();
  }

  const appWindow = window.__TAURI__?.window?.getCurrentWindow?.();
  if (!appWindow) return;

  const syncMaximized = async () => {
    try {
      const max = await appWindow.isMaximized();
      if (shell) shell.dataset.maximized = String(max);
      if (maxIcon) maxIcon.hidden = max;
      if (restoreIcon) restoreIcon.hidden = !max;
      if (maxBtn) {
        const label = max ? "Restore" : "Maximize";
        setTooltip(maxBtn, label, { pos: "bottom" });
        maxBtn.setAttribute("aria-label", label);
      }
    } catch { /* Ignore window query errors */ }
  };

  if (minBtn) minBtn.addEventListener("click", () => { appWindow.minimize().catch(() => {}); });
  if (maxBtn) maxBtn.addEventListener("click", () => { appWindow.toggleMaximize().then(syncMaximized).catch(() => {}); });
  if (closeBtn) closeBtn.addEventListener("click", () => { appWindow.close().catch(() => {}); });

  if (typeof appWindow.onResized === "function") {
    appWindow.onResized(() => { syncMaximized(); }).catch(() => {});
  }
  syncMaximized();
}

async function focusJobById(id) {
  if (!id) return;
  if (settingsOpen) closeSettingsView();
  if (!jobs.some(item => item.id === id)) {
    await refreshJobs();
  }
  const targetJob = jobs.find(item => item.id === id);
  if (targetJob?.groupId && collapsedGroups.has(targetJob.groupId)) {
    collapsedGroups.delete(targetJob.groupId);
    saveCollapsedGroups();
    renderJobs();
  }
  const existingRow = rows.get(id);
  if (!existingRow || existingRow.hidden) {
    byId("search").value = "";
    byId("status-filter").value = "all";
    renderJobs();
  }
  if (jobs.some(item => item.id === id)) {
    selectJob(id);
    const row = rows.get(id);
    if (row) {
      row.scrollIntoView({ behavior: "smooth", block: "nearest" });
      row.classList.remove("toast-highlight");
      void row.offsetWidth;
      row.classList.add("toast-highlight");
      setTimeout(() => row.classList.remove("toast-highlight"), 1700);
    }
  }
}

async function initialize() {
  initWindowControls();
  initTooltipController();
  loadSavedFilters();
  await refreshDesktopPrefs();
  syncSettingsUI();
  await listen("intclip-ffmpeg-progress", event => {
    updateFfmpegProgress(event.payload);
  });
  await listen("intclip-ytdlp-progress", event => {
    updateYtdlpProgress(event.payload);
  });
  await listen("intclip-app-update-progress", event => {
    applyUpdateProgress(event.payload);
  });
  await listen("intclip-jobs-updated", event => {
    sseConnected = true;
    applyJobsUpdate(event.payload?.jobs);
  });
  await listen("intclip-engine-status", event => {
    const isOnline = event.payload?.online === true;
    sseConnected = isOnline;
    if (isOnline) {
      byId("engine-status").textContent = "Engine connected";
      setTooltip(byId("engine-status"), engineUrl);
      byId("engine-status").classList.add("online");
    } else {
      byId("engine-status").textContent = "Engine reconnecting…";
      setTooltip(byId("engine-status"), "");
      byId("engine-status").classList.remove("online");
    }
  });
  await listen("intclip-focus-job", async event => {
    await focusJobById(event.payload?.id);
  });
  await listen("intclip-close-requested", async () => {
    if (closing || byId("close-dialog").open) return;
    await refreshJobs();
    if (jobs.some(active)) byId("close-dialog").showModal();
    else await quit(false);
  });
  try {
    const url = await invoke("engine_start");
    engineUrl = url;
    online = true;
    byId("engine-status").textContent = "Engine connected";
    setTooltip(byId("engine-status"), url);
    byId("engine-status").classList.add("online");
    try {
      await Promise.all([
        refreshHealth(),
        refreshEngineSettings().catch(() => null)
      ]);
    } catch {
      engineHealth = null;
      proxyConfigured = false;
      ytdlpAvailable = null;
      ffmpegAvailable = null;
      ffmpegSource = "missing";
    }
    syncSettingsUI();
    await refreshJobs();
    const initState = await invoke("take_window_init_state").catch(() => null);
    if (initState?.pendingFocusJobId) {
      await focusJobById(initState.pendingFocusJobId);
    }
    maybeShowToolsOnboarding();
    if (initState?.shouldAutoCheckUpdate !== false) {
      if (settings.autoCheckUpdates) {
        checkAppUpdate(true);
      }
      if (settings.autoCheckUpdates || desktopPrefs.autoUpdateYtdlp) {
        checkMediaToolsUpdates(true, { force: false, allowAutoUpdate: true });
      }
    }
    setInterval(() => { if (!sseConnected) refreshJobs(); }, 5000);
    setInterval(() => {
      if (settings.watchClipboard && document.hasFocus() && !hasOpenDialog()) {
        checkClipboardForUrl();
      }
    }, 2500);
    if (settings.watchClipboard) {
      checkClipboardForUrl();
    }
  } catch (error) {
    byId("engine-status").textContent = "Engine offline";
    message(error);
  }
}

initialize().catch(message);
