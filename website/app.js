const RELEASE_API = "https://api.github.com/repos/ichsnn/IntClip/releases/latest";
const RELEASES_PAGE = "https://github.com/ichsnn/IntClip/releases";

const SAMPLE_JOBS = [
  {
    title: "conference-keynote-1080p.mp4",
    thumbClass: "thumb-1",
    status: "Downloading",
    statusClass: "downloading",
    progressLabel: "Progress",
    progress: 70,
    size: "86.4 MB",
    speed: "14.2 MB/s",
    segments: "42 / 60",
    quality: "1080p · ~4.2 Mbps",
    route: "proxy",
    location: "Downloads\\IntClip",
    active: true
  },
  {
    title: "product-walkthrough-720p.mp4",
    thumbClass: "thumb-2",
    status: "Completed",
    statusClass: "completed",
    progressLabel: "Completed",
    progress: 100,
    size: "138.8 MB",
    speed: "—",
    segments: "48 / 48",
    quality: "720p · fMP4",
    route: "direct",
    location: "Downloads\\IntClip",
    active: false
  },
  {
    title: "rust-engine-architecture-demo.mp4",
    thumbClass: "thumb-3",
    status: "Completed",
    statusClass: "completed",
    progressLabel: "Completed",
    progress: 100,
    size: "53.1 MB",
    speed: "—",
    segments: "—",
    quality: "1080p · Web URL",
    route: "proxy",
    location: ".\\downloads",
    active: false
  }
];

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
      setText("release-badge-text", `Latest Release v${version} · Windows x64`);
      setText("download-subtitle", `Currently pointing to IntClip v${version} from GitHub Releases.`);
      setText("installer-version", `v${version}`);
      setText("portable-version", `v${version}`);
      setText("extension-version", `v${version}`);
    }
    setLink("release-badge", releaseUrl);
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

function initPreviewTabs() {
  const tabs = document.querySelectorAll(".preview-tab");
  const panels = {
    desktop: document.getElementById("preview-desktop"),
    extension: document.getElementById("preview-extension"),
    settings: document.getElementById("preview-settings")
  };

  tabs.forEach(tab => {
    tab.addEventListener("click", () => {
      const target = tab.dataset.preview;
      tabs.forEach(btn => {
        const active = btn === tab;
        btn.classList.toggle("active", active);
        btn.setAttribute("aria-selected", String(active));
      });
      Object.entries(panels).forEach(([key, panel]) => {
        if (panel) panel.hidden = key !== target;
      });
      const activePanel = panels[target];
      if (activePanel && window.gsap && !prefersReducedMotion()) {
        window.gsap.fromTo(
          activePanel,
          { opacity: 0, y: 10 },
          { opacity: 1, y: 0, duration: 0.28, ease: "power2.out", clearProps: "transform" }
        );
      }
    });
  });
}

function initInteractiveMockup() {
  const rows = document.querySelectorAll(".app-job-row[data-job]");
  const detailsPane = document.getElementById("mock-details-pane");
  const closeBtn = document.getElementById("mock-close-details");
  const thumb = document.getElementById("detail-thumb");
  const statusPill = document.getElementById("detail-status-pill");
  const progressBar = document.getElementById("detail-progress-bar");
  const cancelBtn = document.getElementById("detail-cancel-btn");
  const playBtn = document.getElementById("detail-play-btn");
  const folderBtn = document.getElementById("detail-folder-btn");
  const deleteBtn = document.getElementById("detail-delete-btn");
  if (!rows.length || !thumb) return;

  function selectJob(row) {
    const index = Number(row.dataset.job);
    const job = SAMPLE_JOBS[index];
    if (!job) return;

    rows.forEach(item => {
      const selected = item === row;
      item.classList.toggle("active", selected);
      item.setAttribute("aria-selected", String(selected));
    });

    if (detailsPane) detailsPane.hidden = false;
    thumb.className = `app-detail-thumb ${job.thumbClass}`;
    setText("detail-title", job.title);
    if (statusPill) {
      statusPill.textContent = job.status;
      statusPill.className = `app-pill ${job.statusClass}`;
    }
    setText("detail-progress-label", job.progressLabel);
    setText("detail-progress-value", `${job.progress}%`);
    if (progressBar) progressBar.style.width = `${job.progress}%`;
    setText("detail-size", job.size);
    setText("detail-speed", job.speed);
    setText("detail-segments", job.segments);
    setText("detail-quality", job.quality);
    setText("detail-route", job.route);
    setText("detail-location", job.location);

    if (cancelBtn) cancelBtn.hidden = !job.active;
    if (playBtn) playBtn.hidden = job.active;
    if (folderBtn) folderBtn.hidden = job.active;
    if (deleteBtn) deleteBtn.hidden = job.active;
  }

  rows.forEach(row => {
    row.addEventListener("click", () => selectJob(row));
    row.addEventListener("keydown", event => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        selectJob(row);
      }
    });
  });

  if (closeBtn && detailsPane) {
    closeBtn.addEventListener("click", () => {
      detailsPane.hidden = true;
      rows.forEach(item => {
        item.classList.remove("active");
        item.setAttribute("aria-selected", "false");
      });
    });
  }
}

