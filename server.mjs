import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import got from "got";
import { HttpsProxyAgent } from "https-proxy-agent";
import { SocksProxyAgent } from "socks-proxy-agent";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DOWNLOAD_DIR = path.join(HERE, "downloads");
const JOB_DIR = path.join(DOWNLOAD_DIR, ".jobs");
const HOST = "127.0.0.1";
const PORT = 8787;
const jobs = new Map();
const persistQueues = new Map();
const configuredProxy = process.env.HLS_PROXY_URL || "";

fs.mkdirSync(DOWNLOAD_DIR, { recursive: true });
fs.mkdirSync(JOB_DIR, { recursive: true });

function publicJob(job) {
  const { sourceUrl, ...safe } = job;
  return { ...safe, fileAvailable: safe.status === "completed" && fs.existsSync(path.join(DOWNLOAD_DIR, `${safe.id}-${safe.fileName}`)) };
}
function persistJob(job) {
  job.updatedAt = Date.now();
  const target = path.join(JOB_DIR, `${job.id}.json`);
  const temporary = `${target}.${process.pid}.${randomUUID()}.tmp`;
  const previous = persistQueues.get(job.id) || Promise.resolve();
  const next = previous.catch(() => {}).then(async () => {
    const snapshot = JSON.stringify(job);
    await fs.promises.writeFile(temporary, snapshot, { mode: 0o600 });
    try {
      for (let attempt = 0; ; attempt++) {
        try {
          await fs.promises.rename(temporary, target);
          break;
        } catch (error) {
          if (!["EPERM", "EACCES", "EEXIST"].includes(error.code) || attempt >= 3) throw error;
          await new Promise(resolve => setTimeout(resolve, 40 * (attempt + 1)));
        }
      }
    } catch (error) {
      if (!["EPERM", "EACCES", "EEXIST"].includes(error.code)) throw error;
      // Windows may reject replacing an existing file via rename while it is briefly held open.
      // The direct write keeps progress updates flowing after the retry window.
      await fs.promises.writeFile(target, snapshot, { mode: 0o600 });
      await fs.promises.unlink(temporary).catch(() => {});
    }
  });
  persistQueues.set(job.id, next);
  return next;
}
for (const entry of fs.readdirSync(JOB_DIR, { withFileTypes: true })) {
  if (!entry.isFile() || !entry.name.endsWith(".json")) continue;
  try {
    const job = JSON.parse(fs.readFileSync(path.join(JOB_DIR, entry.name), "utf8"));
    if (["queued", "running", "downloading_playlist", "downloading_segments", "merging", "remuxing"].includes(job.status)) {
      job.status = "error"; job.phase = "error";
      job.error = "Engine restarted; this download could not be resumed.";
      job.finishedAt = Date.now();
      fs.writeFileSync(path.join(JOB_DIR, entry.name), JSON.stringify(job), { mode: 0o600 });
    }
    jobs.set(job.id, job);
  } catch { /* Ignore corrupt metadata and continue starting the engine. */ }
}

function makeAgent(proxyUrl) {
  if (!proxyUrl) return undefined;
  const parsed = new URL(proxyUrl);
  if (["http:", "https:"].includes(parsed.protocol)) {
    return new HttpsProxyAgent(proxyUrl);
  }
  if (["socks5:", "socks5h:"].includes(parsed.protocol)) {
    return new SocksProxyAgent(proxyUrl);
  }
  throw new Error("Skema proxy harus http, https, socks5, atau socks5h.");
}

function routeFor(useProxy) {
  if (!useProxy) return { agent: undefined, route: "direct" };
  if (!configuredProxy) throw new Error("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.");
  return { agent: makeAgent(configuredProxy), route: "proxy" };
}

async function requestBuffer(url, agent, timeout = 60000) {
  const response = await got(url, {
    agent: agent ? { http: agent, https: agent } : undefined,
    responseType: "buffer",
    timeout: { request: timeout },
    retry: { limit: 0 },
    followRedirect: true,
    headers: { "user-agent": "HLS-Parallel-Downloader/1.1" }
  });
  return { body: response.body, finalUrl: response.url };
}

