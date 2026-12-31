// Detect HTML5 video playback, including videos inside accessible frames.
(() => {
  if (window.__hlsAutoDetectInstalled) return;
  window.__hlsAutoDetectInstalled = true;

  const notify = (type, extra = {}) => {
    try { chrome.runtime.sendMessage({ type, ...extra }).catch(() => {}); } catch {}
  };
  const playing = new WeakSet();
  const DIRECT_VIDEO_URL_RE = /\.(?:mp4|webm|m4v|mov|mkv)(?:$|[?#])/i;
  const IGNORED_MEDIA_SEGMENT_RE = /\.(?:m4s|m4f|ts|mts|m2ts|cmfv|cmfa|cmft|f4f)(?:$|[?#])|(?:^|\/)(?:init(?:[_-]|[^/]*)\.mp4|seg(?:ment)?[-_]?\d+[^/?#]*\.mp4|chunk[-_]?\d+[^/?#]*\.mp4|frag[-_]?\d+[^/?#]*\.mp4)(?:$|[?#])/i;
  const reportedDirectUrls = new Set();

  const isPlayableVideo = (v) => {
    if (!v) return false;
    const hasSource = Boolean(v.currentSrc || v.src || v.querySelector("source[src]") || v.readyState >= 2);
    if (!hasSource) return false;
    const rect = v.getBoundingClientRect();
    return (v.videoWidth >= 160 && v.videoHeight >= 90) || (rect.width >= 160 && rect.height >= 90);
  };

  const extractPageTitle = (video) => {
    const clean = (raw) => String(raw || "").trim();
    const host = location.hostname.toLowerCase();
    if (host === "youtube.com" || host.endsWith(".youtube.com")) {
      const watchTitle = clean(document.querySelector("ytd-watch-metadata h1, #title h1")?.textContent);
      if (watchTitle && watchTitle.toLowerCase() !== "youtube") return watchTitle;
      const docTitle = clean(document.title)
        .replace(/^\(\d+\)\s+/, "")
        .replace(/\s+-\s+YouTube$/i, "")
        .trim();
      if (docTitle && docTitle.toLowerCase() !== "youtube") return docTitle;
    }
    const docTitle = clean(document.title);
    if (docTitle) return docTitle;
    const ogTitle = clean(document.querySelector('meta[property="og:title"]')?.content);
    if (ogTitle) return ogTitle;
    return clean(video?.getAttribute("title") || video?.getAttribute("aria-label"));
  };

  const findBestVideo = () => {
    const videos = [...document.querySelectorAll("video")].filter(isPlayableVideo);
    return videos.find(v => !v.paused && !v.ended) || videos[0] || null;
  };

  const clearLastReported = (video) => {
    const prev = video?.__lastReportedDirectUrl || "";
    if (!prev) return;
    reportedDirectUrls.delete(prev);
    delete video.__lastReportedDirectUrl;
    notify("DIRECT_VIDEO_REMOVED", { url: prev });
  };

  const reportDirectVideo = (video, force = false) => {
    if (!video || video.error || video.networkState === 3) {
      clearLastReported(video);
      return;
    }
    const src = video.currentSrc
      || (video.readyState >= 1 ? (video.src || video.querySelector("source[src]")?.src || "") : "");
    if (!src || !/^https?:\/\//i.test(src) || IGNORED_MEDIA_SEGMENT_RE.test(src)) {
      if (video.__lastReportedDirectUrl) clearLastReported(video);
      return;
    }
    if (!DIRECT_VIDEO_URL_RE.test(src) && !isPlayableVideo(video)) return;
    if (video.__lastReportedDirectUrl && video.__lastReportedDirectUrl !== src) {
      clearLastReported(video);
    }
    if (!force && reportedDirectUrls.has(src)) return;
    reportedDirectUrls.add(src);
    video.__lastReportedDirectUrl = src;
    const duration = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : null;
    notify("DIRECT_VIDEO_FOUND", { url: src, duration });
  };

  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message?.type === "SCAN_DIRECT_VIDEOS") {
      document.querySelectorAll("video").forEach(v => reportDirectVideo(v, true));
      sendResponse({ ok: true });
      return;
    }
    if (message?.type === "GET_VIDEO_TIME") {
      const video = findBestVideo();
      if (!video) return;
      const currentTime = Number.isFinite(video.currentTime) && video.currentTime >= 0 ? video.currentTime : null;
      const duration = Number.isFinite(video.duration) && video.duration > 0 ? video.duration : null;
      sendResponse({ currentTime, duration });
      return;
    }
    if (message?.type !== "GET_VIDEO_INFO") return;
    const video = findBestVideo();
    // Let the top frame or a frame that actually hosts a playable <video> answer first.
    if (window !== window.top && !video) return;
    const title = extractPageTitle(video);
    const rawPoster = video?.poster || document.querySelector('meta[property="og:image"]')?.content || null;
    let poster = null;
    try { if (rawPoster) poster = new URL(rawPoster, location.href).href; } catch { /* Ignore malformed poster URLs. */ }
    let videoFrame = null;
    if (video?.readyState >= 2 && video.videoWidth && video.videoHeight) {
      try {
        const canvas = document.createElement("canvas");
        canvas.width = Math.min(480, video.videoWidth);
        canvas.height = Math.round(canvas.width * video.videoHeight / video.videoWidth);
        canvas.getContext("2d").drawImage(video, 0, 0, canvas.width, canvas.height);
        videoFrame = canvas.toDataURL("image/jpeg", 0.72);
      } catch { /* Cross-origin media may prevent canvas capture; use the playlist sample instead. */ }
    }
    const currentTime = video && Number.isFinite(video.currentTime) && video.currentTime >= 0 ? video.currentTime : null;
    const duration = video && Number.isFinite(video.duration) && video.duration > 0 ? video.duration : null;
    sendResponse({ hasVideo: Boolean(video), title, poster, videoFrame, currentTime, duration });
  });

  function attach(video) {
    if (video.__hlsDetectAttached) return;
    video.__hlsDetectAttached = true;
    reportDirectVideo(video);
    for (const evt of ["loadedmetadata", "loadeddata", "canplay", "emptied", "loadstart"]) {
      video.addEventListener(evt, () => reportDirectVideo(video), true);
    }
    video.addEventListener("playing", () => {
      reportDirectVideo(video);
      if (!isPlayableVideo(video)) return;
      playing.add(video);
      notify("VIDEO_PLAYING");
    }, true);
    video.addEventListener("pause", () => {
      playing.delete(video);
      // Keep the tab marked active if another video element is still playing.
      const anotherPlaying = [...document.querySelectorAll("video")].some(v => v !== video && !v.paused && !v.ended);
      if (!anotherPlaying) notify("VIDEO_STOPPED");
    }, true);
    video.addEventListener("ended", () => {
      playing.delete(video);
      const anotherPlaying = [...document.querySelectorAll("video")].some(v => v !== video && !v.paused && !v.ended);
      if (!anotherPlaying) notify("VIDEO_STOPPED");
    }, true);
  }

  document.querySelectorAll("video").forEach(attach);
  const observer = new MutationObserver(records => {
    for (const record of records) {
      for (const node of record.addedNodes) {
        if (node.nodeType !== 1) continue;
        if (node.tagName === "VIDEO") attach(node);
        node.querySelectorAll?.("video").forEach(attach);
      }
      for (const node of record.removedNodes) {
        if (node.nodeType !== 1) continue;
        if (node.tagName === "VIDEO" && !node.isConnected) clearLastReported(node);
        node.querySelectorAll?.("video").forEach(v => {
          if (!v.isConnected) clearLastReported(v);
        });
      }
    }
  });
  observer.observe(document.documentElement, { childList: true, subtree: true });
  if (window !== window.top) {
    window.addEventListener("pagehide", () => notify("FRAME_UNLOADED"));
  }
})();
