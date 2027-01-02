const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const byId = id => document.getElementById(id);

let currentTab = "downloads";
let filterMode = "all";
let groupedView = true;
let jobs = [];
let browserState = null;

function showToast(msg, isError = false) {
  const el = byId("mobile-toast");
  el.textContent = String(msg);
  el.classList.toggle("error", Boolean(isError));
  el.hidden = false;
  setTimeout(() => { el.hidden = true; }, 4000);
}

function setActiveTab(tab) {
  currentTab = tab;
  for (const name of ["downloads", "browser", "add", "settings"]) {
    byId(`tab-${name}`).hidden = name !== tab;
  }
  document.querySelectorAll(".nav-btn").forEach(btn => {
    btn.classList.toggle("active", btn.dataset.tab === tab);
  });
}

function renderDownloads() {
  const list = byId("downloads-list");
  const empty = byId("downloads-empty");
  list.replaceChildren();

  const filtered = jobs.filter(j => {
    const st = j.status || "";
    if (filterMode === "active") {
      return !["completed", "error", "cancelled"].includes(st);
    }
    if (filterMode === "done") return st === "completed";
    return true;
  });

  empty.hidden = filtered.length > 0;
  for (const job of filtered) {
    const card = document.createElement("article");
    card.className = "job-card";

    const head = document.createElement("div");
    head.className = "job-head";
    const title = document.createElement("span");
    title.className = "job-title";
    title.textContent = job.fileName || job.outputName || "Download";
    const status = document.createElement("span");
    status.className = "pill-badge";
    status.textContent = job.status || "queued";
    head.append(title, status);

    const prog = document.createElement("progress");
    prog.className = "job-progress";
    prog.max = 100;
    prog.value = Number(job.progress) || 0;

    const meta = document.createElement("p");
    meta.className = "meta-dim";
    const pct = Math.round(Number(job.progress) || 0);
    const groupNote = groupedView && job.groupTitle ? ` · ${job.groupTitle}` : "";
    meta.textContent = `${pct}% · ${job.outputFormat || "mp4"}${groupNote}`;

    const actions = document.createElement("div");
    actions.className = "row-gap";
    if (["queued", "downloading_playlist", "downloading_segments"].includes(job.status)) {
      const pauseBtn = document.createElement("button");
      pauseBtn.type = "button";
      pauseBtn.className = "subtle-btn compact";
      pauseBtn.textContent = "Pause";
      pauseBtn.addEventListener("click", () => invoke("engine_pause_job", { id: job.id }).catch(e => showToast(e, true)));
      actions.append(pauseBtn);
    } else if (job.status === "paused") {
      const resBtn = document.createElement("button");
      resBtn.type = "button";
      resBtn.className = "subtle-btn compact";
      resBtn.textContent = "Resume";
      resBtn.addEventListener("click", () => invoke("engine_resume_job", { id: job.id }).catch(e => showToast(e, true)));
      actions.append(resBtn);
    } else if (["error", "cancelled"].includes(job.status)) {
      const retBtn = document.createElement("button");
      retBtn.type = "button";
      retBtn.className = "subtle-btn compact";
      retBtn.textContent = "Retry";
      retBtn.addEventListener("click", () => invoke("engine_retry_job", { id: job.id }).catch(e => showToast(e, true)));
      actions.append(retBtn);
    }

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "danger-btn compact";
    delBtn.textContent = "Remove";
    delBtn.addEventListener("click", () => invoke("engine_delete_job", { id: job.id, deleteFile: false }).catch(e => showToast(e, true)));
    actions.append(delBtn);

    card.append(head, prog, meta, actions);
    list.append(card);
  }
}

