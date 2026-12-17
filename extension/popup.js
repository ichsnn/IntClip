const API = "http://127.0.0.1:8787";
const $ = id => document.getElementById(id);
let pollTimer = null, activeJob = null, currentTabId = null, detectTimer = null;
const JOB_ID_KEY = "activeJobId";


async function getCurrentTab() {
  const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
  currentTabId = tabs[0]?.id ?? null;
}
async function refreshStreams() {
  if (currentTabId == null) return;
  try {
    const data = await chrome.runtime.sendMessage({ type: "GET_STREAMS", tabId: currentTabId });
    $("detectState").textContent = data?.playing ? "Video sedang diputar" : "Video tidak diputar";
    const list = $("streamList");
    list.replaceChildren();
    const streams = data?.streams || [];
    if (!streams.length) {
      const p = document.createElement("p");
      p.className = "empty";
      p.textContent = data?.playing
        ? "Video terdeteksi diputar; menunggu request playlist HLS…"
        : "Putar video di halaman, lalu daftar HLS akan muncul di sini.";
      list.append(p);
      return;
    }
    for (const item of streams) {
      const row = document.createElement("div"); row.className = "stream-item";
      const url = document.createElement("div"); url.className = "stream-url"; url.textContent = item.url;
      const meta = document.createElement("div"); meta.className = "stream-meta";
      meta.textContent = `${item.source} · ${new Date(item.foundAt).toLocaleTimeString()}`;
      const select = document.createElement("button"); select.className = "small";
      select.textContent = "Use this stream";
      select.addEventListener("click", () => { $("url").value = item.url; $("name").value = "hls-video"; });
      row.append(url, meta, select); list.append(row);
    }
  } catch {
    $("detectState").textContent = "Detection unavailable";
  }
}

async function checkEngine() {
  try {
    const r = await fetch(`${API}/health`);
    if (!r.ok) throw new Error();
    const data = await r.json();
    $("connection").textContent = `● Engine connected · Proxy ${data.proxyConfigured ? "configured" : "not configured"}`;
    $("connection").style.color = "#86efac";
  } catch {
    $("connection").textContent = "● Engine offline — jalankan npm start";
    $("connection").style.color = "#fca5a5";
  }
}

async function checkIp() {
  $("ip").textContent = "Checking…";
  try {
    const proxy = $("route").value === "proxy" ? "1" : "0";
    const r = await fetch(`${API}/ip-check?proxy=${proxy}`);
    const data = await r.json();
    if (!r.ok) throw new Error(data.error || "IP check failed");
    $("ip").textContent = `${data.egressIp} (${data.route})`;
  } catch (e) {
    $("ip").textContent = `Check failed: ${e.message}`;
  }
}

const speedText = n => `${(n / 1024 / 1024).toFixed(2)} MB/s`;
function showStatus() { $("status").classList.remove("hidden"); }

async function startDownload() {
  const url = $("url").value.trim();
  if (!/^https?:\/\//i.test(url)) return alert("Masukkan URL HTTP/HTTPS M3U8 yang valid.");
  $("start").disabled = true; $("start").textContent = "Starting…";
  $("message").textContent = ""; $("save").classList.add("hidden"); showStatus();
  try {
    const r = await fetch(`${API}/download`, {
      method: "POST", headers: {"Content-Type":"application/json"},
      body: JSON.stringify({
        url, concurrency: Number($("workers").value),
        outputName: $("name").value.trim() || "hls-video",
        useProxy: $("route").value === "proxy"
      })
    });
    const data = await r.json();
    if (!r.ok) throw new Error(data.error || "Tidak dapat memulai download.");
    activeJob = data.id;
    await chrome.storage.local.set({ [JOB_ID_KEY]: activeJob });
    chrome.runtime.sendMessage({ type: "TRACK_JOB", id: activeJob }).catch(() => {});
    pollTimer = setInterval(pollJob, 1000);
    await pollJob();
  } catch (e) {
    $("message").textContent = e.message;
    $("start").disabled = false; $("start").textContent = "Start download";
  }
}

async function pollJob() {
  if (!activeJob) return;
  try {
    const r = await fetch(`${API}/jobs/${activeJob}`);
    const job = await r.json();
    if (!r.ok) throw new Error(job.error || "Gagal membaca status.");
    $("phase").textContent = job.status === "error" ? "Download failed" : job.status === "cancelled" ? "Cancelled" : job.status === "completed" ? "Completed" : job.status;
    $("percent").textContent = `${Number.isFinite(job.progress) ? job.progress : 0}%`;
    $("barFill").style.width = `${Number.isFinite(job.progress) ? job.progress : 0}%`;
    $("segments").textContent = `${job.completedSegments || 0} / ${job.totalSegments || 0} segments`;
    $("speed").textContent = speedText(job.speedBytesPerSec || 0);
    $("fileName").textContent = job.fileName || "";
    const elapsed = job.elapsedMs || (job.startedAt ? Date.now() - job.startedAt : 0);
    $("elapsed").textContent = `Elapsed ${Math.floor(elapsed / 1000)}s`;
    $("message").textContent = job.error || (job.status === "completed" ? (job.fileAvailable ? "Output file available." : "Download completed, but the output file is unavailable.") : job.egressIp ? `Route: ${job.route} · Egress IP: ${job.egressIp}` : "");
    if (job.status === "completed") {
      clearInterval(pollTimer); $("save").classList.toggle("hidden", !job.fileAvailable);
      $("save").onclick = () => chrome.downloads.download({
        url: `${API}/jobs/${job.id}/file`, filename: job.fileName, saveAs: true
      });
      $("start").disabled = false; $("start").textContent = "Start another download";
    } else if (["error", "cancelled"].includes(job.status)) {
      clearInterval(pollTimer); $("start").disabled = false; $("start").textContent = "Try again";
    }
  } catch (e) {
    $("message").textContent = e.message; clearInterval(pollTimer);
    $("start").disabled = false; $("start").textContent = "Try again";
  }
}
async function restoreJob() {
  try {
    const stored = await chrome.storage.local.get([JOB_ID_KEY]);
    activeJob = stored[JOB_ID_KEY] || null;
    if (!activeJob) {
      const r = await fetch(`${API}/jobs`);
      if (!r.ok) return;
      const { jobs = [] } = await r.json();
      const latest = jobs[0];
      if (latest) {
        activeJob = latest.id;
        await chrome.storage.local.set({ [JOB_ID_KEY]: activeJob });
        chrome.runtime.sendMessage({ type: "TRACK_JOB", id: activeJob }).catch(() => {});
      }
    }
    if (activeJob) {
      showStatus();
      $("start").disabled = true;
      $("start").textContent = "Download in progress";
      pollTimer = setInterval(pollJob, 1000);
      await pollJob();
    }
  } catch { /* checkEngine reports engine availability separately */ }
}
$("start").addEventListener("click", startDownload);
$("checkIp").addEventListener("click", checkIp);
checkEngine();
restoreJob();

$("refreshStreams").addEventListener("click", refreshStreams);
getCurrentTab().then(() => { refreshStreams(); detectTimer = setInterval(refreshStreams, 1500); });
