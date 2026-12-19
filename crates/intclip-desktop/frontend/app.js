const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const byId = id => document.getElementById(id);
let online = false;
let engineUrl = "";
let jobs = [];
let polling = false;
let closing = false;
let selectedId = null;
let deleteId = null;
const rows = new Map();
const thumbnails = new Map();
const thumbnailQueue = [];
let thumbnailWorkers = 0;

const call = (method, path, body = null) =>
  invoke("engine_request", { method, path, body });
const message = text => { byId("message").textContent = String(text); };
const active = job => !["completed", "error", "cancelled"].includes(job.status);

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function formatSize(value) {
  if (value == null || !Number.isFinite(Number(value))) return "—";
  let n = Math.max(0, Number(value)), unit = 0;
  const units = ["B", "KB", "MB", "GB", "TB"];
  while (n >= 1024 && unit < units.length - 1) { n /= 1024; unit++; }
  return `${n.toFixed(unit ? 1 : 0)} ${units[unit]}`;
}

function paintThumbnail(box, id) {
  const src = thumbnails.get(id);
  if (typeof src !== "string" || box.dataset.image === src) return;
  const img = element("img");
  img.alt = "";
  img.src = src;
  box.replaceChildren(img);
  box.dataset.image = src;
}

function pumpThumbnails() {
  while (thumbnailWorkers < 2 && thumbnailQueue.length) {
    const id = thumbnailQueue.shift();
    thumbnailWorkers++;
    invoke("job_thumbnail", { id }).then(bytes => {
      let binary = "";
      for (let i = 0; i < bytes.length; i += 8192)
        binary += String.fromCharCode(...bytes.slice(i, i + 8192));
      thumbnails.set(id, `data:image/jpeg;base64,${btoa(binary)}`);
      const row = rows.get(id);
      if (row) paintThumbnail(row.querySelector(".thumbnail"), id);
      if (selectedId === id) paintThumbnail(byId("detail-thumbnail"), id);
    }).catch(() => thumbnails.set(id, false)).finally(() => {
      thumbnailWorkers--;
      pumpThumbnails();
    });
  }
}

function queueThumbnail(job) {
  if (!job.fileAvailable || thumbnails.has(job.id)) return;
  thumbnails.set(job.id, null);
  thumbnailQueue.push(job.id);
  pumpThumbnails();
}

const thumbnailObserver = new IntersectionObserver(entries => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    const job = jobs.find(item => item.id === entry.target.dataset.id);
    if (job) queueThumbnail(job);
  }
}, { root: document.querySelector(".list-pane"), rootMargin: "80px" });

function selectJob(id) {
  selectedId = id;
  renderSelection();
  for (const [key, row] of rows) {
    row.dataset.selected = String(key === id);
    row.querySelector(".file-cell").setAttribute("aria-pressed", String(key === id));
  }
}

const iconPaths = {
  play: "M8 5l12 7-12 7z",
  folder: "M3 7a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
  delete: "M4 7h16M9 7V4h6v3m3 0-1 13H7L6 7m4 4v5m4-5v5"
};

function rowAction(kind, label, handler) {
  const button = element("button", undefined, `row-action ${kind}`);
  button.type = "button";
  button.title = label;
  button.setAttribute("aria-label", label);
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "16");
  svg.setAttribute("height", "16");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", iconPaths[kind]);
  path.setAttribute("fill", kind === "play" ? "currentColor" : "none");
  path.setAttribute("stroke", "currentColor");
  path.setAttribute("stroke-width", "1.7");
  path.setAttribute("stroke-linecap", "round");
  path.setAttribute("stroke-linejoin", "round");
  svg.append(path);
  button.append(svg);
  button.addEventListener("click", async () => {
    try { await handler(); } catch (error) { message(error); }
  });
  return button;
}

function openDelete(id) {
  const job = jobs.find(item => item.id === id);
  if (!job || active(job)) return;
  deleteId = id;
  byId("delete-name").textContent = job.fileName || "Download";
  byId("delete-file-option").hidden = !job.fileAvailable;
  byId("delete-file").checked = false;
  byId("delete-error").hidden = true;
  byId("delete-dialog").showModal();
}

