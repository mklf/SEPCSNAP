const { core, event, dialog } = window.__TAURI__;

const STATUS_BADGE_MAP = {
  idle: {
    icon: "fa-regular fa-circle",
    className:
      "border border-slate-700 bg-slate-900/80 text-slate-400",
    label: "待命",
  },
  running: {
    icon: "fa-solid fa-arrows-rotate fa-spin",
    className:
      "border border-emerald-500/40 bg-emerald-500/10 text-emerald-300",
    label: "运行中",
  },
  success: {
    icon: "fa-solid fa-circle-check",
    className:
      "border border-emerald-500/40 bg-emerald-500/10 text-emerald-300",
    label: "完成",
  },
  warning: {
    icon: "fa-solid fa-triangle-exclamation",
    className:
      "border border-amber-500/50 bg-amber-500/10 text-amber-300",
    label: "注意",
  },
  error: {
    icon: "fa-solid fa-circle-xmark",
    className:
      "border border-rose-500/50 bg-rose-500/10 text-rose-300",
    label: "错误",
  },
};

const FILE_STATUS_PRESETS = {
  pending: {
    icon: "fa-regular fa-clock",
    iconColor: "text-slate-400",
    detail: "等待下载",
  },
  downloading: {
    icon: "fa-solid fa-spinner fa-spin",
    iconColor: "text-sky-400",
    detail: "下载中…",
  },
  success: {
    icon: "fa-solid fa-circle-check",
    iconColor: "text-emerald-400",
    detail: "下载完成",
  },
  failed: {
    icon: "fa-solid fa-circle-xmark",
    iconColor: "text-rose-400",
    detail: "下载失败，可重试",
  },
  notFound: {
    icon: "fa-regular fa-circle-question",
    iconColor: "text-amber-400",
    detail: "未在目录中找到",
  },
};

const MAX_LOG_ENTRIES = 200;

const state = {
  total: 0,
  completed: 0,
  inProgress: 0,
  pending: 0,
  visited: 0,
  currentUrl: "-",
  statuses: new Map(),
  running: false,
  progressUnlisten: null,
};

let elements = {};