function initExtensionMockupToggle() {
  const home = document.getElementById("ext-home-view");
  const history = document.getElementById("ext-history-view");
  const openBtn = document.getElementById("ext-open-history");
  const backBtn = document.getElementById("ext-history-back");
  if (!home || !history || !openBtn || !backBtn) return;

  openBtn.addEventListener("click", () => {
    home.hidden = true;
    history.hidden = false;
    setText("ext-footer-status", "Completed downloads");
  });
  backBtn.addEventListener("click", () => {
    history.hidden = true;
    home.hidden = false;
    setText("ext-footer-status", "Ready");
  });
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

function initCopyButton() {
  const btn = document.getElementById("copy-ffmpeg");
  const code = document.getElementById("ffmpeg-cmd");
  if (!btn || !code) return;

  btn.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent.trim());
      btn.textContent = "Copied";
      setTimeout(() => { btn.textContent = "Copy"; }, 1800);
    } catch {
      btn.textContent = "Select text";
      setTimeout(() => { btn.textContent = "Copy"; }, 1800);
    }
  });
}

function initAnimations() {
  const gsap = window.gsap;
  if (!gsap || prefersReducedMotion()) return;
  if (window.ScrollTrigger) {
    gsap.registerPlugin(window.ScrollTrigger);
  }

  const heroTl = gsap.timeline({ defaults: { ease: "power3.out" } });
  heroTl
    .from(".release-pill", { y: 10, opacity: 0, duration: 0.42, clearProps: "transform" })
    .from(".hero h1", { y: 16, opacity: 0, duration: 0.52, clearProps: "transform" }, "-=0.26")
    .from(".hero-subtitle", { y: 12, opacity: 0, duration: 0.46, clearProps: "transform" }, "-=0.32")
    .from(".hero-actions .btn", { y: 10, opacity: 0, duration: 0.38, stagger: 0.06, clearProps: "transform" }, "-=0.28")
    .from(".hero-meta", { opacity: 0, duration: 0.35 }, "-=0.22")
    .from(".hero-stage", { y: 20, opacity: 0, duration: 0.62, clearProps: "transform" }, "-=0.45");

  if (!window.ScrollTrigger) return;

  gsap.utils.toArray(".section-head").forEach(head => {
    gsap.from(head, {
      y: 16,
      opacity: 0,
      duration: 0.48,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: head, start: "top 88%", once: true }
    });
  });

  const grids = [
    { container: ".bento-grid", items: ".bento-card", stagger: 0.06 },
    { container: ".download-grid", items: ".download-card", stagger: 0.08 },
    { container: ".steps-grid", items: ".step-card", stagger: 0.08 }
  ];
  grids.forEach(({ container, items, stagger }) => {
    const el = document.querySelector(container);
    if (!el) return;
    gsap.from(items, {
      y: 18,
      opacity: 0,
      duration: 0.46,
      stagger,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 86%", once: true }
    });
  });

  [".checksum-bar", ".security-box"].forEach(selector => {
    const el = document.querySelector(selector);
    if (!el) return;
    gsap.from(el, {
      y: 14,
      opacity: 0,
      duration: 0.44,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 88%", once: true }
    });
  });
}

initPreviewTabs();
initInteractiveMockup();
initExtensionMockupToggle();
initSettingsMockupTabs();
initCardSpotlight();
initCopyButton();
initAnimations();
loadLatestRelease();
