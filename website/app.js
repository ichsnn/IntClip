const RELEASE_API = "https://api.github.com/repos/ichsnn/IntClip/releases/latest";
const RELEASES_PAGE = "https://github.com/ichsnn/IntClip/releases";

const MAX_CONCURRENT = 2;

const FORMAT_PRESETS = {
  "best": { ext: ".mp4", isAudio: false, quality: "1080p HD", format: "MP4 Video", baseMB: 132 },
  "1080p": { ext: ".mp4", isAudio: false, quality: "1080p HD", format: "MP4 Video", baseMB: 120 },
  "720p": { ext: ".mp4", isAudio: false, quality: "720p HD", format: "MP4 Video", baseMB: 68 },
  "m4a": { ext: ".m4a", isAudio: true, quality: "Audio only", format: "M4A Audio", baseMB: 28 },
  "mp3": { ext: ".mp3", isAudio: true, quality: "Audio only", format: "MP3 Audio", baseMB: 22 }
};

const THUMB_CLASSES = ["thumb-1", "thumb-2", "thumb-3"];

function createInitialDemoJobs() {
  return [
    {
      id: "demo-1",
      seq: 3,
      title: "conference-keynote-1080p.mp4",
      thumbClass: "thumb-1",
      isAudio: false,
      status: "downloading",
      progress: 72,
      totalMB: 120,
      speedMBs: 14.2,
      quality: "1080p HD",
      format: "MP4 Video",
      route: "Direct",
      location: "Downloads\\IntClip"
    },
    {
      id: "demo-2",
      seq: 2,
      title: "podcast-episode-24.m4a",
      thumbClass: "thumb-2",
      isAudio: true,
      status: "completed",
      progress: 100,
      totalMB: 41.8,
      speedMBs: 0,
      quality: "Audio only",
      format: "M4A Audio",
      route: "Direct",
      location: "Downloads\\IntClip"
    },
    {
      id: "demo-3",
      seq: 1,
      title: "design-walkthrough-720p.mp4",
      thumbClass: "thumb-3",
      isAudio: false,
      status: "queued",
      progress: 0,
      totalMB: 64,
      speedMBs: 0,
      quality: "720p HD",
      format: "MP4 Video",
      route: "Proxy",
      location: "Downloads\\IntClip"
    }
  ];
}

const VIDEO_ICON_SVG = '<svg width="24" height="24" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7 4.5v15l12-7.5z"/></svg>';
const AUDIO_ICON_SVG = '<svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>';
const VIDEO_ICON_SM = '<svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7 4.5v15l12-7.5z"/></svg>';
const AUDIO_ICON_SM = '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>';
const CANCEL_ICON_SM = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg>';
const PLAY_ICON_XS = '<svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M7 4.5v15l12-7.5z"/></svg>';
const FOLDER_ICON_SM = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';
const DELETE_ICON_SM = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3m3 0-1 13H7L6 7"/></svg>';
const RETRY_ICON_SM = '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/></svg>';

