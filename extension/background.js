// Track video playback per tab and collect HLS playlist requests only while playback is active.
const playingFramesByTab = new Map();
const isTabPlaying = tabId => (playingFramesByTab.get(tabId)?.size || 0) > 0;
const streamsByTab = new Map();
const redirectsByTab = new Map();
const mediaHeadersByTab = new Map();
const sessionHeadersByTab = new Map();
const pendingReqHeadersById = new Map();
let useBrowserSession = false;
const KNOWN_VIDEO_PAGE_RE = /^https?:\/\/([^/]+\.)?(youtube\.com\/(watch|shorts|live)|youtu\.be\/|vimeo\.com\/\d+|twitch\.tv\/|dailymotion\.com\/video\/|tiktok\.com\/|bilibili\.com\/video\/)/i;
const SEARCH_ENGINE_PAGE_RE = /^https?:\/\/([^/]+\.)?(google\.[a-z.]+(?:\/(?:$|search|webhp|imghp))|bing\.com\/(?:$|search)|duckduckgo\.com\/|search\.yahoo\.com\/)/i;
const DIRECT_VIDEO_URL_RE = /\.(?:mp4|webm|m4v|mov|mkv)(?:$|[?#])/i;
const DIRECT_VIDEO_MIME_RE = /^video\/(?!(?:mp2t|iso\.segment)\b)/i;
const NON_VIDEO_MIME_RE = /^(?:text\/|image\/|font\/|application\/(?:json|javascript|ecmascript|xml|xhtml\+xml|pdf|zip|x-www-form-urlencoded))/i;
const IGNORED_MEDIA_SEGMENT_RE = /\.(?:m4s|m4f|ts|mts|m2ts|cmfv|cmfa|cmft|f4f)(?:$|[?#])|(?:^|\/)(?:init(?:[_-]|[^/]*)\.mp4|seg(?:ment)?[-_]?\d+[^/?#]*\.mp4|chunk[-_]?\d+[^/?#]*\.mp4|frag[-_]?\d+[^/?#]*\.mp4)(?:$|[?#])/i;
const STREAM_REQUEST_HINT_RE = /(?:\.m3u8|\.(?:mp4|webm|m4v|mov|mkv)|\/videoplayback|\/get_video)(?:$|[?#])/i;
const MIN_DIRECT_VIDEO_BYTES = 512 * 1024;
const MAX_STREAMS_PER_TAB = 30;
const JOB_IDS_KEY = "trackedJobIds";
const JOBS_KEY = "downloadJobs";
const JOB_ALARM = "syncDownloadJobs";
const UPDATE_ALARM = "checkExtensionUpdate";
const UPDATE_INFO_KEY = "extensionUpdateInfo";
const AUTO_UPDATE_KEY = "autoCheckUpdates";
const RELEASE_API = "https://api.github.com/repos/ichsnn/IntClip/releases/latest";
const volatileStorage = new Map();
const localGet = keys => chrome.storage?.local ? chrome.storage.local.get(keys) : Promise.resolve(Object.fromEntries((Array.isArray(keys) ? keys : Object.keys(keys)).filter(key => volatileStorage.has(key)).map(key => [key, volatileStorage.get(key)])));
const localSet = values => {
  if (chrome.storage?.local) return chrome.storage.local.set(values);
  for (const [key, value] of Object.entries(values)) volatileStorage.set(key, value);
  return Promise.resolve();
};
const sessionGet = async key => chrome.storage?.session ? chrome.storage.session.get(key) : { [key]: volatileStorage.get(key) };
const sessionSet = values => {
  if (chrome.storage?.session) return chrome.storage.session.set(values);
  for (const [key, value] of Object.entries(values)) volatileStorage.set(key, value);
  return Promise.resolve();
};
const sessionRemove = key => {
  if (chrome.storage?.session) return chrome.storage.session.remove(key);
  volatileStorage.delete(key);
  return Promise.resolve();
};
localGet(["useBrowserSession"]).then(saved => { useBrowserSession = saved.useBrowserSession === true; }).catch(() => {});

async function syncJobs() {
  try {
    const response = await fetch("http://127.0.0.1:8787/jobs", {
      mode: "cors",
      headers: { "X-IntClip-Client": "extension" }
    });
    if (!response.ok) return;
    const { jobs = [] } = await response.json();
    const stored = await localGet([JOB_IDS_KEY]);
    const ids = [...new Set([...(stored[JOB_IDS_KEY] || []), ...jobs.map(job => job.id)])].slice(-50);
    const byId = new Map(jobs.map(job => [job.id, job]));
    const tracked = ids.map(id => byId.get(id)).filter(Boolean);
    await localSet({ [JOB_IDS_KEY]: ids, [JOBS_KEY]: tracked });
  } catch { /* Engine availability is shown by the popup. */ }
}

function parseSemver(raw) {
  const withoutBuild = String(raw || "").trim().replace(/^v/i, "").split("+")[0];
  const dashIdx = withoutBuild.indexOf("-");
  const core = dashIdx >= 0 ? withoutBuild.slice(0, dashIdx) : withoutBuild;
  const pre = dashIdx >= 0 ? withoutBuild.slice(dashIdx + 1).trim() : "";
  const parts = core.split(".");
  if (parts.length < 1 || parts.length > 3) return null;
  const nums = [0, 1, 2].map(i => Number(parts[i] ?? 0));
  if (!nums.every(n => Number.isInteger(n) && n >= 0)) return null;
  return { nums, pre };
}

function comparePrerelease(a, b) {
  if (!a && !b) return 0;
  if (!a) return 1;
  if (!b) return -1;
  const pa = a.split(".");
  const pb = b.split(".");
  const len = Math.min(pa.length, pb.length);
  for (let i = 0; i < len; i++) {
    const na = /^\d+$/.test(pa[i]) ? Number(pa[i]) : null;
    const nb = /^\d+$/.test(pb[i]) ? Number(pb[i]) : null;
    if (na !== null && nb !== null) {
      if (na !== nb) return na > nb ? 1 : -1;
    } else if (na !== null) {
      return -1;
    } else if (nb !== null) {
      return 1;
    } else if (pa[i] !== pb[i]) {
      return pa[i] > pb[i] ? 1 : -1;
    }
  }
  return pa.length === pb.length ? 0 : (pa.length > pb.length ? 1 : -1);
}

function isNewerVersion(latest, current) {
  const l = parseSemver(latest);
  const c = parseSemver(current);
  if (!l || !c) return false;
  for (let i = 0; i < 3; i++) {
    if (l.nums[i] !== c.nums[i]) return l.nums[i] > c.nums[i];
  }
  return comparePrerelease(l.pre, c.pre) > 0;
}

async function checkExtensionUpdate(manual = false) {
  const manifest = chrome.runtime?.getManifest?.();
  const currentVersion = manifest?.version_name || manifest?.version || "0.2.0";
  if (!manual) {
    const saved = await localGet({ [AUTO_UPDATE_KEY]: true });
    if (saved[AUTO_UPDATE_KEY] === false) return null;
  }

  // Trigger Chrome/Edge native auto-update when managed by a store or CRX update_url.
  if (chrome.runtime?.requestUpdateCheck) {
    try {
      chrome.runtime.requestUpdateCheck((status, details) => {
        if (status === "update_available" && details?.version) {
          chrome.action?.setBadgeText?.({ text: "NEW" });
          chrome.action?.setBadgeBackgroundColor?.({ color: "#38bdf8" });
        }
      });
    } catch { /* Unpacked extensions ignore requestUpdateCheck */ }
  }

  try {
    const response = await fetch(RELEASE_API, {
      headers: { Accept: "application/vnd.github+json" }
    });
    if (response.status === 404) {
      const info = {
        currentVersion,
        latestVersion: currentVersion,
        updateAvailable: false,
        noReleaseYet: true,
        releaseUrl: "https://github.com/ichsnn/IntClip/releases",
        extensionAssetUrl: null,
        checkedAt: Date.now()
      };
      await localSet({ [UPDATE_INFO_KEY]: info });
      chrome.action?.setBadgeText?.({ text: "" });
      return info;
    }
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const data = await response.json();
    const latestVersion = String(data.tag_name || currentVersion).replace(/^v/i, "");
    const updateAvailable = isNewerVersion(latestVersion, currentVersion);
    const assets = Array.isArray(data.assets) ? data.assets : [];
    const extAsset = assets.find(a => {
      const name = String(a?.name || "").toLowerCase();
      return name.includes("extension") && name.endsWith(".zip");
    });
    const info = {
      currentVersion,
      latestVersion,
      updateAvailable,
      noReleaseYet: false,
      releaseUrl: data.html_url || "https://github.com/ichsnn/IntClip/releases",
      extensionAssetUrl: extAsset?.browser_download_url || null,
      checkedAt: Date.now()
    };
    await localSet({ [UPDATE_INFO_KEY]: info });
    if (updateAvailable) {
      chrome.action?.setBadgeText?.({ text: "NEW" });
      chrome.action?.setBadgeBackgroundColor?.({ color: "#38bdf8" });
    } else {
      chrome.action?.setBadgeText?.({ text: "" });
    }
    return info;
  } catch (error) {
    return {
      currentVersion,
      latestVersion: currentVersion,
      updateAvailable: false,
      error: error.message || "Update check failed",
      checkedAt: Date.now()
    };
  }
}

if (chrome.runtime?.onUpdateAvailable) {
  chrome.runtime.onUpdateAvailable.addListener(async () => {
    const stored = await localGet([JOBS_KEY]);
    const hasActive = (stored[JOBS_KEY] || []).some(j => !["completed", "error", "cancelled", "paused"].includes(j.status));
    if (!hasActive) {
      chrome.runtime.reload();
    }
  });
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.alarms.create(JOB_ALARM, { periodInMinutes: 0.5 });
  chrome.alarms.create(UPDATE_ALARM, { periodInMinutes: 720 });
  syncJobs();
  checkExtensionUpdate(false);
});
chrome.runtime.onStartup.addListener(() => {
  chrome.alarms.create(JOB_ALARM, { periodInMinutes: 0.5 });
  chrome.alarms.create(UPDATE_ALARM, { periodInMinutes: 720 });
  syncJobs();
  checkExtensionUpdate(false);
});
chrome.alarms.onAlarm.addListener(alarm => {
  if (alarm.name === JOB_ALARM) syncJobs();
  if (alarm.name === UPDATE_ALARM) checkExtensionUpdate(false);
});
chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type === "CHECK_EXTENSION_UPDATE") {
    checkExtensionUpdate(message.manual === true).then(info => sendResponse(info));
    return true;
  }
  if (message?.type === "SET_BROWSER_SESSION") {
    useBrowserSession = message.enabled === true;
    if (!useBrowserSession) sessionHeadersByTab.clear();
    sendResponse({ ok: true });
    return;
  }
  if (message?.type === "TRACK_JOB" && typeof message.id === "string") {
    (async () => {
      const stored = await localGet([JOB_IDS_KEY]);
      const ids = [...new Set([...(stored[JOB_IDS_KEY] || []), message.id])].slice(-50);
      await localSet({ [JOB_IDS_KEY]: ids });
      await syncJobs();
      sendResponse({ ok: true });
    })();
    return true;
  }
  if (message?.type === "SYNC_JOBS") {
    syncJobs().then(() => sendResponse({ ok: true }));
    return true;
  }
});

function extractTotalMediaBytes(headers = []) {
  const contentRange = headers.find(h => h.name.toLowerCase() === "content-range")?.value || "";
  const rangeMatch = /\/\s*(\d+)\s*$/i.exec(contentRange);
  if (rangeMatch) {
    const total = Number(rangeMatch[1]);
    if (Number.isFinite(total) && total > 0) return total;
  }
  const contentLength = headers.find(h => h.name.toLowerCase() === "content-length")?.value || "";
  const len = Number(contentLength.trim());
  return Number.isFinite(len) && len > 0 ? len : null;
}

function extractDirectTitleFromUrl(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    const segments = parsed.pathname.split("/").filter(Boolean);
    if (!segments.length) return null;
    const decoded = decodeURIComponent(segments[segments.length - 1]);
    const stem = decoded.replace(/\.(?:mp4|webm|m4v|mov|mkv)$/i, "").trim();
    if (!stem || /^\d+$/.test(stem) || /^(?:video|videoplayback|get_video|stream|media|play|index)$/i.test(stem)) return null;
    return stem;
  } catch {
    return null;
  }
}

function followRedirectTarget(tabId, rawUrl) {
  const byFrom = redirectsByTab.get(tabId);
  if (!byFrom || !rawUrl) return rawUrl;
  let cur = rawUrl;
  const visited = new Set([cur]);
  for (let i = 0; i < 6; i++) {
    const next = byFrom.get(cur);
    if (!next || visited.has(next)) break;
    visited.add(next);
    cur = next;
  }
  return cur;
}

function addStream(tabId, url, source, sourceType = "hls", extra = {}) {
  if (!Number.isInteger(tabId) || tabId < 0 || !url || !/^https?:\/\//i.test(url)) return;
  let list = streamsByTab.get(tabId);
  if (!list) streamsByTab.set(tabId, list = []);
  const finalUrl = followRedirectTarget(tabId, url);
  const targetUrl = (finalUrl !== url && (DIRECT_VIDEO_URL_RE.test(finalUrl) || /\.m3u8(?:$|[?#])/i.test(finalUrl) || list.some(item => item.url === finalUrl)))
    ? finalUrl
    : url;
  const existing = list.find(item => item.url === targetUrl);
  if (existing) {
    if (extra.sizeBytes && !existing.sizeBytes) existing.sizeBytes = extra.sizeBytes;
    if (extra.durationSecs && !existing.durationSecs) existing.durationSecs = extra.durationSecs;
    if (Number.isInteger(extra.frameId) && !Number.isInteger(existing.frameId)) existing.frameId = extra.frameId;
    if (sourceType && !existing.sourceType) existing.sourceType = sourceType;
    return;
  }
  let inherited = {};
  for (let i = list.length - 1; i >= 0; i--) {
    const item = list[i];
    if (item.url !== targetUrl && followRedirectTarget(tabId, item.url) === targetUrl) {
      if (item.durationSecs && !extra.durationSecs) inherited.durationSecs = item.durationSecs;
      if (item.thumbnail && !inherited.thumbnail) inherited.thumbnail = item.thumbnail;
      list.splice(i, 1);
    }
  }
  list.unshift({ url: targetUrl, source, sourceType, ...inherited, ...extra, foundAt: Date.now(), thumbnail: inherited.thumbnail || null });
  if (list.length > MAX_STREAMS_PER_TAB) list.length = MAX_STREAMS_PER_TAB;
  sessionSet({ [`hlsStreams:${tabId}`]: list }).catch(() => {});
}

async function prunePopupStateUrls(tabId, urlsToRemove) {
  if (!Number.isInteger(tabId) || tabId < 0 || !urlsToRemove?.length) return;
  const key = `popupState:${tabId}`;
  try {
    const stored = await sessionGet(key);
    const saved = stored?.[key];
    if (!saved?.streams || typeof saved.streams !== "object") return;
    let changed = false;
    for (const url of urlsToRemove) {
      if (url in saved.streams) {
        delete saved.streams[url];
        changed = true;
      }
    }
    if (!changed) return;
    if (!Object.keys(saved.streams).length) {
      await sessionRemove(key);
    } else {
      await sessionSet({ [key]: saved });
    }
  } catch { /* Ignore session storage errors */ }
}

function removeStream(tabId, url) {
  if (!Number.isInteger(tabId) || tabId < 0 || !url) return;
  const list = streamsByTab.get(tabId);
  if (!list) return;
  const idx = list.findIndex(item => item.url === url);
  if (idx === -1) return;
  list.splice(idx, 1);
  sessionSet({ [`hlsStreams:${tabId}`]: list }).catch(() => {});
  prunePopupStateUrls(tabId, [url]);
}

function removeStreamsForFrame(tabId, frameId) {
  if (!Number.isInteger(tabId) || tabId < 0 || !Number.isInteger(frameId) || frameId <= 0) return;
  playingFramesByTab.get(tabId)?.delete(frameId);
  const list = streamsByTab.get(tabId);
  if (!list?.length) return;
  const removedUrls = [];
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i].frameId === frameId) {
      removedUrls.push(list[i].url);
      list.splice(i, 1);
    }
  }
  if (!removedUrls.length) return;
  sessionSet({ [`hlsStreams:${tabId}`]: list }).catch(() => {});
  prunePopupStateUrls(tabId, removedUrls);
}

chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  const tabId = sender.tab?.id ?? message.tabId;
  if (message?.type === "VIDEO_PLAYING" && Number.isInteger(tabId)) {
    let frames = playingFramesByTab.get(tabId);
    if (!frames) playingFramesByTab.set(tabId, frames = new Set());
    frames.add(sender.frameId ?? 0);
    sendResponse({ ok: true });
  } else if (message?.type === "VIDEO_STOPPED" && Number.isInteger(tabId)) {
    const frames = playingFramesByTab.get(tabId);
    frames?.delete(sender.frameId ?? 0);
    if (frames && frames.size === 0) playingFramesByTab.delete(tabId);
    sendResponse({ ok: true });
  } else if (message?.type === "DIRECT_VIDEO_FOUND" && Number.isInteger(tabId) && typeof message.url === "string" && /^https?:\/\//i.test(message.url)) {
    if (!IGNORED_MEDIA_SEGMENT_RE.test(message.url)) {
      addStream(tabId, message.url, "Video player", "direct", {
        durationSecs: Number.isFinite(message.duration) && message.duration > 0 ? message.duration : undefined,
        frameId: sender.frameId ?? 0
      });
    }
    sendResponse({ ok: true });
  } else if (message?.type === "DIRECT_VIDEO_REMOVED" && Number.isInteger(tabId) && typeof message.url === "string") {
    removeStream(tabId, message.url);
    sendResponse({ ok: true });
  } else if (message?.type === "FRAME_UNLOADED" && Number.isInteger(tabId) && (sender.frameId ?? 0) > 0) {
    removeStreamsForFrame(tabId, sender.frameId);
    sendResponse({ ok: true });
  } else if (message?.type === "GET_STREAMS" && Number.isInteger(message.tabId)) {
    (async () => {
      const key = `hlsStreams:${message.tabId}`;
      const hadStreams = (streamsByTab.get(message.tabId)?.length || 0) > 0;
      chrome.tabs.sendMessage(message.tabId, { type: "SCAN_DIRECT_VIDEOS" }).catch(() => {});
      if (!hadStreams) {
        await new Promise(resolve => setTimeout(resolve, 60));
      }
      let streams = streamsByTab.get(message.tabId);
      if (!streams) {
        const stored = await sessionGet(key);
        streams = stored[key] || [];
        streamsByTab.set(message.tabId, streams);
      }
      const tab = await chrome.tabs.get(message.tabId).catch(() => null)
        || (await chrome.tabs.query({ active: true, currentWindow: true }).catch(() => []))[0]
        || null;
      let pageInfo = {};
      if (tab?.url && /^https?:\/\//i.test(tab.url)) {
        try { pageInfo = (await chrome.tabs.sendMessage(message.tabId, { type: "GET_VIDEO_INFO" }, { frameId: 0 })) || {}; } catch { /* Restricted tabs have no content script. */ }
      }
      if (streams.length) {
        try {
          for (const item of streams) {
            if (item.sourceType === "direct") {
              item.title ||= extractDirectTitleFromUrl(item.url) || pageInfo.title || tab?.title || "Direct video";
            } else {
              item.title ||= pageInfo.title || tab?.title || "HLS video";
            }
          }
          if (message.forceThumbnail || (!streams[0].thumbnail && streams[0].thumbnailKind !== "unavailable")) {
            const posterUrl = pageInfo.poster && /^(https?:|data:image\/)/i.test(pageInfo.poster) ? pageInfo.poster : null;
            const thumbnail = pageInfo.videoFrame || posterUrl;
            for (const item of streams) {
              item.thumbnail = thumbnail || null;
              item.thumbnailKind = pageInfo.videoFrame ? "frame" : posterUrl ? "poster" : "unavailable";
            }
            await sessionSet({ [key]: streams });
          }
        } catch { /* Some pages do not expose video metadata; cards may use the engine sample or a placeholder. */ }
      }
      let resultStreams = streams;
      if (!resultStreams.length && tab?.url && /^https?:\/\//i.test(tab.url)) {
        const isKnownVideoPage = KNOWN_VIDEO_PAGE_RE.test(tab.url);
        const isSearchPage = SEARCH_ENGINE_PAGE_RE.test(tab.url);
        const isVideoPage = isKnownVideoPage || (!isSearchPage && Boolean(pageInfo.hasVideo || pageInfo.videoFrame));
        if (isVideoPage) {
          const posterUrl = pageInfo.poster && /^(https?:|data:image\/)/i.test(pageInfo.poster) ? pageInfo.poster : null;
          resultStreams = [{
            url: tab.url,
            source: "Page video",
            sourceType: "web",
            title: pageInfo.title || tab.title || "Web video",
            thumbnail: pageInfo.videoFrame || posterUrl || null,
            thumbnailKind: pageInfo.videoFrame ? "frame" : posterUrl ? "poster" : "unavailable",
            foundAt: Date.now()
          }];
        }
      }
      useBrowserSession = message.useBrowserSession === true;
      const mergedHeaders = new Map();
      for (const [origin, hdrs] of mediaHeadersByTab.get(message.tabId) || []) {
        mergedHeaders.set(origin, { ...hdrs });
      }
      if (message.useBrowserSession === true) {
        for (const [origin, hdrs] of sessionHeadersByTab.get(message.tabId) || []) {
          mergedHeaders.set(origin, { ...(mergedHeaders.get(origin) || {}), ...hdrs });
        }
      }
      const pinnedOrigins = getStreamOrigins(message.tabId);
      const orderedHeaders = new Map();
      for (const origin of pinnedOrigins) {
        if (mergedHeaders.has(origin)) orderedHeaders.set(origin, mergedHeaders.get(origin));
      }
      for (const [origin, hdrs] of mergedHeaders) {
        if (!orderedHeaders.has(origin)) orderedHeaders.set(origin, hdrs);
      }
      const capturedHeaders = Object.fromEntries(orderedHeaders);
      const pageDuration = Number.isFinite(pageInfo.duration) && pageInfo.duration > 0 ? pageInfo.duration : undefined;
      sendResponse({
        playing: isTabPlaying(message.tabId),
        streams: resultStreams.map(item => {
          const target = followRedirectTarget(message.tabId, item.url);
          return {
            ...item,
            redirectTarget: target && target !== item.url ? target : undefined,
            durationSecs: item.durationSecs || pageDuration,
            browserHeadersByOrigin: capturedHeaders
          };
        })
      });
    })();
    return true;
  } else if (message?.type === "CLEAR_STREAMS" && Number.isInteger(message.tabId)) {
    streamsByTab.delete(message.tabId);
    redirectsByTab.delete(message.tabId);
    sessionRemove(`hlsStreams:${message.tabId}`);
    sessionRemove(`popupState:${message.tabId}`);
    sendResponse({ ok: true });
  } else if (message?.type === "SELECT_STREAM" && Number.isInteger(message.tabId)) {
    const item = (streamsByTab.get(message.tabId) || []).find(x => x.url === message.url);
    sendResponse({ ok: Boolean(item), url: item?.url });
  }
  return true;
});

chrome.webRequest.onBeforeRequest.addListener(details => {
  if (details.tabId < 0 || details.method === "OPTIONS") return;
  if (details.type === "sub_frame" && details.frameId > 0) {
    removeStreamsForFrame(details.tabId, details.frameId);
  }
  const url = details.url;
  // Common HLS URL patterns, including playlists with query strings.
  if (/\.m3u8(?:$|[?#])/i.test(url) || /(?:playlist|manifest)[^/?#]*\.m3u8/i.test(url)) {
    addStream(details.tabId, url, "URL pattern", "hls", { frameId: details.frameId });
  } else if (DIRECT_VIDEO_URL_RE.test(url) && !IGNORED_MEDIA_SEGMENT_RE.test(url)) {
    addStream(details.tabId, url, "Video URL", "direct", { frameId: details.frameId });
  }
}, { urls: ["<all_urls>"] });

function getStreamOrigins(tabId) {
  const origins = new Set();
  for (const item of streamsByTab.get(tabId) || []) {
    try { origins.add(new URL(item.url).origin); } catch { /* ignore */ }
  }
  return origins;
}

function evictOriginHeaders(byOrigin, pinnedOrigins, maxEntries) {
  if (byOrigin.size <= maxEntries) return;
  for (const key of [...byOrigin.keys()]) {
    if (byOrigin.size <= maxEntries) break;
    if (!pinnedOrigins.has(key)) byOrigin.delete(key);
  }
  while (byOrigin.size > maxEntries * 2) {
    byOrigin.delete(byOrigin.keys().next().value);
  }
}

function recordOriginHeaders(tabId, origin, nonCredHeaders, fullHeaders) {
  if (!Number.isInteger(tabId) || tabId < 0 || !origin) return;
  const pinnedOrigins = getStreamOrigins(tabId);
  if (Object.keys(nonCredHeaders || {}).length) {
    let byOrigin = mediaHeadersByTab.get(tabId);
    if (!byOrigin) mediaHeadersByTab.set(tabId, byOrigin = new Map());
    byOrigin.delete(origin);
    byOrigin.set(origin, nonCredHeaders);
    evictOriginHeaders(byOrigin, pinnedOrigins, 24);
  }
  if (useBrowserSession && Object.keys(fullHeaders || {}).length) {
    let byOrigin = sessionHeadersByTab.get(tabId);
    if (!byOrigin) sessionHeadersByTab.set(tabId, byOrigin = new Map());
    byOrigin.delete(origin);
    byOrigin.set(origin, fullHeaders);
    evictOriginHeaders(byOrigin, pinnedOrigins, 24);
  }
}

chrome.webRequest.onBeforeSendHeaders.addListener(details => {
  if (details.tabId < 0 || details.method === "OPTIONS") return;
  if (details.type === "image" || details.type === "stylesheet" || details.type === "font" || details.type === "script") return;
  let origin;
  try { origin = new URL(details.url).origin; } catch { return; }
  const playingFrames = playingFramesByTab.get(details.tabId);
  const isPlayingFrame = Boolean(playingFrames?.has(details.frameId));
  const isKnownStreamOrigin = (streamsByTab.get(details.tabId) || []).some(item => {
    try { return new URL(item.url).origin === origin; } catch { return false; }
  });
  const isMediaOrStream = details.type === "media" || STREAM_REQUEST_HINT_RE.test(details.url);

  const nonCredAllowed = new Set(["referer", "origin", "user-agent"]);
  const credAllowed = new Set(["cookie", "authorization", "referer", "origin", "user-agent"]);
  const nonCredHeaders = {};
  const fullHeaders = {};
  for (const header of details.requestHeaders || []) {
    const key = header.name.toLowerCase();
    if (typeof header.value !== "string") continue;
    if (nonCredAllowed.has(key)) nonCredHeaders[key] = header.value;
    if (credAllowed.has(key)) fullHeaders[key] = header.value;
  }

  if (isPlayingFrame || isMediaOrStream || isKnownStreamOrigin) {
    recordOriginHeaders(details.tabId, origin, nonCredHeaders, fullHeaders);
  } else if (Object.keys(nonCredHeaders).length || (useBrowserSession && Object.keys(fullHeaders).length)) {
    pendingReqHeadersById.delete(details.requestId);
    pendingReqHeadersById.set(details.requestId, {
      tabId: details.tabId,
      origin,
      nonCredHeaders,
      fullHeaders
    });
    while (pendingReqHeadersById.size > 120) {
      pendingReqHeadersById.delete(pendingReqHeadersById.keys().next().value);
    }
  }
}, { urls: ["<all_urls>"] }, ["requestHeaders", "extraHeaders"]);

chrome.webRequest.onHeadersReceived.addListener(details => {
  const pending = pendingReqHeadersById.get(details.requestId);
  pendingReqHeadersById.delete(details.requestId);
  if (details.tabId < 0 || details.method === "OPTIONS") return;
  if (details.statusCode >= 400) {
    removeStream(details.tabId, details.url);
    return;
  }
  if (IGNORED_MEDIA_SEGMENT_RE.test(details.url)) return;
  const headers = details.responseHeaders || [];
  const contentType = headers.find(h => h.name.toLowerCase() === "content-type")?.value || "";
  if (details.statusCode >= 200 && details.statusCode < 300 && /mpegurl|vnd\.apple\.mpegurl/i.test(contentType)) {
    if (pending) {
      recordOriginHeaders(pending.tabId, pending.origin, pending.nonCredHeaders, pending.fullHeaders);
    }
    addStream(details.tabId, details.url, "MIME type", "hls", { frameId: details.frameId });
    return;
  }
  const totalBytes = extractTotalMediaBytes(headers);
  if (
    DIRECT_VIDEO_URL_RE.test(details.url) &&
    (NON_VIDEO_MIME_RE.test(contentType) ||
      (totalBytes !== null && totalBytes < MIN_DIRECT_VIDEO_BYTES))
  ) {
    removeStream(details.tabId, details.url);
    return;
  }
  if (details.statusCode < 200 || details.statusCode >= 300) return;
  const isDirectMime = DIRECT_VIDEO_MIME_RE.test(contentType);
  const isDirectUrl = DIRECT_VIDEO_URL_RE.test(details.url)
    && (!contentType || !NON_VIDEO_MIME_RE.test(contentType));
  const isMediaOctet = details.type === "media"
    && (!contentType || /application\/octet-stream|binary\/octet-stream/i.test(contentType))
    && (totalBytes === null || totalBytes >= MIN_DIRECT_VIDEO_BYTES);
  if (!isDirectMime && !isDirectUrl && !isMediaOctet) return;
  if (totalBytes !== null && totalBytes < MIN_DIRECT_VIDEO_BYTES) return;
  if (pending) {
    recordOriginHeaders(pending.tabId, pending.origin, pending.nonCredHeaders, pending.fullHeaders);
  }
  addStream(details.tabId, details.url, "Direct video", "direct", {
    sizeBytes: totalBytes || undefined,
    frameId: details.frameId
  });
}, { urls: ["<all_urls>"] }, ["responseHeaders"]);

chrome.webRequest.onCompleted.addListener(details => {
  const pending = pendingReqHeadersById.get(details.requestId);
  pendingReqHeadersById.delete(details.requestId);
  if (details.tabId < 0) return;
  const headers = details.responseHeaders || [];
  const contentType = headers.find(h => h.name.toLowerCase() === "content-type")?.value || "";
  if (/mpegurl|vnd\.apple\.mpegurl/i.test(contentType)) {
    if (pending) {
      recordOriginHeaders(pending.tabId, pending.origin, pending.nonCredHeaders, pending.fullHeaders);
    }
    addStream(details.tabId, details.url, "MIME type", "hls", { frameId: details.frameId });
  }
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] }, ["responseHeaders"]);

chrome.webRequest.onBeforeRedirect.addListener(details => {
  if (details.tabId < 0 || !details.url || !details.redirectUrl || details.url === details.redirectUrl) return;
  let byFrom = redirectsByTab.get(details.tabId);
  if (!byFrom) redirectsByTab.set(details.tabId, byFrom = new Map());
  byFrom.delete(details.url);
  byFrom.set(details.url, details.redirectUrl);
  while (byFrom.size > 60) byFrom.delete(byFrom.keys().next().value);

  const list = streamsByTab.get(details.tabId);
  if (!list) return;
  const idx = list.findIndex(item => item.url === details.url);
  if (idx === -1) return;
  const isTargetStream = list.some(item => item.url === details.redirectUrl)
    || DIRECT_VIDEO_URL_RE.test(details.redirectUrl)
    || /\.m3u8(?:$|[?#])/i.test(details.redirectUrl);
  if (!isTargetStream) return;
  const [oldItem] = list.splice(idx, 1);
  const existingTarget = list.find(item => item.url === details.redirectUrl);
  if (existingTarget) {
    if (oldItem.durationSecs && !existingTarget.durationSecs) existingTarget.durationSecs = oldItem.durationSecs;
    if (oldItem.thumbnail && !existingTarget.thumbnail) existingTarget.thumbnail = oldItem.thumbnail;
    sessionSet({ [`hlsStreams:${details.tabId}`]: list }).catch(() => {});
  } else if (!IGNORED_MEDIA_SEGMENT_RE.test(details.redirectUrl)) {
    const isHls = /\.m3u8(?:$|[?#])/i.test(details.redirectUrl);
    addStream(
      details.tabId,
      details.redirectUrl,
      isHls ? "URL pattern" : "Direct video",
      isHls ? "hls" : "direct",
      { durationSecs: oldItem.durationSecs, frameId: oldItem.frameId ?? details.frameId }
    );
  }
}, { urls: ["<all_urls>"] });

chrome.webRequest.onErrorOccurred.addListener(details => {
  pendingReqHeadersById.delete(details.requestId);
}, { urls: ["<all_urls>"] });

chrome.tabs.onRemoved.addListener(tabId => {
  playingFramesByTab.delete(tabId);
  streamsByTab.delete(tabId);
  redirectsByTab.delete(tabId);
  mediaHeadersByTab.delete(tabId);
  sessionHeadersByTab.delete(tabId);
  sessionRemove(`hlsStreams:${tabId}`);
  sessionRemove(`popupState:${tabId}`);
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading" || Boolean(changeInfo.url)) {
    playingFramesByTab.delete(tabId);
    streamsByTab.delete(tabId);
    redirectsByTab.delete(tabId);
    mediaHeadersByTab.delete(tabId);
    sessionHeadersByTab.delete(tabId);
    sessionRemove(`hlsStreams:${tabId}`);
    sessionRemove(`popupState:${tabId}`);
  }
});
