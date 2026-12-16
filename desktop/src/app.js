// AirLoom desktop frontend: single column, locked light theme.
// Talks to the Rust backend exclusively through Tauri commands/events.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const esc = (value) =>
  String(value ?? "").replace(
    /[&<>"']/g,
    (ch) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch],
  );

const state = {
  status: null,
  settings: null,
  connecting: false,
  connectFailed: false,
  feed: [],
  history: [],
  historyView: false,
  historyTab: "receive",
  demo: false,
  dismissed: new Set(),
  firewallPromptShown: false,
  firewallDismissed: false,
  filter: "all",
  transfers: new Map(),
  file: {
    expanded: false,
    loaded: false,
    hasError: false,
    roots: [],
    root: "",
    rootLabel: "",
    rel: "",
    entries: [],
    view: "list",
    uploading: false,
  },
  settingsDraft: null,
  qrPayload: "",
  qrCode: "",
  qrExpiresAt: 0,
  thumbCache: new Map(),
  dragHighlight: false,
};

let qrTimer = 0;
let qrTimerFor = 0;
let qrPollTimer = 0;
let connectFailTimer = 0;

/* Thin-line icon set (Lucide-style, 1.75px stroke). No emoji anywhere. */
const svg = (body, size = 18) =>
  `<svg viewBox="0 0 24 24" width="${size}" height="${size}" aria-hidden="true">${body}</svg>`;
const ICON = {
  folder: svg('<path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2v-10Z"/>'),
  image: svg('<rect x="3.5" y="4.5" width="17" height="15" rx="2.5"/><circle cx="9" cy="10" r="1.6"/><path d="m4.5 17 4.6-4.4 3.4 3.2 2.6-2.4 4.4 4.2"/>'),
  archive: svg('<rect x="3.5" y="4.5" width="17" height="15" rx="2.5"/><path d="M3.5 9h17M12 9v6"/><path d="m9.8 12.2 2.2 2.2 2.2-2.2"/>'),
  video: svg('<rect x="3.5" y="5.5" width="13" height="13" rx="2.5"/><path d="m16.5 10 4-2.2v8.4l-4-2.2"/>'),
  audio: svg('<path d="M9 18V6l9-2v12"/><circle cx="6.8" cy="18" r="2.4"/><circle cx="15.8" cy="16" r="2.4"/>'),
  pdf: svg('<path d="M6 3.5h8l4 4V20a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1Z"/><path d="M14 3.5V8h4M8.5 15.5h7M8.5 12.5h4"/>'),
  doc: svg('<path d="M6 3.5h8l4 4V20a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1Z"/><path d="M14 3.5V8h4M8.5 12.5h7M8.5 15.5h7"/>'),
  file: svg('<path d="M6 3.5h8l4 4V20a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1Z"/><path d="M14 3.5V8h4"/>'),
  copy: svg('<rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5v-3a2 2 0 0 0-2-2h-8a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h3"/>', 15),
  copyBare: svg('<rect x="9" y="9" width="10.5" height="10.5" rx="2"/><path d="M15 9V6.2A2.2 2.2 0 0 0 12.8 4H6.2A2.2 2.2 0 0 0 4 6.2v6.6A2.2 2.2 0 0 0 6.2 15H9"/>', 20),
  more: svg('<circle cx="12" cy="5.5" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="18.5" r="1.4" fill="currentColor" stroke="none"/>', 18),
  pin: svg('<path d="M12 17v4M8 4h8l-1.2 4.8 2.4 2.4v1.8H6.8v-1.8l2.4-2.4L8 4Z"/>', 12),
  bell: svg('<path d="M18 8.5a6 6 0 1 0-12 0c0 5.5-2 7-2 7h16s-2-1.5-2-7Z"/><path d="M10.3 19a2 2 0 0 0 3.4 0"/>', 18),
  check: svg('<path d="m5 12.5 4.2 4.2L19 6.5"/>', 18),
  x: svg('<path d="m7 7 10 10M17 7 7 17"/>', 15),
  reveal: svg('<path d="M14 4h6v6M20 4l-8 8"/><path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>', 15),
  grid: svg('<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z"/>', 17),
  list: svg('<path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01"/>', 17),
  external: svg('<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>', 13),
};

/* ------------------------------- helpers ------------------------------- */

function hasCjk(text) {
  return /[\u4e00-\u9fff]/.test(String(text || ""));
}

function translateKnownError(raw) {
  const text = String(raw || "").trim();
  const lower = text.toLowerCase();
  if (!text) return "";
  if (lower.includes("operation cancelled") || text.includes("已取消")) return "已取消";
  if (
    lower.includes("wi-fi direct dropped mid-transfer") ||
    lower.includes("wi-fi direct dropped mid-download") ||
    lower.includes("wi-fi direct transfer interrupted") ||
    lower.includes("wi-fi direct download interrupted") ||
    lower.includes("wi-fi direct request interrupted")
  ) {
    return "直连通道意外中断";
  }
  if (lower.includes("idle timeout")) return "连接等待超时";
  if (lower.includes("timed out") || lower.includes("timeout")) return "连接等待超时";
  if (
    lower.includes("connection lost") ||
    lower.includes("connection closed") ||
    lower.includes("connection reset") ||
    lower.includes("broken pipe") ||
    lower.includes("stream closed") ||
    lower.includes("channel closed") ||
    lower.includes("unexpected eof")
  ) {
    return "传输连接意外中断";
  }
  if (lower.includes("no active peer session")) return "当前未连接手机";
  if (lower.includes("peer rejected") || lower.includes("rejected file")) return "对方拒绝接收该文件";
  if (lower.includes("file not found") || lower.includes("whitelisted root")) {
    return "文件已被移动或不在可访问目录";
  }
  if (
    lower.includes("source ended early") ||
    lower.includes("chunk hash mismatch") ||
    lower.includes("incomplete transfer") ||
    lower.includes("chunk exceeds")
  ) {
    return "文件传输不完整，请重试";
  }
  if (lower.includes("network is unreachable") || lower.includes("host unreachable")) {
    return "网络不可达，请检查网络连接";
  }
  if (lower.includes("unauthorized peer")) return "设备未配对或权限校验失败";
  if (lower.includes("wi-fi direct") && !hasCjk(text)) return "直连通道意外中断";
  return "";
}

function friendlyError(error, fallback = "操作失败，请重试") {
  const raw = String(typeof error === "string" ? error : error?.message || error || "")
    .replace(/^msg=/i, "")
    .trim();
  const translated = translateKnownError(raw);
  if (translated) return translated;
  return hasCjk(raw) ? raw : fallback;
}

function notify(level, message, onClick = null) {
  const container = $("toast-container");
  const toast = document.createElement("div");
  toast.className = `toast ${level === "error" ? "error" : ""}${typeof onClick === "function" ? " clickable" : ""}`;
  toast.textContent = level === "error" ? friendlyError(message, String(message || "操作失败")) : message;
  if (typeof onClick === "function") {
    toast.addEventListener("click", () => {
      toast.remove();
      onClick();
    });
  }
  container.appendChild(toast);
  setTimeout(() => toast.remove(), 3400);
}

async function call(command, args, options = {}) {
  try {
    return await invoke(command, args || {});
  } catch (error) {
    if (!options.quiet) {
      notify("error", friendlyError(error, "操作失败，请重试"));
    }
    throw error;
  }
}

function pad(value) {
  return String(value).padStart(2, "0");
}

function formatTime(ms) {
  if (!ms) return "";
  const date = new Date(ms);
  const now = new Date();
  const sameDay = date.toDateString() === now.toDateString();
  const time = `${pad(date.getHours())}:${pad(date.getMinutes())}`;
  return sameDay ? time : `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${time}`;
}