async function requestText(url, agent) {
  const { body, finalUrl } = await requestBuffer(url, agent, 30000);
  return { text: body.toString("utf8"), finalUrl };
}

async function checkEgressIp(agent) {
  const { body } = await requestBuffer("https://api.ipify.org", agent, 15000);
  const ip = body.toString("utf8").trim();
  if (!/^[0-9a-fA-F:.]+$/.test(ip)) throw new Error("Layanan pemeriksaan IP mengembalikan respons yang tidak valid.");
  return ip;
}

function sendJson(res, status, value) {
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type"
  });
  res.end(JSON.stringify(value));
}

function safeName(input) {
  return String(input || "hls-video").replace(/\.[^.]+$/, "")
    .replace(/[<>:"/\\|?*\x00-\x1F]/g, "_").trim().slice(0, 100) || "hls-video";
}

function validateUrl(value) {
  const url = new URL(value);
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) {
    throw new Error("URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.");
  }
  return url;
}

function parseVariants(text, finalUrl) {
  const lines = text.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  const variants = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].startsWith("#EXT-X-STREAM-INF:")) {
      const attributes = lines[i].slice(lines[i].indexOf(":") + 1);
      const bw = attributes.match(/(?:^|,)\s*BANDWIDTH=(\d+)/i);
      const averageBw = attributes.match(/(?:^|,)\s*AVERAGE-BANDWIDTH=(\d+)/i);
      const resolution = attributes.match(/(?:^|,)\s*RESOLUTION=(\d+)x(\d+)/i);
      const next = lines.slice(i + 1).find(line => !line.startsWith("#"));
      if (next) variants.push({
        id: String(i),
        bandwidth: Number(bw?.[1] || averageBw?.[1] || 0),
        width: resolution ? Number(resolution[1]) : 0,
        height: resolution ? Number(resolution[2]) : 0,
        pixels: resolution ? Number(resolution[1]) * Number(resolution[2]) : 0,
        url: new URL(next, finalUrl).href
      });
    }
  }
  return variants.sort((a, b) => b.bandwidth - a.bandwidth || b.pixels - a.pixels);
}

function qualityLabel(variant) {
  if (variant.height) {
    const rate = variant.bandwidth ? ` · ~${(variant.bandwidth / 1_000_000).toFixed(1)} Mbps` : "";
    return `${variant.height}p${rate}`;
  }
  return variant.bandwidth ? `${(variant.bandwidth / 1_000_000).toFixed(1)} Mbps` : "Source quality";
}

async function inspectQualities(inputUrl, agent) {
  const { text, finalUrl } = await requestText(inputUrl, agent);
  if (!text.includes("#EXTM3U")) throw new Error("Playlist M3U8 tidak valid.");
  const variants = parseVariants(text, finalUrl);
  if (!variants.length) return [{ id: "source", label: "Source playlist quality", bandwidth: 0, width: 0, height: 0 }];
  return variants.map(({ id, bandwidth, width, height }) => ({
    id, label: qualityLabel({ bandwidth, width, height }), bandwidth, width, height
  }));
}

