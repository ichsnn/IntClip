import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { randomUUID } from "node:crypto";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { JOB_SCHEMA_VERSION, migrateJobMetadata } from "./job-metadata.mjs";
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
  const { sourceUrl, schemaVersion, ...safe } = job;
  return { ...safe, fileAvailable: safe.status === "completed" && fs.existsSync(path.join(DOWNLOAD_DIR, `${safe.id}-${safe.fileName}`)) };
}
function persistJob(job) {
  job.updatedAt = Date.now();
  job.schemaVersion = JOB_SCHEMA_VERSION;
  job.sourceType ||= "hls";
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
    const metadataPath = path.join(JOB_DIR, entry.name);
    const original = JSON.parse(fs.readFileSync(metadataPath, "utf8"));
    const job = migrateJobMetadata(original);
    if (job.schemaVersion !== original.schemaVersion || job.sourceType !== original.sourceType || job.output !== original.output) {
      const backupPath = `${metadataPath}.v0.bak`;
      if (!fs.existsSync(backupPath)) fs.copyFileSync(metadataPath, backupPath, fs.constants.COPYFILE_EXCL);
      const temporaryPath = `${metadataPath}.${process.pid}.migration.tmp`;
      fs.writeFileSync(temporaryPath, JSON.stringify(job), { mode: 0o600 });
      try {
        fs.renameSync(temporaryPath, metadataPath);
      } catch (error) {
        fs.rmSync(temporaryPath, { force: true });
        throw error;
      }
    }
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
  let parsed;
  try { parsed = new URL(proxyUrl); }
  catch { throw new Error("Proxy URL tidak valid."); }
  if (["http:", "https:"].includes(parsed.protocol)) {
    try { return new HttpsProxyAgent(proxyUrl); }
    catch { throw new Error("Invalid proxy configuration."); }
  }
  if (["socks5:", "socks5h:"].includes(parsed.protocol)) {
    try { return new SocksProxyAgent(proxyUrl); }
    catch { throw new Error("Invalid proxy configuration."); }
  }
  throw new Error("Skema proxy harus http, https, socks5, atau socks5h.");
}

function routeFor(useProxy) {
  if (!useProxy) return { agent: undefined, route: "direct" };
  if (!configuredProxy) throw new Error("Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.");
  return { agent: makeAgent(configuredProxy), route: "proxy" };
}

