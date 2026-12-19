const RELEASE_API = "https://api.github.com/repos/ichsnn/IntClip/releases/latest";
const RELEASES_PAGE = "https://github.com/ichsnn/IntClip/releases";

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
    // Keep default GitHub Releases page fallback links when offline or before first release.
  }
}

function prefersReducedMotion() {
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

function initPreviewTabs() {
  const tabs = document.querySelectorAll(".preview-tab");
  tabs.forEach(tab => {
    tab.addEventListener("click", () => {
      const target = tab.dataset.preview;
      tabs.forEach(btn => {
        const active = btn === tab;
        btn.classList.toggle("active", active);
        btn.setAttribute("aria-selected", String(active));
      });
      const desktopPanel = document.getElementById("preview-desktop");
      const extPanel = document.getElementById("preview-extension");
      desktopPanel.hidden = target !== "desktop";
      extPanel.hidden = target !== "extension";
      const activePanel = target === "desktop" ? desktopPanel : extPanel;
      if (window.gsap && !prefersReducedMotion()) {
        window.gsap.fromTo(
          activePanel,
          { opacity: 0, y: 12, scale: 0.985 },
          { opacity: 1, y: 0, scale: 1, duration: 0.34, ease: "power2.out", clearProps: "transform" }
        );
      }
    });
  });
}

function initCopyButton() {
  const btn = document.getElementById("copy-ffmpeg");
  const code = document.getElementById("ffmpeg-cmd");
  if (!btn || !code) return;
  btn.addEventListener("click", async () => {
    if (window.gsap && !prefersReducedMotion()) {
      window.gsap.fromTo(
        btn,
        { scale: 0.92 },
        { scale: 1, duration: 0.28, ease: "back.out(2.2)", clearProps: "transform" }
      );
    }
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

  // Hero entrance choreography
  const heroTl = gsap.timeline({ defaults: { ease: "power3.out" } });
  heroTl
    .from(".release-pill", { y: 14, opacity: 0, duration: 0.45, clearProps: "transform" })
    .from(".hero h1", { y: 20, opacity: 0, duration: 0.58, clearProps: "transform" }, "-=0.28")
    .from(".hero-subtitle", { y: 16, opacity: 0, duration: 0.5, clearProps: "transform" }, "-=0.35")
    .from(".hero-actions .btn", { y: 14, opacity: 0, duration: 0.42, stagger: 0.07, clearProps: "transform" }, "-=0.3")
    .from(".hero-meta", { opacity: 0, duration: 0.4 }, "-=0.25")
    .from(".hero-preview", { y: 24, opacity: 0, scale: 0.98, duration: 0.65, clearProps: "transform" }, "-=0.65");

  // Subtle floating mockup + animated progress fill inside hero preview
  gsap.to(".hero-preview", {
    y: -5,
    duration: 3.6,
    repeat: -1,
    yoyo: true,
    ease: "sine.inOut",
    delay: 0.8
  });
  gsap.from(".mock-bar span", {
    scaleX: 0,
    transformOrigin: "left center",
    duration: 1.0,
    ease: "power2.out",
    delay: 0.55
  });

  if (!window.ScrollTrigger) return;

  // Section headings
  gsap.utils.toArray(".section-head").forEach(head => {
    gsap.from(head, {
      y: 20,
      opacity: 0,
      duration: 0.55,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: head, start: "top 88%", once: true }
    });
  });

  // Staggered card grids
  const grids = [
    { container: ".features-grid", items: ".feature-card", stagger: 0.08 },
    { container: ".download-grid", items: ".download-card", stagger: 0.1 },
    { container: ".steps-grid", items: ".step-card", stagger: 0.1 }
  ];
  grids.forEach(({ container, items, stagger }) => {
    const el = document.querySelector(container);
    if (!el) return;
    gsap.from(items, {
      y: 22,
      opacity: 0,
      duration: 0.52,
      stagger,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 85%", once: true }
    });
  });

  // Checksum bar & Privacy callout
  [".checksum-bar", ".security-box"].forEach(selector => {
    const el = document.querySelector(selector);
    if (!el) return;
    gsap.from(el, {
      y: 18,
      opacity: 0,
      duration: 0.5,
      ease: "power2.out",
      clearProps: "transform",
      scrollTrigger: { trigger: el, start: "top 88%", once: true }
    });
  });
}

initPreviewTabs();
initCopyButton();
initAnimations();
loadLatestRelease();