function renderBrowserState() {
  if (!browserState) return;
  byId("browser-back").disabled = !browserState.canGoBack;
  const shieldsBtn = byId("browser-shields-btn");
  const shieldsOn = browserState.siteShieldsEnabled;
  shieldsBtn.classList.toggle("off", !shieldsOn);
  shieldsBtn.firstElementChild.textContent = shieldsOn ? "Shields ON" : "Shields OFF";
  byId("browser-blocked-count").textContent = String(browserState.blockedCount || 0);

  const streams = Array.isArray(browserState.detectedStreams) ? browserState.detectedStreams : [];
  byId("browser-streams-count").textContent = String(streams.length);
  byId("browser-streams-btn").disabled = streams.length === 0;

  byId("browser-https-warn").hidden = !browserState.httpsUpgradeWarning;
  const proxyErr = byId("browser-proxy-block");
  proxyErr.hidden = !browserState.proxyBlockedReason;
  proxyErr.textContent = browserState.proxyBlockedReason || "";

  const isBlank = !browserState.currentUrl || browserState.currentUrl === "about:blank";
  byId("browser-blank-state").hidden = !isBlank;
  byId("browser-active-card").hidden = isBlank;
  if (!isBlank) {
    byId("browser-url").value = browserState.currentUrl;
    byId("browser-active-host").textContent = browserState.currentHost || "—";
    byId("browser-active-url").textContent = browserState.currentUrl;
    const stripped = browserState.strippedParamsLast || [];
    byId("browser-stripped-note").textContent = stripped.length ? `Stripped ${stripped.length} tracker(s)` : "";
  } else {
    byId("browser-url").value = "";
  }
}

function applyDiagnostics(health, settings) {
  if (health) {
    byId("diag-runtime").textContent = `${health.runtime || "rust"} v${health.version || "0.4.0"}`;
    byId("diag-muxer").textContent = health.muxerBackend || "none";
    byId("diag-proxy").textContent = health.proxyConfigured ? `Configured (${health.proxySource})` : "Direct";
    byId("diag-output").textContent = health.outputDir || "—";
    byId("mobile-proxy-badge").hidden = !health.proxyConfigured;
  }
  if (settings) {
    byId("set-concurrent").value = String(settings.maxConcurrentJobs || 2);
    byId("set-speed").value = String(settings.speedLimitKBps || 0);
    byId("set-proxy-url").value = settings.proxyUrl || "";
  }
}