function formatBytes(bytes) {
  if (typeof bytes !== "number" || Number.isNaN(bytes)) {
    return "-";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = "KB";
  for (let i = 0; i < units.length; i += 1) {
    unit = units[i];
    if (value < 1024 || i === units.length - 1) {
      break;
    }
    value /= 1024;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${unit}`;
}

function updateFileProgress(filename, downloadedBytes, totalBytes, filePath) {
  if (!filename) {
    return;
  }
  const entry = state.statuses.get(filename.toLowerCase());
  if (!entry) {
    return;
  }

  if (typeof downloadedBytes === "number") {
    if (entry.lastDownloaded === downloadedBytes && entry.lastTotal === totalBytes) {
      if (filePath && !entry.pathEl.textContent) {
        entry.pathEl.textContent = filePath;
      }
      return;
    }

    entry.lastDownloaded = downloadedBytes;
    entry.lastTotal = totalBytes ?? null;

    const percent =
      typeof totalBytes === "number" && totalBytes > 0
        ? Math.min(100, Math.floor((downloadedBytes / totalBytes) * 100))
        : null;

    if (percent !== null) {
      entry.progressBar.style.width = `${percent}%`;
      entry.progressBar.classList.remove("animate-pulse");
      entry.progressText.textContent = `${percent}% · ${formatBytes(downloadedBytes)} / ${formatBytes(totalBytes)}`;
    } else {
      entry.progressBar.style.width = "100%";
      entry.progressBar.classList.add("animate-pulse");
      entry.progressText.textContent = `${formatBytes(downloadedBytes)} 已下载`;
    }
  }

  if (filePath) {
    entry.pathEl.textContent = filePath;
  }
}

window.addEventListener("DOMContentLoaded", () => {
  cacheElements();
  attachDomEvents();
  registerTauriListeners();
  applyInitialState();
});

function cacheElements() {
  elements = {
    form: document.getElementById("download-form"),
    startUrlInput: document.getElementById("start-url-input"),
    fileListInput: document.getElementById("file-list-input"),
    downloadDirInput: document.getElementById("download-dir-input"),
    concurrencyInput: document.getElementById("concurrency-input"),
    startButton: document.getElementById("start-download"),
    resetButton: document.getElementById("reset-form"),
    chooseDirButton: document.getElementById("dir-picker"),
    statusBadge: document.getElementById("status-badge"),
    completedCount: document.getElementById("completed-count"),
    totalCount: document.getElementById("total-count"),
    visitedCount: document.getElementById("visited-count"),
    inProgressCount: document.getElementById("in-progress-count"),
    pendingCount: document.getElementById("pending-count"),
    progressBar: document.getElementById("progress-bar"),
    progressPercent: document.getElementById("progress-percent"),
    currentUrl: document.getElementById("current-url"),
    downloadDirLabel: document.getElementById("download-dir-label"),
    fileStatusList: document.getElementById("file-status-list"),
    activityLog: document.getElementById("activity-log"),
    clearLogButton: document.getElementById("clear-log"),
    toggleStatusListButton: document.getElementById("toggle-status-list"),
  };
}

function applyInitialState() {
  updateStatusBadge("idle");
  updateProgressWidgets({
    total: 0,
    visitedPages: 0,
    completed: 0,
    inProgress: 0,
    pending: 0,
  });
  if (elements.downloadDirInput.value) {
    elements.downloadDirLabel.textContent = elements.downloadDirInput.value;
  }
}

function attachDomEvents() {
  elements.form.addEventListener("submit", handleSubmit);
  elements.resetButton.addEventListener("click", () => {
    void handleReset();
  });
  elements.clearLogButton.addEventListener("click", clearLog);
  elements.toggleStatusListButton.addEventListener("click", () => {
    elements.fileStatusList.classList.toggle("hidden");
  });
  elements.downloadDirInput.addEventListener("input", () => {
    elements.downloadDirLabel.textContent =
      elements.downloadDirInput.value.trim() || "-";
  });
  elements.chooseDirButton.addEventListener("click", pickDirectory);
}

async function registerTauriListeners() {
  if (state.progressUnlisten) {
    state.progressUnlisten();
    state.progressUnlisten = null;
  }
  const listener = await event.listen("download-progress", ({ payload }) => {
    handleProgressUpdate(payload);
  });
  state.progressUnlisten = listener;
  window.addEventListener("beforeunload", () => {
    if (state.progressUnlisten) {
      state.progressUnlisten();
    }
  });
}

async function handleReset() {
  if (state.running) {
    appendLogEntry({
      stage: "warning",
      message: "正在取消当前任务…",
    });
  }

  try {
    await core.invoke("cancel_download");
  } catch (error) {
    appendLogEntry({
      stage: "error",
      message: "取消任务失败",
      error: String(error),
    });
  }

  resetProgressView();
}

function resetProgressView() {
  state.total = 0;
  state.completed = 0;
  state.inProgress = 0;
  state.pending = 0;
  state.visited = 0;
  state.currentUrl = "-";
  state.statuses.clear();
  state.running = false;
  elements.fileStatusList.innerHTML = "";
  clearLog();
  updateProgressWidgets({
    total: 0,
    visitedPages: 0,
    completed: 0,
    inProgress: 0,
    pending: 0,
  });
  updateStatusBadge("idle");
  setStartButtonLoading(false);
}

function clearLog() {
  elements.activityLog.innerHTML = "";
}

async function pickDirectory() {
  if (!dialog || !dialog.open) {
    appendLogEntry({
      stage: "warning",
      message: "当前环境不支持目录选择，请手动输入。",
    });
    return;
  }
  try {
    const selected = await dialog.open({
      directory: true,
      multiple: false,
      defaultPath: elements.downloadDirInput.value || undefined,
    });
    if (typeof selected === "string") {
      elements.downloadDirInput.value = selected;
      elements.downloadDirLabel.textContent = selected;
    }
  } catch (error) {
    appendLogEntry({
      stage: "error",
      message: "选择目录失败",
      error: String(error),
    });
  }
}

function setStartButtonLoading(isLoading) {
  elements.startButton.disabled = isLoading;
  if (isLoading) {
    elements.startButton.innerHTML =
      '<i class="fa-solid fa-circle-notch fa-spin"></i> 启动中';
    elements.startButton.classList.add("opacity-80");
  } else {
    elements.startButton.innerHTML =
      '<i class="fa-solid fa-circle-play"></i> 开始下载';
    elements.startButton.classList.remove("opacity-80");
  }
}

async function handleSubmit(eventObj) {
  eventObj.preventDefault();
  if (state.running) {
    return;
  }

  const startUrl = elements.startUrlInput.value.trim();
  const downloadDir = elements.downloadDirInput.value.trim();
  const files = elements.fileListInput.value
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  let concurrency = Number.parseInt(elements.concurrencyInput.value, 10);

  if (!startUrl) {
    appendLogEntry({
      stage: "error",
      message: "起始 URL 不能为空",
    });
    shake(elements.startUrlInput);
    return;
  }

  if (!downloadDir) {
    appendLogEntry({
      stage: "error",
      message: "请指定下载目录",
    });
    shake(elements.downloadDirInput);
    return;
  }

  if (files.length === 0) {
    appendLogEntry({
      stage: "error",
      message: "请至少填写一个目标文件名",
    });
    shake(elements.fileListInput);
    return;
  }

  if (!Number.isFinite(concurrency) || concurrency < 1) {
    concurrency = 1;
  }
  if (concurrency > 32) {
    concurrency = 32;
  }

  state.running = true;
  setStartButtonLoading(true);
  updateStatusBadge("running");
  elements.downloadDirLabel.textContent = downloadDir;
  appendLogEntry({
    stage: "running",
    message: `启动任务，目标文件 ${files.length} 个，线程数 ${concurrency}`,
  });

  try {
    await core.invoke("start_download", {
      request: {
        startUrl,
        downloadDir,
        fileNames: files,
        maxConcurrency: concurrency,
      },
    });
  } catch (error) {
    appendLogEntry({
      stage: "error",
      message: `启动失败: ${error}`,
      error: String(error),
    });
    updateStatusBadge("error");
    setStartButtonLoading(false);
    state.running = false;
  } finally {
    if (!state.running) {
      setStartButtonLoading(false);
    }
  }
}

function handleProgressUpdate(payload) {
  if (!payload) {
    return;
  }

  updateProgressWidgets(payload);

  if (payload.currentUrl) {
    state.currentUrl = payload.currentUrl;
    elements.currentUrl.textContent = payload.currentUrl;
  }

  if (payload.message) {
    appendLogEntry({
      stage: payload.stage,
      message: payload.message,
      filename: payload.filename,
      error: payload.error,
      filePath: payload.filePath,
    });
  }

  switch (payload.stage) {
    case "start":
      updateStatusBadge("running");
      if (Array.isArray(payload.targetFiles)) {
        renderFileStatusList(payload.targetFiles);
      }
      break;
    case "downloading":
      if (payload.filename) {
        setFileStatus(payload.filename, "downloading");
        if (typeof payload.downloadedBytes === "number") {
          updateFileProgress(
            payload.filename,
            payload.downloadedBytes,
            payload.totalBytes,
            payload.filePath
          );
        }
      }
      break;
    case "downloading-progress":
      if (payload.filename) {
        updateFileProgress(
          payload.filename,
          payload.downloadedBytes,
          payload.totalBytes,
          payload.filePath
        );
      }
      break;
    case "downloaded":
      if (payload.filename) {
        updateFileProgress(
          payload.filename,
          payload.downloadedBytes,
          payload.totalBytes,
          payload.filePath
        );
        setFileStatus(payload.filename, "success", {
          path: payload.filePath,
        });
      }
      break;
    case "failed":
      if (payload.filename) {
        setFileStatus(payload.filename, "failed", {
          error: payload.error,
        });
        updateStatusBadge("warning");
      }
      break;
    case "cancelled":
      state.statuses.forEach((_, name) => {
        setFileStatus(name, "pending");
      });
      updateStatusBadge("idle");
      setStartButtonLoading(false);
      state.running = false;
      state.currentUrl = "-";
      elements.currentUrl.textContent = "-";
      break;
    case "page-error":
    case "page-missing":
    case "error":
      updateStatusBadge("warning");
      break;
    case "done":
      finalizeStatuses(payload.pendingFiles);
      updateStatusBadge(
        payload.pending === 0 && payload.inProgress === 0 ? "success" : "warning"
      );
      setStartButtonLoading(false);
      state.running = false;
      break;
    default:
      break;
  }
}

function updateProgressWidgets(payload) {
  if (typeof payload.total === "number") {
    state.total = payload.total;
  }
  if (typeof payload.completed === "number") {
    state.completed = payload.completed;
  }
  if (typeof payload.inProgress === "number") {
    state.inProgress = payload.inProgress;
  }
  if (typeof payload.pending === "number") {
    state.pending = payload.pending;
  }
  if (typeof payload.visitedPages === "number") {
    state.visited = payload.visitedPages;
  }

  elements.completedCount.textContent = state.completed;
  elements.totalCount.textContent = state.total;
  elements.inProgressCount.textContent = state.inProgress;
  elements.pendingCount.textContent = state.pending;
  elements.visitedCount.textContent = state.visited;

  const percent = state.total
    ? Math.min(100, Math.round((state.completed / state.total) * 100))
    : 0;
  elements.progressBar.style.width = `${percent}%`;
  elements.progressPercent.textContent = `${percent}%`;
}

function renderFileStatusList(files) {
  elements.fileStatusList.innerHTML = "";
  state.statuses.clear();
  files.forEach((file) => {
    const trimmed = file.trim();
    if (!trimmed) {
      return;
    }

    const li = document.createElement("li");
    li.dataset.file = trimmed;
    li.className =
      "rounded-xl border border-slate-800 bg-slate-950/40 p-4 text-sm space-y-3";

    const header = document.createElement("div");
    header.className = "flex items-center gap-3";

    const iconWrap = document.createElement("span");
    iconWrap.className =
      "inline-flex h-9 w-9 items-center justify-center rounded-lg bg-slate-900/70 text-slate-400";
    iconWrap.dataset.role = "file-icon";
    iconWrap.innerHTML = `<i class="${FILE_STATUS_PRESETS.pending.icon} ${FILE_STATUS_PRESETS.pending.iconColor}"></i>`;

    const textWrap = document.createElement("div");
    textWrap.className = "flex-1";
    const title = document.createElement("p");
    title.className = "font-medium text-slate-100";
    title.textContent = trimmed;
    const detail = document.createElement("p");
    detail.className = "text-xs text-slate-500 file-detail";
    detail.textContent = FILE_STATUS_PRESETS.pending.detail;
    textWrap.appendChild(title);
    textWrap.appendChild(detail);

    header.appendChild(iconWrap);
    header.appendChild(textWrap);

    const pathEl = document.createElement("p");
    pathEl.className = "text-xs text-slate-500 break-all file-path";

    const progressText = document.createElement("div");
    progressText.className = "text-[11px] text-slate-500 file-progress-text";
    progressText.textContent = "等待下载";

    const progressTrack = document.createElement("div");
    progressTrack.className = "h-2 w-full overflow-hidden rounded-full bg-slate-800";
    const progressBar = document.createElement("div");
    progressBar.className =
      "h-full w-0 rounded-full bg-gradient-to-r from-emerald-400 to-emerald-500 transition-all duration-300";
    progressBar.dataset.role = "progress-bar";
    progressTrack.appendChild(progressBar);

    li.appendChild(header);
    li.appendChild(pathEl);
    li.appendChild(progressText);
    li.appendChild(progressTrack);
    elements.fileStatusList.appendChild(li);

    state.statuses.set(trimmed.toLowerCase(), {
      status: "pending",
      element: li,
      icon: iconWrap,
      detailEl: detail,
      pathEl,
      progressBar,
      progressText,
      lastDownloaded: 0,
      lastTotal: null,
    });
  });
}

function setFileStatus(filename, statusKey, options = {}) {
  const key = filename.toLowerCase();
  const entry = state.statuses.get(key);
  if (!entry) {
    return;
  }
  const preset = FILE_STATUS_PRESETS[statusKey] || FILE_STATUS_PRESETS.pending;
  entry.status = statusKey;

  if (entry.icon) {
    entry.icon.innerHTML = `<i class="${preset.icon} ${preset.iconColor}"></i>`;
  }
  if (entry.detailEl) {
    entry.detailEl.textContent = preset.detail;
  }

  if (entry.pathEl) {
    if (options.path) {
      entry.pathEl.textContent = options.path;
    } else if (options.error) {
      entry.pathEl.textContent = options.error;
    } else if (statusKey === "pending") {
      entry.pathEl.textContent = "";
    }
  }

  if (!entry.progressBar || !entry.progressText) {
    return;
  }

  switch (statusKey) {
    case "pending":
      entry.progressBar.style.width = "0%";
      entry.progressBar.classList.remove("animate-pulse");
      entry.progressText.textContent = "等待下载";
      entry.lastDownloaded = 0;
      entry.lastTotal = null;
      break;
    case "downloading":
      entry.progressBar.classList.add("animate-pulse");
      entry.progressText.textContent = "准备下载…";
      break;
    case "failed":
      entry.progressBar.style.width = "0%";
      entry.progressBar.classList.remove("animate-pulse");
      entry.progressText.textContent = options.error || FILE_STATUS_PRESETS.failed.detail;
      entry.lastDownloaded = 0;
      break;
    case "success":
      entry.progressBar.classList.remove("animate-pulse");
      entry.progressBar.style.width = "100%";
      if (typeof entry.lastTotal === "number" && entry.lastTotal > 0) {
        entry.progressText.textContent = `100% · ${formatBytes(entry.lastTotal)} 已保存`;
      } else {
        entry.progressText.textContent = "下载完成";
      }
      break;
    case "notFound":
      entry.progressBar.style.width = "0%";
      entry.progressBar.classList.remove("animate-pulse");
      entry.progressText.textContent = "未找到匹配文件";
      break;
    default:
      break;
  }
}

function finalizeStatuses(pendingList = []) {
  const pendingSet = new Set((pendingList || []).map((name) => name.toLowerCase()));
  state.statuses.forEach((entry, name) => {
    if (entry.status === "pending" || entry.status === "downloading") {
      if (pendingSet.has(name)) {
        setFileStatus(name, "notFound");
      } else {
        setFileStatus(name, "success");
      }
    }
  });
}

function appendLogEntry({ stage, message, filename, error, filePath }) {
  if (!message) {
    return;
  }
  const li = document.createElement("li");
  li.className =
    "rounded-lg border border-slate-800 bg-slate-950/40 px-4 py-3 shadow-sm shadow-black/20";

  const header = document.createElement("div");
  header.className = "flex items-center justify-between text-[11px] text-slate-500";
  const time = document.createElement("span");
  time.textContent = new Date().toLocaleTimeString();
  const stageLabel = document.createElement("span");
  stageLabel.textContent = stage;
  header.appendChild(stageLabel);
  header.appendChild(time);

  const body = document.createElement("p");
  body.className = "mt-2 text-xs text-slate-300";
  body.textContent = message;

  li.appendChild(header);
  li.appendChild(body);

  if (filename) {
    const fileLine = document.createElement("p");
    fileLine.className = "mt-1 text-[11px] text-slate-500";
    fileLine.textContent = `文件: ${filename}`;
    li.appendChild(fileLine);
  }
  if (filePath) {
    const pathLine = document.createElement("p");
    pathLine.className = "mt-1 text-[11px] text-emerald-400 break-all";
    pathLine.textContent = filePath;
    li.appendChild(pathLine);
  }
  if (error) {
    const errorLine = document.createElement("p");
    errorLine.className = "mt-1 text-[11px] text-rose-400";
    errorLine.textContent = `错误: ${error}`;
    li.appendChild(errorLine);
  }

  elements.activityLog.prepend(li);
  while (elements.activityLog.children.length > MAX_LOG_ENTRIES) {
    elements.activityLog.removeChild(elements.activityLog.lastElementChild);
  }
}

function updateStatusBadge(key) {
  const preset = STATUS_BADGE_MAP[key] || STATUS_BADGE_MAP.idle;
  elements.statusBadge.className =
    "inline-flex items-center gap-2 rounded-full px-3 py-1 text-xs font-medium uppercase tracking-wider transition " +
    preset.className;
  elements.statusBadge.innerHTML = `<i class="${preset.icon}"></i> ${preset.label}`;
}

function shake(element) {
  if (!element) {
    return;
  }
  element.classList.remove("animate-shake");
  void element.offsetWidth;
  element.classList.add("animate-shake");
  setTimeout(() => element.classList.remove("animate-shake"), 300);
}
