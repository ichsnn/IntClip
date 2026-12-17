// Detect HTML5 video playback, including videos inside accessible frames.
(() => {
  if (window.__hlsAutoDetectInstalled) return;
  window.__hlsAutoDetectInstalled = true;

  const notify = (type) => {
    try { chrome.runtime.sendMessage({ type }).catch(() => {}); } catch {}
  };
  const playing = new WeakSet();

  chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message?.type !== "GET_VIDEO_INFO") return;
    const video = [...document.querySelectorAll("video")].find(v => v.currentSrc || v.src) || document.querySelector("video");
    const title = video?.getAttribute("title") || video?.getAttribute("aria-label") || document.querySelector('meta[property="og:title"]')?.content || document.title;
    const poster = video?.poster || document.querySelector('meta[property="og:image"]')?.content || null;
    sendResponse({ title, poster });
  });

  function attach(video) {
    if (video.__hlsDetectAttached) return;
    video.__hlsDetectAttached = true;
    video.addEventListener("playing", () => {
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