function formatSize(bytes) {
  if (bytes === null || bytes === undefined) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function basename(path) {
  const parts = String(path).split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path;
}

/* ------------------------------- top bar ------------------------------- */

function trustedList() {
  return state.status?.trusted || [];
}

function peerOnline() {
  return Boolean(state.status?.peer?.online);
}

function phoneDeviceName() {
  const status = state.status;
  const trusted = trustedList();
  const peerName = status?.peer?.device_name;
  // Never let the local desktop name leak into the phone status label.
  const currentPeerName = peerName && peerName !== status?.device_name ? peerName : "";
  return currentPeerName || trusted[0]?.device_name || "";
}

function renderHeader() {
  const button = $("state-button");
  const dot = $("state-dot");
  const name = $("device-name");
  const cta = $("pair-cta");
  const tag = $("channel-tag");
  const phone = phoneDeviceName();

  dot.className = "dot dot-unpaired";
  name.className = "device-name";
  name.textContent = "未配对";
  button.classList.remove("standby", "online", "connecting", "connect-failed");
  button.removeAttribute("aria-busy");
  cta.classList.remove("hidden");
  tag.classList.add("hidden");
  tag.style.color = "";
  tag.style.background = "";
  button.title = "点击扫码配对";

  const status = state.status;
  if (!status) return;
  const trusted = trustedList();
  const peer = status.peer;

  if (trusted.length > 0 && state.connecting) {
    dot.className = "dot dot-connecting";
    name.className = "device-name";
    name.textContent = phone || "已配对手机";
    button.classList.add("connecting");
    button.setAttribute("aria-busy", "true");
    cta.classList.add("hidden");
    tag.classList.add("hidden");
    button.title = "正在重连…";
    return;
  }

  if (peer && peer.online) {
    state.connectFailed = false;
    const label = String(peer.channel_label || "").trim();
    const remote = label.includes("中继") || label.includes("远程 P2P");
    let side = "";
    if (remote) {
      side = "远程 P2P";
    } else if (label.includes("蓝牙")) {
      side = "蓝牙";
    } else if (label.includes("局域网")) {
      side = "局域网";
    } else if (label.toLowerCase().includes("wi-fi")) {
      side = "Wi-Fi Direct";
    }
    dot.className = "dot dot-online";
    name.className = "device-name";
    name.textContent = phone || "已配对手机";
    tag.textContent = side;
    tag.classList.toggle("hidden", !side);
    button.classList.add("online");
    cta.classList.add("hidden");
    button.title = remote ? "远程 P2P 在线（点击重连）" : "近场在线（点击刷新连接）";
    return;
  }

  if (trusted.length > 0 && state.connectFailed) {
    dot.className = "dot dot-failed";
    name.className = "device-name";
    button.classList.add("standby", "connect-failed");
    name.textContent = "连接失败";
    cta.classList.add("hidden");
    tag.classList.add("hidden");
    button.title = "点击重新连接";
    return;
  }

  if (trusted.length > 0) {
    dot.className = "dot dot-standby";
    name.className = "device-name";
    button.classList.add("standby");
    name.textContent = phone || "已配对手机";
    cta.classList.add("hidden");
    tag.classList.add("hidden");
    button.title = "点击重连手机";
  }
}

/* 卡片即连接：点击左上角状态胶囊原地转圈并在 8 秒内并行发起蓝牙真 MAC 与 iroh 重连。 */
async function onStateButton() {
  const status = state.status;
  if (!status || state.connecting) return;
  if (trustedList().length === 0) {
    openQr();
    return;
  }
  clearTimeout(connectFailTimer);
  state.connectFailed = false;
  state.connecting = true;
  renderHeader();
  let connected = false;
  try {
    const result = await Promise.race([
      call("manual_reconnect_all", {}, { quiet: true }),
      new Promise((resolve) => setTimeout(() => resolve(false), 8500)),
    ]);
    await refreshStatus();
    connected = Boolean(result) || peerOnline();
  } catch {
    connected = peerOnline();
  } finally {
    state.connecting = false;
    if (connected) {
      state.connectFailed = false;
    } else {
      state.connectFailed = true;
      connectFailTimer = setTimeout(() => {
        state.connectFailed = false;
        renderHeader();
      }, 3000);
    }
    renderHeader();
  }
}

/* ------------------------------ pairing ------------------------------- */

function closeQr() {
  $("qr-modal").classList.add("hidden");
  clearTimeout(qrTimer);
  clearTimeout(qrPollTimer);
  qrTimer = 0;
  qrTimerFor = 0;
  qrPollTimer = 0;
}

// While the QR dialog is open, watch for the pairing to complete (the phone
// verifies the code over Bluetooth and the core adds the trusted peer).
async function pollPairingDone() {
  if ($("qr-modal").classList.contains("hidden")) {
    qrPollTimer = 0;
    return;
  }
  try {
    const status = await call("get_status", {}, { quiet: true });
    if (status?.trusted?.length > 0) {
      closeQr();
      await refreshStatus();
      notify("success", "已配对");
      return;
    }
  } catch {
    /* core may still be starting; keep polling */
  }
  try {
    renderQrStatus(await call("bluetooth_status", {}, { quiet: true }));
  } catch {
    /* bluetooth status is advisory */
  }
  if (!$("qr-modal").classList.contains("hidden")) {
    qrPollTimer = setTimeout(pollPairingDone, 700);
  }
}

// Live pairing progress in the QR dialog: what the PC sees right now, so a
// silent phone/Windows step is visible instead of looking like nothing happens.
function renderQrStatus(bt) {
  const el = $("qr-status");
  if (!el) return;
  const hint = String(bt?.pairingHint || "").trim();
  const err = String(bt?.lastError || "").trim();
  const lines = [];
  const win32 = Number(bt?.win32Paired || 0);
  const seen = Number(bt?.advertsSeen || 0);
  const matches = Number(bt?.tokenMatches || 0);
  lines.push(hint || "请先在 Windows 设置里配对手机（两端都点「配对/允许」），再让手机扫码…");
  lines.push(`Win32 已配对数：${win32}`);
  lines.push(`BLE：收到广播 ${seen} 条 / 命中 ${matches} 次`);
  const rfcomm = bt?.connected ? "已连接" : bt?.connecting ? "连接中" : "未建立";
  lines.push(`RFCOMM：${rfcomm}`);
  if (err) lines.push(`最近错误：${err}`);
  el.textContent = lines.join("\n");
  el.classList.toggle("hidden", !el.textContent);
}

async function openQr() {
  $("qr-modal").classList.remove("hidden");
  $("qr-image").removeAttribute("src");
  $("qr-code").textContent = "------";
  $("qr-device").textContent = "";
  $("qr-relay").classList.add("hidden");
  renderQrStatus(null);
  state.qrPayload = "";
  state.qrCode = "";
  state.qrExpiresAt = 0;
  clearTimeout(qrTimer);
  clearTimeout(qrPollTimer);
  qrTimer = 0;
  qrTimerFor = 0;
  qrPollTimer = setTimeout(pollPairingDone, 700);
  try {
    const data = await call("pairing_payload");
    fillQr(data);
  } catch {
    closeQr();
  }
}

function fillQr(data) {
  state.qrPayload = String(data.payload || "");
  state.qrCode = String(data.code || "");
  state.qrExpiresAt = Number(data.expires_at_ms || 0);
  $("qr-image").src = data.qr;
  const code = state.qrCode;
  $("qr-code").textContent = code.length === 6 ? `${code.slice(0, 3)} ${code.slice(3)}` : code || "------";
  // Only the PC's device name is shown; pairing is local and offline.
  const deviceLine = String(data.device_name || "");
  $("qr-device").textContent = deviceLine;
  $("qr-device").classList.toggle("hidden", !deviceLine);
  $("qr-relay").classList.add("hidden");

  // Refresh shortly before the code expires; one pending timer at a time.
  clearTimeout(qrTimer);
  qrTimer = 0;
  qrTimerFor = 0;
  const expiresAt = state.qrExpiresAt;
  if (expiresAt > 0) {
    const delay = Math.max(1000, expiresAt - Date.now() - 2000);
    qrTimerFor = expiresAt;
    qrTimer = setTimeout(() => {
      qrTimer = 0;
      qrTimerFor = 0;
      if (!$("qr-modal").classList.contains("hidden")) refreshQr();
    }, delay);
  }
}

async function refreshQr() {
  try {
    fillQr(await call("refresh_code"));
  } catch {
    /* handled */
  }
}

/* ---------------------------- file browser ---------------------------- */

let fileBodyTimer = null;

function renderFileNotice(title, detail, actionLabel = "", action = null) {
  $("breadcrumb").innerHTML = "";
  $("file-list").innerHTML = `<div class="file-offline">
    <span class="file-offline-badge">${ICON.folder}</span>
    <span class="file-offline-copy">
      <strong>${esc(title)}</strong>
      <span>${esc(detail)}</span>
    </span>
    ${actionLabel ? `<button id="file-offline-action" class="soft-button file-offline-action" type="button">${esc(actionLabel)}</button>` : ""}
  </div>`;
  const button = $("file-offline-action");
  if (button && action) {
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      action();
    });
  }
}

function renderFileOffline() {
  state.file.loaded = false;
  state.file.hasError = false;
  state.file.roots = [];
  state.file.root = "";
  state.file.rootLabel = "";
  state.file.rel = "";
  state.file.entries = [];
  $("file-card").classList.add("offline");
  renderFileNotice("手机待命中", "连接手机后可浏览和传输文件", "重新连接", onStateButton);
}

function friendlyRootLabel(root) {
  const id = String(root?.id || "").toLowerCase();
  const label = String(root?.label || "");
  if (id === "desktop") return "桌面";
  if (id === "downloads" || id === "download") return "下载";
  if (id === "documents") return "文档";
  if (id === "pictures") return "图片";
  if (id === "files") return "应用目录";
  if (id === "storage") return "内部存储";
  if (id.startsWith("drive-")) {
    const letter = id.slice(6).toUpperCase();
    return letter ? `${letter}:` : label;
  }
  return label || root?.id || "";
}

async function loadRoots() {
  if (!peerOnline()) {
    renderFileOffline();
    return;
  }
  try {
    const rawRoots = await call("list_roots", {}, { quiet: true });
    if (!peerOnline()) {
      renderFileOffline();
      return;
    }
    const roots = rawRoots.filter((r) => r.id !== "outbox" && r.id !== "share");
    $("file-card").classList.remove("offline");
    state.file.roots = roots;
    if (!roots.length) {
      state.file.hasError = false;
      $("file-list").innerHTML = `<div class="file-empty">手机端尚未开放目录</div>`;
      return;
    }
    state.file.root = "";
    state.file.rootLabel = "全部目录";
    state.file.rel = "";
    state.file.entries = [];
    state.file.loaded = true;
    state.file.hasError = false;
    renderBreadcrumb();
    renderAllRootsView();
  } catch {
    state.file.hasError = true;
    renderFileNotice("无法读取手机目录", "请确认手机端在线后点击重试", "重试", () => {
      state.file.loaded = false;
      loadRoots();
    });
  }
}

function renderAllRootsView() {
  const list = $("file-list");
  list.classList.remove("grid");
  const roots = state.file.roots || [];
  const shortcutIds = ["download", "downloads", "desktop", "documents", "pictures"];
  const shortcuts = roots.filter((r) => shortcutIds.includes(String(r.id).toLowerCase()));
  const others = roots.filter((r) => !shortcutIds.includes(String(r.id).toLowerCase()));
  const listed = others.length ? others : roots;
  const shortcutsHtml = shortcuts.length
    ? `<div class="file-shortcuts">${shortcuts
        .map(
          (r) =>
            `<button class="file-shortcut-chip" type="button" data-open-root="${esc(r.id)}">${esc(friendlyRootLabel(r))}</button>`,
        )
        .join("")}</div>`
    : "";
  const listHtml = listed
    .map(
      (r) => `
      <div class="file-row" data-open-root="${esc(r.id)}" style="cursor:pointer">
        <div class="file-row-icon">${ICON.folder}</div>
        <div class="file-row-main">
          <div class="file-row-name">${esc(friendlyRootLabel(r))}</div>
          <div class="file-row-meta">目录</div>
        </div>
      </div>`,
    )
    .join("");
  list.innerHTML = shortcutsHtml + (listHtml || `<div class="file-empty">暂无可浏览目录</div>`);
  list.querySelectorAll("[data-open-root]").forEach((el) => {
    el.addEventListener("click", () => {
      const target = roots.find((r) => r.id === el.dataset.openRoot);
      if (!target) return;
      state.file.root = target.id;
      state.file.rootLabel = friendlyRootLabel(target);
      loadDir("");
    });
  });
}

async function loadDir(rel) {
  if (!peerOnline()) {
    renderFileOffline();
    return;
  }
  if (!state.file.root) {
    state.file.rel = "";
    renderBreadcrumb();
    renderAllRootsView();
    return;
  }
  try {
    const entries = await call("list_dir", { root: state.file.root, rel }, { quiet: true });
    if (!peerOnline()) {
      renderFileOffline();
      return;
    }
    state.file.rel = rel;
    state.file.entries = entries;
    state.file.hasError = false;
    renderBreadcrumb();
    renderFileList();
    if (state.file.expanded) call("set_browsing", { active: true }, { quiet: true }).catch(() => {});
  } catch {
    state.file.hasError = true;
    renderFileNotice("无法读取此目录", "连接可能发生切换，请点击重试", "重试", () => loadDir(rel));
  }
}

function guardFileOnline() {
  if (peerOnline()) return true;
  setFileExpanded(true);
  renderFileOffline();
  notify("info", "当前未连接手机，请先确认连接");
  return false;
}