function formatBytes(bytes) {
  const value = Number(bytes);
  if (!Number.isFinite(value) || value <= 0) return "";
  const units = ["B", "KB", "MB", "GB"];
  let size = value;
  let i = 0;
  while (size >= 1024 && i < units.length - 1) {
    size /= 1024;
    i++;
  }
  return `${size.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

function setLink(id, url) {
  const el = document.getElementById(id);
  if (el && url) el.href = url;
}

function setText(id, text) {
  const el = document.getElementById(id);
  if (el && text) el.textContent = text;
}

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

async function loadLatestRelease() {
  try {
    const response = await fetch(RELEASE_API, {
      headers: { Accept: "application/vnd.github+json" }
    });
    if (!response.ok) return;
    const data = await response.json();
    const version = String(data.tag_name || "").replace(/^v/i, "");
    const releaseUrl = data.html_url || RELEASES_PAGE;
    const assets = Array.isArray(data.assets) ? data.assets : [];

    const installer =
      assets.find(a => /setup.*\.exe$/i.test(a.name || "")) ||
      assets.find(a => /\.exe$/i.test(a.name || ""));
    const portable = assets.find(a => /portable.*\.zip$/i.test(a.name || ""));
    const extension = assets.find(a => /extension.*\.zip$/i.test(a.name || ""));
    const checksums = assets.find(a => /^sha256sums\.txt$/i.test(a.name || ""));

    if (version) {
      setText("hero-version", `v${version}`);
      setText("ext-version-text", `v${version}`);
      setText("download-subtitle", `Always pointing to IntClip v${version} from GitHub Releases.`);
      setText("installer-version", `v${version}`);
      setText("portable-version", `v${version}`);
      setText("extension-version", `v${version}`);
    }
    setLink("hero-version", releaseUrl);
    setLink("all-releases-link", releaseUrl);

    if (installer?.browser_download_url) {
      setLink("hero-installer", installer.browser_download_url);
      setLink("card-installer", installer.browser_download_url);
      const size = formatBytes(installer.size);
      if (size) setText("installer-size", `Windows x64 · ${size}`);
    }
    if (portable?.browser_download_url) {
      setLink("hero-portable", portable.browser_download_url);
      setLink("card-portable", portable.browser_download_url);
      const size = formatBytes(portable.size);
      if (size) setText("portable-size", `Windows x64 · ${size}`);
    }
    if (extension?.browser_download_url) {
      setLink("hero-extension", extension.browser_download_url);
      setLink("card-extension", extension.browser_download_url);
      const size = formatBytes(extension.size);
      if (size) setText("extension-size", `Chrome / Edge · ${size}`);
    }
    if (checksums?.browser_download_url) {
      setLink("checksums-link", checksums.browser_download_url);
    }
  } catch {
    // Keep default GitHub Releases page fallback links when offline.
  }
}

function initHeaderScroll() {
  const header = document.getElementById("site-header");
  if (!header) return;
  const sync = () => {
    header.classList.toggle("scrolled", window.scrollY > 36);
  };
  sync();
  window.addEventListener("scroll", sync, { passive: true });
}

function initPreviewTabs() {
  const tablist = document.querySelector(".preview-tabs");
  const tabs = Array.from(document.querySelectorAll(".preview-tab"));
  const indicator = document.querySelector(".preview-tab-indicator");
  const panels = {
    desktop: document.getElementById("preview-desktop"),
    extension: document.getElementById("preview-extension"),
    settings: document.getElementById("preview-settings")
  };
  if (!tabs.length) return;

  function moveIndicator(tab, animate) {
    if (!indicator || !tablist || !tab) return;
    const x = tab.offsetLeft;
    const width = tab.offsetWidth;
    if (animate && window.gsap && !prefersReducedMotion()) {
      window.gsap.to(indicator, {
        x,
        width,
        duration: 0.34,
        ease: "power3.out"
      });
    } else if (window.gsap) {
      window.gsap.set(indicator, { x, width });
    } else {
      indicator.style.transform = `translateX(${x}px)`;
      indicator.style.width = `${width}px`;
    }
  }

  const initial = tabs.find(t => t.classList.contains("active")) || tabs[0];
  requestAnimationFrame(() => moveIndicator(initial, false));
  window.addEventListener("resize", () => {
    const active = tabs.find(t => t.classList.contains("active")) || tabs[0];
    moveIndicator(active, false);
  });

  tabs.forEach(tab => {
    tab.addEventListener("click", () => {
      const target = tab.dataset.preview;
      tabs.forEach(btn => {
        const active = btn === tab;
        btn.classList.toggle("active", active);
        btn.setAttribute("aria-selected", String(active));
      });
      moveIndicator(tab, true);
      Object.entries(panels).forEach(([key, panel]) => {
        if (panel) panel.hidden = key !== target;
      });
      const activePanel = panels[target];
      if (activePanel && window.gsap && !prefersReducedMotion()) {
        window.gsap.fromTo(
          activePanel,
          { opacity: 0, y: 12, scale: 0.99 },
          { opacity: 1, y: 0, scale: 1, duration: 0.32, ease: "power2.out", clearProps: "transform" }
        );
      }
    });
  });
}

function initInteractiveMockup() {
  const desktopPanel = document.getElementById("preview-desktop");
  const extensionPanel = document.getElementById("preview-extension");
  const listEl = document.getElementById("mock-job-list");
  const statusSummaryEl = document.getElementById("mock-status-summary");
  const listCountEl = document.getElementById("mock-list-count");
  const searchInput = document.getElementById("mock-search-input");
  const statusFilter = document.getElementById("mock-status-filter");
  const sortBy = document.getElementById("mock-sort-by");
  const resetBtn = document.getElementById("mock-reset-btn");
  const openSettingsBtn = document.getElementById("mock-open-settings");
  const settingsBackBtn = document.getElementById("mock-settings-back");
  const addBtn = document.getElementById("mock-add-btn");

  const detailsPane = document.getElementById("mock-details-pane");
  const closeDetailsBtn = document.getElementById("mock-close-details");
  const thumb = document.getElementById("detail-thumb");
  const statusPill = document.getElementById("detail-status-pill");
  const progressBar = document.getElementById("detail-progress-bar");
  const cancelBtn = document.getElementById("detail-cancel-btn");
  const retryBtn = document.getElementById("detail-retry-btn");
  const playBtn = document.getElementById("detail-play-btn");
  const folderBtn = document.getElementById("detail-folder-btn");
  const deleteBtn = document.getElementById("detail-delete-btn");

  const addModal = document.getElementById("mock-add-modal");
  const addForm = document.getElementById("mock-add-form");
  const addCloseBtn = document.getElementById("mock-add-close");
  const addCancelBtn = document.getElementById("mock-add-cancel");
  const addSubmitBtn = document.getElementById("mock-add-submit");
  const modeTabs = Array.from(document.querySelectorAll(".mock-mode-tab[data-add-mode]"));
  const singlePanel = document.getElementById("mock-add-single-panel");
  const batchPanel = document.getElementById("mock-add-batch-panel");
  const addUrlInput = document.getElementById("mock-add-url");
  const addFetchBtn = document.getElementById("mock-add-fetch");
  const addLoadingEl = document.getElementById("mock-add-loading");
  const addPreviewEl = document.getElementById("mock-add-preview");
  const addThumbEl = document.getElementById("mock-add-thumb");
  const addHostEl = document.getElementById("mock-add-host");
  const addSummaryEl = document.getElementById("mock-add-summary");
  const addNameInput = document.getElementById("mock-add-name");
  const addFormatSelect = document.getElementById("mock-add-format");
  const addRouteSelect = document.getElementById("mock-add-route");
  const batchUrlsInput = document.getElementById("mock-add-batch-urls");
  const batchCountEl = document.getElementById("mock-add-batch-count");
  const batchFormatSelect = document.getElementById("mock-add-batch-format");
  const batchRouteSelect = document.getElementById("mock-add-batch-route");
  const sampleChips = Array.from(document.querySelectorAll(".mock-sample-chip"));

  const toastEl = document.getElementById("mock-window-toast");
  const toastTitleEl = document.getElementById("mock-toast-title");
  const toastBodyEl = document.getElementById("mock-toast-body");

  // Companion Browser Extension elements (share live queue state with desktop)
  const extToolbarToggle = document.getElementById("ext-toolbar-toggle");
  const extPopover = document.getElementById("ext-popover");
  const extRefreshBtn = document.getElementById("ext-refresh-btn");
  const extHomeView = document.getElementById("ext-home-view");
  const extHistoryView = document.getElementById("ext-history-view");
  const extSettingsView = document.getElementById("ext-settings-view");
  const extQualitySelect = document.getElementById("ext-quality-select");
  const extDownloadBtn = document.getElementById("ext-download-btn");
  const extActiveCount = document.getElementById("ext-active-count");
  const extActiveList = document.getElementById("ext-active-list");
  const extHistoryCount = document.getElementById("ext-history-count");
  const extHistoryList = document.getElementById("ext-history-list");
  const extClearHistory = document.getElementById("ext-clear-history");
  const extOpenHistory = document.getElementById("ext-open-history");
  const extHistoryBack = document.getElementById("ext-history-back");
  const extOpenSettings = document.getElementById("ext-open-settings");
  const extSettingsBack = document.getElementById("ext-settings-back");
  const extMaxConcurrent = document.getElementById("ext-max-concurrent");
  const extRouteSelect = document.getElementById("ext-route");
  const extCheckUpdate = document.getElementById("ext-check-update");
  const extUpdatePill = document.getElementById("ext-update-pill");
  const extToast = document.getElementById("ext-toast");
  const extToastText = document.getElementById("ext-toast-text");
  const extToastHistory = document.getElementById("ext-toast-history");

  if (!listEl || !thumb) return;

  let jobs = createInitialDemoJobs();
  jobs.forEach(j => { j.elapsedSec = j.status === "downloading" ? 14 : 0; });
  let maxConcurrent = MAX_CONCURRENT;
  let selectedId = jobs[0]?.id || null;
  let nextSeq = 4;
  let addMode = "single";
  let fetchedUrl = "https://example.com/videos/4k-travel-reel";
  let fetchTimer = null;
  let toastTimer = null;
  let extToastTimer = null;

  function statusLabel(status) {
    if (status === "downloading") return "Downloading";
    if (status === "queued") return "Queued";
    if (status === "completed") return "Completed";
    if (status === "cancelled") return "Cancelled";
    return status;
  }

  function formatJobSize(job) {
    if (job.status === "queued") return "—";
    if (job.status === "completed") return `${job.totalMB.toFixed(1)} MB`;
    const doneMB = (job.totalMB * job.progress) / 100;
    return `${doneMB.toFixed(1)} MB`;
  }

  function formatJobSub(job) {
    if (job.status === "downloading") {
      return `${job.quality} · ${job.speedMBs.toFixed(1)} MB/s`;
    }
    if (job.status === "queued") return `${job.quality} · Waiting in queue`;
    if (job.status === "cancelled") return `${job.quality} · Cancelled`;
    return `${job.isAudio ? `Audio only (${job.format.split(" ")[0]})` : job.quality} · Today`;
  }

  function sanitizeStem(raw) {
    const cleaned = String(raw || "")
      .trim()
      .replace(/\.(mp4|m4a|mp3|m3u8)$/i, "")
      .replace(/[<>:"/\\|?*\x00-\x1f]+/g, "-")
      .replace(/\s+/g, "-")
      .replace(/-+/g, "-")
      .replace(/^-|-$/g, "");
    return cleaned || "saved-video";
  }

  function stemFromUrl(url) {
    try {
      const parsed = new URL(url);
      const seg = parsed.pathname.split("/").filter(Boolean).pop() || "";
      if (seg) return sanitizeStem(decodeURIComponent(seg));
      return sanitizeStem(parsed.hostname.replace(/^www\./, ""));
    } catch {
      return "saved-video";
    }
  }

  function uniqueFileName(stem, ext) {
    const existing = new Set(jobs.map(j => j.title.toLowerCase()));
    let candidate = `${stem}${ext}`;
    let counter = 1;
    while (existing.has(candidate.toLowerCase())) {
      candidate = `${stem} (${counter})${ext}`;
      counter++;
    }
    return candidate;
  }

  function showToast(title, body) {
    if (!toastEl || !toastTitleEl || !toastBodyEl) return;
    toastTitleEl.textContent = title;
    toastBodyEl.textContent = body;
    toastEl.hidden = false;
    if (window.gsap && !prefersReducedMotion()) {
      window.gsap.fromTo(
        toastEl,
        { opacity: 0, y: 12 },
        { opacity: 1, y: 0, duration: 0.25, ease: "power2.out", clearProps: "transform" }
      );
    }
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastEl.hidden = true;
    }, 3200);
  }

  function updateSummary() {
    const downloading = jobs.filter(j => j.status === "downloading").length;
    const queued = jobs.filter(j => j.status === "queued").length;
    if (statusSummaryEl) {
      const parts = ["Engine connected"];
      if (downloading > 0) parts.push(`${downloading} downloading`);
      if (queued > 0) parts.push(`${queued} queued`);
      statusSummaryEl.textContent = parts.join(" · ");
    }
    if (listCountEl) {
      listCountEl.textContent = `${jobs.length} ${jobs.length === 1 ? "download" : "downloads"}`;
    }
  }

  function renderDetails() {
    if (!detailsPane) return;
    const job = jobs.find(j => j.id === selectedId);
    if (!job) {
      detailsPane.hidden = true;
      return;
    }
    detailsPane.hidden = false;
    thumb.className = `app-detail-thumb ${job.thumbClass}`;
    thumb.innerHTML = job.isAudio ? AUDIO_ICON_SVG : VIDEO_ICON_SVG;
    setText("detail-title", job.title);
    if (statusPill) {
      statusPill.textContent = statusLabel(job.status);
      statusPill.className = `app-pill ${job.status}`;
    }
    const label =
      job.status === "completed" ? "Completed" :
      job.status === "queued" ? "Waiting in queue" :
      job.status === "cancelled" ? "Cancelled" :
      "Progress";
    const pct = Math.round(job.progress);
    setText("detail-progress-label", label);
    setText("detail-progress-value", `${pct}%`);
    if (progressBar) progressBar.style.width = `${pct}%`;
    setText("detail-size", formatJobSize(job));
    setText("detail-speed", job.status === "downloading" ? `${job.speedMBs.toFixed(1)} MB/s` : "—");
    setText("detail-quality", job.quality);
    setText("detail-route", job.route || "Direct");
    setText("detail-location", job.location);

    const isActive = job.status === "downloading" || job.status === "queued";
    const isCancelled = job.status === "cancelled";
    const isCompleted = job.status === "completed";
    if (cancelBtn) cancelBtn.hidden = !isActive;
    if (retryBtn) retryBtn.hidden = !isCancelled;
    if (playBtn) playBtn.hidden = !isCompleted;
    if (folderBtn) folderBtn.hidden = !isCompleted;
    if (deleteBtn) deleteBtn.hidden = isActive;
  }

  function showExtToast(text, showHistoryBtn = false) {
    if (!extToast || !extToastText) return;
    extToastText.textContent = text;
    if (extToastHistory) extToastHistory.hidden = !showHistoryBtn;
    extToast.hidden = false;
    if (extToastTimer) clearTimeout(extToastTimer);
    extToastTimer = setTimeout(() => { extToast.hidden = true; }, 3400);
  }

  function formatElapsed(sec) {
    const whole = Math.max(0, Math.floor(sec || 0));
    const mins = Math.floor(whole / 60);
    const rem = whole % 60;
    return `${mins}:${String(rem).padStart(2, "0")}`;
  }

  function setExtView(view) {
    if (extHomeView) extHomeView.hidden = view !== "home";
    if (extHistoryView) extHistoryView.hidden = view !== "history";
    if (extSettingsView) extSettingsView.hidden = view !== "settings";
    setText(
      "ext-footer-status",
      view === "history" ? "Download history" :
      view === "settings" ? "Settings" :
      "Ready"
    );
  }

  function renderExtensionActive() {
    if (!extActiveList) return;
    const active = jobs.filter(j => j.status === "downloading" || j.status === "queued");
    if (extActiveCount) extActiveCount.textContent = String(active.length);
    extActiveList.innerHTML = "";
    if (!active.length) {
      const p = document.createElement("p");
      p.className = "ext-empty";
      p.textContent = "Your downloads will appear here.";
      extActiveList.appendChild(p);
      return;
    }

    active.forEach(job => {
      const card = document.createElement("div");
      card.className = "ext-job-card";
      card.dataset.extJobId = job.id;

      const top = document.createElement("div");
      top.className = "ext-job-top";
      const title = document.createElement("strong");
      title.textContent = job.title;

      const right = document.createElement("div");
      right.className = "ext-job-head-right";
      const pill = document.createElement("span");
      pill.className = `app-pill ${job.status}`;
      pill.textContent = job.status === "queued" ? "queued" : "downloading";
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.className = "ext-job-cancel";
      cancel.title = "Cancel download";
      cancel.setAttribute("aria-label", "Cancel download");
      cancel.innerHTML = CANCEL_ICON_SM;
      cancel.addEventListener("click", () => cancelJob(job.id));
      right.appendChild(pill);
      right.appendChild(cancel);

      top.appendChild(title);
      top.appendChild(right);

      const bar = document.createElement("div");
      bar.className = "app-row-progress wide";
      const fill = document.createElement("span");
      fill.style.width = `${Math.round(job.progress)}%`;
      bar.appendChild(fill);

      const stats = document.createElement("div");
      stats.className = "ext-job-stats";
      const s1 = document.createElement("span");
      s1.className = "ext-stat-pct";
      s1.textContent = job.status === "queued"
        ? `${job.quality} · queued`
        : `${job.quality} · ${Math.round(job.progress)}%`;
      const s2 = document.createElement("span");
      s2.className = "ext-stat-speed";
      s2.textContent = job.status === "downloading" ? `${job.speedMBs.toFixed(1)} MB/s` : "waiting";
      const s3 = document.createElement("span");
      s3.className = "ext-stat-elapsed";
      s3.textContent = formatElapsed(job.elapsedSec);
      stats.appendChild(s1);
      stats.appendChild(s2);
      stats.appendChild(s3);

      card.appendChild(top);
      card.appendChild(bar);
      card.appendChild(stats);
      extActiveList.appendChild(card);
    });
  }

  function updateExtensionJobInPlace(job) {
    if (!extActiveList) return;
    const card = extActiveList.querySelector(`.ext-job-card[data-ext-job-id="${job.id}"]`);
    if (!card) return;
    const fill = card.querySelector(".app-row-progress > span");
    if (fill) fill.style.width = `${Math.round(job.progress)}%`;
    const pct = card.querySelector(".ext-stat-pct");
    if (pct) pct.textContent = `${job.quality} · ${Math.round(job.progress)}%`;
    const speed = card.querySelector(".ext-stat-speed");
    if (speed) speed.textContent = `${job.speedMBs.toFixed(1)} MB/s`;
    const elapsed = card.querySelector(".ext-stat-elapsed");
    if (elapsed) elapsed.textContent = formatElapsed(job.elapsedSec);
  }

  function renderExtensionHistory() {
    if (!extHistoryList) return;
    const done = jobs.filter(j => j.status === "completed");
    if (extHistoryCount) {
      extHistoryCount.textContent = `${done.length} completed`;
    }
    extHistoryList.innerHTML = "";
    if (!done.length) {
      const p = document.createElement("p");
      p.className = "ext-empty";
      p.textContent = "Completed downloads will appear here.";
      extHistoryList.appendChild(p);
      return;
    }

    done.forEach(job => {
      const card = document.createElement("div");
      card.className = "ext-hist-card";

      const thumbEl = document.createElement("span");
      thumbEl.className = `ext-hist-thumb ${job.thumbClass}`;
      thumbEl.setAttribute("aria-hidden", "true");
      thumbEl.innerHTML = job.isAudio ? AUDIO_ICON_SM : VIDEO_ICON_SM;

      const body = document.createElement("div");
      body.className = "ext-hist-body";

      const top = document.createElement("div");
      top.className = "ext-hist-top";
      const title = document.createElement("strong");
      title.textContent = job.title;
      const pill = document.createElement("span");
      pill.className = "app-pill completed";
      pill.textContent = "Completed";
      top.appendChild(title);
      top.appendChild(pill);

      const meta = document.createElement("span");
      meta.className = "ext-hist-meta";
      meta.textContent = `${job.isAudio ? job.format : job.quality} · ${job.totalMB.toFixed(1)} MB`;

      const actions = document.createElement("div");
      actions.className = "ext-hist-actions";

      const play = document.createElement("button");
      play.type = "button";
      play.className = "ext-mini-primary interactive";
      play.innerHTML = `${PLAY_ICON_XS}<span>Play</span>`;
      play.addEventListener("click", () => showExtToast("Preview only. Install IntClip Desktop to play."));

      const folder = document.createElement("button");
      folder.type = "button";
      folder.className = "ext-mini-btn interactive";
      folder.textContent = "Open folder";
      folder.addEventListener("click", () => showExtToast("Preview only. Install IntClip Desktop to open folder."));

      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "ext-remove-btn interactive";
      remove.textContent = "Remove";
      remove.addEventListener("click", () => deleteJob(job.id));

      actions.appendChild(play);
      actions.appendChild(folder);
      actions.appendChild(remove);

      body.appendChild(top);
      body.appendChild(meta);
      body.appendChild(actions);

      card.appendChild(thumbEl);
      card.appendChild(body);
      extHistoryList.appendChild(card);
    });
  }

  function syncAllViews(animateIds = []) {
    renderList(animateIds);
    renderDetails();
    updateSummary();
    renderExtensionActive();
    renderExtensionHistory();
  }

  function pumpQueue() {
    let activeCount = jobs.filter(j => j.status === "downloading").length;
    let changed = false;
    // FIFO: oldest queued items live at the bottom of the newest-first list
    for (let i = jobs.length - 1; i >= 0 && activeCount < maxConcurrent; i--) {
      if (jobs[i].status === "queued") {
        jobs[i].status = "downloading";
        jobs[i].speedMBs = 9.5 + Math.random() * 8.5;
        jobs[i].elapsedSec = jobs[i].elapsedSec || 0;
        activeCount++;
        changed = true;
      }
    }
    return changed;
  }

  function jobCategory(job) {
    if (job.status === "completed") return "completed";
    if (job.status === "downloading" || job.status === "queued") return "uncompleted";
    if (job.status === "error") return "failed";
    return "other";
  }

  function filteredJobs() {
    const query = String(searchInput?.value || "").trim().toLowerCase();
    const filter = String(statusFilter?.value || "all");
    const sort = String(sortBy?.value || "newest");
    const list = jobs.filter(job => {
      if (filter !== "all" && jobCategory(job) !== filter) return false;
      if (query && !job.title.toLowerCase().includes(query)) return false;
      return true;
    });
    list.sort((a, b) => {
      switch (sort) {
        case "oldest": return (a.seq || 0) - (b.seq || 0);
        case "name-asc": return a.title.localeCompare(b.title);
        case "name-desc": return b.title.localeCompare(a.title);
        case "size-desc": return b.totalMB - a.totalMB;
        case "size-asc": return a.totalMB - b.totalMB;
        case "status": return a.status.localeCompare(b.status);
        case "newest":
        default: return (b.seq || 0) - (a.seq || 0);
      }
    });
    return list;
  }

  function makeActionButton(className, label, iconMarkup, onClick) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = className;
    btn.title = label;
    btn.setAttribute("aria-label", label);
    btn.innerHTML = iconMarkup;
    btn.addEventListener("click", event => {
      event.stopPropagation();
      onClick();
    });
    return btn;
  }

  function cancelJob(id) {
    const job = jobs.find(j => j.id === id);
    if (!job || (job.status !== "downloading" && job.status !== "queued")) return;
    job.status = "cancelled";
    job.speedMBs = 0;
    pumpQueue();
    syncAllViews();
  }

  function retryJob(id) {
    const job = jobs.find(j => j.id === id);
    if (!job || job.status !== "cancelled") return;
    job.status = "queued";
    job.progress = 0;
    job.speedMBs = 0;
    job.elapsedSec = 0;
    pumpQueue();
    syncAllViews();
  }

  function deleteJob(id) {
    const idx = jobs.findIndex(j => j.id === id);
    if (idx === -1) return;
    jobs.splice(idx, 1);
    if (selectedId === id) {
      selectedId = jobs[0]?.id || null;
    }
    syncAllViews();
  }

  function renderList(animateIds = []) {
    listEl.innerHTML = "";
    const visible = filteredJobs();
    if (!visible.length) {
      const empty = document.createElement("div");
      empty.className = "app-empty-state";
      empty.textContent = "No downloads match this filter. Click + Add to try one.";
      listEl.appendChild(empty);
      return;
    }

    const animateSet = new Set(animateIds);
    visible.forEach(job => {
      const row = document.createElement("div");
      row.className = `app-job-row${job.id === selectedId ? " active" : ""}`;
      row.setAttribute("role", "option");
      row.setAttribute("tabindex", "0");
      row.setAttribute("aria-selected", String(job.id === selectedId));
      row.dataset.jobId = job.id;

      const check = document.createElement("span");
      check.className = "app-check";
      check.setAttribute("aria-hidden", "true");

      const fileCell = document.createElement("div");
      fileCell.className = "app-file-cell";

      const thumbSpan = document.createElement("span");
      thumbSpan.className = `app-thumb ${job.thumbClass}`;
      thumbSpan.setAttribute("aria-hidden", "true");
      thumbSpan.innerHTML = job.isAudio ? AUDIO_ICON_SM : VIDEO_ICON_SM;

      const meta = document.createElement("div");
      meta.className = "app-file-meta";

      const name = document.createElement("span");
      name.className = "app-file-name";
      name.textContent = job.title;

      const sub = document.createElement("span");
      sub.className = "app-file-sub";
      sub.textContent = formatJobSub(job);

      meta.appendChild(name);
      meta.appendChild(sub);

      if (job.status === "downloading") {
        const barWrap = document.createElement("span");
        barWrap.className = "app-row-progress";
        const barFill = document.createElement("span");
        barFill.style.width = `${Math.round(job.progress)}%`;
        barWrap.appendChild(barFill);
        meta.appendChild(barWrap);
      }

      fileCell.appendChild(thumbSpan);
      fileCell.appendChild(meta);

      const statusCell = document.createElement("span");
      statusCell.className = "app-status-cell";
      const pill = document.createElement("span");
      pill.className = `app-pill ${job.status}`;
      pill.textContent = statusLabel(job.status);
      statusCell.appendChild(pill);

      const sizeCell = document.createElement("span");
      sizeCell.className = "app-size-cell";
      sizeCell.textContent = formatJobSize(job);

      const actionsCell = document.createElement("span");
      actionsCell.className = "app-actions-cell";

      if (job.status === "downloading" || job.status === "queued") {
        actionsCell.appendChild(
          makeActionButton("app-row-btn cancel", "Cancel download", CANCEL_ICON_SM, () => cancelJob(job.id))
        );
      } else if (job.status === "cancelled") {
        actionsCell.appendChild(
          makeActionButton("app-row-btn retry", "Retry download", RETRY_ICON_SM, () => retryJob(job.id))
        );
        actionsCell.appendChild(
          makeActionButton("app-row-btn danger", "Delete item", DELETE_ICON_SM, () => deleteJob(job.id))
        );
      } else {
        actionsCell.appendChild(
          makeActionButton("app-row-btn", "Play preview", PLAY_ICON_XS, () =>
            showToast("Demo preview", "Install IntClip Desktop to open local files.")
          )
        );
        actionsCell.appendChild(
          makeActionButton("app-row-btn", "Open folder", FOLDER_ICON_SM, () =>
            showToast("Demo preview", "Install IntClip Desktop to open your Downloads folder.")
          )
        );
        actionsCell.appendChild(
          makeActionButton("app-row-btn danger", "Delete item", DELETE_ICON_SM, () => deleteJob(job.id))
        );
      }

      row.appendChild(check);
      row.appendChild(fileCell);
      row.appendChild(statusCell);
      row.appendChild(sizeCell);
      row.appendChild(actionsCell);

      const selectRow = () => {
        selectedId = job.id;
        Array.from(listEl.querySelectorAll(".app-job-row")).forEach(el => {
          const active = el.dataset.jobId === selectedId;
          el.classList.toggle("active", active);
          el.setAttribute("aria-selected", String(active));
        });
        renderDetails();
      };

      row.addEventListener("click", selectRow);
      row.addEventListener("keydown", event => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          selectRow();
        }
      });

      listEl.appendChild(row);

      if (animateSet.has(job.id) && window.gsap && !prefersReducedMotion()) {
        window.gsap.fromTo(
          row,
          { opacity: 0, y: -10 },
          { opacity: 1, y: 0, duration: 0.28, ease: "power2.out", clearProps: "transform" }
        );
      }
    });
  }

  function updateRowInPlace(job) {
    const row = listEl.querySelector(`.app-job-row[data-job-id="${job.id}"]`);
    if (!row) return;
    const sub = row.querySelector(".app-file-sub");
    if (sub) sub.textContent = formatJobSub(job);
    const barFill = row.querySelector(".app-row-progress > span");
    if (barFill) barFill.style.width = `${Math.round(job.progress)}%`;
    const sizeCell = row.querySelector(".app-size-cell");
    if (sizeCell) sizeCell.textContent = formatJobSize(job);
  }

  function updateBatchCount() {
    if (!batchCountEl) return;
    const count = String(batchUrlsInput?.value || "")
      .split(/\r?\n/)
      .map(l => l.trim())
      .filter(Boolean).length;
    batchCountEl.textContent = count
      ? `${count} ${count === 1 ? "URL" : "URLs"} ready to queue.`
      : "Paste one or more HTTP/HTTPS URLs to queue.";
  }

  function syncSubmitEnabled() {
    if (!addSubmitBtn) return;
    if (addMode === "batch") {
      const count = String(batchUrlsInput?.value || "")
        .split(/\r?\n/)
        .map(l => l.trim())
        .filter(Boolean).length;
      addSubmitBtn.disabled = count === 0;
    } else {
      const currentUrl = String(addUrlInput?.value || "").trim();
      addSubmitBtn.disabled = !currentUrl || currentUrl !== fetchedUrl;
    }
  }

  function runSimulatedFetch(overrideName, overrideFormat) {
    const urlVal = String(addUrlInput?.value || "").trim();
    if (!urlVal) return;
    if (fetchTimer) clearTimeout(fetchTimer);
    if (addPreviewEl) addPreviewEl.hidden = true;
    if (addLoadingEl) addLoadingEl.hidden = false;
    if (addSubmitBtn) addSubmitBtn.disabled = true;

    fetchTimer = setTimeout(() => {
      let host = "example.com";
      try {
        host = new URL(urlVal).hostname.replace(/^www\./, "") || host;
      } catch {
        // Keep fallback host
      }
      fetchedUrl = urlVal;
      const fmtKey = overrideFormat || addFormatSelect?.value || "1080p";
      const isAudio = fmtKey === "m4a" || fmtKey === "mp3";
      if (addFormatSelect && overrideFormat) addFormatSelect.value = overrideFormat;
      if (addHostEl) addHostEl.textContent = host;
      if (addSummaryEl) {
        addSummaryEl.textContent = isAudio
          ? "Audio ready · M4A / MP3"
          : "4 formats · MP4 / M4A / MP3";
      }
      if (addThumbEl) {
        addThumbEl.className = `mock-stream-thumb ${isAudio ? "thumb-2" : "thumb-1"}`;
        addThumbEl.innerHTML = isAudio ? AUDIO_ICON_SM : VIDEO_ICON_SM;
      }
      if (addNameInput) {
        addNameInput.value = overrideName || stemFromUrl(urlVal);
      }
      if (addLoadingEl) addLoadingEl.hidden = true;
      if (addPreviewEl) addPreviewEl.hidden = false;
      syncSubmitEnabled();
    }, 320);
  }

  function setAddMode(mode) {
    addMode = mode === "batch" ? "batch" : "single";
    modeTabs.forEach(tab => {
      const active = tab.dataset.addMode === addMode;
      tab.classList.toggle("active", active);
      tab.setAttribute("aria-selected", String(active));
    });
    if (singlePanel) singlePanel.hidden = addMode !== "single";
    if (batchPanel) batchPanel.hidden = addMode !== "batch";
    const submitLabel = document.getElementById("mock-add-submit-label");
    if (submitLabel) {
      submitLabel.textContent = addMode === "batch" ? "Queue all" : "Download";
    }
    updateBatchCount();
    syncSubmitEnabled();
  }

  function openAddModal() {
    if (!addModal) return;
    if (fetchTimer) clearTimeout(fetchTimer);
    if (addLoadingEl) addLoadingEl.hidden = true;
    if (addPreviewEl) addPreviewEl.hidden = false;
    if (addUrlInput && !addUrlInput.value.trim()) {
      addUrlInput.value = fetchedUrl || "https://example.com/videos/4k-travel-reel";
    }
    if (addUrlInput) fetchedUrl = addUrlInput.value.trim();
    if (addNameInput && !addNameInput.value.trim()) {
      addNameInput.value = stemFromUrl(fetchedUrl);
    }
    setAddMode("single");
    addModal.hidden = false;
    if (window.gsap && !prefersReducedMotion()) {
      const card = addModal.querySelector(".mock-modal");
      if (card) {
        window.gsap.fromTo(
          card,
          { opacity: 0, scale: 0.96, y: 8 },
          { opacity: 1, scale: 1, y: 0, duration: 0.22, ease: "power2.out", clearProps: "transform" }
        );
      }
    }
    if (addUrlInput) {
      addUrlInput.focus();
      addUrlInput.select();
    }
  }

  function closeAddModal() {
    if (fetchTimer) clearTimeout(fetchTimer);
    if (addModal) addModal.hidden = true;
  }

  function addJobItem(stem, formatKey, routeKey) {
    const preset = FORMAT_PRESETS[formatKey] || FORMAT_PRESETS["1080p"];
    const seq = nextSeq++;
    const id = `demo-${seq}`;
    const thumbClass = THUMB_CLASSES[seq % THUMB_CLASSES.length];
    const fileName = uniqueFileName(sanitizeStem(stem), preset.ext);
    const job = {
      id,
      seq,
      title: fileName,
      thumbClass,
      isAudio: preset.isAudio,
      status: "queued",
      progress: 0,
      elapsedSec: 0,
      totalMB: Number((preset.baseMB * (0.85 + Math.random() * 0.3)).toFixed(1)),
      speedMBs: 0,
      quality: preset.quality,
      format: preset.format,
      route: routeKey === "proxy" ? "Proxy" : "Direct",
      location: "Downloads\\IntClip"
    };
    jobs.unshift(job);
    return id;
  }

  function handleAddSubmit(event) {
    event.preventDefault();
    const addedIds = [];
    if (addMode === "batch") {
      const lines = String(batchUrlsInput?.value || "")
        .split(/\r?\n/)
        .map(l => l.trim())
        .filter(Boolean);
      if (!lines.length) {
        showToast("No links added", "Enter at least one link per line.");
        return;
      }
      const fmt = batchFormatSelect?.value || "best";
      const route = batchRouteSelect?.value || "direct";
      lines.forEach(line => {
        addedIds.push(addJobItem(stemFromUrl(line), fmt, route));
      });
    } else {
      const urlVal = String(addUrlInput?.value || "").trim();
      if (!urlVal || urlVal !== fetchedUrl) {
        runSimulatedFetch();
        return;
      }
      const stem = String(addNameInput?.value || "").trim() || stemFromUrl(urlVal);
      const fmt = addFormatSelect?.value || "1080p";
      const route = addRouteSelect?.value || "direct";
      addedIds.push(addJobItem(stem, fmt, route));
      if (addUrlInput) addUrlInput.value = "";
      if (addNameInput) addNameInput.value = "";
      fetchedUrl = "https://example.com/videos/4k-travel-reel";
    }

    selectedId = addedIds[0];
    pumpQueue();
    closeAddModal();
    syncAllViews(addedIds);
    if (addedIds.length > 1) {
      showToast("Queued batch", `Added ${addedIds.length} items to the queue.`);
    }
  }

  // Event wiring
  if (addBtn) addBtn.addEventListener("click", openAddModal);
  if (addCloseBtn) addCloseBtn.addEventListener("click", closeAddModal);
  if (addCancelBtn) addCancelBtn.addEventListener("click", closeAddModal);
  if (addModal) {
    addModal.addEventListener("click", event => {
      if (event.target === addModal) closeAddModal();
    });
  }
  if (addForm) addForm.addEventListener("submit", handleAddSubmit);
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && addModal && !addModal.hidden) {
      closeAddModal();
    }
  });

  modeTabs.forEach(tab => {
    tab.addEventListener("click", () => setAddMode(tab.dataset.addMode));
  });

  sampleChips.forEach(chip => {
    chip.addEventListener("click", () => {
      if (addUrlInput) addUrlInput.value = chip.dataset.sampleUrl || "";
      runSimulatedFetch(chip.dataset.sampleName || "", chip.dataset.sampleFormat || "1080p");
    });
  });

  if (addFetchBtn) {
    addFetchBtn.addEventListener("click", () => runSimulatedFetch());
  }
  if (addUrlInput) {
    addUrlInput.addEventListener("input", syncSubmitEnabled);
    addUrlInput.addEventListener("keydown", event => {
      if (event.key === "Enter") {
        event.preventDefault();
        runSimulatedFetch();
      }
    });
  }
  if (batchUrlsInput) {
    batchUrlsInput.addEventListener("input", () => {
      updateBatchCount();
      syncSubmitEnabled();
    });
  }

  if (searchInput) searchInput.addEventListener("input", () => renderList());
  if (statusFilter) statusFilter.addEventListener("change", () => renderList());
  if (sortBy) sortBy.addEventListener("change", () => renderList());
  if (openSettingsBtn) {
    openSettingsBtn.addEventListener("click", () => {
      const tab = document.querySelector('.preview-tab[data-preview="settings"]');
      if (tab) tab.click();
    });
  }
  if (settingsBackBtn) {
    settingsBackBtn.addEventListener("click", () => {
      const tab = document.querySelector('.preview-tab[data-preview="desktop"]');
      if (tab) tab.click();
    });
  }
  if (resetBtn) {
    resetBtn.addEventListener("click", () => {
      resetBtn.classList.add("spinning");
      renderList();
      renderDetails();
      updateSummary();
      setTimeout(() => resetBtn.classList.remove("spinning"), 380);
    });
  }

  if (closeDetailsBtn && detailsPane) {
    closeDetailsBtn.addEventListener("click", () => {
      selectedId = null;
      detailsPane.hidden = true;
      Array.from(listEl.querySelectorAll(".app-job-row")).forEach(el => {
        el.classList.remove("active");
        el.setAttribute("aria-selected", "false");
      });
    });
  }

  if (cancelBtn) cancelBtn.addEventListener("click", () => { if (selectedId) cancelJob(selectedId); });
  if (retryBtn) retryBtn.addEventListener("click", () => { if (selectedId) retryJob(selectedId); });
  if (deleteBtn) deleteBtn.addEventListener("click", () => { if (selectedId) deleteJob(selectedId); });
  if (playBtn) {
    playBtn.addEventListener("click", () =>
      showToast("Demo preview", "Install IntClip Desktop to open local files.")
    );
  }
  if (folderBtn) {
    folderBtn.addEventListener("click", () =>
      showToast("Demo preview", "Install IntClip Desktop to open your Downloads folder.")
    );
  }

  // Companion Extension interactions (shared live state with Desktop App)
  if (extToolbarToggle && extPopover) {
    extToolbarToggle.addEventListener("click", () => {
      extPopover.hidden = !extPopover.hidden;
      if (!extPopover.hidden && window.gsap && !prefersReducedMotion()) {
        window.gsap.fromTo(
          extPopover,
          { opacity: 0, y: -8, scale: 0.98 },
          { opacity: 1, y: 0, scale: 1, duration: 0.22, ease: "power2.out", clearProps: "transform" }
        );
      }
    });
  }
  if (extRefreshBtn) {
    extRefreshBtn.addEventListener("click", () => {
      extRefreshBtn.classList.add("spinning");
      setText("ext-footer-status", "Scanning tab…");
      setTimeout(() => {
        extRefreshBtn.classList.remove("spinning");
        setText("ext-footer-status", "1 stream found");
      }, 380);
    });
  }
  if (extDownloadBtn) {
    extDownloadBtn.addEventListener("click", () => {
      const fmt = extQualitySelect?.value || "1080p";
      const route = extRouteSelect?.value || "direct";
      const id = addJobItem("keynote-session-opening-remarks", fmt, route);
      selectedId = id;
      pumpQueue();
      syncAllViews([id]);
      setExtView("home");
      showExtToast("Added to queue (synced with Desktop)", false);
    });
  }
  if (extOpenHistory) extOpenHistory.addEventListener("click", () => setExtView("history"));
  if (extHistoryBack) extHistoryBack.addEventListener("click", () => setExtView("home"));
  if (extOpenSettings) extOpenSettings.addEventListener("click", () => setExtView("settings"));
  if (extSettingsBack) extSettingsBack.addEventListener("click", () => setExtView("home"));
  if (extToastHistory) {
    extToastHistory.addEventListener("click", () => {
      if (extToast) extToast.hidden = true;
      setExtView("history");
    });
  }
  if (extClearHistory) {
    extClearHistory.addEventListener("click", () => {
      const before = jobs.length;
      jobs = jobs.filter(j => j.status !== "completed");
      if (selectedId && !jobs.some(j => j.id === selectedId)) {
        selectedId = jobs[0]?.id || null;
      }
      syncAllViews();
      if (before !== jobs.length) {
        showExtToast("History cleared (saved files kept).", false);
      }
    });
  }
  if (extMaxConcurrent) {
    extMaxConcurrent.addEventListener("change", () => {
      const next = Math.max(1, Math.min(6, Number(extMaxConcurrent.value) || 2));
      maxConcurrent = next;
      pumpQueue();
      syncAllViews();
      showExtToast(`Max concurrent set to ${next}.`, false);
    });
  }
  if (extCheckUpdate) {
    extCheckUpdate.addEventListener("click", () => {
      extCheckUpdate.textContent = "Checking…";
      setTimeout(() => {
        extCheckUpdate.textContent = "Check for updates";
        if (extUpdatePill) extUpdatePill.hidden = false;
      }, 360);
    });
  }

  // Initial render
  syncAllViews();

  // Live download progress & FIFO queue scheduler ticker (runs on Desktop OR Extension tab)
  setInterval(() => {
    const desktopVisible = !desktopPanel || !desktopPanel.hidden;
    const extVisible = extensionPanel && !extensionPanel.hidden;
    if (document.hidden || (!desktopVisible && !extVisible)) return;
    let needsRerender = false;
    let selectedUpdated = false;
    const completedNames = [];

    for (const job of jobs) {
      if (job.status !== "downloading") continue;
      job.elapsedSec = (job.elapsedSec || 0) + 0.26;
      const step = (job.speedMBs / Math.max(job.totalMB, 10)) * 28;
      job.progress = Math.min(100, job.progress + Math.max(1.2, step));
      job.speedMBs = Math.max(6.5, Math.min(22, job.speedMBs + (Math.random() - 0.5) * 1.6));

      if (job.progress >= 100) {
        job.progress = 100;
        job.status = "completed";
        job.speedMBs = 0;
        completedNames.push(job.title);
        needsRerender = true;
      } else {
        updateRowInPlace(job);
        updateExtensionJobInPlace(job);
      }

      if (job.id === selectedId) selectedUpdated = true;
    }

    if (pumpQueue()) needsRerender = true;

    if (needsRerender) {
      syncAllViews();
      if (completedNames.length) {
        if (desktopVisible) showToast("Download completed", completedNames[0]);
        if (extVisible) showExtToast(`Saved ${completedNames[0]}`, true);
      }
    } else if (selectedUpdated && desktopVisible) {
      renderDetails();
    }
  }, 260);
}

function initExtensionMockupToggle() {
  // Handled inside initInteractiveMockup() so Desktop & Extension share live state.
}

function initSettingsMockupTabs() {
  const tabs = document.querySelectorAll(".app-nav-item[data-settings-tab]");
  const panels = document.querySelectorAll(".app-settings-panel[data-settings-panel]");
  if (!tabs.length || !panels.length) return;

  tabs.forEach(tab => {
    tab.addEventListener("click", () => {
      const target = tab.dataset.settingsTab;
      tabs.forEach(btn => btn.classList.toggle("active", btn === tab));
      panels.forEach(panel => { panel.hidden = panel.dataset.settingsPanel !== target; });
    });
  });
}

function initCardSpotlight() {
  if (prefersReducedMotion()) return;
  const cards = document.querySelectorAll(".spotlight");
  cards.forEach(card => {
    card.addEventListener("pointermove", event => {
      const rect = card.getBoundingClientRect();
      card.style.setProperty("--mx", `${event.clientX - rect.left}px`);
      card.style.setProperty("--my", `${event.clientY - rect.top}px`);
    }, { passive: true });
  });
}

function initAnimations() {
  window.__intclipHeroScroll = 0;
  const gsap = window.gsap;
  if (!gsap || prefersReducedMotion()) return;
  if (window.ScrollTrigger) {
    gsap.registerPlugin(window.ScrollTrigger);
  }

  // Hero entrance choreography
  const heroTl = gsap.timeline({ defaults: { ease: "power3.out" } });
  heroTl
    .from(".hero h1", { y: 18, opacity: 0, duration: 0.56, clearProps: "transform" })
    .from(".hero-subtitle", { y: 14, opacity: 0, duration: 0.48, clearProps: "transform" }, "-=0.34")
    .from(".hero-actions .btn", { y: 12, opacity: 0, duration: 0.4, stagger: 0.06, clearProps: "transform" }, "-=0.3")
    .from(".hero-meta", { opacity: 0, duration: 0.36 }, "-=0.22")
    .from(".preview-tabs", { y: 10, opacity: 0, duration: 0.38, clearProps: "transform" }, "-=0.25")
    .from("#stage-frame", { opacity: 0, duration: 0.6 }, "-=0.35");

  if (!window.ScrollTrigger) return;

  // Scrubbed Hero ScrollTrigger: drives Three.js camera depth
  window.ScrollTrigger.create({
    trigger: ".hero",
    start: "top top",
    end: "bottom top",
    scrub: true,
    onUpdate: self => {
      window.__intclipHeroScroll = self.progress;
    }
  });

  // Subtle 3D tilt that finishes straightening as soon as you scroll onto the preview window
  const stageFrame = document.getElementById("stage-frame");
  if (stageFrame) {
    gsap.fromTo(
      stageFrame,
      { rotateX: 10, scale: 0.95, transformOrigin: "center top" },
      {
        rotateX: 0,
        scale: 1,
        ease: "none",
        scrollTrigger: {
          trigger: ".hero",
          start: "top top",
          end: "+=340",
          scrub: 0.45
        }
      }
    );
  }

  // Section headings reveal
  gsap.utils.toArray(".section-head").forEach(head => {
    gsap.from(head, {
      y: 18,
      opacity: 0,
      duration: 0.52,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: head, start: "top 88%", once: true }
    });
  });

  // Staggered card grids
  const grids = [
    { container: ".modes-grid", items: ".mode-card", stagger: 0.1 },
    { container: ".bento-grid", items: ".bento-card", stagger: 0.06 },
    { container: ".download-grid", items: ".download-card", stagger: 0.08 },
    { container: ".steps-grid", items: ".step-card", stagger: 0.1 }
  ];
  grids.forEach(({ container, items, stagger }) => {
    const el = document.querySelector(container);
    if (!el) return;
    gsap.from(items, {
      y: 20,
      opacity: 0,
      duration: 0.5,
      stagger,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 86%", once: true }
    });
  });

  // Animate parallel download lanes sweeping across when Bento enters view
  const pipeline = document.querySelector(".micro-pipeline");
  if (pipeline) {
    gsap.from(".micro-pipeline .lane span", {
      scaleX: 0,
      transformOrigin: "left center",
      duration: 0.85,
      stagger: 0.08,
      ease: "power3.out",
      scrollTrigger: { trigger: pipeline, start: "top 88%", once: true }
    });
  }

  // Draw the horizontal connector line across How It Works steps
  const connectorPath = document.querySelector(".steps-connector path");
  if (connectorPath && typeof connectorPath.getTotalLength === "function") {
    const length = connectorPath.getTotalLength();
    gsap.set(connectorPath, { strokeDasharray: length, strokeDashoffset: length });
    gsap.to(connectorPath, {
      strokeDashoffset: 0,
      duration: 0.9,
      ease: "power2.out",
      scrollTrigger: { trigger: ".steps-wrap", start: "top 84%", once: true }
    });
  }

  [".checksum-bar", ".security-box"].forEach(selector => {
    const el = document.querySelector(selector);
    if (!el) return;
    gsap.from(el, {
      y: 16,
      opacity: 0,
      duration: 0.46,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 88%", once: true }
    });
  });
}

initHeaderScroll();
initPreviewTabs();
initInteractiveMockup();
initExtensionMockupToggle();
initSettingsMockupTabs();
initCardSpotlight();
initAnimations();
loadLatestRelease();
