// Detect HTML5 video playback, including videos inside accessible frames.
(() => {
  if (window.__hlsAutoDetectInstalled) return;
  window.__hlsAutoDetectInstalled = true;

  const notify = (type) => {
    try { chrome.runtime.sendMessage({ type }).catch(() => {}); } catch {}
  };
  const playing = new WeakSet();

  const isPlayableVideo = (v) => {
    if (!v) return false;
    const hasSource = Boolean(v.currentSrc || v.src || v.querySelector("source[src]") || v.readyState >= 2);
    if (!hasSource) return false;
    const rect = v.getBoundingClientRect();
    return (v.videoWidth >= 160 && v.videoHeight >= 90) || (rect.width >= 160 && rect.height >= 90);
  };

  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message?.type !== "GET_VIDEO_INFO") return;
    const video = [...document.querySelectorAll("video")].find(isPlayableVideo) || null;
    // Let the top frame or a frame that actually hosts a playable <video> answer first.
    if (window !== window.top && !video) return;
    const title = document.querySelector('meta[property="og:title"]')?.content || document.title || video?.getAttribute("title") || video?.getAttribute("aria-label") || "";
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
    sendResponse({ hasVideo: Boolean(video), title, poster, videoFrame });
  });

  function attach(video) {
    if (video.__hlsDetectAttached) return;
    video.__hlsDetectAttached = true;
    video.addEventListener("playing", () => {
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
    }
  });
  observer.observe(document.documentElement, { childList: true, subtree: true });
})();