function setFileExpanded(expanded) {
  if (state.file.expanded === expanded) {
    if (expanded) {
      if (!peerOnline()) renderFileOffline();
      else if (!state.file.loaded) loadRoots();
    }
    return;
  }
  state.file.expanded = expanded;
  const body = $("file-body");
  clearTimeout(fileBodyTimer);
  if (expanded) {
    body.classList.remove("hidden");
    body.classList.add("open");
    $("file-card").classList.add("expanded");
    if (!peerOnline()) renderFileOffline();
    const target = body.scrollHeight;
    body.style.height = "0px";
    requestAnimationFrame(() => {
      body.style.height = `${target}px`;
    });
    fileBodyTimer = setTimeout(() => {
      body.style.height = "auto";
    }, 240);
  } else {
    $("file-card").classList.remove("expanded");
    body.style.height = `${body.getBoundingClientRect().height}px`;
    body.classList.remove("open");
    requestAnimationFrame(() => {
      body.style.height = "0px";
    });
    fileBodyTimer = setTimeout(() => {
      body.classList.add("hidden");
      body.style.height = "";
    }, 240);
  }
  $("file-summary-stack").classList.toggle("expanded", expanded);
  call(
    "set_browsing",
    { active: expanded && peerOnline() && state.file.loaded },
    { quiet: true },
  ).catch(() => {});
  if (expanded && peerOnline() && !state.file.loaded) {
    loadRoots();
  }
}

function parentRel(rel) {
  const parts = rel.split("/").filter(Boolean);
  parts.pop();
  return parts.join("/");
}

function relLabel(rel) {
  return rel ? basename(rel) : state.file.rootLabel;
}

function renderBreadcrumb() {
  const crumbs = $("breadcrumb");
  const parts = state.file.rel ? state.file.rel.split("/").filter(Boolean) : [];
  const items = [{ label: "全部目录", root: "", rel: "" }];
  if (state.file.root) {
    items.push({ label: state.file.rootLabel || state.file.root, root: state.file.root, rel: "" });
    parts.forEach((segment, index) => {
      items.push({
        label: segment,
        root: state.file.root,
        rel: parts.slice(0, index + 1).join("/"),
      });
    });
  }
  crumbs.innerHTML = items
    .map(
      (item) =>
        `<button data-root="${esc(item.root)}" data-rel="${esc(item.rel)}" title="${esc(item.label)}">${esc(item.label)}</button>`,
    )
    .join('<span class="sep">&gt;</span>');
  crumbs.querySelectorAll("button").forEach((element) => {
    element.addEventListener("click", () => {
      const targetRoot = element.dataset.root || "";
      const targetRel = element.dataset.rel || "";
      if (!targetRoot) {
        state.file.root = "";
        state.file.rootLabel = "全部目录";
        state.file.rel = "";
        renderBreadcrumb();
        renderAllRootsView();
        return;
      }
      state.file.root = targetRoot;
      loadDir(targetRel);
    });
  });
}

function fileIcon(entry) {
  if (entry.isDir) return ICON.folder;
  if (entry.isImage) return ICON.image;
  const name = entry.name.toLowerCase();
  if (/\.(zip|rar|7z|tar|gz|bz2|xz)$/.test(name)) return ICON.archive;
  if (/\.(mp4|mov|mkv|avi|webm)$/.test(name)) return ICON.video;
  if (/\.(mp3|wav|flac|aac|m4a|ogg)$/.test(name)) return ICON.audio;
  if (/\.pdf$/.test(name)) return ICON.pdf;
  if (/\.(docx?|txt|md|rtf)$/.test(name)) return ICON.doc;
  return ICON.file;
}

function renderFileList() {
  const list = $("file-list");
  list.classList.toggle("grid", state.file.view === "grid");
  if (!state.file.entries.length) {
    list.innerHTML = `<div class="file-empty">这个目录是空的</div>`;
    return;
  }
  if (state.file.view === "grid") {
    list.innerHTML = state.file.entries
      .map(
        (entry, index) => `
        <div class="file-tile" data-index="${index}" data-name="${esc(entry.name)}">
          <div class="file-thumb">${entry.isImage && !entry.isDir ? "<span>…</span>" : fileIcon(entry)}</div>
          <div class="file-tile-name" title="${esc(entry.name)}">${esc(entry.name)}</div>
        </div>`,
      )
      .join("");
  } else {
    list.innerHTML = state.file.entries
      .map(
        (entry, index) => `
        <div class="file-row" data-index="${index}">
          <div class="file-row-icon">${fileIcon(entry)}</div>
          <div class="file-row-main">
            <div class="file-row-name" title="${esc(entry.name)}">${esc(entry.name)}</div>
            <div class="file-row-meta">${entry.isDir ? "文件夹" : formatSize(entry.size)} · ${formatTime(entry.modifiedMs)}</div>
          </div>
          <div class="file-actions">
            ${entry.isImage && !entry.isDir ? `<button class="file-action" data-action="copy" data-index="${index}">复制原图</button>` : ""}
            ${!entry.isDir ? `<button class="file-action" data-action="download" data-index="${index}">下载</button>` : ""}
            <button class="file-action danger" data-action="delete" data-index="${index}">删除</button>
          </div>
        </div>`,
      )
      .join("");
  }

  list.querySelectorAll(".file-tile").forEach((tile) => {
    const entry = state.file.entries[Number(tile.dataset.index)];
    if (!entry || entry.isDir) {
      tile.addEventListener("click", () => loadDir(joinRel(entry.name)));
      return;
    }
    if (entry.isImage) {
      const thumb = tile.querySelector(".file-thumb");
      loadThumb(entry, thumb);
      thumb.addEventListener("click", () => copyRemoteImage(entry));
    }
  });

  list.querySelectorAll(".file-row").forEach((row) => {
    const entry = state.file.entries[Number(row.dataset.index)];
    if (!entry) return;
    if (entry.isDir) {
      row.style.cursor = "pointer";
      row.addEventListener("click", () => loadDir(joinRel(entry.name)));
    }
  });

  list.querySelectorAll(".file-action").forEach((action) => {
    action.addEventListener("click", (event) => {
      event.stopPropagation();
      const entry = state.file.entries[Number(action.dataset.index)];
      if (!entry) return;
      if (action.dataset.action === "copy") copyRemoteImage(entry);
      if (action.dataset.action === "download") downloadRemote(entry);
      if (action.dataset.action === "delete") deleteRemote(entry);
    });
  });
}

function joinRel(name) {
  return state.file.rel ? `${state.file.rel}/${name}` : name;
}

async function loadThumb(entry, container) {
  const key = `${state.file.root}:${joinRel(entry.name)}`;
  if (state.thumbCache.has(key)) {
    container.innerHTML = `<img alt="" src="${state.thumbCache.get(key)}" />`;
    return;
  }
  try {
    const dataUrl = await call("thumbnail", {
      root: state.file.root,
      rel: joinRel(entry.name),
    });
    state.thumbCache.set(key, dataUrl);
    container.innerHTML = `<img alt="" src="${dataUrl}" />`;
  } catch {
    container.innerHTML = fileIcon(entry);
  }
}

async function copyRemoteImage(entry) {
  try {
    const path = await call("copy_remote_image", {
      root: state.file.root,
      rel: joinRel(entry.name),
    });
    notify("success", `原图已复制到剪贴板：${basename(path)}`);
  } catch {
    /* handled */
  }
}

function extractWfdReason(raw) {
  const text = String(raw || "");
  const match = text.match(/WFD_(?:ZERO_TRAFFIC_TIMEOUT|UNSUPPORTED):\s*(.+)$/i);
  const detail = (match ? match[1] : text).trim();
  const translated = translateKnownError(detail);
  if (translated) return translated;
  if (detail && hasCjk(detail)) return detail;
  return "跨网直连未就绪，已暂停本次传输以避免消耗移动数据";
}

function setWfdModal(open) {
  const modal = $("wfd-modal");
  if (!modal) return;
  modal.classList.toggle("hidden", !open);
}

async function downloadRemote(entry) {
  try {
    await call("download", {
      root: state.file.root,
      rel: joinRel(entry.name),
    }, { quiet: true });
    notify("success", `已接收 ${entry.name}，点击查看传输记录`, () => openTransferHistory("receive"));
  } catch (err) {
    setWfdModal(false);
    const raw = String(err?.message || err || "");
    if (raw.includes("operation cancelled") || raw.includes("已取消")) {
      return;
    }
    if (raw.includes("WFD_ZERO_TRAFFIC_TIMEOUT") || raw.includes("WFD_UNSUPPORTED")) {
      const reason = extractWfdReason(raw);
      const ok = await confirmDialog(
        "无法零流量下载",
        `${reason}\n\n是否改用中继下载「${entry.name}」？`,
        "改用中继下载",
      );
      if (!ok) return;
      try {
        await call("download_over_relay", {
          root: state.file.root,
          rel: joinRel(entry.name),
        });
        notify("success", `已通过中继接收 ${entry.name}，点击查看传输记录`, () => openTransferHistory("receive"));
      } catch {
        /* handled */
      }
      return;
    }
    notify("error", friendlyError(raw, "下载失败，请重试"));
  }
}

function confirmDialog(title, text, okLabel = "确定") {
  return new Promise((resolve) => {
    $("confirm-title").textContent = title;
    $("confirm-text").textContent = text;
    $("confirm-ok").textContent = okLabel;
    const modal = $("confirm-modal");
    modal.classList.remove("hidden");
    $("confirm-cancel").focus();
    const cleanup = (result) => {
      modal.classList.add("hidden");
      $("confirm-ok").removeEventListener("click", onOk);
      $("confirm-cancel").removeEventListener("click", onCancel);
      resolve(result);
    };
    const onOk = () => cleanup(true);
    const onCancel = () => cleanup(false);
    $("confirm-ok").addEventListener("click", onOk);
    $("confirm-cancel").addEventListener("click", onCancel);
  });
}

async function deleteRemote(entry) {
  const ok = await confirmDialog("删除手机上的文件", `确定删除“${entry.name}”吗？此操作不可恢复。`);
  if (!ok) return;
  try {
    await call("delete_remote", {
      root: state.file.root,
      rel: joinRel(entry.name),
    });
    notify("success", "已删除");
    loadDir(state.file.rel);
  } catch {
    /* handled */
  }
}

async function uploadDialog() {
  if (!guardFileOnline()) return;
  if (state.file.uploading) {
    notify("info", "正在选择或准备上传文件，请稍候");
    return;
  }
  state.file.uploading = true;
  try {
    const paths = await call("upload_dialog", {}, { quiet: true });
    if (!paths || !paths.length) return;
    const outcome = await call("upload_paths", { paths }, { quiet: true });
    handleUploadOutcome(outcome);
  } catch (err) {
    setWfdModal(false);
    const raw = String(err?.message || err || "");
    if (raw.includes("已取消") || raw.includes("operation cancelled")) return;
    setFileExpanded(true);
    renderFileNotice("发送失败", "请确认手机在线后重试", "重试", () => uploadDialog());
  } finally {
    state.file.uploading = false;
  }
}

