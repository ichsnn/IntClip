// Track video playback per tab and collect HLS playlist requests only while playback is active.
const playingFramesByTab = new Map();
const isTabPlaying = tabId => (playingFramesByTab.get(tabId)?.size || 0) > 0;
const streamsByTab = new Map();
const sessionHeadersByTab = new Map();
let useBrowserSession = false;
const KNOWN_VIDEO_PAGE_RE = /^https?:\/\/([^/]+\.)?(youtube\.com\/(watch|shorts|live)|youtu\.be\/|vimeo\.com\/\d+|twitch\.tv\/|dailymotion\.com\/video\/|tiktok\.com\/|bilibili\.com\/video\/)/i;
const SEARCH_ENGINE_PAGE_RE = /^https?:\/\/([^/]+\.)?(google\.[a-z.]+(?:\/(?:$|search|webhp|imghp))|bing\.com\/(?:$|search)|duckduckgo\.com\/|search\.yahoo\.com\/)/i;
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
  const cleaned = String(raw || "").trim().replace(/^v/i, "").split(/[-+]/)[0];
  const parts = cleaned.split(".");
  if (parts.length < 1 || parts.length > 3) return null;
  const nums = [0, 1, 2].map(i => Number(parts[i] ?? 0));
  return nums.every(n => Number.isInteger(n) && n >= 0) ? nums : null;
}

function isNewerVersion(latest, current) {
  const l = parseSemver(latest);
  const c = parseSemver(current);
  if (!l || !c) return false;
  for (let i = 0; i < 3; i++) {
    if (l[i] !== c[i]) return l[i] > c[i];
  }
  return false;
}

async function checkExtensionUpdate(manual = false) {
  const currentVersion = chrome.runtime?.getManifest?.().version || "0.2.0";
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

function addStream(tabId, url, source) {
  if (!Number.isInteger(tabId) || tabId < 0 || !url || !/^https?:\/\//i.test(url)) return;
  let list = streamsByTab.get(tabId);
  if (!list) streamsByTab.set(tabId, list = []);
  if (list.some(item => item.url === url)) return;
  list.unshift({ url, source, foundAt: Date.now(), thumbnail: null });
  if (list.length > MAX_STREAMS_PER_TAB) list.length = MAX_STREAMS_PER_TAB;
  sessionSet({ [`hlsStreams:${tabId}`]: list }).catch(() => {});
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
  } else if (message?.type === "GET_STREAMS" && Number.isInteger(message.tabId)) {
    (async () => {
      const key = `hlsStreams:${message.tabId}`;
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
          for (const item of streams) item.title ||= pageInfo.title || tab?.title || "HLS video";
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
      const capturedHeaders = message.useBrowserSession === true
        ? Object.fromEntries(sessionHeadersByTab.get(message.tabId) || [])
        : {};
      const pageDuration = Number.isFinite(pageInfo.duration) && pageInfo.duration > 0 ? pageInfo.duration : undefined;
      sendResponse({
        playing: isTabPlaying(message.tabId),
        streams: resultStreams.map(item => ({
          ...item,
          durationSecs: item.durationSecs || pageDuration,
          browserHeadersByOrigin: capturedHeaders
        }))
      });
    })();
    return true;
  } else if (message?.type === "CLEAR_STREAMS" && Number.isInteger(message.tabId)) {
    streamsByTab.delete(message.tabId);
    sessionRemove(`hlsStreams:${message.tabId}`);
    sendResponse({ ok: true });
  } else if (message?.type === "SELECT_STREAM" && Number.isInteger(message.tabId)) {
    const item = (streamsByTab.get(message.tabId) || []).find(x => x.url === message.url);
    sendResponse({ ok: Boolean(item), url: item?.url });
  }
  return true;
});

chrome.webRequest.onBeforeRequest.addListener(details => {
  if (details.tabId < 0) return;
  const url = details.url;
  // Common HLS URL patterns, including playlists with query strings.
  if (/\.m3u8(?:$|[?#])/i.test(url) || /(?:playlist|manifest)[^/?#]*\.m3u8/i.test(url)) {
    addStream(details.tabId, url, "URL pattern");
  }
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] });

chrome.webRequest.onBeforeSendHeaders.addListener(details => {
  if (!useBrowserSession || details.tabId < 0) return;
  if (!isTabPlaying(details.tabId)) return;
  const playingFrames = playingFramesByTab.get(details.tabId);
  if (!playingFrames?.has(details.frameId)) return;
  if (details.type !== "xmlhttprequest" && details.type !== "media") return;
  let origin;
  try { origin = new URL(details.url).origin; } catch { return; }
  const allowed = new Set(["cookie", "authorization", "referer", "origin", "user-agent"]);
  const headers = Object.fromEntries((details.requestHeaders || [])
    .filter(header => allowed.has(header.name.toLowerCase()) && typeof header.value === "string")
    .map(header => [header.name.toLowerCase(), header.value]));
  if (!Object.keys(headers).length) return;
  let byOrigin = sessionHeadersByTab.get(details.tabId);
  if (!byOrigin) sessionHeadersByTab.set(details.tabId, byOrigin = new Map());
  byOrigin.delete(origin);
  byOrigin.set(origin, headers);
  while (byOrigin.size > 10) byOrigin.delete(byOrigin.keys().next().value);
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] }, ["requestHeaders", "extraHeaders"]);

chrome.webRequest.onCompleted.addListener(details => {
  if (details.tabId < 0) return;
  const headers = details.responseHeaders || [];
  const contentType = headers.find(h => h.name.toLowerCase() === "content-type")?.value || "";
  if (/mpegurl|vnd\.apple\.mpegurl/i.test(contentType)) {
    addStream(details.tabId, details.url, "MIME type");
  }
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] }, ["responseHeaders"]);

chrome.tabs.onRemoved.addListener(tabId => {
  playingFramesByTab.delete(tabId);
  streamsByTab.delete(tabId);
  sessionHeadersByTab.delete(tabId);
  sessionRemove(`hlsStreams:${tabId}`);
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading" || Boolean(changeInfo.url)) {
    playingFramesByTab.delete(tabId);
    streamsByTab.delete(tabId);
    sessionHeadersByTab.delete(tabId);
    sessionRemove(`hlsStreams:${tabId}`);
  }
});