async function requestBuffer(url, agent, timeout = 60000) {
  try {
    const response = await got(url, {
      agent: agent ? { http: agent, https: agent } : undefined,
      responseType: "buffer",
      timeout: { request: timeout },
      retry: { limit: 0 },
      followRedirect: true,
      headers: { "user-agent": "HLS-Parallel-Downloader/1.1" }
    });
    return { body: response.body, finalUrl: response.url };
  } catch (error) {
    if (error.response?.statusCode) throw new Error(`HTTP request failed (status ${error.response.statusCode}).`);
    if (error.code === "ETIMEDOUT" || error.name === "TimeoutError") throw new Error("Request timed out.");
    throw new Error("Network request failed.");
  }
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

function parseAttributeList(raw) {
  const attributes = {};
  const matcher = /([A-Z0-9-]+)=("[^"]*"|[^,]*)/gi;
  for (const match of raw.matchAll(matcher)) attributes[match[1].toUpperCase()] = match[2].replace(/^"|"$/g, "");
  return attributes;
}

function validateM3u8Header(text) {
  const first = text.split(/\r?\n/).map(line => line.trim()).find(Boolean);
  if (first !== "#EXTM3U") throw new Error("Playlist M3U8 tidak valid.");
}

function parseVariants(text, finalUrl) {
  validateM3u8Header(text);
  if (/#EXT-X-KEY:(?!.*METHOD=NONE)/i.test(text) || /#EXT-X-SESSION-KEY:/i.test(text)) {
    throw new Error("HLS terenkripsi tidak didukung.");
  }
  if (/#EXT-X-BYTERANGE/i.test(text)) throw new Error("Playlist byte-range belum didukung.");
  if (/#EXT-X-PART:/i.test(text)) throw new Error("Playlist low-latency HLS belum didukung.");
  const lines = text.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  const audioGroups = new Map();
  for (const line of lines) {
    if (!line.startsWith("#EXT-X-MEDIA:")) continue;
    const attributes = parseAttributeList(line.slice(line.indexOf(":") + 1));
    if (attributes.TYPE !== "AUDIO" || !attributes.URI || !attributes["GROUP-ID"]) continue;
    const rendition = { url: new URL(attributes.URI, finalUrl).href, isDefault: attributes.DEFAULT === "YES", autoselect: attributes.AUTOSELECT === "YES" };
    const existing = audioGroups.get(attributes["GROUP-ID"]);
    if (!existing || rendition.isDefault || (!existing.isDefault && rendition.autoselect && !existing.autoselect)) {
      audioGroups.set(attributes["GROUP-ID"], rendition);
    }
  }
  const variants = [];
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].startsWith("#EXT-X-STREAM-INF:")) {
      const attributes = parseAttributeList(lines[i].slice(lines[i].indexOf(":") + 1));
      const bw = Number(attributes.BANDWIDTH || 0);
      const averageBw = Number(attributes["AVERAGE-BANDWIDTH"] || 0);
      const resolution = String(attributes.RESOLUTION || "").match(/^(\d+)x(\d+)$/i);
      const next = lines.slice(i + 1).find(line => !line.startsWith("#"));
      if (!next) throw new Error("URI variant tidak ditemukan.");
      variants.push({
        id: String(i),
        bandwidth: bw || averageBw,
        width: resolution ? Number(resolution[1]) : 0,
        height: resolution ? Number(resolution[2]) : 0,
        pixels: resolution ? Number(resolution[1]) * Number(resolution[2]) : 0,
        url: new URL(next, finalUrl).href,
        audioUrl: attributes.AUDIO ? audioGroups.get(attributes.AUDIO)?.url || null : null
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
  if (!variants.length) {
    parseMediaPlaylist(text, finalUrl, "video");
    return [{ id: "source", label: "Source playlist quality", bandwidth: 0, width: 0, height: 0 }];
  }
  return variants.map(({ id, bandwidth, width, height }) => ({
    id, label: qualityLabel({ bandwidth, width, height }), bandwidth, width, height
  }));
}

function parseMediaPlaylist(text, finalUrl, name) {
  validateM3u8Header(text);
  if (/#EXT-X-KEY:(?!.*METHOD=NONE)/i.test(text)) throw new Error("HLS terenkripsi tidak didukung.");
  if (/#EXT-X-SESSION-KEY:/i.test(text)) throw new Error("HLS terenkripsi tidak didukung.");
  if (/#EXT-X-BYTERANGE/i.test(text)) throw new Error("Playlist byte-range belum didukung.");
  if (/#EXT-X-PART:/i.test(text)) throw new Error("Playlist low-latency HLS belum didukung.");
  const lines = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const mapTags = lines.filter(line => line.startsWith("#EXT-X-MAP:"));
  if (mapTags.length > 1) throw new Error("Playlist yang mengganti init segment di tengah stream belum didukung.");
  const mapAttributes = mapTags.length ? parseAttributeList(mapTags[0].slice(mapTags[0].indexOf(":") + 1)) : null;
  if (mapAttributes?.BYTERANGE) throw new Error("Init segment byte-range belum didukung.");
  if (mapTags.length && !mapAttributes?.URI) throw new Error("URI init segment tidak ditemukan.");
  const segments = lines.filter(line => !line.startsWith("#")).map(line => new URL(line, finalUrl).href);
  if (!segments.length) throw new Error("Segmen media tidak ditemukan.");
  return {
    name,
    segments,
    initSegmentUrl: mapAttributes?.URI ? new URL(mapAttributes.URI, finalUrl).href : null,
    container: mapAttributes ? "mp4" : "ts"
  };
}

async function resolvePlaylist(inputUrl, agent, requestedQualityId) {
  let { text, finalUrl } = await requestText(inputUrl, agent);
  let variants = parseVariants(text, finalUrl);
  let selectedQuality = { id: "source", label: "Source playlist quality", bandwidth: 0, width: 0, height: 0 };
  let audioUrl = null;
  if (variants.length) {
    const selected = requestedQualityId == null
      ? variants[0]
      : variants.find(variant => variant.id === String(requestedQualityId));
    if (!selected) throw new Error("Selected quality is no longer available. Refresh the stream and choose again.");
    selectedQuality = { id: selected.id, label: qualityLabel(selected), bandwidth: selected.bandwidth, width: selected.width, height: selected.height };
    audioUrl = selected.audioUrl;
    ({ text, finalUrl } = await requestText(selected.url, agent));
    // Some providers nest another master playlist behind the first variant.
    variants = parseVariants(text, finalUrl);
    if (variants.length) {
      const nested = variants[0];
      audioUrl ||= nested.audioUrl;
      ({ text, finalUrl } = await requestText(nested.url, agent));
      if (!selectedQuality.height && nested.height) selectedQuality = { id: selectedQuality.id, label: qualityLabel(nested), bandwidth: nested.bandwidth, width: nested.width, height: nested.height };
    }
  } else if (requestedQualityId != null && String(requestedQualityId) !== "source") {
    throw new Error("This playlist has no selectable quality variants. Refresh the stream and choose source quality.");
  }

  validateM3u8Header(text);
  const tracks = [parseMediaPlaylist(text, finalUrl, "video")];
  if (audioUrl) {
    const audioPlaylist = await requestText(audioUrl, agent);
    tracks.push(parseMediaPlaylist(audioPlaylist.text, audioPlaylist.finalUrl, "audio"));
  }
  return { tracks, selectedQuality };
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

function runFfmpeg(inputPaths, outputPath) {
  const inputs = Array.isArray(inputPaths) ? inputPaths : [inputPaths];
  const args = ["-hide_banner", "-loglevel", "error", "-y"];
  for (const input of inputs) args.push("-i", input);
  if (inputs.length > 1) args.push("-map", "0:v:0?", "-map", "1:a:0?");
  else args.push("-map", "0");
  args.push("-c", "copy", "-movflags", "+faststart", outputPath);
  return new Promise((resolve, reject) => {
    const child = spawn("ffmpeg", args, { stdio: ["ignore", "ignore", "pipe"] });
    let stderr = "";
    child.stderr.on("data", c => stderr += c.toString());
    child.on("error", e => reject(e.code === "ENOENT"
      ? new Error("FFmpeg tidak ditemukan di PATH.") : e));
    child.on("close", code => code === 0 ? resolve()
      : reject(new Error(`FFmpeg gagal: ${stderr.slice(-1200)}`)));
  });
}

function extractPreviewFrame(inputPath, seekSeconds = 1) {
  return new Promise((resolve, reject) => {
    const child = spawn("ffmpeg", ["-hide_banner", "-loglevel", "error", "-ss", String(seekSeconds),
      "-i", inputPath, "-frames:v", "1", "-an", "-vf", "scale=480:-2", "-f", "image2pipe", "-vcodec", "mjpeg", "pipe:1"],
      { stdio: ["ignore", "pipe", "pipe"] });
    const chunks = [];
    let stderr = "";
    child.stdout.on("data", chunk => chunks.push(chunk));
    child.stderr.on("data", chunk => { stderr += chunk.toString(); });
    child.on("error", error => reject(error.code === "ENOENT" ? new Error("FFmpeg tidak ditemukan di PATH.") : error));
    child.on("close", code => {
      const image = Buffer.concat(chunks);
      if (code === 0 && image.length) resolve(image);
      else reject(new Error(`Tidak dapat membuat thumbnail video: ${stderr.slice(-500) || "frame tidak tersedia"}`));
    });
  });
}

async function createPlaylistThumbnail(inputUrl, agent) {
  let { text, finalUrl } = await requestText(inputUrl, agent);
  validateM3u8Header(text);
  let variants = parseVariants(text, finalUrl);
  if (variants.length) {
    ({ text, finalUrl } = await requestText(variants[0].url, agent));
    variants = parseVariants(text, finalUrl);
    if (variants.length) ({ text, finalUrl } = await requestText(variants[0].url, agent));
  }
  const lines = text.split(/\r?\n/).map(line => line.trim());
  const mapTag = lines.find(line => line.startsWith("#EXT-X-MAP:"));
  const mapUri = mapTag?.match(/\bURI="([^"]+)"/i)?.[1];
  const initUrl = mapUri ? new URL(mapUri, finalUrl).href : null;
  let segmentUrl = null;
  let duration = 0;
  for (let i = 0; i < lines.length; i++) {
    const match = lines[i].match(/^#EXTINF:([\d.]+)/i);
    if (!match) continue;
    duration = Number(match[1]) || 0;
    const next = lines.slice(i + 1).find(line => line && !line.startsWith("#"));
    if (next) { segmentUrl = new URL(next, finalUrl).href; break; }
  }
  if (!segmentUrl) throw new Error("Segmen media tidak ditemukan.");
  const { body: segment } = await requestBuffer(segmentUrl, agent);
  const init = initUrl ? (await requestBuffer(initUrl, agent)).body : null;
  const workDir = path.join(os.tmpdir(), `hls-thumb-${randomUUID()}`);
  const segmentPath = path.join(workDir, init ? "sample.mp4" : "sample.ts");
  try {
    await fs.promises.mkdir(workDir, { recursive: true });
    await fs.promises.writeFile(segmentPath, init ? Buffer.concat([init, segment]) : segment);
    const frame = await extractPreviewFrame(segmentPath, Math.min(1, Math.max(0, duration / 2)));
    return `data:image/jpeg;base64,${frame.toString("base64")}`;
  } finally {
    await fs.promises.rm(workDir, { recursive: true, force: true }).catch(() => {});
  }
}

async function startJob(data) {
  const id = randomUUID();
  const route = routeFor(Boolean(data.useProxy));
  const job = {
    id, schemaVersion: JOB_SCHEMA_VERSION, sourceType: "hls", status: "queued", phase: "queued", progress: 0,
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
      const { tracks, selectedQuality } = await resolvePlaylist(data.url, route.agent, data.qualityId);
      job.qualityLabel = selectedQuality.label;
      const tasks = [];
      const started = Date.now();
      for (const track of tracks) {
        track.segmentPaths = new Array(track.segments.length);
        if (track.initSegmentUrl) {
          track.initPath = path.join(workDir, `${track.name}-init.${track.container}`);
          job.downloadedBytes += await downloadOne(track.initSegmentUrl, track.initPath, route.agent);
        }
        track.segments.forEach((url, index) => tasks.push({ track, url, index }));
      }
      job.totalSegments = tasks.length;
      if (!job.totalSegments) throw new Error("Tidak menemukan segmen media.");
      job.status = "downloading_segments";
      job.phase = "downloading_segments";

      await runWorkers(tasks, Math.max(1, Math.min(32, Number(data.concurrency) || 8)),
        async ({ track, url, index }) => {
          if (job.status === "cancelled") return;
          const segmentPath = path.join(workDir, `${track.name}-${String(index).padStart(8, "0")}.segment`);
          const bytes = await downloadOne(url, segmentPath, route.agent);
          track.segmentPaths[index] = segmentPath;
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
      const joinedPaths = [];
      for (const track of tracks) {
        const joinedPath = path.join(workDir, `joined-${track.name}.${track.container}`);
        const out = fs.createWriteStream(joinedPath);
        const pieces = [...(track.initPath ? [track.initPath] : []), ...track.segmentPaths];
        for (const piece of pieces) {
          await new Promise((resolve, reject) => {
            const input = fs.createReadStream(piece);
            input.on("error", reject);
            input.on("end", resolve);
            input.pipe(out, { end: false });
          });
        }
        await new Promise((resolve, reject) => {
          out.end(); out.on("finish", resolve); out.on("error", reject);
        });
        joinedPaths.push(joinedPath);
      }

      job.status = "remuxing"; job.phase = "remuxing";
      job.progress = 96;
      await persistJob(job);
      await runFfmpeg(joinedPaths, outputPath);
      job.status = "completed";
      job.phase = "completed";
      job.progress = 100;
      job.fileUrl = `/files/${id}`;
      job.fileSize = (await fs.promises.stat(outputPath)).size;
      job.output = { path: outputPath, sizeBytes: job.fileSize };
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
  if (req.method === "POST" && pathname === "/thumbnail") {
    try {
      let body = "";
      for await (const chunk of req) body += chunk;
      if (body.length > 100_000) return sendJson(res, 413, { error: "Request terlalu besar." });
      const data = JSON.parse(body || "{}");
      validateUrl(data.url);
      const route = routeFor(Boolean(data.useProxy));
      return sendJson(res, 200, { thumbnail: await createPlaylistThumbnail(data.url, route.agent) });
    } catch (e) { return sendJson(res, 400, { error: e.message }); }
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