/** Zero-traffic valve: blocked sends never spend mobile data unless confirmed. */
function handleUploadOutcome(outcome) {
  setWfdModal(false);
  const sent = Number(outcome?.sent || 0);
  const blocked = Array.isArray(outcome?.blocked) ? outcome.blocked : [];
  if (sent > 0) {
    notify("success", `已发送 ${sent} 个文件，点击查看传输记录`, () => openTransferHistory("send"));
  }
  if (!blocked.length) return;
  const first = blocked[0];
  const more = blocked.length > 1 ? ` 等 ${blocked.length} 个文件` : "";
  const reason = extractWfdReason(first.reason);
  setFileExpanded(true);
  renderFileNotice(
    "无法零流量发送",
    `${reason || "跨网直连未就绪，已暂停本次发送以避免消耗移动数据"}${more}`,
    "改用中继发送",
    async () => {
      const names = blocked.map((item) => item.name);
      try {
        for (const name of names) {
          await call("send_file_over_relay", { name }, { quiet: true });
        }
        notify("success", "已改用中继发送，点击查看传输记录", () => openTransferHistory("send"));
      } catch {
        notify("error", "中继发送失败，请重试");
      }
    },
  );
}

/* ------------------------------- feed -------------------------------- */

function domainOf(url) {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

function detectCode(text) {
  const trimmed = String(text || "").trim();
  const pure = trimmed.match(/^(\d{4,6})$/);
  if (pure) return pure[1];
  if (!/验证码|校验码|动态码|安全码|verification code/i.test(trimmed)) return "";
  const found = trimmed.match(/(?<!\d)(\d{4,6})(?!\d)/);
  return found ? found[1] : "";
}

function appInfo(item) {
  const name = String(item.app_name || item.title || "通知").split(" · ")[0] || "通知";
  const pkg = String(item.package || "");
  const key = `${name} ${pkg}`.toLowerCase();
  if (/微信|wechat|com\.tencent\.mm/.test(key)) return { name, glyph: "微", tone: "green" };
  if (/短信|信息|sms|messaging/.test(key)) return { name, glyph: "信", tone: "blue" };
  if (/美团|饿了么|外卖|meituan|eleme/.test(key)) return { name, glyph: "餐", tone: "yellow" };
  const glyph = /[\u4e00-\u9fa5]/.test(name) ? name[0] : "通";
  return { name, glyph, tone: "gray" };
}

function feedMeta(item, prefix = "") {
  return `<div class="feed-meta card-meta">${prefix}<span class="feed-source">${item.source === "peer" ? "手机" : "电脑"}</span><span>${formatTime(item.ts)}</span></div>`;
}

function cardLead(item) {
  if (item.kind === "notification") {
    return item.icon
      ? `<span class="card-lead notification"><span class="app-icon"><img alt="" src="${item.icon}" /></span></span>`
      : `<span class="card-lead notification"><span class="app-icon">${ICON.bell}</span></span>`;
  }
  if (item.kind === "file") return `<span class="card-lead file">${ICON.file}</span>`;
  if (item.preview) return `<span class="card-lead">${ICON.image}</span>`;
  const text = String(item.text || "");
  if (detectCode(text)) return `<span class="card-lead">${ICON.copy}</span>`;
  if (/^https?:\/\/\S+$/i.test(text.trim())) return `<span class="card-lead">${ICON.external}</span>`;
  return `<span class="card-lead">${ICON.copy}</span>`;
}

let activeMenuCardId = null;
let detailSheetCloseTimer = null;

function closeCardMenu() {
  activeMenuCardId = null;
  const menu = $("card-menu-popover");
  if (menu) menu.classList.add("hidden");
}

function openCardMenu(button, item) {
  const menu = $("card-menu-popover");
  if (!menu) return;
  if (activeMenuCardId === item.id && !menu.classList.contains("hidden")) {
    closeCardMenu();
    return;
  }
  activeMenuCardId = item.id;
  $("card-menu-pin").textContent = item.pinned ? "取消置顶" : "置顶";
  menu.classList.remove("hidden");
  const rect = button.getBoundingClientRect();
  const menuW = menu.offsetWidth || 120;
  const menuH = menu.offsetHeight || 76;
  const left = Math.max(10, Math.min(window.innerWidth - menuW - 10, rect.right - menuW));
  const top = Math.min(window.innerHeight - menuH - 10, rect.bottom + 4);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
}

function clipboardCardControls(item) {
  return `<div class="card-top-right">
    ${item.pinned ? `<span class="pin-badge" title="已置顶">${ICON.pin}</span>` : ""}
    <span class="feed-meta-inline">${item.source === "peer" ? "手机" : "电脑"} · ${formatTime(item.ts)}</span>
    <button class="more-btn" data-act="menu" data-id="${esc(item.id)}" type="button" title="更多">${ICON.more}</button>
  </div>`;
}

function closeFeedDetail() {
  const modal = $("feed-detail-modal");
  if (!modal || modal.classList.contains("hidden")) return;
  modal.classList.add("closing");
  modal.classList.remove("open");
  clearTimeout(detailSheetCloseTimer);
  detailSheetCloseTimer = setTimeout(() => {
    modal.classList.remove("closing");
    modal.classList.add("hidden");
    modal.setAttribute("aria-hidden", "true");
  }, 125);
}

function openFeedDetail(item) {
  closeCardMenu();
  clearTimeout(detailSheetCloseTimer);
  const isNotification = item.kind === "notification";
  const icon = $("detail-icon");
  const titleEl = $("detail-title");
  const bodyEl = $("detail-body");
  const imageBox = $("detail-images");
  const save = $("detail-save-images");

  if (isNotification) {
    const app = appInfo(item);
    icon.classList.remove("hidden");
    icon.innerHTML = item.icon ? `<img alt="" src="${item.icon}" />` : ICON.bell;
    $("detail-app").textContent = app.name;
    const source = item.source === "peer" ? "手机" : "电脑";
    const latency = item.latency_ms ? ` · 延迟 ${item.latency_ms} ms` : "";
    $("detail-meta").textContent = `${source} · ${formatTime(item.ts)}${latency}`;
    $("detail-count").textContent = "";
    titleEl.textContent = item.title && item.title !== "通知" ? item.title : app.name;
    titleEl.classList.remove("hidden");
  } else {
    icon.classList.add("hidden");
    icon.innerHTML = "";
    titleEl.classList.add("hidden");
    $("detail-app").textContent = "剪贴板详情";
    const source = item.source === "peer" ? "手机" : "电脑";
    const pinnedTag = item.pinned ? " · 已置顶" : "";
    const textVal = String(item.text || "");
    $("detail-meta").textContent = `${source} · ${formatTime(item.ts)}${pinnedTag}`;
    $("detail-count").textContent = item.preview ? "图片" : `${textVal.length} 字`;
  }

  const text = String(item.text || "");
  bodyEl.textContent = text;
  bodyEl.classList.toggle("hidden", !text && Boolean(item.preview));

  const images = Array.isArray(item.images) ? [...item.images] : [];
  if (item.preview && !isNotification) {
    images.unshift({ data_url: item.preview });
  }
  imageBox.innerHTML = images.map((image) => `<img alt="内容图片" src="${image.data_url}" />`).join("");
  imageBox.classList.toggle("hidden", images.length === 0);

  const canSaveNotifImgs = isNotification && Array.isArray(item.images) && item.images.length > 0;
  save.classList.toggle("hidden", !canSaveNotifImgs);
  save.onclick = async () => {
    try {
      const paths = await call("save_feed_images", { id: item.id });
      notify("success", `已保存 ${paths.length} 张图片`);
    } catch {
      /* handled */
    }
  };
  $("detail-copy").onclick = async () => {
    await copyFeed(item.id, null);
    closeFeedDetail();
  };
  $("detail-close").onclick = closeFeedDetail;

  const modal = $("feed-detail-modal");
  modal.classList.remove("hidden", "closing", "open");
  modal.setAttribute("aria-hidden", "false");
  modal.getBoundingClientRect();
  requestAnimationFrame(() => modal.classList.add("open"));
}

async function copyFeed(id, button) {
  const item = state.feed.find((entry) => entry.id === id);
  try {
    if (item?.demo) {
      await navigator.clipboard.writeText(item.text || "");
    } else {
      await call("copy_feed", { id }, { quiet: true });
    }
    if (button) {
      const previous = button.innerHTML;
      button.classList.add("copied");
      button.innerHTML = ICON.check;
      setTimeout(() => {
        button.classList.remove("copied");
        button.innerHTML = previous;
      }, 1400);
    }
    notify("success", "已复制");
  } catch {
    notify("error", "复制失败");
  }
}

function sortFeedClient(items) {
  return [...items].sort((a, b) => {
    const ap = a.pinned ? 1 : 0;
    const bp = b.pinned ? 1 : 0;
    if (bp !== ap) return bp - ap;
    if (bp && b.pinned_at !== a.pinned_at) return (b.pinned_at || 0) - (a.pinned_at || 0);
    return (b.ts || 0) - (a.ts || 0);
  });
}

function feedSide(kind) {
  return kind === "notification" ? 1 : -1;
}

function lockFeedCards(container, previousRects) {
  const byId = new Map(state.feed.map((item) => [item.id, item]));
  container.querySelectorAll(".feed-card").forEach((card) => {
    const item = byId.get(card.dataset.id);
    const kind = item?.kind || card.dataset.kind;
    card.dataset.kind = kind || "";
    const old = previousRects.get(card.dataset.id);
    if (old) {
      const next = card.getBoundingClientRect();
      const dy = old.top - next.top;
      card.dataset.flipDy = String(dy);
      if (Math.abs(dy) > 0.5) card.style.transform = `translate3d(0, ${dy}px, 0)`;
      return;
    }
    card.dataset.enter = "1";
    card.style.opacity = "0";
  });
}

function animateFeedCards(container, previousRects) {
  const cards = [...container.querySelectorAll(".feed-card")];
  const byId = new Map(state.feed.map((item) => [item.id, item]));
  cards.forEach((card) => {
    const item = byId.get(card.dataset.id);
    const kind = item?.kind || card.dataset.kind || "";
    card.dataset.kind = kind;
    const old = previousRects.get(card.dataset.id);
    if (old) {
      const dy = Number(card.dataset.flipDy || 0);
      delete card.dataset.flipDy;
      if (Math.abs(dy) > 0.5) {
        const animation = card.animate(
          [
            { transform: `translate3d(0, ${dy}px, 0)`, opacity: 0.92 },
            { transform: "translate3d(0, 0, 0)", opacity: 1 },
          ],
          { duration: 150, easing: "cubic-bezier(0.2, 0, 0, 1)", fill: "backwards" },
        );
        card.style.removeProperty("transform");
        animation.onfinish = () => card.style.removeProperty("transform");
      } else {
        card.style.removeProperty("transform");
      }
      return;
    }
    const animation = card.animate(
      [
        { opacity: 0 },
        { opacity: 1 },
      ],
      {
        duration: 150,
        easing: "cubic-bezier(0.2, 0, 0, 1)",
        fill: "both",
      },
    );
    card.style.removeProperty("opacity");
    card.style.removeProperty("transform");
    animation.onfinish = () => {
      card.style.removeProperty("opacity");
      card.style.removeProperty("transform");
    };
  });
}

function moveChipPill() {
  const chips = $("feed-chips");
  const pill = chips.querySelector(".chip-pill");
  const active = chips.querySelector(".chip.active");
  if (!pill || !active) return;
  const tabs = [...chips.querySelectorAll(".chip")];
  const tabW = tabs[0]?.offsetWidth || 90;
  const index = Math.max(0, tabs.indexOf(active));
  pill.style.width = `${tabW}px`;
  pill.style.transform = `translateX(${index * tabW}px)`;
}

function renderFeed() {
  closeCardMenu();
  const container = $("feed-list");
  const sortedFeed = sortFeedClient(state.feed);
  const items = sortedFeed.filter(
    (item) => item.kind !== "file" && !state.dismissed.has(item.id) && (state.filter === "all" || item.kind === state.filter),
  );
  const previousRects = new Map(
    [...container.querySelectorAll(".feed-card")].map((card) => [card.dataset.id, card.getBoundingClientRect()]),
  );

  if (!items.length) {
    container.innerHTML = `<div class="feed-empty">
      <div class="empty-stack"><span></span><span></span></div>
      <div class="empty-title">暂无同步记录</div>
      <div class="empty-sub">手机与电脑的剪贴板和通知会出现在这里</div>
    </div>`;
    return;
  }

  container.innerHTML = items
    .map((item) => {
      const isFile = item.kind === "file";
      const isImage = !isFile && Boolean(item.preview);
      const text = String(item.text || "");
      const isNotification = item.kind === "notification";

      if (isImage) {
        const dims = item.width && item.height ? `${item.width} × ${item.height}` : "";
        return `<article class="feed-card feed-image ${item.pinned ? "is-pinned" : ""}" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
          ${clipboardCardControls(item)}
          <img class="feed-img" alt="图片" src="${item.preview}" data-id="${esc(item.id)}" />
          <div class="image-meta">
            ${dims ? `<span class="image-res">${dims}</span>` : ""}
            <span class="image-res">图片</span>
          </div>
          <button class="image-copy" data-act="copy" data-id="${esc(item.id)}">${ICON.copy}<span>复制原图</span></button>
        </article>`;
      }

      if (isNotification) {
        const app = appInfo(item);
        const images = Array.isArray(item.images) ? item.images : [];
        return `<article class="feed-card notification-card" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
          <button class="float-icon danger notif-dismiss" data-act="dismiss" data-id="${esc(item.id)}" type="button" title="移除通知">${ICON.x}</button>
          ${cardLead(item)}
          <div class="notification-main card-main">
            <div class="notification-head-row">
              <div class="notification-app-group">
                <span class="app-name">${esc(app.name)}</span>
              </div>
              <span class="feed-meta-inline">${formatTime(item.ts)}</span>
            </div>
            <div class="feed-title">${esc(item.title || app.name)}</div>
            ${text ? `<div class="feed-text short">${esc(text)}</div>` : ""}
            ${
              images.length
                ? `<div class="notification-thumbs">${images
                    .slice(0, 3)
                    .map((image) => `<img alt="通知图片" src="${image.data_url}" />`)
                    .join("")}</div>`
                : ""
            }
          </div>
        </article>`;
      }

      if (isFile) {
        return `<article class="feed-card file-card" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
          <button class="float-icon danger notif-dismiss" data-act="dismiss" data-id="${esc(item.id)}" type="button" title="移除">${ICON.x}</button>
          ${cardLead(item)}
          <div class="card-main">
            <div class="feed-title-row">
              <div class="feed-title">${esc(item.title || "文件")}</div>
              <span class="feed-meta-inline">${formatTime(item.ts)}</span>
            </div>
            <div class="feed-text">${esc(item.path || "")}</div>
          </div>
        </article>`;
      }

      const code = detectCode(text);
      if (code) {
        return `<article class="feed-card ${item.pinned ? "is-pinned" : ""}" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
          ${cardLead(item)}
          <div class="card-main">
            <div class="feed-title-row">
              <div class="feed-title">${esc(item.title || "剪贴板")}</div>
              ${clipboardCardControls(item)}
            </div>
            <button class="code-pill" data-act="copy" data-id="${esc(item.id)}" title="点击复制验证码">${esc(code)}</button>
          </div>
        </article>`;
      }

      const link = text.trim().match(/^https?:\/\/[^\s]+$/i) ? text.trim() : "";
      if (link) {
        return `<article class="feed-card ${item.pinned ? "is-pinned" : ""}" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
          ${cardLead(item)}
          <div class="card-main">
            <div class="feed-title-row">
              <div class="feed-title">${esc(item.title || "链接")}</div>
              ${clipboardCardControls(item)}
            </div>
            <div class="link-card-row">
              <span class="domain-badge">${esc(domainOf(link) || "链接")}</span>
              <span class="link-url">${esc(link)}</span>
              <button class="link-open" data-act="open" data-id="${esc(item.id)}">打开${ICON.external}</button>
            </div>
          </div>
        </article>`;
      }

      return `<article class="feed-card clip-text-card ${item.pinned ? "is-pinned" : ""}" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
        ${cardLead(item)}
        <div class="card-main">
          <div class="feed-title-row">
            <div class="feed-title">${esc(item.title || "剪贴板")}</div>
            ${clipboardCardControls(item)}
          </div>
          <div class="feed-body-row">
            <div class="feed-text">${esc(text)}</div>
          </div>
        </div>
        <button class="clip-copy-bare" data-act="copy" data-id="${esc(item.id)}" type="button" title="复制全部">${ICON.copyBare}</button>
      </article>`;
    })
    .join("");

  container.classList.toggle("scrolled", container.scrollTop > 2);
  lockFeedCards(container, previousRects);
  requestAnimationFrame(() => animateFeedCards(container, previousRects));

  container.querySelectorAll(".feed-card").forEach((card) => {
    const id = card.dataset.id;
    const item = state.feed.find((entry) => entry.id === id);
    if (!item) return;
    card.addEventListener("click", (event) => {
      const action = event.target.closest("[data-act]");
      if (action) {
        event.stopPropagation();
        const act = action.dataset.act;
        if (act === "copy") {
          const btn = action.classList.contains("clip-copy-bare") ? action : null;
          copyFeed(id, btn);
        }
        if (act === "menu") openCardMenu(action, item);
        if (act === "reveal" && item.path) call("reveal_path", { path: item.path }).catch(() => {});
        if (act === "open" && item.text) call("open_url", { url: item.text.trim() }).catch(() => {});
        if (act === "dismiss") removeFeedCard(card, item);
        return;
      }
      if (item.kind === "file" && item.path) {
        call("reveal_path", { path: item.path }).catch(() => {});
        return;
      }
      openFeedDetail(item);
    });
  });
}

async function removeFeedCard(card, item) {
  closeCardMenu();
  if (card) {
    playLeavingCards([
      {
        node: card.cloneNode(true),
        rect: card.getBoundingClientRect(),
        direction: feedSide(item.kind),
      },
    ]);
    card.remove();
  }
  state.dismissed.add(item.id);
  state.feed = state.feed.filter((entry) => entry.id !== item.id);
  renderFeed();
  if (!item.demo) {
    await call("remove_feed_item", { id: item.id }, { quiet: true }).catch(() => {});
  }
}

const DEMO_TS = Date.now();

const DEMO_FEED = [
  {
    id: "demo-clipboard-text-v1",
    ts: DEMO_TS - 24_000,
    kind: "clipboard",
    title: "测试剪贴板",
    text: "这是一条测试剪贴板内容。\n用来检查多行文本和卡片动画。",
    source: "peer",
    latency_ms: 21,
    demo: true,
  },
  {
    id: "demo-clipboard-code-v1",
    ts: DEMO_TS - 58_000,
    kind: "clipboard",
    title: "测试验证码",
    text: "验证码 847293，5 分钟内有效",
    source: "peer",
    latency_ms: 16,
    demo: true,
  },
  {
    id: "demo-clipboard-link-v1",
    ts: DEMO_TS - 96_000,
    kind: "clipboard",
    title: "测试链接",
    text: "https://example.com/airloom-test",
    source: "peer",
    latency_ms: 18,
    demo: true,
  },
  {
    id: "demo-notification-v1",
    ts: DEMO_TS - 132_000,
    kind: "notification",
    title: "测试通知",
    text: "今晚 8 点发测试包，收到请回复。",
    source: "peer",
    app_name: "微信",
    package: "com.tencent.mm",
    latency_ms: 42,
    demo: true,
  },
];

function withDemoFeed(items) {
  if (!state.demo) return items;
  const known = new Set(items.map((item) => item.id));
  return [...items, ...DEMO_FEED.filter((item) => !known.has(item.id))].sort((a, b) => b.ts - a.ts);
}

async function loadFeed() {
  try {
    state.feed = withDemoFeed(await call("feed_items"));
    renderFeed();
  } catch {
    state.feed = withDemoFeed([]);
    renderFeed();
  }
}

/* ----------------------------- transfers ----------------------------- */

function renderTransfers() {
  const entries = [...state.transfers.values()].filter(
    (transfer) =>
      transfer.state === "active" ||
      transfer.state === "paused" ||
      transfer.state === "completed",
  );
  const bar = $("transfer-bar");
  bar.classList.toggle("hidden", entries.length === 0);
  if (!entries.length) return;
  $("transfer-list").innerHTML = entries
    .map((transfer) => {
      const total = transfer.total || 0;
      const completed = transfer.state === "completed";
      const percent = completed ? 100 : total ? Math.min(100, Math.round((transfer.transferred / total) * 100)) : 0;
      const paused = transfer.state === "paused";
      const direction = transfer.direction === "receive" ? "接收" : "发送";
      const doneVerb = transfer.direction === "receive" ? "已接收" : "已发送";
      const action = paused ? "resume" : "pause";
      const actionLabel = paused ? "续传" : "暂停";
      return `
        <div class="transfer-item ${completed ? "completed" : ""}" data-id="${esc(transfer.transfer_id)}" data-dir="${esc(transfer.direction)}">
          <div class="transfer-main">
            <div class="transfer-title">
              <span class="transfer-name" title="${esc(transfer.name)}">${esc(completed ? doneVerb : direction)} · ${esc(transfer.name)}</span>
              <span class="transfer-percent">${completed ? "已完成" : `${percent}%`}</span>
            </div>
            <div class="transfer-track">
              <div class="transfer-fill ${paused ? "paused" : ""} ${completed ? "completed" : ""}" style="width:${percent}%"></div>
            </div>
            ${completed ? `<div class="transfer-done-hint">${esc(formatSize(total))} · 点击查看传输记录</div>` : ""}
            ${transfer.error ? `<div class="transfer-percent" style="color:var(--danger)">${esc(friendlyError(transfer.error, "传输中断"))}</div>` : ""}
          </div>
          <div class="transfer-actions">
            ${
              completed
                ? `<button class="file-action" data-history="${esc(transfer.direction)}">查看</button>`
                : `<button class="file-action" data-transfer="${esc(transfer.transfer_id)}" data-action="${action}">${actionLabel}</button>
                   <button class="file-action danger" data-transfer="${esc(transfer.transfer_id)}" data-action="cancel">取消</button>`
            }
          </div>
        </div>`;
    })
    .join("");
  $("transfer-list").querySelectorAll(".transfer-item.completed").forEach((row) => {
    row.addEventListener("click", () => openTransferHistory(row.dataset.dir === "send" ? "send" : "receive"));
  });
  $("transfer-list").querySelectorAll("button[data-history]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      openTransferHistory(button.dataset.history === "send" ? "send" : "receive");
    });
  });
  $("transfer-list").querySelectorAll("button[data-transfer]").forEach((button) => {
    button.addEventListener("click", async () => {
      try {
        await call("transfer_action", {
          transferId: button.dataset.transfer,
          action: button.dataset.action,
        });
      } catch {
        /* handled */
      }
    });
  });
}

