const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const byId = id => document.getElementById(id);
let online = false;
let qualities = [];
let inspectedUrl = "";
let jobs = [];
let polling = false;
let closing = false;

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

function action(label, handler) {
  const button = element("button", label);
  button.type = "button";
  button.addEventListener("click", async () => {
    button.disabled = true;
    try { await handler(); } catch (error) { message(error); }
    finally { button.disabled = false; }
  });
  return button;
}

function renderJobs() {
  const container = byId("jobs");
  container.replaceChildren();
  if (!jobs.length) {
    container.append(element("p", "No downloads yet."));
    return;
  }
  for (const job of jobs) {
    const card = element("article", undefined, "job");
    const heading = element("div", undefined, "job-heading");
    heading.append(element("strong", job.fileName || "Download"), element("span", job.status));
    const progress = element("progress");
    progress.max = 100;
    progress.value = Math.max(0, Math.min(100, Number(job.progress) || 0));
    card.append(heading, element("p",
      `${job.phase || job.status} · ${progress.value}% · ${job.completedSegments || 0}/${job.totalSegments || 0} segments`), progress);
    if (job.error) card.append(element("p", job.error, "error"));
    const controls = element("div", undefined, "controls");
    if (job.fileAvailable) controls.append(action("Show in folder", () => invoke("show_in_folder", { id: job.id })));
    if (active(job)) controls.append(action("Cancel", async () => {
      await call("POST", `/jobs/${job.id}/cancel`, {});
      await refreshJobs();
    }));
    if (controls.childElementCount) card.append(controls);
    container.append(card);
  }
}

async function refreshJobs() {
  if (!online || polling) return;
  polling = true;
  try {
    const data = await call("GET", "/jobs");
    jobs = Array.isArray(data.jobs) ? data.jobs : [];
    renderJobs();
  } catch (error) {
    byId("engine-status").textContent = "Engine unavailable";
    message(error);
  } finally { polling = false; }
}

function resetSelection() {
  qualities = [];
  inspectedUrl = "";
  byId("selection").hidden = true;
  byId("preview").hidden = true;
  byId("preview").removeAttribute("src");
}

byId("source").addEventListener("input", resetSelection);
byId("proxy").addEventListener("change", resetSelection);
byId("inspect-form").addEventListener("submit", async event => {
  event.preventDefault();
  if (!online) return message("Engine is offline. Restart IntClip to retry.");
  const url = byId("source").value.trim();
  const useProxy = byId("proxy").checked;
  resetSelection();
  byId("inspect").disabled = true;
  message("Inspecting playlist…");
  try {
    const result = await call("POST", "/qualities", { url, useProxy });
    if (url !== byId("source").value.trim() || useProxy !== byId("proxy").checked) return;
    qualities = Array.isArray(result.qualities) ? result.qualities : [];
    inspectedUrl = url;
    const select = byId("quality");
    select.replaceChildren(...qualities.map(item => {
      const option = element("option", item.label || "Source quality");
      option.value = item.id;
      return option;
    }));
    if (result.selectedId) select.value = result.selectedId;
    byId("selection").hidden = !qualities.length;
    message(qualities.length ? "Playlist ready." : "No qualities found.");
    call("POST", "/thumbnail", { url, useProxy }).then(preview => {
      if (inspectedUrl === url && preview.thumbnail?.startsWith("data:image/")) {
        byId("preview").src = preview.thumbnail;
        byId("preview").hidden = false;
      }
    }).catch(() => {});
  } catch (error) { message(error); }
  finally { byId("inspect").disabled = false; }
});

byId("download").addEventListener("click", async () => {
  if (!inspectedUrl || inspectedUrl !== byId("source").value.trim()) return;
  byId("download").disabled = true;
  try {
    await call("POST", "/download", {
      url: inspectedUrl,
      outputName: byId("filename").value,
      qualityId: byId("quality").value,
      concurrency: Number(byId("workers").value),
      useProxy: byId("proxy").checked
    });
    message("Download started.");
    await refreshJobs();
  } catch (error) { message(error); }
  finally { byId("download").disabled = false; }
});

byId("refresh").addEventListener("click", refreshJobs);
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
    online = true;
    byId("engine-status").textContent = `Engine connected · ${url}`;
    await refreshJobs();
    setInterval(refreshJobs, 1000);
  } catch (error) {
    byId("engine-status").textContent = "Engine offline";
    message(error);
  }
}

initialize().catch(message);