async function initMobile() {
  document.querySelectorAll(".nav-btn").forEach(btn => {
    btn.addEventListener("click", () => setActiveTab(btn.dataset.tab));
  });
  byId("empty-open-add").addEventListener("click", () => setActiveTab("add"));
  byId("dl-view-toggle").addEventListener("click", () => {
    groupedView = !groupedView;
    byId("dl-view-toggle").textContent = groupedView ? "Grouped" : "Flat";
    renderDownloads();
  });
  for (const mode of ["all", "active", "done"]) {
    byId(`dl-filter-${mode}`).addEventListener("click", () => {
      filterMode = mode;
      for (const m of ["all", "active", "done"]) {
        byId(`dl-filter-${m}`).classList.toggle("active", m === mode);
      }
      renderDownloads();
    });
  }

  byId("browser-nav-form").addEventListener("submit", async event => {
    event.preventDefault();
    const raw = byId("browser-url").value.trim();
    if (!raw) return;
    try {
      const res = await invoke("browser_prepare_navigation", {
        url: raw,
        isNewWindow: false,
        useProxy: byId("add-route").value === "proxy",
        webviewProxySupported: true
      });
      browserState = res.snapshot;
      renderBrowserState();
      if (!res.allowed && res.reason) showToast(res.reason, true);
    } catch (err) {
      showToast(err, true);
    }
  });

  byId("browser-burn-btn").addEventListener("click", async () => {
    browserState = await invoke("browser_burn_session");
    renderBrowserState();
    showToast("Session burned and ephemeral data cleared.");
  });

  byId("browser-shields-btn").addEventListener("click", () => {
    if (!browserState) return;
    byId("shields-site-label").textContent = browserState.currentHost || "Global defaults";
    byId("shields-site-toggle").checked = browserState.siteShieldsEnabled;
    byId("shields-stats-text").textContent = `${browserState.blockedCount || 0} requests blocked on this page.`;
    byId("shields-dialog").showModal();
  });
  byId("shields-close").addEventListener("click", () => byId("shields-dialog").close());
  byId("shields-site-toggle").addEventListener("change", async event => {
    const enabled = event.target.checked;
    if (browserState?.currentHost) {
      browserState = await invoke("browser_toggle_site_shields", { host: browserState.currentHost, enabled });
    } else {
      browserState = await invoke("browser_set_global_shields", { enabled });
    }
    renderBrowserState();
  });

  byId("browser-streams-btn").addEventListener("click", () => {
    const list = byId("streams-sheet-list");
    list.replaceChildren();
    const streams = browserState?.detectedStreams || [];
    for (const s of streams) {
      const card = document.createElement("div");
      card.className = "job-card";
      const t = document.createElement("strong");
      t.textContent = s.title || s.kind.toUpperCase();
      const u = document.createElement("p");
      u.className = "mono-url";
      u.textContent = s.url;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "primary-btn compact";
      btn.textContent = "Send to Add";
      btn.addEventListener("click", () => {
        byId("add-url").value = s.url;
        if (s.title) byId("add-title").value = s.title;
        byId("streams-dialog").close();
        setActiveTab("add");
      });
      card.append(t, u, btn);
      list.append(card);
    }
    byId("streams-dialog").showModal();
  });
  byId("streams-close").addEventListener("click", () => byId("streams-dialog").close());

  byId("add-inspect-btn").addEventListener("click", async () => {
    const url = byId("add-url").value.trim();
    if (!url) return;
    byId("add-error").hidden = true;
    try {
      const info = await invoke("engine_inspect_qualities", {
        payload: { url, useProxy: byId("add-route").value === "proxy" }
      });
      if (info?.title && !byId("add-title").value.trim()) {
        byId("add-title").value = info.title;
      }
      showToast("Stream inspected.");
    } catch (err) {
      byId("add-error").textContent = String(err);
      byId("add-error").hidden = false;
    }
  });

  byId("add-form").addEventListener("submit", async event => {
    event.preventDefault();
    byId("add-error").hidden = true;
    const url = byId("add-url").value.trim();
    const qualityId = byId("add-quality").value || undefined;
    const groupTitle = byId("add-group").value.trim() || undefined;
    try {
      await invoke("engine_start_download", {
        payload: {
          url,
          outputName: byId("add-title").value.trim() || undefined,
          qualityId,
          groupTitle,
          useProxy: byId("add-route").value === "proxy",
          concurrency: Number(byId("add-workers").value) || 8
        }
      });
      byId("add-url").value = "";
      byId("add-title").value = "";
      setActiveTab("downloads");
      showToast("Download queued.");
    } catch (err) {
      byId("add-error").textContent = String(err);
      byId("add-error").hidden = false;
    }
  });

  byId("set-save-queue").addEventListener("click", async () => {
    try {
      const settings = await invoke("engine_update_settings", {
        payload: {
          maxConcurrentJobs: Number(byId("set-concurrent").value) || 2,
          speedLimitKBps: Number(byId("set-speed").value) || 0
        }
      });
      applyDiagnostics(null, settings);
      showToast("Queue settings saved.");
    } catch (err) { showToast(err, true); }
  });

  byId("set-save-proxy").addEventListener("click", async () => {
    try {
      const raw = byId("set-proxy-url").value.trim();
      const settings = await invoke("engine_update_settings", { payload: { proxyUrl: raw || null } });
      const health = await invoke("engine_health");
      applyDiagnostics(health, settings);
      showToast("Proxy URL updated.");
    } catch (err) { showToast(err, true); }
  });

  byId("set-save-creds").addEventListener("click", async () => {
    try {
      await invoke("save_proxy_credentials", {
        username: byId("set-proxy-user").value,
        password: byId("set-proxy-pass").value
      });
      byId("set-proxy-pass").value = "";
      showToast("Proxy credentials saved securely.");
    } catch (err) { showToast(err, true); }
  });

  byId("set-clear-creds").addEventListener("click", async () => {
    try {
      await invoke("clear_proxy_credentials");
      byId("set-proxy-user").value = "";
      byId("set-proxy-pass").value = "";
      showToast("Proxy credentials cleared.");
    } catch (err) { showToast(err, true); }
  });

  byId("set-global-shields").addEventListener("change", async event => {
    browserState = await invoke("browser_set_global_shields", { enabled: event.target.checked });
    renderBrowserState();
  });

  await listen("intclip-jobs-updated", event => {
    jobs = Array.isArray(event.payload?.jobs) ? event.payload.jobs : [];
    renderDownloads();
  });
  await listen("intclip-shared-url", event => {
    const shared = event.payload?.url;
    if (shared) {
      byId("add-url").value = shared;
      setActiveTab("add");
      showToast("Link captured from Share Sheet.");
    }
  });

  const init = await invoke("mobile_init");
  jobs = Array.isArray(init?.jobs) ? init.jobs : [];
  browserState = init?.browser || null;
  applyDiagnostics(init?.health, init?.settings);
  renderDownloads();
  renderBrowserState();
  if (init?.sharedUrl) {
    byId("add-url").value = init.sharedUrl;
    setActiveTab("add");
  }
}

initMobile().catch(err => showToast(err, true));