function applyTransfer(update) {
  if (update.state === "active" || update.state === "paused") {
    for (const [id, item] of state.transfers.entries()) {
      if (id !== update.transfer_id && item.name === update.name && item.state !== "active" && item.state !== "paused") {
        state.transfers.delete(id);
      }
    }
  }
  state.transfers.set(update.transfer_id, update);
  if (["completed", "failed", "cancelled"].includes(update.state)) {
    const delay = update.state === "failed" ? 5000 : 3000;
    setTimeout(() => {
      const current = state.transfers.get(update.transfer_id);
      if (current && current.state === update.state) {
        state.transfers.delete(update.transfer_id);
        renderTransfers();
      }
    }, delay);
  }
  renderTransfers();
  if (update.state === "completed") loadTransferHistory();
}

/* ------------------------------ settings ----------------------------- */

let settingsCloseTimer = null;

async function loadTransferHistory() {
  try {
    state.history = await call("transfer_history", {}, { quiet: true });
    updateHistorySummary();
    if (state.historyView) renderTransferHistory();
  } catch {
    /* ignore */
  }
}

function updateHistorySummary() {
  const el = $("settings-history-summary");
  if (!el) return;
  const recvCount = state.history.filter((entry) => entry.direction === "receive").length;
  const sentCount = state.history.filter((entry) => entry.direction === "send").length;
  el.textContent = `已接收 ${recvCount} · 已发送 ${sentCount}`;
}