function renderSelection() {
  const job = jobs.find(item => item.id === selectedId);
  byId("detail-content").hidden = !job;
  byId("details-empty").hidden = !!job;
  byId("close-details").hidden = !job;
  if (!job) return;
  const box = byId("detail-thumbnail");
  if (box.dataset.id !== job.id) {
    box.replaceChildren(element("span", "▶"));
    box.dataset.id = job.id;
    delete box.dataset.image;
  }
  paintThumbnail(box, job.id);
  queueThumbnail(job);
  byId("detail-name").textContent = job.fileName || "Download";
  const status = byId("detail-status");
  status.textContent = job.status;
  status.dataset.status = job.status;
  byId("detail-progress").value = Math.max(0, Math.min(100, Number(job.progress) || 0));
  const date = job.createdAt ? new Date(job.createdAt).toLocaleString() : "—";
  const fields = [
    ["Added", date], ["Progress", `${Number(job.progress) || 0}%`],
    ["Size", formatSize(job.fileSize ?? job.output?.sizeBytes)],
    ["Downloaded", formatSize(job.downloadedBytes)],
    ["Speed", `${formatSize(job.speedBytesPerSec || 0)}/s`],
    ["Segments", `${job.completedSegments || 0} / ${job.totalSegments || 0}`],
    ["Quality", job.qualityLabel || "—"], ["Connection", job.route || "—"],
    ["Location", job.output?.path || "—"]
  ];
  byId("detail-fields").replaceChildren(...fields.map(([label, value]) => {
    const line = element("div", undefined, "field-line");
    line.append(element("dt", label), element("dd", value));
    return line;
  }));
  byId("detail-error").hidden = !job.error;
  byId("detail-error").textContent = job.error || "";
  byId("show-folder").hidden = !job.fileAvailable;
  byId("cancel-job").hidden = !active(job);
}

function renderJobs() {
  const container = byId("jobs");
  const query = byId("search").value.trim().toLocaleLowerCase();
  const ids = new Set(jobs.map(job => job.id));
  for (const [id, row] of rows) {
    if (!ids.has(id)) {
      thumbnailObserver.unobserve(row);
      row.remove();
      rows.delete(id);
      thumbnails.delete(id);
    }
  }
  let visible = 0;
  jobs.forEach((job, index) => {
    let row = rows.get(job.id);
    if (!row) {
      row = element("div", undefined, "job-row");
      row.dataset.id = job.id;
      const cell = element("button", undefined, "file-cell");
      cell.type = "button";
      const thumb = element("span", undefined, "thumbnail");
      thumb.append(element("span", "▶"));
      cell.append(thumb, element("span", "", "file-name"));
      const actions = element("div", undefined, "row-actions");
      actions.append(
        rowAction("play", "Play video", () => invoke("play_job", { id: job.id })),
        rowAction("folder", "Show in folder", () => invoke("show_in_folder", { id: job.id })),
        rowAction("delete", "Delete download", () => openDelete(job.id))
      );
      row.append(cell, element("span", "", "status"), element("span", "", "size"), actions);
      actions.addEventListener("click", event => event.stopPropagation());
      row.addEventListener("click", () => selectJob(job.id));
      rows.set(job.id, row);
      thumbnailObserver.observe(row);
    }
    if (container.children[index] !== row) container.insertBefore(row, container.children[index] || null);
    row.dataset.status = job.status;
    row.dataset.selected = String(selectedId === job.id);
    row.querySelector(".file-cell").setAttribute("aria-pressed", String(selectedId === job.id));
    const buttons = row.querySelectorAll(".row-action");
    buttons[0].disabled = buttons[1].disabled = !job.fileAvailable;
    buttons[2].disabled = active(job);
    row.querySelector(".file-name").textContent = job.fileName || "Download";
    row.querySelector(".status").textContent = (job.status || "").replaceAll("_", " ");
    row.querySelector(".size").textContent = formatSize(job.fileSize ?? job.output?.sizeBytes);
    paintThumbnail(row.querySelector(".thumbnail"), job.id);
    row.hidden = !(job.fileName || "Download").toLocaleLowerCase().includes(query);
    if (!row.hidden) visible++;
  });
  if (selectedId && (!ids.has(selectedId) || rows.get(selectedId)?.hidden)) selectJob(null);
  else renderSelection();
  byId("empty").hidden = visible > 0;
  byId("empty").textContent = query ? "No matching file names." : "No downloads yet.";
  byId("list-count").textContent = query ? `${visible} of ${jobs.length} files` : `${jobs.length} files`;
}