async function resolvePlaylist(inputUrl, agent, requestedQualityId) {
  let { text, finalUrl } = await requestText(inputUrl, agent);
  let variants = parseVariants(text, finalUrl);
  let selectedQuality = { id: "source", label: "Source playlist quality", bandwidth: 0, width: 0, height: 0 };
  if (variants.length) {
    const selected = requestedQualityId == null
      ? variants[0]
      : variants.find(variant => variant.id === String(requestedQualityId));
    if (!selected) throw new Error("Selected quality is no longer available. Refresh the stream and choose again.");
    selectedQuality = { id: selected.id, label: qualityLabel(selected), bandwidth: selected.bandwidth, width: selected.width, height: selected.height };
    ({ text, finalUrl } = await requestText(selected.url, agent));
    // Some providers nest another master playlist behind the first variant.
    variants = parseVariants(text, finalUrl);
    if (variants.length) {
      const nested = variants[0];
      ({ text, finalUrl } = await requestText(nested.url, agent));
      if (!selectedQuality.height && nested.height) selectedQuality = { id: selectedQuality.id, label: qualityLabel(nested), bandwidth: nested.bandwidth, width: nested.width, height: nested.height };
    }
  } else if (requestedQualityId != null && String(requestedQualityId) !== "source") {
    throw new Error("This playlist has no selectable quality variants. Refresh the stream and choose source quality.");
  }

  if (!text.includes("#EXTM3U")) throw new Error("Playlist M3U8 tidak valid.");
  if (/#EXT-X-KEY:(?!.*METHOD=NONE)/i.test(text)) throw new Error("HLS terenkripsi tidak didukung.");
  if (/#EXT-X-MAP:/i.test(text)) throw new Error("HLS fMP4 (EXT-X-MAP) belum didukung.");
  if (/#EXT-X-BYTERANGE/i.test(text)) throw new Error("Playlist byte-range belum didukung.");

  const segments = text.split(/\r?\n/).map(s => s.trim())
    .filter(s => s && !s.startsWith("#"))
    .map(s => new URL(s, finalUrl).href);
  if (!segments.length) throw new Error("Tidak menemukan segmen media.");
  return { segments, selectedQuality };
}

async function downloadOne(url, destination, agent, retries = 3) {
  let lastError;
  for (let attempt = 1; attempt <= retries; attempt++) {
    try {
      const { body } = await requestBuffer(url, agent);
      if (!body.length) throw new Error("Segmen kosong.");
      await fs.promises.writeFile(destination, body);
      return body.length;
    } catch (error) {
      lastError = error;
      if (attempt < retries) await new Promise(r => setTimeout(r, 400 * attempt));
    }
  }
  throw new Error(`Segmen gagal setelah ${retries} percobaan: ${lastError?.message || "unknown error"}`);
}

async function runWorkers(items, concurrency, worker) {
  let next = 0;
  await Promise.all(Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (true) {
      const index = next++;
      if (index >= items.length) return;
      await worker(items[index], index);
    }
  }));
}

function runFfmpeg(inputPath, outputPath) {
  return new Promise((resolve, reject) => {
    const child = spawn("ffmpeg", ["-hide_banner", "-loglevel", "error", "-y",
      "-i", inputPath, "-map", "0", "-c", "copy", "-movflags", "+faststart", outputPath],
      { stdio: ["ignore", "ignore", "pipe"] });
    let stderr = "";
    child.stderr.on("data", c => stderr += c.toString());
    child.on("error", e => reject(e.code === "ENOENT"
      ? new Error("FFmpeg tidak ditemukan di PATH.") : e));
    child.on("close", code => code === 0 ? resolve()
      : reject(new Error(`FFmpeg gagal: ${stderr.slice(-1200)}`)));
  });
}

async function startJob(data) {
  const id = randomUUID();
  const route = routeFor(Boolean(data.useProxy));
  const job = {
    id, status: "queued", phase: "queued", progress: 0,
    downloadedBytes: 0, totalSegments: 0, completedSegments: 0,
    speedBytesPerSec: 0, error: null, route: route.route,
    egressIp: null, fileName: `${safeName(data.outputName)}.mp4`,
    createdAt: Date.now(), updatedAt: Date.now(), startedAt: Date.now(),
    sourceUrl: data.url, useProxy: Boolean(data.useProxy), elapsedMs: 0
  };
  jobs.set(id, job);
  await persistJob(job);

  (async () => {
    const workDir = path.join(os.tmpdir(), `hls-${id}`);
    const outputPath = path.join(DOWNLOAD_DIR, `${id}-${job.fileName}`);
    try {
      await fs.promises.mkdir(workDir, { recursive: true });

      // Fail closed for selected proxy mode: verify egress before source requests.
      job.egressIp = await checkEgressIp(route.agent);
      job.status = "downloading_playlist";
      job.phase = "downloading_playlist";
      await persistJob(job);
      const { segments, selectedQuality } = await resolvePlaylist(data.url, route.agent, data.qualityId);
      job.qualityLabel = selectedQuality.label;
      job.totalSegments = segments.length;
      job.status = "downloading_segments";
      job.phase = "downloading_segments";
      const started = Date.now();

      await runWorkers(segments, Math.max(1, Math.min(32, Number(data.concurrency) || 8)),
        async (segmentUrl, index) => {
          if (job.status === "cancelled") return;
          const segmentPath = path.join(workDir, `${String(index).padStart(8, "0")}.ts`);
          const bytes = await downloadOne(segmentUrl, segmentPath, route.agent);
          job.completedSegments++;
          job.downloadedBytes += bytes;
          job.speedBytesPerSec = job.downloadedBytes / Math.max((Date.now() - started) / 1000, 0.25);
          job.progress = Math.round(job.completedSegments / job.totalSegments * 90);
          job.elapsedMs = Date.now() - started;
          await persistJob(job);
        });
      if (job.status === "cancelled") return;

      job.status = "merging"; job.phase = "merging";
      job.progress = 92;
      await persistJob(job);
      const joinedPath = path.join(workDir, "joined.ts");
      const out = fs.createWriteStream(joinedPath);
      for (let i = 0; i < segments.length; i++) {
        await new Promise((resolve, reject) => {
          const input = fs.createReadStream(path.join(workDir, `${String(i).padStart(8, "0")}.ts`));
          input.on("error", reject);
          input.on("end", resolve);
          input.pipe(out, { end: false });
        });
      }
      await new Promise((resolve, reject) => {
        out.end(); out.on("finish", resolve); out.on("error", reject);
      });

      job.status = "remuxing"; job.phase = "remuxing";
      job.progress = 96;
      await persistJob(job);
      await runFfmpeg(joinedPath, outputPath);
      job.status = "completed";
      job.phase = "completed";
      job.progress = 100;
      job.fileUrl = `/files/${id}`;
      job.fileSize = (await fs.promises.stat(outputPath)).size;
    } catch (error) {
      job.status = "error";
      job.error = error.message || String(error);
      job.phase = "error";
    } finally {
      await fs.promises.rm(workDir, { recursive: true, force: true }).catch(() => {});
      job.finishedAt = Date.now();
      job.elapsedMs = job.finishedAt - job.startedAt;
      await persistJob(job).catch(() => {});
    }
  })();

  return id;
}

const server = http.createServer(async (req, res) => {
  if (req.method === "OPTIONS") {
    res.writeHead(204, {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
      "Access-Control-Allow-Headers": "Content-Type"
    });
    return res.end();
  }
  const pathname = new URL(req.url, `http://${HOST}:${PORT}`).pathname;

  if (req.method === "GET" && pathname === "/health") {
    return sendJson(res, 200, { ok: true, service: "HLS Privacy Engine", proxyConfigured: Boolean(configuredProxy) });
  }
  if (req.method === "GET" && pathname === "/jobs") {
    const list = [...jobs.values()].sort((a, b) => b.createdAt - a.createdAt);
    return sendJson(res, 200, { jobs: list.map(publicJob) });
  }
  if (req.method === "GET" && pathname === "/ip-check") {
    try {
      const useProxy = new URL(req.url, `http://${HOST}:${PORT}`).searchParams.get("proxy") === "1";
      const route = routeFor(useProxy);
      return sendJson(res, 200, { route: route.route, egressIp: await checkEgressIp(route.agent) });
    } catch (e) { return sendJson(res, 502, { error: e.message }); }
  }
  if (req.method === "POST" && pathname === "/qualities") {
    try {
      let body = "";
      for await (const chunk of req) body += chunk;
      if (body.length > 100_000) return sendJson(res, 413, { error: "Request terlalu besar." });
      const data = JSON.parse(body || "{}");
      validateUrl(data.url);
      const route = routeFor(Boolean(data.useProxy));
      const qualities = await inspectQualities(data.url, route.agent);
      return sendJson(res, 200, { qualities, selectedId: qualities[0]?.id || "source" });
    } catch (e) { return sendJson(res, 400, { error: e.message }); }
  }
  if (req.method === "POST" && pathname === "/download") {
    try {
      let body = "";
      for await (const chunk of req) body += chunk;
      if (body.length > 100_000) return sendJson(res, 413, { error: "Request terlalu besar." });
      const data = JSON.parse(body || "{}");
      validateUrl(data.url);
      const id = await startJob(data);
      return sendJson(res, 202, { id });
    } catch (e) { return sendJson(res, 400, { error: e.message }); }
  }
  const match = pathname.match(/^\/jobs\/([a-f0-9-]+)$/i);
  if (req.method === "GET" && match) {
    const job = jobs.get(match[1]);
    return job ? sendJson(res, 200, publicJob(job)) : sendJson(res, 404, { error: "Job tidak ditemukan." });
  }
  if (req.method === "DELETE" && match) {
    const job = jobs.get(match[1]);
    if (!job) return sendJson(res, 404, { error: "Job tidak ditemukan." });
    if (!["completed", "error", "cancelled"].includes(job.status)) {
      return sendJson(res, 409, { error: "Job yang masih berjalan tidak dapat dihapus." });
    }
    try {
      await fs.promises.unlink(path.join(JOB_DIR, `${job.id}.json`)).catch(error => {
        if (error.code !== "ENOENT") throw error;
      });
      jobs.delete(job.id);
      return sendJson(res, 200, { ok: true, id: job.id });
    } catch (error) {
      return sendJson(res, 500, { error: `Tidak dapat menghapus catatan job: ${error.message}` });
    }
  }
  const cancelMatch = pathname.match(/^\/jobs\/([a-f0-9-]+)\/cancel$/i);
  if (req.method === "POST" && cancelMatch) {
    const job = jobs.get(cancelMatch[1]);
    if (!job) return sendJson(res, 404, { error: "Job tidak ditemukan." });
    if (["completed", "error", "cancelled"].includes(job.status)) return sendJson(res, 409, { error: "Job sudah selesai." });
    job.status = "cancelled"; job.phase = "cancelled"; job.error = "Download cancelled."; job.finishedAt = Date.now();
    await persistJob(job);
    return sendJson(res, 200, publicJob(job));
  }
  const fileMatch = pathname.match(/^\/(?:files|jobs)\/([a-f0-9-]+)(?:\/file)?$/i);
  if (req.method === "GET" && fileMatch) {
    const job = jobs.get(fileMatch[1]);
    if (!job || job.status !== "completed") return sendJson(res, 404, { error: "File belum tersedia." });
    const filePath = path.join(DOWNLOAD_DIR, `${job.id}-${job.fileName}`);
    if (!fs.existsSync(filePath)) return sendJson(res, 404, { error: "File tidak ditemukan." });
    res.writeHead(200, {
      "Content-Type": "video/mp4", "Content-Length": fs.statSync(filePath).size,
      "Content-Disposition": `attachment; filename="${job.fileName.replace(/["\\]/g, "_")}"`,
      "Access-Control-Allow-Origin": "*"
    });
    return fs.createReadStream(filePath).pipe(res);
  }
  return sendJson(res, 404, { error: "Not found" });
});

server.listen(PORT, HOST, () => {
  console.log(`HLS privacy engine listening at http://${HOST}:${PORT}`);
  console.log(`Proxy configured: ${configuredProxy ? "yes" : "no"}`);
  console.log(`Output directory: ${DOWNLOAD_DIR}`);
});