function syncSettingsSubview() {
  const inHistory = state.historyView;
  $("settings-title").textContent = inHistory ? "传输记录" : "设置";
  $("settings-main-body").classList.toggle("hidden", inHistory);
  $("settings-history-body").classList.toggle("hidden", !inHistory);
  const backBtn = $("settings-back");
  if (backBtn) {
    backBtn.setAttribute("aria-label", inHistory ? "返回设置" : "返回主页");
    backBtn.innerHTML = '<svg viewBox="0 0 24 24" width="20" height="20"><path d="m15 18-6-6 6-6" /></svg>';
  }
}

function moveHistoryPill() {
  const chips = $("history-chips");
  if (!chips) return;
  const pill = chips.querySelector(".chip-pill");
  const active = chips.querySelector(".chip.active");
  if (!pill || !active) return;
  const tabs = [...chips.querySelectorAll(".chip")];
  const tabW = tabs[0]?.offsetWidth || 92;
  const index = Math.max(0, tabs.indexOf(active));
  pill.style.width = `${tabW}px`;
  pill.style.transform = `translateX(${index * tabW}px)`;
}

function renderTransferHistory() {
  const list = $("history-list");
  if (!list) return;
  const tab = state.historyTab === "send" ? "send" : "receive";
  document.querySelectorAll("#history-chips .chip").forEach((el) => {
    el.classList.toggle("active", el.dataset.tab === tab);
  });
  moveHistoryPill();
  const clearBtn = $("clear-transfer-history");
  if (clearBtn) clearBtn.classList.toggle("hidden", state.history.length === 0);
  const items = state.history.filter((entry) => entry.direction === tab);
  if (!items.length) {
    list.innerHTML = `<div class="history-empty">${tab === "receive" ? "暂无已接收文件记录" : "暂无已发送文件记录"}</div>`;
    return;
  }
  list.innerHTML = items
    .map((item) => {
      const isReceive = item.direction === "receive";
      const hasPath = Boolean(item.path);
      return `
        <div class="history-card ${hasPath ? "clickable" : ""}" data-id="${esc(item.id)}" data-path="${esc(item.path || "")}" data-dir="${esc(item.direction)}">
          <div class="history-icon ${isReceive ? "receive" : "send"}">${ICON.file}</div>
          <div class="history-main">
            <div class="history-name" title="${esc(item.name)}">${esc(item.name)}</div>
            <div class="history-meta">
              <span>${esc(formatSize(item.size))}</span>
              <span>·</span>
              <span>${esc(formatTime(item.ts))}</span>
              <span class="history-channel-tag">${esc(item.channel || "远程")}</span>
            </div>
            ${hasPath ? `<div class="history-path" title="${esc(item.path)}">${esc(item.path)}</div>` : ""}
          </div>
          ${hasPath ? `<button class="history-folder-btn" type="button" data-reveal="${esc(item.path)}" title="在资源管理器中定位并选中该文件">${ICON.folder}</button>` : ""}
        </div>`;
    })
    .join("");
  list.querySelectorAll(".history-card.clickable").forEach((card) => {
    card.addEventListener("click", async () => {
      const path = card.dataset.path;
      if (!path) {
        notify("info", "未记录本地文件路径");
        return;
      }
      try {
        await call("open_path", { path });
      } catch {
        /* toast already displayed by call() */
      }
    });
  });
  list.querySelectorAll("button[data-reveal]").forEach((btn) => {
    btn.addEventListener("click", (event) => {
      event.stopPropagation();
      call("reveal_path", { path: btn.dataset.reveal }).catch(() => {});
    });
  });
}

function openTransferHistory(tab = "receive") {
  state.historyTab = tab === "send" ? "send" : "receive";
  state.historyView = true;
  const view = $("settings-view");
  if (view.classList.contains("hidden")) {
    openSettings();
  }
  syncSettingsSubview();
  loadTransferHistory();
  renderTransferHistory();
  requestAnimationFrame(moveHistoryPill);
}

function leaveTransferHistory() {
  state.historyView = false;
  syncSettingsSubview();
  requestAnimationFrame(moveChipPill);
}

function openSettings() {
  const settings = state.settings;
  if (!settings) return;
  closeCardMenu();
  clearTimeout(settingsCloseTimer);
  if (!state.historyView) syncSettingsSubview();
  loadTransferHistory();
  state.settingsDraft = JSON.parse(JSON.stringify(settings));
  $("power-transfer").checked = !!settings.transfer_prevent_sleep;
  $("power-block").checked = !!settings.block_sleep;
  document.querySelectorAll('input[name="timeout"]').forEach((radio) => {
    radio.checked = Number(radio.value) === Number(settings.transfer_timeout_secs);
  });
  $("set-auto-clipboard").checked = !!settings.auto_clipboard;
  $("set-notifications").checked = !!settings.receive_notifications;
  $("set-context-menu").checked = !!settings.context_menu;
  $("set-autostart").checked = !!settings.autostart;
  $("set-hotkey").value = settings.hotkey || "";
  $("set-save-dir").value = settings.save_dir || "";
  $("set-device-name").value = settings.device_name || "";
  $("set-relay").value = settings.relay || "";
  $("set-mobile-data").checked = !!settings.allow_mobile_data_transfers;
  renderRoots();
  renderPeers();

  const view = $("settings-view");
  view.classList.remove("hidden", "closing", "open");
  view.setAttribute("aria-hidden", "false");
  syncSwitchVisuals();
  view.getBoundingClientRect();
  requestAnimationFrame(() => view.classList.add("open"));
}

function closeSettings() {
  const view = $("settings-view");
  if (!view || view.classList.contains("hidden")) return;
  state.historyView = false;
  view.classList.add("closing");
  view.classList.remove("open");
  clearTimeout(settingsCloseTimer);
  settingsCloseTimer = setTimeout(() => {
    view.classList.remove("closing");
    view.classList.add("hidden");
    view.setAttribute("aria-hidden", "true");
    syncSettingsSubview();
  }, 145);
}

const SWITCH_PAD = 3;
const SWITCH_REST_W = 22;
const SWITCH_DRAG_W = 26;

function switchMaxX(label, thumbW) {
  return Math.max(0, (label.clientWidth || 46) - SWITCH_PAD * 2 - thumbW);
}

function switchTrackColor(progress) {
  const p = Math.max(0, Math.min(1, progress));
  const r = Math.round(203 + (37 - 203) * p);
  const g = Math.round(213 + (99 - 213) * p);
  const b = Math.round(225 + (235 - 225) * p);
  return `rgb(${r}, ${g}, ${b})`;
}

function paintSwitch(label, rawX, dragging) {
  const thumbW = dragging ? SWITCH_DRAG_W : SWITCH_REST_W;
  const maxX = switchMaxX(label, thumbW);
  const x = Math.max(0, Math.min(maxX, rawX));
  const track = label.querySelector(".switch-track");
  label.style.setProperty("--thumb-w", `${thumbW}px`);
  label.style.setProperty("--x", `${x.toFixed(2)}px`);
  if (track) track.style.backgroundColor = switchTrackColor(maxX > 0 ? x / maxX : 0);
  return x;
}

function syncSwitchVisuals() {
  document.querySelectorAll(".switch").forEach((label) => {
    const input = label.querySelector("input");
    if (!input) return;
    paintSwitch(label, input.checked ? switchMaxX(label, SWITCH_REST_W) : 0, false);
  });
}

