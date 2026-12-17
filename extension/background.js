// Track video playback per tab and collect HLS playlist requests only while playback is active.
const playingFramesByTab = new Map();
const isTabPlaying = tabId => (playingFramesByTab.get(tabId)?.size || 0) > 0;
const streamsByTab = new Map();
const MAX_STREAMS_PER_TAB = 30;
const JOB_IDS_KEY = "trackedJobIds";
const JOBS_KEY = "downloadJobs";
const JOB_ALARM = "syncDownloadJobs";

async function syncJobs() {
  try {
    const response = await fetch("http://127.0.0.1:8787/jobs");
    if (!response.ok) return;
    const { jobs = [] } = await response.json();
    const stored = await chrome.storage.local.get([JOB_IDS_KEY]);
    const ids = [...new Set([...(stored[JOB_IDS_KEY] || []), ...jobs.map(job => job.id)])].slice(-50);
    const byId = new Map(jobs.map(job => [job.id, job]));
    const tracked = ids.map(id => byId.get(id)).filter(Boolean);
    await chrome.storage.local.set({ [JOB_IDS_KEY]: ids, [JOBS_KEY]: tracked });
  } catch { /* Engine availability is shown by the popup. */ }
}

chrome.runtime.onInstalled.addListener(() => {
  chrome.alarms.create(JOB_ALARM, { periodInMinutes: 0.5 });
  syncJobs();
});
chrome.runtime.onStartup.addListener(() => {
  chrome.alarms.create(JOB_ALARM, { periodInMinutes: 0.5 });
  syncJobs();
});
chrome.alarms.onAlarm.addListener(alarm => { if (alarm.name === JOB_ALARM) syncJobs(); });
chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message?.type === "TRACK_JOB" && typeof message.id === "string") {
    (async () => {
      const stored = await chrome.storage.local.get([JOB_IDS_KEY]);
      const ids = [...new Set([...(stored[JOB_IDS_KEY] || []), message.id])].slice(-50);
      await chrome.storage.local.set({ [JOB_IDS_KEY]: ids });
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
  list.unshift({ url, source, foundAt: Date.now() });
  if (list.length > MAX_STREAMS_PER_TAB) list.length = MAX_STREAMS_PER_TAB;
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
    sendResponse({ playing: isTabPlaying(message.tabId), streams: streamsByTab.get(message.tabId) || [] });
  } else if (message?.type === "CLEAR_STREAMS" && Number.isInteger(message.tabId)) {
    streamsByTab.delete(message.tabId);
    sendResponse({ ok: true });
  } else if (message?.type === "SELECT_STREAM" && Number.isInteger(message.tabId)) {
    const item = (streamsByTab.get(message.tabId) || []).find(x => x.url === message.url);
    sendResponse({ ok: Boolean(item), url: item?.url });
  }
  return true;
});

chrome.webRequest.onBeforeRequest.addListener(details => {
  if (!isTabPlaying(details.tabId)) return;
  const url = details.url;
  // Common HLS URL patterns, including playlists with query strings.
  if (/\.m3u8(?:$|[?#])/i.test(url) || /(?:playlist|manifest)[^/?#]*\.m3u8/i.test(url)) {
    addStream(details.tabId, url, "URL pattern");
  }
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] });

chrome.webRequest.onCompleted.addListener(details => {
  if (!isTabPlaying(details.tabId)) return;
  const headers = details.responseHeaders || [];
  const contentType = headers.find(h => h.name.toLowerCase() === "content-type")?.value || "";
  if (/mpegurl|vnd\.apple\.mpegurl/i.test(contentType)) {
    addStream(details.tabId, details.url, "MIME type");
  }
}, { urls: ["<all_urls>"], types: ["xmlhttprequest", "media", "other"] }, ["responseHeaders"]);

chrome.tabs.onRemoved.addListener(tabId => {
  playingFramesByTab.delete(tabId);
  streamsByTab.delete(tabId);
});
chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.status === "loading") {
    playingFramesByTab.delete(tabId);
    streamsByTab.delete(tabId);
  }
});