async function refreshJobs() {
  if (!online || polling) return;
  polling = true;
  try {
    const data = await call("GET", "/jobs");
    byId("engine-status").textContent = "Engine connected";
    byId("engine-status").title = engineUrl;
    byId("engine-status").classList.add("online");
    jobs = Array.isArray(data.jobs) ? data.jobs : [];
    renderJobs();
  } catch (error) {
    byId("engine-status").textContent = "Engine unavailable";
    byId("engine-status").classList.remove("online");
    message(error);
  } finally { polling = false; }
}


byId("refresh").addEventListener("click", refreshJobs);
byId("search").addEventListener("input", renderJobs);
byId("delete-dismiss").addEventListener("click", () => byId("delete-dialog").close());
byId("delete-dialog").addEventListener("close", () => { deleteId = null; });
byId("delete-confirm").addEventListener("click", async () => {
  const id = deleteId;
  if (!id) return;
  byId("delete-confirm").disabled = true;
  try {
    await invoke("delete_job", { id, deleteFile: byId("delete-file").checked });
    byId("delete-dialog").close();
    await refreshJobs();
  } catch (error) {
    byId("delete-error").textContent = String(error);
    byId("delete-error").hidden = false;
  }
  finally { byId("delete-confirm").disabled = false; }
});
byId("close-details").addEventListener("click", () => selectJob(null));
byId("show-folder").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  try { await invoke("show_in_folder", { id }); }
  catch (error) { message(error); }
});
byId("cancel-job").addEventListener("click", async () => {
  const id = selectedId;
  if (!id) return;
  byId("cancel-job").disabled = true;
  try {
    await call("POST", `/jobs/${id}/cancel`, {});
    await refreshJobs();
  } catch (error) { message(error); }
  finally { byId("cancel-job").disabled = false; }
});
byId("stay").addEventListener("click", () => byId("close-dialog").close());
byId("quit").addEventListener("click", () => quit(true));

async function quit(cancel) {
  if (closing) return;
  closing = true;
  try {
    await invoke("quit_app", { cancel });
  } catch (error) {
    closing = false;
    if (String(error).includes("still active") || String(error).includes("Engine unavailable")) {
      await refreshJobs();
      const unavailable = String(error).includes("Engine unavailable");
      byId("close-dialog").querySelector("p").textContent = unavailable
        ? "The engine is unavailable. Quit and stop the engine process?"
        : "Downloads are active. Keep the app open or cancel them before quitting.";
      if (!byId("close-dialog").open) byId("close-dialog").showModal();
    } else {
      if (byId("close-dialog").open) byId("close-dialog").close();
      message(error);
    }
  }
}

async function initialize() {
  await listen("intclip-close-requested", async () => {
    if (closing || byId("close-dialog").open) return;
    await refreshJobs();
    if (jobs.some(active)) byId("close-dialog").showModal();
    else await quit(false);
  });
  try {
    const url = await invoke("engine_start");
    engineUrl = url;
    online = true;
    byId("engine-status").textContent = "Engine connected";
    byId("engine-status").title = url;
    byId("engine-status").classList.add("online");
    await refreshJobs();
    setInterval(refreshJobs, 1000);
  } catch (error) {
    byId("engine-status").textContent = "Engine offline";
    message(error);
  }
}

initialize().catch(message);