function bindPhysicalSwitches() {
  document.querySelectorAll(".switch").forEach((label) => {
    const input = label.querySelector("input");
    if (!input) return;
    let startClientX = 0;
    let startX = 0;
    let startOn = false;
    let currentX = 0;
    let dragging = false;
    let moved = false;
    label.addEventListener("click", (event) => event.preventDefault());
    label.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      dragging = true;
      moved = false;
      startOn = input.checked;
      startClientX = event.clientX;
      const dragMax = switchMaxX(label, SWITCH_DRAG_W);
      startX = startOn ? dragMax : 0;
      currentX = startX;
      if (startOn) input.checked = true;
      label.classList.add("dragging");
      paintSwitch(label, startX, true);
      try {
        label.setPointerCapture(event.pointerId);
      } catch {
        /* capture unavailable */
      }
      event.preventDefault();
    });
    label.addEventListener("pointermove", (event) => {
      if (!dragging) return;
      const dx = event.clientX - startClientX;
      if (Math.abs(dx) > 3) moved = true;
      currentX = paintSwitch(label, startX + dx, true);
      input.checked = currentX >= switchMaxX(label, SWITCH_DRAG_W) / 2;
    });
    const finish = (event) => {
      if (!dragging) return;
      dragging = false;
      label.classList.remove("dragging");
      const dragMax = switchMaxX(label, SWITCH_DRAG_W);
      const nextOn = moved ? currentX >= dragMax / 2 : !startOn;
      input.checked = nextOn;
      paintSwitch(label, nextOn ? switchMaxX(label, SWITCH_REST_W) : 0, false);
      if (nextOn !== startOn || !moved) {
        input.dispatchEvent(new Event("change", { bubbles: true }));
      }
      label.classList.remove("spring");
      void label.offsetWidth;
      label.classList.add("spring");
      if (event && label.hasPointerCapture?.(event.pointerId)) {
        label.releasePointerCapture(event.pointerId);
      }
    };
    label.addEventListener("pointerup", finish);
    label.addEventListener("pointercancel", finish);
  });
  syncSwitchVisuals();
}

function renderRoots() {
  const draft = state.settingsDraft;
  const container = $("root-list");
  if (!draft || !draft.roots.length) {
    container.innerHTML = `<div class="row-hint">未添加目录，将默认开放桌面、下载、图片与文档</div>`;
    return;
  }
  container.innerHTML = draft.roots
    .map(
      (root, index) => `
      <div class="list-row">
        <span>${esc(root.label || basename(root.path))}</span>
        <span class="path" title="${esc(root.path)}">${esc(root.path)}</span>
        <button class="file-action danger" data-remove-root="${index}">移除</button>
      </div>`,
    )
    .join("");
  container.querySelectorAll("button[data-remove-root]").forEach((button) => {
    button.addEventListener("click", () => {
      draft.roots.splice(Number(button.dataset.removeRoot), 1);
      renderRoots();
    });
  });
}

function renderPeers() {
  const peers = trustedList();
  const container = $("peer-list");
  if (!peers.length) {
    container.innerHTML = `<div class="row-hint">尚未配对任何设备</div>`;
    return;
  }
  container.innerHTML = peers
    .map(
      (peer) => `
      <div class="list-row">
        <button class="peer-name-btn" type="button" data-peer-info="${esc(peer.node_id)}" title="点击查看设备节点 ID">${esc(peer.device_name || "已配对手机")}</button>
        <button class="file-action danger" data-forget="${esc(peer.node_id)}">移除</button>
      </div>`,
    )
    .join("");
  container.querySelectorAll("button[data-peer-info]").forEach((button) => {
    button.addEventListener("click", () => {
      const peer = peers.find((p) => p.node_id === button.dataset.peerInfo);
      if (!peer) return;
      confirmDialog(
        peer.device_name || "已配对手机",
        `设备节点 ID：\n${peer.node_id}`,
        "关闭",
      );
    });
  });
  container.querySelectorAll("button[data-forget]").forEach((button) => {
    button.addEventListener("click", async () => {
      const ok = await confirmDialog(
        "删除配对设备",
        "删除后需要重新扫码或配对才能连接此设备。",
        "确认删除",
      );
      if (!ok) return;
      try {
        await call("forget_peer", { nodeId: button.dataset.forget });
        await refreshStatus();
        renderPeers();
        notify("success", "已移除配对设备");
      } catch {
        /* handled */
      }
    });
  });
}

async function saveSettings() {
  const draft = state.settingsDraft;
  if (!draft) return;
  draft.device_name = $("set-device-name").value.trim() || draft.device_name || "";
  draft.hotkey = $("set-hotkey").value.trim();
  draft.relay = $("set-relay").value.trim();
  draft.save_dir = $("set-save-dir").value.trim();
  draft.auto_clipboard = $("set-auto-clipboard").checked;
  draft.receive_notifications = $("set-notifications").checked;
  draft.context_menu = $("set-context-menu").checked;
  draft.autostart = $("set-autostart").checked;
  draft.transfer_timeout_secs = Number(
    document.querySelector('input[name="timeout"]:checked')?.value || 600,
  );
  draft.transfer_prevent_sleep = $("power-transfer").checked;
  draft.block_sleep = $("power-block").checked;
  draft.allow_mobile_data_transfers = $("set-mobile-data").checked;
  try {
    state.settings = await call("save_settings", { settings: draft });
    notify("success", "设置已保存");
    await refreshStatus();
  } catch {
    /* handled */
  }
}

/* ------------------------------- status ------------------------------ */

async function refreshStatus() {
  try {
    const wasOnline = peerOnline();
    state.status = await call("get_status");
    const isOnline = peerOnline();
    if (!isOnline && state.file.expanded) {
      renderFileOffline();
    } else if (isOnline && !wasOnline && state.file.expanded) {
      state.file.loaded = false;
      loadRoots();
    }
    renderHeader();
  } catch {
    /* handled */
  }
}

/* ------------------------------- events ------------------------------ */

async function bindEvents() {
  await listen("peer-state", (event) => {
    const peer = event.payload;
    const wasOnline = peerOnline();
    const prevChannel = state.status?.peer?.channel || "";
    if (state.status) {
      state.status.peer = peer || null;
      if (peer && (!state.status.trusted || state.status.trusted.length === 0)) {
        refreshStatus();
      }
    }
    const isOnline = peerOnline();
    const nextChannel = peer?.channel || "";
    if (isOnline && state.connecting) {
      state.connecting = false;
      state.connectFailed = false;
    }
    if (!isOnline && state.file.expanded) {
      renderFileOffline();
    } else if (isOnline && state.file.expanded && (!wasOnline || (state.file.hasError && nextChannel !== prevChannel))) {
      if (!state.file.loaded || !state.file.root) {
        state.file.loaded = false;
        loadRoots();
      } else {
        loadDir(state.file.rel);
      }
    }
    renderHeader();
  });

  await listen("transfer", (event) => applyTransfer(event.payload));
  await listen("history-updated", () => loadTransferHistory());
  await listen("feed-updated", () => loadFeed());
  await listen("feed-cleared", () => {
    state.feed = [];
    renderFeed();
  });
  await listen("toast", (event) => notify(event.payload.level, event.payload.message));
  await listen("core-ready", () => refreshStatus());
  await listen("settings-changed", (event) => {
    state.settings = event.payload;
    if (!$("settings-view").classList.contains("hidden")) openSettings();
  });
  await listen("power-tick", (event) => {
    if (state.status) state.status.power = event.payload;
  });
  await listen("wfd-waiting", (event) => {
    setWfdModal(Boolean(event.payload));
  });
  await listen("firewall-missing", () => showFirewallModal());
}

function showFirewallModal() {
  if (state.firewallDismissed || state.firewallPromptShown) return;
  state.firewallPromptShown = true;
  $("firewall-modal").classList.remove("hidden");
}

function hideFirewallModal() {
  $("firewall-modal").classList.add("hidden");
}

async function handleFirewallAllow() {
  const button = $("firewall-allow");
  if (button.disabled) return;
  button.disabled = true;
  button.textContent = "正在放行";
  try {
    const allowed = await call("firewall_allow", {}, { quiet: true });
    if (allowed) {
      hideFirewallModal();
      notify("success", "已放行防火墙公用网络入站规则");
    } else {
      notify("error", "未检测到放行规则，请确认管理员授权后重试");
    }
  } catch (error) {
    notify("error", friendlyError(error, "放行失败，请重试"));
  } finally {
    button.disabled = false;
    button.textContent = "立即放行";
  }
}

function bindUi() {
  $("state-button").addEventListener("click", onStateButton);
  $("firewall-later").addEventListener("click", () => {
    state.firewallDismissed = true;
    hideFirewallModal();
  });
  $("firewall-allow").addEventListener("click", handleFirewallAllow);
  $("wfd-cancel").addEventListener("click", async () => {
    setWfdModal(false);
    await call("cancel_wfd_wait", {}, { quiet: true }).catch(() => {});
    notify("info", "已取消传输");
  });
  $("settings-toggle").addEventListener("click", () => {
    state.historyView = false;
    openSettings();
  });
  $("settings-back").addEventListener("click", () => {
    if (state.historyView) leaveTransferHistory();
    else closeSettings();
  });
  $("open-transfer-history").addEventListener("click", () => openTransferHistory("receive"));
  $("history-chips").addEventListener("click", (event) => {
    const chip = event.target.closest(".chip");
    if (!chip || !chip.dataset.tab) return;
    if (state.historyTab === chip.dataset.tab) return;
    state.historyTab = chip.dataset.tab;
    renderTransferHistory();
  });
  $("clear-transfer-history").addEventListener("click", async () => {
    if (!state.history.length) return;
    const ok = await confirmDialog("清空传输记录", "将清空本机上的全部文件传输记录，不会删除已保存的文件。", "确认清空");
    if (!ok) return;
    await call("clear_transfer_history");
    state.history = [];
    updateHistorySummary();
    renderTransferHistory();
    notify("success", "已清空传输记录");
  });
  $("settings-view").addEventListener("click", (event) => {
    if (event.target === $("settings-view")) closeSettings();
  });
  bindPhysicalSwitches();
  const feedScroll = $("feed-list");
  const syncContentFade = () => feedScroll.classList.toggle("scrolled", feedScroll.scrollTop > 2);
  feedScroll.addEventListener("scroll", syncContentFade, { passive: true });
  syncContentFade();
  window.addEventListener("resize", moveChipPill);
  requestAnimationFrame(moveChipPill);

  const currentWindow = () => window.__TAURI__?.window?.getCurrentWindow?.();
  $("window-min").addEventListener("click", () => currentWindow()?.minimize().catch(() => {}));
  $("window-close").addEventListener("click", () => currentWindow()?.hide().catch(() => {}));

  $("file-card").addEventListener("click", (event) => {
    if (event.target.closest("#file-upload, #file-body")) return;
    const expand = !state.file.expanded;
    setFileExpanded(expand);
    if (expand && peerOnline()) call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
  });
  $("file-back").addEventListener("click", () => {
    if (!guardFileOnline()) return;
    if (state.file.rel) {
      loadDir(parentRel(state.file.rel));
    } else if (state.file.root) {
      state.file.root = "";
      state.file.rootLabel = "全部目录";
      renderBreadcrumb();
      renderAllRootsView();
    }
  });
  $("file-refresh").addEventListener("click", () => {
    if (!guardFileOnline()) return;
    if (!state.file.root) {
      state.file.loaded = false;
      loadRoots();
    } else {
      loadDir(state.file.rel);
    }
  });
  $("file-upload").addEventListener("click", (event) => {
    event.stopPropagation();
    if (guardFileOnline()) uploadDialog();
  });
  $("file-upload-inline").addEventListener("click", (event) => {
    event.stopPropagation();
    if (guardFileOnline()) uploadDialog();
  });
  $("file-view-toggle").innerHTML = state.file.view === "list" ? ICON.grid : ICON.list;
  $("file-view-toggle").addEventListener("click", () => {
    if (!guardFileOnline()) return;
    state.file.view = state.file.view === "list" ? "grid" : "list";
    $("file-view-toggle").classList.toggle("active", state.file.view === "grid");
    $("file-view-toggle").innerHTML = state.file.view === "list" ? ICON.grid : ICON.list;
    renderFileList();
    if (state.file.expanded && !state.file.entries.length) loadDir(state.file.rel);
  });

  $("clear-feed").addEventListener("click", async () => {
    if (!state.feed.length) return;
    const ok = await confirmDialog("清空动态", "将清空本机上的同步记录，不会删除手机中的内容。");
    if (!ok) return;
    try {
      await call("clear_feed");
      state.dismissed.clear();
      state.demo = false;
      state.feed = [];
      renderFeed();
    } catch {
      /* handled */
    }
  });

  $("feed-chips").addEventListener("click", (event) => {
    const chip = event.target.closest(".chip");
    if (!chip) return;
    if (state.filter === chip.dataset.filter) return;
    state.filter = chip.dataset.filter;
    document.querySelectorAll(".chip").forEach((element) => element.classList.toggle("active", element === chip));
    moveChipPill();
    renderFeed();
  });

  $("send-clipboard").addEventListener("click", async () => {
    try {
      await call("send_local_clipboard");
    } catch {
      /* handled */
    }
  });

  $("qr-close").addEventListener("click", closeQr);
  $("qr-copy").addEventListener("click", async () => {
    if (!state.qrCode) return;
    try {
      await navigator.clipboard.writeText(state.qrCode);
      notify("success", "已复制配对码");
    } catch {
      notify("error", "复制失败，请手动选择配对码");
    }
  });
  $("qr-refresh").addEventListener("click", refreshQr);
  $("qr-bt-settings").addEventListener("click", async () => {
    try {
      await call("open_bluetooth_settings", {}, { quiet: true });
    } catch (err) {
      notify("error", "打开系统蓝牙设置失败，请手动从 Windows 设置进入");
    }
  });
  $("qr-manual-connect").addEventListener("click", async () => {
    try {
      await call("bluetooth_manual_connect", {}, { quiet: true });
    } catch (err) {
      notify("error", "手动直连蓝牙失败");
    }
  });

  $("power-transfer").addEventListener("change", async (event) => {
    const enabled = event.target.checked;
    if (enabled) $("power-block").checked = false;
    syncSwitchVisuals();
    try {
      const status = await call("set_power", { transfer: enabled, block: false });
      if (state.settings) {
        state.settings.transfer_prevent_sleep = status.transfer_prevent_sleep;
        state.settings.block_sleep = status.block_sleep;
      }
    } catch {
      /* handled */
    }
  });

  $("power-block").addEventListener("change", async (event) => {
    const enabled = event.target.checked;
    if (enabled) $("power-transfer").checked = false;
    syncSwitchVisuals();
    try {
      const status = await call("set_power", { transfer: false, block: enabled });
      if (state.settings) {
        state.settings.transfer_prevent_sleep = status.transfer_prevent_sleep;
        state.settings.block_sleep = status.block_sleep;
      }
    } catch {
      /* handled */
    }
  });

  document.querySelectorAll('input[name="timeout"]').forEach((radio) => {
    radio.addEventListener("change", async (event) => {
      if (!event.target.checked) return;
      try {
        await call("set_transfer_timeout", { secs: Number(event.target.value) });
        if (state.settings) state.settings.transfer_timeout_secs = Number(event.target.value);
      } catch {
        /* handled */
      }
    });
  });

  $("set-context-menu").addEventListener("change", async (event) => {
    const enabled = event.target.checked;
    try {
      const result = await call("context_menu_set", { enabled });
      if (state.settings) state.settings.context_menu = !!result;
    } catch {
      event.target.checked = !enabled;
    }
  });

  $("set-autostart").addEventListener("change", async (event) => {
    const enabled = event.target.checked;
    try {
      const result = await call("autostart_set", { enabled });
      if (state.settings) state.settings.autostart = !!result;
    } catch {
      event.target.checked = !enabled;
    }
  });

  $("pick-save-dir").addEventListener("click", async () => {
    try {
      const path = await call("choose_save_dir");
      if (path) $("set-save-dir").value = path;
    } catch {
      /* handled */
    }
  });

  $("add-root").addEventListener("click", async () => {
    try {
      const path = await call("choose_root_dir");
      if (!path || !state.settingsDraft) return;
      state.settingsDraft.roots.push({ label: basename(path), path });
      renderRoots();
    } catch {
      /* handled */
    }
  });

  $("save-settings").addEventListener("click", saveSettings);

  $("card-menu-pin").addEventListener("click", async () => {
    const id = activeMenuCardId;
    closeCardMenu();
    if (!id) return;
    const target = state.feed.find((entry) => entry.id === id);
    if (!target) return;
    if (target.demo) {
      target.pinned = !target.pinned;
      target.pinned_at = target.pinned ? Date.now() : 0;
      renderFeed();
      return;
    }
    try {
      const updated = await call("toggle_pin_feed", { id });
      state.feed = withDemoFeed(updated);
      renderFeed();
    } catch {
      /* handled */
    }
  });
  $("card-menu-delete").addEventListener("click", async () => {
    const id = activeMenuCardId;
    closeCardMenu();
    if (!id) return;
    const item = state.feed.find((entry) => entry.id === id);
    if (!item) return;
    const card = document.querySelector(`.feed-card[data-id="${CSS.escape(id)}"]`);
    await removeFeedCard(card, item);
  });
  document.addEventListener("click", (event) => {
    if (!event.target.closest("#card-menu-popover, .more-btn")) {
      closeCardMenu();
    }
  });
  $("feed-list").addEventListener("scroll", closeCardMenu, { passive: true });
  $("feed-detail-modal").addEventListener("click", (event) => {
    if (event.target === $("feed-detail-modal")) closeFeedDetail();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (!$("confirm-modal").classList.contains("hidden")) {
      $("confirm-cancel").click();
      return;
    }
    if (!$("card-menu-popover").classList.contains("hidden")) {
      closeCardMenu();
      return;
    }
    if (!$("feed-detail-modal").classList.contains("hidden")) {
      closeFeedDetail();
      return;
    }
    if (!$("qr-modal").classList.contains("hidden")) {
      closeQr();
      return;
    }
    if (!$("settings-view").classList.contains("hidden")) {
      if (state.historyView) leaveTransferHistory();
      else closeSettings();
    }
  });

  let versionTapCount = 0;
  let lastVersionTapMs = 0;
  $("settings-version-footer").addEventListener("click", async () => {
    const now = Date.now();
    versionTapCount = now - lastVersionTapMs < 2400 ? versionTapCount + 1 : 1;
    lastVersionTapMs = now;
    if (versionTapCount < 5) return;
    versionTapCount = 0;
    try {
      const path = await call("export_logs");
      if (path) notify("success", `日志已导出到 ${path}`);
    } catch {
      /* handled */
    }
  });

  // Drag & drop files onto the card.
  const hero = $("file-card");
  const finishDrop = () => {
    hero.classList.remove("dragging");
    hero.classList.remove("caught");
    void hero.offsetWidth;
    hero.classList.add("caught");
    setTimeout(() => hero.classList.remove("caught"), 260);
  };
  try {
    const webview = window.__TAURI__.webview.getCurrentWebview();
    webview.onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "over") {
        hero.classList.add("dragging");
        if (peerOnline()) call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
      } else if (payload.type === "leave") {
        hero.classList.remove("dragging");
      } else if (payload.type === "drop") {
        finishDrop();
        const sendPaths = (paths) => {
          if (!peerOnline()) {
            setFileExpanded(true);
            renderFileOffline();
            return;
          }
          call("upload_paths", { paths }, { quiet: true })
            .then((outcome) => handleUploadOutcome(outcome))
            .catch((err) => {
              setWfdModal(false);
              const raw = String(err?.message || err || "");
              if (raw.includes("已取消") || raw.includes("operation cancelled")) return;
              setFileExpanded(true);
              renderFileNotice("发送失败", "请确认手机在线后重试", "重试", () => sendPaths(paths));
            });
        };
        sendPaths(payload.paths || []);
      }
    });
  } catch {
    /* drag & drop unavailable */
  }
  let webDragDepth = 0;
  window.addEventListener("dragenter", (event) => {
    event.preventDefault();
    webDragDepth += 1;
    if (webDragDepth === 1) {
      hero.classList.add("dragging");
      if (peerOnline()) call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
    }
  });
  window.addEventListener("dragover", (event) => {
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  });
  window.addEventListener("dragleave", (event) => {
    event.preventDefault();
    webDragDepth = Math.max(0, webDragDepth - 1);
    if (webDragDepth === 0) hero.classList.remove("dragging");
  });
  window.addEventListener("drop", (event) => {
    event.preventDefault();
    webDragDepth = 0;
    finishDrop();
    const files = event.dataTransfer?.files;
    if (!files?.length) return;
    if (!peerOnline()) {
      setFileExpanded(true);
      renderFileOffline();
      return;
    }
    notify("success", `已接收 ${files.length} 个文件，正在发送`);
  });
}

/* -------------------------------- boot ------------------------------- */

(async function boot() {
  bindUi();
  await bindEvents();
  // Fire all initial IPC reads in parallel so the window renders immediately
  // while Rust core/history/feed initialize asynchronously in the background.
  const [isDbg, loadedSettings, _status, _feed, _hist, activeTransfers] = await Promise.all([
    call("is_debug_build", {}, { quiet: true }).catch(() => false),
    call("get_settings", {}, { quiet: true }).catch(() => null),
    refreshStatus(),
    loadFeed(),
    loadTransferHistory(),
    call("transfers", {}, { quiet: true }).catch(() => []),
  ]);
  state.demo = Boolean(isDbg);
  if (loadedSettings) state.settings = loadedSettings;
  call("firewall_status", {}, { quiet: true })
    .then((allowed) => {
      if (allowed === false) showFirewallModal();
    })
    .catch(() => {});
  if (Array.isArray(activeTransfers) && activeTransfers.length) {
    activeTransfers.forEach((transfer) => state.transfers.set(transfer.transfer_id, transfer));
    renderTransfers();
  }
})();
