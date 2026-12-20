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

const SAFE_IMAGE_DATA_URL = /^data:image\/(?:png|jpeg|webp);base64,[A-Za-z0-9+/=]+$/i;

/** 只接受安全位图 data URL，拒绝 SVG/HTML 等可注入载荷。 */
function safeDataImageUrl(value) {
  const raw = String(value || "").trim();
  return SAFE_IMAGE_DATA_URL.test(raw) ? raw : "";
}

function createImageElement(src, alt = "", className = "") {
  const img = document.createElement("img");
  if (alt) img.alt = alt;
  if (className) img.className = className;
  const safe = safeDataImageUrl(src);
  if (safe) img.src = safe;
  return img;
}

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
  expandedGroups: new Set(),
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
    searchOpen: false,
    searchQuery: "",
  },
  settingsDraft: null,
  qrPayload: "",
  qrCode: "",
  qrExpiresAt: 0,
  thumbCache: new Map(),
  requestSeq: { roots: 0, dir: 0, status: 0, feed: 0, history: 0 },
  dragHighlight: false,
};

const THUMB_CACHE_LIMIT = 60;
const CONFIRM_CLICK_GUARD_MS = 500;
const runtimeCleanups = [];
const fileActionBusy = new Set();
const feedRemoving = new Set();
const confirmQueue = [];
let confirmActive = null;
let confirmGuardUntil = 0;
let zeroTrafficActive = null;
let runtimeDisposed = false;
let qrOpening = false;
let pairingReqSeq = 0;
let pairingQueue = Promise.resolve();
let qrPayloadFlight = 0;
let thumbCacheGeneration = 0;
let relayRetryBusy = false;
let historyClearBusy = false;
let qrTimer = 0;
let qrPollTimer = 0;
let qrBusy = false;
let qrDoneAt = 0;
let connectFailTimer = 0;
let windowHidden = false;
let lastPowerError = "";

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
  bell: svg('<path d="M18 8.5a6 6 0 1 0-12 0c0 5.5-2 7-2 7h16s-2-1.5-2-7Z"/><path d="M10.3 19a2 2 0 0 0 3.4 0"/>', 18),
  check: svg('<path d="m5 12.5 4.2 4.2L19 6.5"/>', 18),
  x: svg('<path d="m7 7 10 10M17 7 7 17"/>', 15),
  grid: svg('<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z"/>', 17),
  list: svg('<path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01"/>', 17),
  external: svg('<path d="M14 4h6v6M20 4l-9 9"/><path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>', 13),
  download: svg('<path d="M12 4v11m0 0-4-4m4 4 4-4M5 19h14"/>', 17),
  upload: svg('<path d="M12 16V5m0 0-4 4m4-4 4 4M5 19h14"/>', 17),
  trash: svg('<path d="M4.5 7h15M9.5 7V5h5v2M7 7l.8 12h8.4L17 7M10 11v5M14 11v5"/>', 16),
  reset: svg('<path d="M4 12a8 8 0 1 0 2.4-5.7M4 4v5h5"/>', 16),
  chevronDown: svg('<path d="m6 9 6 6 6-6"/>', 14),
  chevronUp: svg('<path d="m6 15 6-6 6 6"/>', 14),
  apk: svg('<path d="M7 9.5a5 5 0 0 1 10 0"/><path d="M8 9.5h8v7a1.5 1.5 0 0 1-1.5 1.5h-5A1.5 1.5 0 0 1 8 16.5v-7ZM10 6l-1-2M14 6l1-2"/><circle cx="10" cy="13" r=".6" fill="currentColor" stroke="none"/><circle cx="14" cy="13" r=".6" fill="currentColor" stroke="none"/>', 20),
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

function normalizeChannelLabel(raw) {
  const value = String(raw || "").trim();
  if (!value) return "远程";
  const lower = value.toLowerCase().replace(/[\s_-]+/g, "");
  if (lower === "relay" || lower.includes("中继")) return "远程中继";
  if (lower.includes("p2p")) return "远程 P2P";
  if (lower === "lan" || lower === "locallan" || lower.includes("局域网")) return "局域网";
  if (lower === "bluetooth" || lower.includes("蓝牙")) return "蓝牙";
  if (lower.includes("近场直连") || lower.includes("wifidirect") || lower.includes("wifi直连")) return "近场直连";
  return value;
}

function basename(path) {
  const parts = String(path).split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path;
}

function extensionOf(name) {
  const base = basename(String(name || ""));
  const dot = base.lastIndexOf(".");
  return dot > 0 ? base.slice(dot + 1).toLowerCase() : "";
}

function assetFileSrc(path) {
  const value = String(path || "").trim();
  if (!value) return "";
  // 仅对绝对路径使用 assetProtocol，避免相对路径触发无意义的权限请求。
  if (!/^[A-Za-z]:[\\/]/.test(value) && !value.startsWith("/")) return "";
  try {
    const convert = window.__TAURI__?.core?.convertFileSrc;
    if (typeof convert === "function") return convert(value);
  } catch {
    /* ignore */
  }
  return "";
}

function cacheFileSrc(fileName) {
  if (!fileName) return "";
  try {
    const convert = window.__TAURI__?.core?.convertFileSrc;
    if (typeof convert === "function") return convert(String(fileName), "airloomimg");
  } catch {
    /* ignore */
  }
  return "";
}

function formatDateTime(ms) {
  if (!ms) return "未知";
  const date = new Date(Number(ms));
  if (Number.isNaN(date.getTime())) return "未知";
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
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
    const channel = String(peer.channel || "").trim();
    // Fixed display priority: WFD > LAN > Bluetooth > remote. Core only labels
    // the channel 近场直连 while an attached WFD/P2P tunnel is actually live;
    // Bluetooth always wins over background remote heartbeat/reconnect events.
    const nearField = channel === "wifi_direct" || label.includes("近场直连");
    const lan = !nearField && (channel === "lan" || channel === "local_lan" || label.includes("局域网"));
    const bluetooth = !nearField && !lan && (channel === "bluetooth" || label.includes("蓝牙"));
    const remoteP2p = !nearField && !lan && !bluetooth &&
      (channel === "remote_p2p" || label.includes("远程 P2P"));
    const relay = !nearField && !lan && !bluetooth && !remoteP2p &&
      (channel === "relay" || label.includes("中继"));
    let side = "";
    if (nearField) {
      side = "近场直连";
    } else if (lan) {
      side = "局域网";
    } else if (bluetooth) {
      side = "蓝牙";
    } else if (remoteP2p) {
      side = "远程 P2P";
    } else if (relay) {
      side = "远程中继";
    }
    dot.className = "dot dot-online";
    name.className = "device-name";
    name.textContent = phone || "已配对手机";
    tag.textContent = side;
    tag.classList.toggle("hidden", !side);
    button.classList.add("online");
    cta.classList.add("hidden");
    button.title = remoteP2p
      ? "远程 P2P 在线（点击重连）"
      : relay
        ? "远程中继在线（点击重连）"
        : "近场在线（点击刷新连接）";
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

// Pairing commands share one backend session, so payload/refresh/cancel must
// reach the backend strictly in order. In particular, a cancel queued by
// closeQr() has to finish before a reopen starts its payload, and a stale
// payload response must never cancel the session opened after it.
function enqueuePairingOp(operation) {
  const next = pairingQueue.then(operation, operation);
  pairingQueue = next.catch(() => {});
  return next;
}

function isPairingCurrent(seq) {
  return seq === pairingReqSeq && !$("qr-modal").classList.contains("hidden");
}

function scheduleQrPoll(seq, delay) {
  if (!isPairingCurrent(seq)) return;
  clearTimeout(qrPollTimer);
  qrPollTimer = setTimeout(() => {
    // A callback from an older generation must not clear a newer timer handle.
    if (!isPairingCurrent(seq)) return;
    qrPollTimer = 0;
    pollPairingDone(seq);
  }, delay);
}

function cancelPairingSession() {
  return enqueuePairingOp(async () => {
    try {
      await call("pairing_cancel", {}, { quiet: true });
    } catch {
      /* handled */
    }
  });
}

function closeQr(skipCancel = false) {
  const wasOpen = !$("qr-modal").classList.contains("hidden");
  // If a payload is already in flight, its stale branch cancels inside that
  // FIFO slot when it returns. Queueing another cancel here would duplicate it
  // and could otherwise land after a newer session has been opened.
  const payloadPending = qrPayloadFlight !== 0 && qrPayloadFlight === pairingReqSeq;
  pairingReqSeq += 1;
  qrOpening = false;
  $("qr-modal").classList.add("hidden");
  clearTimeout(qrTimer);
  clearTimeout(qrPollTimer);
  qrTimer = 0;
  qrPollTimer = 0;
  qrBusy = false;
  qrDoneAt = 0;
  if (wasOpen && skipCancel !== true && !payloadPending) cancelPairingSession();
}

async function copyQrCode() {
  if (!state.qrCode) return;
  try {
    await navigator.clipboard.writeText(state.qrCode);
    notify("success", "已复制配对码");
  } catch {
    notify("error", "复制失败，请手动选择配对码");
  }
}

// While the QR dialog is open, watch pairing progress. A completed stage-1
// network pair marks `pairingDone` immediately so the dialog can close while
// Bluetooth pairing continues in the background; keep the backend session
// alive in that case so the BLE marker and OS pairing can finish.
// `seq` is checked again after every await so a late response from a closed
// dialog can never touch the UI, timers, or a newer pairing session.
async function pollPairingDone(seq = pairingReqSeq) {
  if (!isPairingCurrent(seq)) return;
  let status = null;
  let bt = null;
  try {
    status = await call("get_status", {}, { quiet: true });
  } catch {
    /* core may still be starting; keep polling */
  }
  if (!isPairingCurrent(seq)) return;
  try {
    bt = await call("bluetooth_status", {}, { quiet: true });
  } catch {
    /* bluetooth status is advisory */
  }
  if (!isPairingCurrent(seq)) return;
  const stage = String(bt?.pairingStage || "");
  if (stage && stage !== "waiting_scan") qrBusy = true;
  renderQrStatus(bt);
  const hasTrusted = Number(status?.trusted?.length || 0) > 0;
  if (bt?.pairingDone) {
    clearTimeout(qrTimer);
    qrTimer = 0;
    qrBusy = true;
    // QR pairing has already written app trust during stage 1, so the session
    // can finish normally. The manual-code path only writes trust after the
    // RFCOMM bootstrap; give that attach a grace period before giving up.
    if (hasTrusted) {
      const background = Boolean(bt?.pairingActive);
      closeQr(background);
      const closedSeq = pairingReqSeq;
      await refreshStatus();
      if (pairingReqSeq !== closedSeq) return;
      notify("success", background ? "配对成功，蓝牙连接中" : "配对成功");
      return;
    }
    if (!qrDoneAt) qrDoneAt = Date.now();
    if (Date.now() - qrDoneAt > 30000) {
      closeQr();
      const closedSeq = pairingReqSeq;
      await refreshStatus();
      if (pairingReqSeq !== closedSeq) return;
      notify("error", "配对未完成，请重试");
      return;
    }
    scheduleQrPoll(seq, 500);
    return;
  }
  qrDoneAt = 0;
  scheduleQrPoll(seq, 700);
}

// The dialog only shows the QR, the 6-digit code, and the current pairing
// stage. No Bluetooth-settings instructions or low-level debug output.
function renderQrStatus(bt) {
  const el = $("qr-status");
  if (!el) return;
  const stage = String(bt?.pairingStage || "");
  const hint = String(bt?.pairingHint || "").trim();
  let text = hint;
  if (!text) {
    if (stage === "waiting_scan") text = "等待扫码";
    else if (stage === "exchanging") text = "正在交换信息";
    else if (stage === "bluetooth") text = "请在弹窗确认蓝牙配对";
    else if (bt?.pairingDone) text = "正在建立蓝牙连接…";
    else text = "等待扫码";
  }
  el.textContent = text;
  el.classList.toggle("hidden", !text);
}

function openQr() {
  const modal = $("qr-modal");
  // One open at a time: repeated clicks while the payload is loading (or while
  // the dialog is already visible) must not start another payload or poll.
  if (qrOpening || !modal.classList.contains("hidden")) return Promise.resolve();
  const requestSeq = ++pairingReqSeq;
  qrOpening = true;
  modal.classList.remove("hidden");
  $("qr-image").removeAttribute("src");
  $("qr-code").textContent = "------";
  renderQrStatus(null);
  state.qrPayload = "";
  state.qrCode = "";
  state.qrExpiresAt = 0;
  qrBusy = false;
  qrDoneAt = 0;
  clearTimeout(qrTimer);
  clearTimeout(qrPollTimer);
  qrTimer = 0;
  qrPollTimer = 0;
  return enqueuePairingOp(async () => {
    if (requestSeq !== pairingReqSeq) return;
    if (modal.classList.contains("hidden")) {
      qrOpening = false;
      await call("pairing_cancel", {}, { quiet: true }).catch(() => {});
      return;
    }
    let data = null;
    let failure = null;
    qrPayloadFlight = requestSeq;
    try {
      data = await call("pairing_payload", {}, { quiet: true });
    } catch (error) {
      failure = error;
    } finally {
      if (qrPayloadFlight === requestSeq) qrPayloadFlight = 0;
    }
    if (requestSeq !== pairingReqSeq || modal.classList.contains("hidden")) {
      // The dialog was closed (or reopened) while the payload was loading.
      // Cancel the session this stale payload may have opened, right here in
      // its own FIFO slot, so the cancel lands before any reopen's payload.
      if (requestSeq === pairingReqSeq) qrOpening = false;
      await call("pairing_cancel", {}, { quiet: true }).catch(() => {});
      return;
    }
    if (failure) {
      notify("error", friendlyError(failure, "操作失败，请重试"));
      closeQr();
      return;
    }
    try {
      fillQr(data);
      scheduleQrPoll(requestSeq, 700);
    } catch (error) {
      if (requestSeq === pairingReqSeq) {
        notify("error", friendlyError(error, "操作失败，请重试"));
        closeQr();
      }
      return;
    } finally {
      if (requestSeq === pairingReqSeq) qrOpening = false;
    }
  });
}

function fillQr(data) {
  const requestSeq = pairingReqSeq;
  state.qrPayload = String(data.payload || "");
  state.qrCode = String(data.code || "");
  state.qrExpiresAt = Number(data.expires_at_ms || 0);
  qrBusy = false;
  qrDoneAt = 0;
  $("qr-image").src = data.qr;
  const code = state.qrCode;
  $("qr-code").textContent = code.length === 6 ? `${code.slice(0, 3)} ${code.slice(3)}` : code || "------";

  // Refresh shortly before the code expires; one pending timer at a time.
  clearTimeout(qrTimer);
  qrTimer = 0;
  const expiresAt = state.qrExpiresAt;
  if (expiresAt > 0) {
    const delay = Math.max(1000, expiresAt - Date.now() - 2000);
    qrTimer = setTimeout(() => {
      if (!isPairingCurrent(requestSeq)) return;
      qrTimer = 0;
      if (!qrBusy) refreshQr(requestSeq);
    }, delay);
  }
}

function refreshQr(seq = pairingReqSeq) {
  const requestSeq = seq;
  return enqueuePairingOp(async () => {
    if (!isPairingCurrent(requestSeq)) return;
    try {
      const data = await call("refresh_code", {}, { quiet: true });
      if (isPairingCurrent(requestSeq)) fillQr(data);
    } catch (error) {
      if (isPairingCurrent(requestSeq)) notify("error", friendlyError(error, "操作失败，请重试"));
    }
  });
}

/* ---------------------------- file browser ---------------------------- */

let filePageTimer = null;

const FILE_VIEW_EASE = "cubic-bezier(0.22, 1, 0.36, 1)";

function playFileListAnimation(kind) {
  const list = $("file-list");
  if (!list || !kind || kind === "none" || typeof list.animate !== "function") return;
  let frames;
  if (kind === "forward") {
    frames = [
      { opacity: 0, transform: "translate3d(10px, 0, 0)" },
      { opacity: 1, transform: "translate3d(0, 0, 0)" },
    ];
  } else if (kind === "back") {
    frames = [
      { opacity: 0, transform: "translate3d(-10px, 0, 0)" },
      { opacity: 1, transform: "translate3d(0, 0, 0)" },
    ];
  } else {
    frames = [{ opacity: 0 }, { opacity: 1 }];
  }
  list.animate(frames, {
    duration: kind === "fade" ? 150 : 170,
    easing: FILE_VIEW_EASE,
  });
}

function pathIsAncestor(ancestor, target) {
  const base = String(ancestor || "");
  const full = String(target || "");
  if (!base) return true;
  return full === base || full.startsWith(`${base}/`);
}

function closeFileSearch() {
  state.file.searchOpen = false;
  state.file.searchQuery = "";
  const input = $("file-search-input");
  if (input) {
    input.value = "";
    input.classList.add("hidden");
  }
  $("file-search")?.classList.remove("active");
}

function syncFileTitle() {
  const titleEl = $("file-dir-title");
  if (!titleEl) return;
  const root = state.file.root;
  let title = "全部目录";
  if (root) {
    const parts = state.file.rel ? state.file.rel.split("/").filter(Boolean) : [];
    title = parts.length ? parts[parts.length - 1] : state.file.rootLabel || root;
  }
  titleEl.textContent = title;
  titleEl.title = title;
  const searchOpen = state.file.searchOpen;
  titleEl.classList.toggle("hidden", searchOpen);
  const input = $("file-search-input");
  if (input) input.classList.toggle("hidden", !searchOpen);
  $("file-search")?.classList.toggle("active", searchOpen);
}

function renderFileNotice(title, detail, actionLabel = "", action = null) {
  closeFileSearch();
  closeFileMenu();
  $("breadcrumb").innerHTML = "";
  $("breadcrumb-bar")?.classList.add("hidden");
  const titleEl = $("file-dir-title");
  if (titleEl) {
    titleEl.textContent = title;
    titleEl.title = title;
    titleEl.classList.remove("hidden");
  }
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

// Browsing keeps the system awake only while the file panel is actually being
// used: expanded, loaded, no error, peer online and the window visible. Any
// other state must release the browse hold so transfer anti-sleep can expire.
function browsingActive() {
  return (
    state.file.expanded &&
    state.file.loaded &&
    !state.file.hasError &&
    peerOnline() &&
    !windowHidden &&
    document.visibilityState !== "hidden"
  );
}

function syncBrowsing() {
  call("set_browsing", { active: browsingActive() }, { quiet: true }).catch(() => {});
}

function renderFileOffline() {
  state.requestSeq.roots += 1;
  state.requestSeq.dir += 1;
  clearThumbCache();
  state.file.loaded = false;
  state.file.hasError = false;
  state.file.roots = [];
  state.file.root = "";
  state.file.rootLabel = "";
  state.file.rel = "";
  state.file.entries = [];
  $("file-card").classList.add("offline");
  renderFileNotice("手机待命中", "连接手机后可浏览和传输文件", "重新连接", onStateButton);
  syncBrowsing();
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
  const requestSeq = ++state.requestSeq.roots;
  state.requestSeq.dir += 1;
  if (!peerOnline()) {
    renderFileOffline();
    return;
  }
  try {
    const rawRoots = await call("list_roots", {}, { quiet: true });
    if (requestSeq !== state.requestSeq.roots) return;
    if (!peerOnline()) {
      renderFileOffline();
      return;
    }
    const roots = rawRoots.filter((r) => r.id !== "outbox" && r.id !== "share");
    $("file-card").classList.remove("offline");
    state.file.roots = roots;
    if (!roots.length) {
      state.file.loaded = false;
      state.file.hasError = false;
      $("file-list").innerHTML = `<div class="file-empty">手机端尚未开放目录</div>`;
      syncBrowsing();
      return;
    }
    state.file.root = "";
    state.file.rootLabel = "全部目录";
    state.file.rel = "";
    state.file.entries = [];
    closeFileSearch();
    state.file.loaded = true;
    state.file.hasError = false;
    renderBreadcrumb();
    renderAllRootsView({ animation: "fade" });
    syncBrowsing();
  } catch {
    if (requestSeq !== state.requestSeq.roots) return;
    state.file.hasError = true;
    renderFileNotice("无法读取手机目录", "请确认手机端在线后点击重试", "重试", () => {
      state.file.loaded = false;
      loadRoots();
    });
    syncBrowsing();
  }
}

function renderAllRootsView({ animation = "none" } = {}) {
  const list = $("file-list");
  list.classList.remove("grid");
  closeFileMenu();
  closeFileSearch();
  syncFileTitle();
  $("breadcrumb-bar")?.classList.remove("hidden");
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
  list.scrollTop = 0;
  list.querySelectorAll("[data-open-root]").forEach((el) => {
    el.addEventListener("click", () => {
      const target = roots.find((r) => r.id === el.dataset.openRoot);
      if (!target) return;
      state.file.root = target.id;
      state.file.rootLabel = friendlyRootLabel(target);
      loadDir("", { direction: "forward" });
    });
  });
  playFileListAnimation(animation);
}

async function loadDir(rel, options = {}) {
  const requestSeq = ++state.requestSeq.dir;
  closeFileMenu();
  closeFileSearch();
  if (!peerOnline()) {
    renderFileOffline();
    return;
  }
  if (!state.file.root) {
    state.file.rel = "";
    renderBreadcrumb();
    renderAllRootsView({ animation: "fade" });
    return;
  }
  const requestRoot = state.file.root;
  const previousRel = state.file.rel;
  let direction = options.direction || "";
  if (!direction) {
    if (rel === previousRel) direction = "fade";
    else if (pathIsAncestor(rel, previousRel)) direction = "back";
    else direction = "forward";
  }
  try {
    const entries = await call("list_dir", { root: requestRoot, rel }, { quiet: true });
    if (requestSeq !== state.requestSeq.dir || requestRoot !== state.file.root) return;
    if (!peerOnline()) {
      renderFileOffline();
      return;
    }
    const changedDir = rel !== previousRel;
    state.file.rel = rel;
    state.file.entries = entries;
    state.file.loaded = true;
    state.file.hasError = false;
    renderBreadcrumb();
    renderFileList({ animation: direction, resetScroll: changedDir });
    syncBrowsing();
  } catch {
    if (requestSeq !== state.requestSeq.dir || requestRoot !== state.file.root) return;
    state.file.hasError = true;
    renderFileNotice("无法读取此目录", "连接可能发生切换，请点击重试", "重试", () => {
      if (requestRoot === state.file.root) loadDir(rel);
    });
    syncBrowsing();
  }
}

function guardFileOnline() {
  if (peerOnline()) return true;
  setFileExpanded(true);
  renderFileOffline();
  notify("info", "当前未连接手机，请先确认连接");
  return false;
}

function showFilePage(show) {
  const page = $("file-page");
  const home = $("home-view");
  if (!page || !home) return;
  clearTimeout(filePageTimer);
  if (show) {
    home.classList.add("is-hidden");
    home.setAttribute("aria-hidden", "true");
    page.classList.remove("hidden", "leaving", "open");
    page.setAttribute("aria-hidden", "false");
    page.getBoundingClientRect();
    requestAnimationFrame(() => page.classList.add("open"));
  } else {
    page.classList.remove("open");
    page.classList.add("leaving");
    home.classList.remove("is-hidden");
    home.removeAttribute("aria-hidden");
    filePageTimer = setTimeout(() => {
      page.classList.remove("leaving");
      page.classList.add("hidden");
      page.setAttribute("aria-hidden", "true");
    }, 170);
  }
}

function setFileExpanded(expanded) {
  if (state.file.expanded === expanded) {
    if (expanded) {
      if (!peerOnline()) renderFileOffline();
      else if (!state.file.loaded) loadRoots();
    }
    syncBrowsing();
    return;
  }
  state.file.expanded = expanded;
  showFilePage(expanded);
  if (expanded) {
    $("file-card").classList.add("expanded");
    if (!peerOnline()) renderFileOffline();
    else if (!state.file.loaded) loadRoots();
  } else {
    $("file-card").classList.remove("expanded");
    closeFileMenu();
    closeFileSearch();
  }
  $("file-summary-stack").classList.toggle("expanded", expanded);
  syncBrowsing();
}

function renderBreadcrumb() {
  const crumbs = $("breadcrumb");
  const bar = $("breadcrumb-bar");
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
  syncFileTitle();
  bar?.classList.remove("hidden");
  crumbs.innerHTML = items
    .map(
      (item, index) =>
        `<button data-root="${esc(item.root)}" data-rel="${esc(item.rel)}" class="${index === items.length - 1 ? "current" : ""}" title="${esc(item.label)}">${esc(item.label)}</button>`,
    )
    .join('<span class="sep">&gt;</span>');
  crumbs.querySelectorAll("button").forEach((element) => {
    element.addEventListener("click", () => {
      closeFileMenu();
      const targetRoot = element.dataset.root || "";
      const targetRel = element.dataset.rel || "";
      if (!targetRoot) {
        state.requestSeq.dir += 1;
        state.file.root = "";
        state.file.rootLabel = "全部目录";
        state.file.rel = "";
        closeFileSearch();
        renderBreadcrumb();
        renderAllRootsView({ animation: "back" });
        return;
      }
      const sameRoot = targetRoot === state.file.root;
      let direction = "forward";
      if (sameRoot) {
        if (targetRel === state.file.rel) direction = "fade";
        else if (pathIsAncestor(targetRel, state.file.rel)) direction = "back";
      }
      state.file.root = targetRoot;
      loadDir(targetRel, { direction });
    });
  });
  requestAnimationFrame(() => {
    if (!bar) return;
    const maxScroll = Math.max(0, bar.scrollWidth - bar.clientWidth);
    if (maxScroll <= 0) return;
    bar.scrollTo({ left: maxScroll, behavior: "smooth" });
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

function fileActionKey(root, rel) {
  return JSON.stringify([root, rel]);
}

function syncFileActionButtons(key) {
  const list = $("file-list");
  if (!list) return;
  const busy = fileActionBusy.has(key);
  list.querySelectorAll("[data-action-key]").forEach((button) => {
    if (button.dataset.actionKey === key) button.disabled = busy;
  });
}

let activeFileMenuKey = null;

function closeFileMenu() {
  activeFileMenuKey = null;
  const menu = $("file-menu-popover");
  if (menu) menu.classList.add("hidden");
}

function openFileMenu(button, entry, index) {
  const menu = $("file-menu-popover");
  if (!menu) return;
  const key = fileActionKey(state.file.root, joinRel(entry.name));
  if (activeFileMenuKey === key && !menu.classList.contains("hidden")) {
    closeFileMenu();
    return;
  }
  activeFileMenuKey = key;
  const items = entry.isDir
    ? [
        { act: "open", label: "打开" },
        { act: "delete", label: "删除", danger: true },
      ]
    : [
        { act: "preview", label: "预览" },
        { act: "download", label: "保存到电脑" },
        ...(entry.isImage ? [{ act: "copy", label: "复制原图" }] : []),
        { act: "delete", label: "删除", danger: true },
      ];
  menu.innerHTML = items
    .map(
      (item) =>
        `<button class="card-menu-item ${item.danger ? "danger" : ""}" type="button" data-file-menu-act="${item.act}" data-index="${index}">${esc(item.label)}</button>`,
    )
    .join("");
  menu.querySelectorAll("[data-file-menu-act]").forEach((itemButton) => {
    itemButton.addEventListener("click", (event) => {
      event.stopPropagation();
      const act = itemButton.dataset.fileMenuAct;
      closeFileMenu();
      if (act === "open") loadDir(joinRel(entry.name), { direction: "forward" });
      if (act === "preview") openRemoteFilePreview(entry);
      if (act === "download") downloadRemote(entry);
      if (act === "copy") copyRemoteImage(entry);
      if (act === "delete") deleteRemote(entry);
    });
  });
  menu.classList.remove("hidden");
  const rect = button.getBoundingClientRect();
  const menuW = menu.offsetWidth || 132;
  const menuH = menu.offsetHeight || 40;
  const left = Math.max(10, Math.min(window.innerWidth - menuW - 10, rect.right - menuW));
  const top = Math.min(window.innerHeight - menuH - 10, rect.bottom + 4);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
}

function visibleFileEntries() {
  const query = state.file.searchQuery.trim().toLowerCase();
  if (!query) return state.file.entries;
  return state.file.entries.filter((entry) => String(entry.name || "").toLowerCase().includes(query));
}

function renderFileList({ animation = "none", resetScroll = false } = {}) {
  const list = $("file-list");
  closeFileMenu();
  list.classList.toggle("grid", state.file.view === "grid");
  syncFileTitle();
  if (resetScroll) list.scrollTop = 0;
  if (!state.file.entries.length) {
    list.innerHTML = `<div class="file-empty">这个目录是空的</div>`;
    playFileListAnimation(animation);
    return;
  }
  const query = state.file.searchQuery.trim();
  const visible = visibleFileEntries();
  if (!visible.length) {
    list.innerHTML = `<div class="file-empty">没有找到匹配“${esc(query)}”的文件</div>`;
    playFileListAnimation(animation);
    return;
  }
  if (state.file.view === "grid") {
    list.innerHTML = visible
      .map((entry, index) => {
        const actionKey = fileActionKey(state.file.root, joinRel(entry.name));
        const actionDisabled = fileActionBusy.has(actionKey) ? " disabled" : "";
        return `
        <div class="file-tile${entry.isDir ? " is-dir" : ""}" data-index="${index}" data-name="${esc(entry.name)}">
          ${
            entry.isImage && !entry.isDir
              ? `<div class="file-thumb" data-thumb><span>…</span></div>`
              : `<div class="file-thumb">${fileIcon(entry)}</div>`
          }
          <button class="file-more-btn file-tile-more" type="button" data-file-menu data-index="${index}" data-action-key="${esc(actionKey)}"${actionDisabled} title="更多" aria-label="更多">${ICON.more}</button>
          <div class="file-tile-name" title="${esc(entry.name)}">${esc(entry.name)}</div>
        </div>`;
      })
      .join("");
  } else {
    list.innerHTML = visible
      .map((entry, index) => {
        const actionKey = fileActionKey(state.file.root, joinRel(entry.name));
        const actionDisabled = fileActionBusy.has(actionKey) ? " disabled" : "";
        return `
        <div class="file-row${entry.isDir ? " is-dir" : ""}" data-index="${index}">
          <div class="file-row-icon" data-thumb>${fileIcon(entry)}</div>
          <div class="file-row-main">
            <div class="file-row-name" title="${esc(entry.name)}">${esc(entry.name)}</div>
            <div class="file-row-meta">${entry.isDir ? "文件夹" : formatSize(entry.size)} · ${formatTime(entry.modifiedMs)}</div>
          </div>
          <button class="file-more-btn" type="button" data-file-menu data-index="${index}" data-action-key="${esc(actionKey)}"${actionDisabled} title="更多" aria-label="更多">${ICON.more}</button>
        </div>`;
      })
      .join("");
  }

  list.querySelectorAll(".file-tile").forEach((tile) => {
    const entry = visible[Number(tile.dataset.index)];
    if (!entry) return;
    if (entry.isImage && !entry.isDir) {
      const thumb = tile.querySelector("[data-thumb]");
      if (thumb) loadThumb(entry, thumb);
    }
    tile.addEventListener("click", (event) => {
      if (event.target.closest("[data-file-menu]")) return;
      closeFileMenu();
      if (entry.isDir) loadDir(joinRel(entry.name), { direction: "forward" });
      else openRemoteFilePreview(entry);
    });
  });

  list.querySelectorAll(".file-row").forEach((row) => {
    const entry = visible[Number(row.dataset.index)];
    if (!entry) return;
    if (entry.isImage && !entry.isDir) {
      const icon = row.querySelector("[data-thumb]");
      if (icon) loadThumb(entry, icon);
    }
    row.addEventListener("click", (event) => {
      if (event.target.closest("[data-file-menu]")) return;
      closeFileMenu();
      if (entry.isDir) loadDir(joinRel(entry.name), { direction: "forward" });
      else openRemoteFilePreview(entry);
    });
  });

  list.querySelectorAll("[data-file-menu]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      const entry = visible[Number(button.dataset.index)];
      if (!entry) return;
      openFileMenu(button, entry, Number(button.dataset.index));
    });
  });
  playFileListAnimation(animation);
}

function joinRel(name) {
  return state.file.rel ? `${state.file.rel}/${name}` : name;
}

function clearThumbCache() {
  thumbCacheGeneration += 1;
  state.thumbCache.clear();
}

function cacheThumb(key, dataUrl) {
  if (state.thumbCache.has(key)) state.thumbCache.delete(key);
  state.thumbCache.set(key, dataUrl);
  while (state.thumbCache.size > THUMB_CACHE_LIMIT) {
    const oldest = state.thumbCache.keys().next().value;
    state.thumbCache.delete(oldest);
  }
}

async function loadThumb(entry, container) {
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const key = `${root}:${rel}`;
  if (state.thumbCache.has(key)) {
    const cached = state.thumbCache.get(key);
    cacheThumb(key, cached);
    container.innerHTML = `<img alt="" src="${cached}" />`;
    return;
  }
  const generation = thumbCacheGeneration;
  const stillCurrent = () =>
    generation === thumbCacheGeneration &&
    peerOnline() &&
    state.file.root === root &&
    joinRel(entry.name) === rel &&
    container.isConnected === true;
  try {
    const dataUrl = await call("thumbnail", { root, rel });
    if (!stillCurrent()) return;
    cacheThumb(key, dataUrl);
    container.innerHTML = `<img alt="" src="${dataUrl}" />`;
  } catch {
    if (stillCurrent()) container.innerHTML = fileIcon(entry);
  }
}

async function copyRemoteImage(entry) {
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const key = fileActionKey(root, rel);
  if (fileActionBusy.has(key)) return;
  fileActionBusy.add(key);
  syncFileActionButtons(key);
  try {
    const path = await call("copy_remote_image", { root, rel });
    notify("success", `原图已复制到剪贴板：${basename(path)}`);
  } catch {
    /* handled */
  } finally {
    fileActionBusy.delete(key);
    syncFileActionButtons(key);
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

async function downloadRemote(entry, target = null) {
  const root = target?.root ?? state.file.root;
  const rel = target?.rel ?? joinRel(entry.name);
  const name = target?.name ?? entry.name;
  const key = fileActionKey(root, rel);
  if (fileActionBusy.has(key)) return;
  fileActionBusy.add(key);
  syncFileActionButtons(key);
  try {
    await call("download", { root, rel }, { quiet: true });
    notify("success", `已接收 ${name}，点击查看传输记录`, () => openTransferHistory("receive"));
  } catch (err) {
    setWfdModal(false);
    const raw = String(err?.message || err || "");
    if (raw.includes("operation cancelled") || raw.includes("已取消")) {
      return;
    }
    if (raw.includes("WFD_ZERO_TRAFFIC_TIMEOUT") || raw.includes("WFD_UNSUPPORTED")) {
      const reason = extractWfdReason(raw);
      const ok = await zeroTrafficDialog({
        title: "无法零流量下载",
        reason: `${reason}\n\n是否改用中继下载「${name}」？`,
        diagnostic: raw,
        confirmLabel: "改用中继下载",
      });
      if (!ok) return;
      try {
        await call("download_over_relay", { root, rel });
        notify("success", `已通过中继接收 ${name}，点击查看传输记录`, () => openTransferHistory("receive"));
      } catch {
        /* handled */
      }
      return;
    }
    notify("error", friendlyError(raw, "下载失败，请重试"));
  } finally {
    fileActionBusy.delete(key);
    syncFileActionButtons(key);
  }
}

function showNextConfirm() {
  if (confirmActive) return;
  const next = confirmQueue.shift();
  if (!next) return;
  confirmActive = next;
  $("confirm-title").textContent = next.title;
  $("confirm-text").textContent = next.text;
  $("confirm-ok").textContent = next.okLabel;
  $("confirm-modal").classList.remove("hidden");
  $("confirm-cancel").focus();
}

function finishConfirm(result) {
  if (!confirmActive) return;
  const { resolve } = confirmActive;
  confirmActive = null;
  $("confirm-modal").classList.add("hidden");
  resolve(result);
  if (confirmQueue.length) {
    confirmGuardUntil = Date.now() + CONFIRM_CLICK_GUARD_MS;
    showNextConfirm();
  } else {
    confirmGuardUntil = 0;
  }
}

function handleConfirmClick(result, event) {
  if (event && event.detail > 1) return;
  if (Date.now() < confirmGuardUntil) {
    event?.preventDefault?.();
    return;
  }
  finishConfirm(result);
}

function confirmDialog(title, text, okLabel = "确定") {
  return new Promise((resolve) => {
    confirmQueue.push({ title, text, okLabel, resolve });
    showNextConfirm();
  });
}

/** Centered light two-choice dialog for zero-traffic refusals; never touches file browser state. */
function zeroTrafficDialog({ title = "无法零流量发送", reason, diagnostic = "", confirmLabel = "改用中继发送" }) {
  return new Promise((resolve) => {
    const modal = $("zero-traffic-modal");
    const details = $("zero-traffic-details");
    const toggle = $("zero-traffic-details-toggle");
    if (!modal || !details || !toggle) {
      resolve(false);
      return;
    }
    if (zeroTrafficActive) {
      const previous = zeroTrafficActive;
      zeroTrafficActive = null;
      previous.resolve(false);
    }
    $("zero-traffic-title").textContent = title;
    $("zero-traffic-reason").textContent = reason || "跨网直连未就绪，已暂停本次传输以避免消耗移动数据";
    const rawDetails = String(diagnostic || "").trim();
    details.textContent = rawDetails;
    details.classList.add("hidden");
    toggle.classList.toggle("hidden", !rawDetails);
    toggle.setAttribute("aria-expanded", "false");
    toggle.textContent = "查看技术详情";
    $("zero-traffic-confirm").textContent = confirmLabel;
    $("zero-traffic-cancel").textContent = "取消";
    modal.classList.remove("hidden");
    const active = { resolve };
    zeroTrafficActive = active;
    const finish = (ok) => {
      if (zeroTrafficActive !== active) return;
      zeroTrafficActive = null;
      modal.classList.add("hidden");
      resolve(ok);
    };
    $("zero-traffic-cancel").onclick = () => finish(false);
    $("zero-traffic-confirm").onclick = () => finish(true);
    toggle.onclick = () => {
      const open = !details.classList.toggle("hidden");
      toggle.setAttribute("aria-expanded", open ? "true" : "false");
      toggle.textContent = open ? "收起技术详情" : "查看技术详情";
    };
    modal.onclick = (event) => {
      if (event.target === modal) finish(false);
    };
    $("zero-traffic-cancel").focus();
  });
}

async function deleteRemote(entry) {
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const name = entry.name;
  const key = fileActionKey(root, rel);
  if (fileActionBusy.has(key)) return;
  fileActionBusy.add(key);
  syncFileActionButtons(key);
  try {
    const ok = await confirmDialog("删除手机上的文件", `确定删除“${name}”吗？此操作不可恢复。`);
    if (!ok) return;
    await call("delete_remote", { root, rel });
    notify("success", "已删除");
    if (state.file.root === root) loadDir(state.file.rel);
  } catch {
    /* handled */
  } finally {
    fileActionBusy.delete(key);
    syncFileActionButtons(key);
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
    const outcome = await call("upload_paths", { paths, mode: "auto" }, { quiet: true });
    await handleUploadOutcome(outcome);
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
async function handleUploadOutcome(outcome) {
  setWfdModal(false);
  const sent = Number(outcome?.sent || 0);
  const blocked = Array.isArray(outcome?.blocked) ? outcome.blocked : [];
  if (sent > 0) {
    notify("success", `已发送 ${sent} 个文件，点击查看传输记录`, () => openTransferHistory("send"));
  }
  if (!blocked.length) return;
  const first = blocked[0];
  const reason = extractWfdReason(first.reason);
  const countHint = blocked.length > 1 ? `（共 ${blocked.length} 个文件）` : "";
  const diagnostic = blocked
    .map((item) => `${item.name || "文件"}: ${String(item.reason || "").trim()}`)
    .join("\n");
  const ok = await zeroTrafficDialog({
    title: "无法零流量发送",
    reason: `${reason || "跨网直连未就绪，已暂停本次发送以避免消耗移动数据"}${countHint}\n\n是否改用中继发送？`,
    diagnostic: diagnostic || String(first.reason || "").trim(),
    confirmLabel: "改用中继发送",
  });
  if (!ok) return;
  if (relayRetryBusy) return;
  relayRetryBusy = true;
  const items = blocked.map((item) => ({
    name: item.name,
    sourcePath: item.sourcePath || "",
  }));
  try {
    for (const item of items) {
      await call("send_file_over_relay", {
        name: item.name,
        sourcePath: item.sourcePath || null,
      }, { quiet: true });
    }
    notify("success", "已改用中继发送，点击查看传输记录", () => openTransferHistory("send"));
  } catch {
    notify("error", "中继发送失败，请重试");
  } finally {
    relayRetryBusy = false;
  }
}

async function sendUploadPaths(paths) {
  const list = (Array.isArray(paths) ? paths : []).filter((path) => typeof path === "string" && path.trim());
  if (!list.length) return;
  if (!peerOnline()) {
    setFileExpanded(true);
    renderFileOffline();
    return;
  }
  if (state.file.uploading) {
    notify("info", "正在上传文件，请稍候");
    return;
  }
  state.file.uploading = true;
  try {
    const outcome = await call("upload_paths", { paths: list, mode: "auto" }, { quiet: true });
    await handleUploadOutcome(outcome);
  } catch (err) {
    setWfdModal(false);
    const raw = String(err?.message || err || "");
    if (raw.includes("已取消") || raw.includes("operation cancelled")) return;
    setFileExpanded(true);
    renderFileNotice("发送失败", "请确认手机在线后重试", "重试", () => sendUploadPaths(list));
  } finally {
    state.file.uploading = false;
  }
}

/* --------------------------- previews & viewer --------------------------- */

const TEXT_EXT_SET = new Set([
  "txt", "md", "markdown", "json", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf",
  "log", "csv", "tsv", "js", "mjs", "cjs", "ts", "tsx", "jsx", "html", "htm", "css",
  "scss", "less", "java", "kt", "kts", "gradle", "c", "h", "cpp", "hpp", "cc", "cs",
  "go", "rs", "py", "rb", "php", "sh", "bash", "zsh", "bat", "cmd", "ps1", "sql",
  "properties", "env", "vue", "svelte", "dart", "swift",
]);
const IMAGE_EXT_SET = new Set(["jpg", "jpeg", "png", "webp", "gif", "bmp"]);

function isPreviewableTextName(name) {
  return TEXT_EXT_SET.has(extensionOf(name));
}

function isPreviewableImageName(name) {
  return IMAGE_EXT_SET.has(extensionOf(name));
}

function previewErrorText(err, fallback) {
  const raw = String(err?.message || err || "");
  if (raw.toLowerCase().includes("no active peer session")) return "文件通道尚未就绪，请稍后重试";
  return friendlyError(raw, fallback);
}

function previewLoadingHtml(message) {
  return `<div class="preview-state"><span class="preview-spinner" aria-hidden="true"></span><span>${esc(message)}</span></div>`;
}

function previewErrorHtml(message) {
  return `<div class="preview-state error">
    <span class="preview-error-icon">${ICON.file}</span>
    <span class="preview-error-text">${esc(message)}</span>
    <button class="preview-pill-btn" data-preview-act="retry" type="button">${ICON.reset}<span>重试</span></button>
  </div>`;
}

function fileTypeInfo(name) {
  const ext = extensionOf(name);
  if (ext === "pdf") return { icon: ICON.pdf, tone: "pdf" };
  if (["mp3", "wav", "flac", "aac", "m4a", "ogg"].includes(ext)) return { icon: ICON.audio, tone: "audio" };
  if (["mp4", "mov", "mkv", "avi", "webm", "flv", "m4v"].includes(ext)) return { icon: ICON.video, tone: "video" };
  if (["doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "wps"].includes(ext)) return { icon: ICON.doc, tone: "doc" };
  if (["zip", "rar", "7z", "tar", "gz", "bz2", "xz"].includes(ext)) return { icon: ICON.archive, tone: "archive" };
  if (["apk", "apks", "xapk"].includes(ext)) return { icon: ICON.apk, tone: "apk" };
  return { icon: ICON.file, tone: "default" };
}

function fileDetailHtml({ name, size, modifiedMs, location }) {
  const info = fileTypeInfo(name);
  return `<div class="file-detail-card">
      <div class="file-detail-icon tone-${info.tone}">${info.icon}</div>
      <div class="file-detail-name">${esc(name)}</div>
    </div>
    <div class="file-detail-rows">
      <div class="file-detail-row"><span>大小</span><strong>${esc(formatSize(size))}</strong></div>
      <div class="file-detail-row"><span>修改时间</span><strong>${esc(formatDateTime(modifiedMs))}</strong></div>
      <div class="file-detail-row"><span>所在路径</span><strong class="file-detail-path">${esc(location || "")}</strong></div>
    </div>`;
}

function remoteLocationLabel(entry) {
  const parts = [state.file.rootLabel || "全部目录"];
  if (state.file.rel) parts.push(...state.file.rel.split("/").filter(Boolean));
  parts.push(entry.name);
  return parts.join(" / ");
}

const filePreviewState = {
  token: 0,
  kind: "",
  text: "",
  truncated: false,
  mono: false,
  wrap: true,
  truncatedNote: "",
  localPath: "",
  onPrimary: null,
  onHeadAction: null,
  retry: null,
  closeTimer: 0,
};

function openPreviewShell({
  title,
  subtitle = "",
  bodyHtml = "",
  primaryLabel = "保存到电脑",
  onPrimary = null,
  headActionsHtml = "",
  onHeadAction = null,
  bottomVisible = true,
  kind = "",
}) {
  clearTimeout(filePreviewState.closeTimer);
  filePreviewState.token += 1;
  filePreviewState.kind = kind;
  filePreviewState.retry = null;
  filePreviewState.onPrimary = onPrimary;
  filePreviewState.onHeadAction = onHeadAction;
  $("preview-title").textContent = title || "";
  $("preview-subtitle").textContent = subtitle || "";
  $("preview-head-actions").innerHTML = headActionsHtml || "";
  const body = $("preview-body");
  body.innerHTML = bodyHtml || "";
  body.scrollTop = 0;
  const bottom = $("preview-bottom");
  bottom.classList.toggle("hidden", !bottomVisible);
  const primary = $("preview-primary");
  primary.textContent = primaryLabel;
  primary.disabled = false;
  primary.onclick = (event) => {
    event.stopPropagation();
    filePreviewState.onPrimary?.();
  };
  const modal = $("file-preview-modal");
  modal.classList.remove("hidden", "closing", "open");
  modal.setAttribute("aria-hidden", "false");
  modal.getBoundingClientRect();
  requestAnimationFrame(() => modal.classList.add("open"));
  return filePreviewState.token;
}

function showPreviewError(message, retry) {
  filePreviewState.retry = retry || null;
  $("preview-body").innerHTML = previewErrorHtml(message);
  $("preview-body").scrollTop = 0;
}

function closeFilePreview() {
  const modal = $("file-preview-modal");
  if (!modal || modal.classList.contains("hidden")) return;
  filePreviewState.token += 1;
  filePreviewState.kind = "";
  filePreviewState.retry = null;
  modal.classList.remove("open");
  modal.classList.add("closing");
  clearTimeout(filePreviewState.closeTimer);
  filePreviewState.closeTimer = setTimeout(() => {
    modal.classList.add("hidden");
    modal.classList.remove("closing");
    modal.setAttribute("aria-hidden", "true");
    $("preview-body").innerHTML = "";
    $("preview-head-actions").innerHTML = "";
    $("preview-title").textContent = "";
    $("preview-subtitle").textContent = "";
    filePreviewState.kind = "";
    filePreviewState.onPrimary = null;
    filePreviewState.onHeadAction = null;
    filePreviewState.retry = null;
  }, 190);
}

function previewTextHtml(text, truncated, mono, wrap, truncatedNote) {
  const content = text.length ? text : "（文件内容为空）";
  return `<div class="preview-text-toolbar">
      <button class="preview-toggle-chip ${mono ? "active" : ""}" data-preview-toggle="mono" type="button">等宽字体 · ${mono ? "开" : "关"}</button>
      <button class="preview-toggle-chip ${wrap ? "active" : ""}" data-preview-toggle="wrap" type="button">自动换行 · ${wrap ? "开" : "关"}</button>
      <span class="preview-toolbar-spacer"></span>
      <button class="preview-toggle-chip" data-preview-act="copy-text" type="button">复制全文</button>
    </div>
    <div class="preview-text-card ${wrap ? "wrap" : "nowrap"} ${mono ? "mono" : ""}"><pre class="preview-text-content">${esc(content)}</pre></div>
    ${
      truncated
        ? `<div class="preview-truncated-note">${esc(truncatedNote || "仅预览前段内容，保存到电脑可查看完整文件")}</div>`
        : ""
    }`;
}

function renderPreviewTextBody() {
  const body = $("preview-body");
  const scrollTop = body.scrollTop;
  body.innerHTML = previewTextHtml(
    filePreviewState.text,
    filePreviewState.truncated,
    filePreviewState.mono,
    filePreviewState.wrap,
    filePreviewState.truncatedNote,
  );
  body.scrollTop = scrollTop;
}

function openRemoteTextPreview(entry) {
  // 快照打开时的目标目录，后续保存不读取可能已被切换/重连污染的 state.file。
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const target = { root, rel, name: entry.name };
  const load = async () => {
    filePreviewState.text = "";
    filePreviewState.truncated = false;
    filePreviewState.mono = false;
    filePreviewState.wrap = true;
    filePreviewState.truncatedNote = "仅预览前段内容，保存到电脑可查看完整文件";
    const token = openPreviewShell({
      kind: "remote-text",
      title: entry.name,
      subtitle: `文本预览 · ${formatSize(entry.size)}`,
      bodyHtml: previewLoadingHtml("正在读取文本预览…"),
      primaryLabel: "保存到电脑",
      onPrimary: () => {
        closeFilePreview();
        downloadRemote(entry, target);
      },
    });
    try {
      const result = await call("read_remote_text_preview", { root, rel }, { quiet: true });
      if (token !== filePreviewState.token || filePreviewState.kind !== "remote-text") return;
      filePreviewState.text = String(result.text || "");
      filePreviewState.truncated = Boolean(result.truncated);
      $("preview-subtitle").textContent = `文本预览 · ${formatSize(Number(result.totalSize || entry.size || 0))}`;
      renderPreviewTextBody();
    } catch (err) {
      if (token !== filePreviewState.token || filePreviewState.kind !== "remote-text") return;
      showPreviewError(previewErrorText(err, "无法读取文本预览"), load);
    }
  };
  load();
}

function openRemoteFileDetail(entry) {
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const target = { root, rel, name: entry.name };
  const location = remoteLocationLabel(entry);
  openPreviewShell({
    kind: "remote-detail",
    title: "文件详情",
    subtitle: "",
    bodyHtml: fileDetailHtml({
      name: entry.name,
      size: entry.size,
      modifiedMs: entry.modifiedMs,
      location,
    }),
    primaryLabel: "保存到电脑",
    onPrimary: () => {
      closeFilePreview();
      downloadRemote(entry, target);
    },
  });
}

function openRemoteFilePreview(entry) {
  if (!entry || entry.isDir) return;
  closeFileMenu();
  closeCardMenu();
  if (isPreviewableImageName(entry.name)) {
    openRemoteImageFileViewer(entry);
    return;
  }
  if (isPreviewableTextName(entry.name)) {
    openRemoteTextPreview(entry);
    return;
  }
  openRemoteFileDetail(entry);
}

/* ---- full-screen light image viewer (zoom, pan, reset, save) ---- */

const viewerState = {
  mode: "",
  token: 0,
  imageAttempt: 0,
  scale: 1,
  panX: 0,
  panY: 0,
  dragging: false,
  pointerId: null,
  moved: false,
  startX: 0,
  startY: 0,
  originPanX: 0,
  originPanY: 0,
  closeTimer: 0,
  afterClose: null,
  onAction: null,
  onHeadAction: null,
};

function applyViewerTransform(animate = false) {
  const img = $("viewer-image");
  if (!img) return;
  img.classList.toggle("animate", Boolean(animate) && !viewerState.dragging);
  img.style.transform = `translate3d(${viewerState.panX}px, ${viewerState.panY}px, 0) scale(${viewerState.scale})`;
}

function resetViewerTransform(animate = false) {
  viewerState.scale = 1;
  viewerState.panX = 0;
  viewerState.panY = 0;
  applyViewerTransform(animate);
}

function clampViewerPan() {
  if (viewerState.scale <= 1.001) {
    viewerState.panX = 0;
    viewerState.panY = 0;
    return;
  }
  const stage = $("viewer-stage");
  if (!stage) return;
  const maxX = (stage.clientWidth * (viewerState.scale - 1)) / 2;
  const maxY = (stage.clientHeight * (viewerState.scale - 1)) / 2;
  viewerState.panX = Math.max(-maxX, Math.min(maxX, viewerState.panX));
  viewerState.panY = Math.max(-maxY, Math.min(maxY, viewerState.panY));
}

function setViewerScale(nextScale, clientX, clientY) {
  const stage = $("viewer-stage");
  if (!stage) return;
  const old = viewerState.scale;
  const scale = Math.max(1, Math.min(6, nextScale));
  if (Math.abs(scale - old) < 0.001) return;
  const rect = stage.getBoundingClientRect();
  const cx = (clientX ?? rect.left + rect.width / 2) - (rect.left + rect.width / 2);
  const cy = (clientY ?? rect.top + rect.height / 2) - (rect.top + rect.height / 2);
  const ratio = scale / old;
  viewerState.panX = cx - (cx - viewerState.panX) * ratio;
  viewerState.panY = cy - (cy - viewerState.panY) * ratio;
  viewerState.scale = scale;
  clampViewerPan();
  applyViewerTransform(false);
}

function openViewerShell({
  mode,
  title,
  subtitle = "",
  loadingText = "",
  actionsHtml = "",
  headActionsHtml = "",
  primaryLabel = "",
  onPrimary = null,
  onAction = null,
  onHeadAction = null,
}) {
  clearTimeout(viewerState.closeTimer);
  viewerState.token += 1;
  viewerState.mode = mode || "";
  viewerState.onAction = onAction;
  viewerState.onHeadAction = onHeadAction;
  viewerState.dragging = false;
  viewerState.pointerId = null;
  viewerState.moved = false;
  viewerState.imageAttempt = 0;
  resetViewerTransform(false);
  $("viewer-title").textContent = title || "图片预览";
  $("viewer-subtitle").textContent = subtitle || "";
  $("viewer-head-actions").innerHTML = headActionsHtml || "";
  const actions = $("viewer-actions");
  actions.innerHTML = actionsHtml || "";
  actions.classList.toggle("hidden", !actionsHtml);
  $("viewer-bottom").classList.toggle("single", !actionsHtml);
  const primary = $("viewer-primary");
  if (primaryLabel) {
    primary.textContent = primaryLabel;
    primary.classList.remove("hidden");
    primary.onclick = (event) => {
      event.stopPropagation();
      onPrimary?.();
    };
  } else {
    primary.classList.add("hidden");
    primary.onclick = null;
  }
  const img = $("viewer-image");
  img.onload = null;
  img.onerror = null;
  img.removeAttribute("src");
  img.classList.add("hidden");
  img.classList.remove("dragging", "animate");
  img.style.transform = "";
  const loading = $("viewer-loading");
  const loadingTextEl = loading?.querySelector(".preview-loading-text");
  if (loadingTextEl) loadingTextEl.textContent = loadingText || "正在加载图片…";
  loading?.classList.toggle("hidden", !loadingText);
  const error = $("viewer-error");
  error.classList.add("hidden");
  error.innerHTML = "";
  const modal = $("image-viewer-modal");
  modal.classList.remove("hidden", "closing", "open");
  modal.setAttribute("aria-hidden", "false");
  modal.getBoundingClientRect();
  requestAnimationFrame(() => modal.classList.add("open"));
  return viewerState.token;
}

function showViewerError(message, retry) {
  const loading = $("viewer-loading");
  const error = $("viewer-error");
  const img = $("viewer-image");
  img.onload = null;
  img.onerror = null;
  loading?.classList.add("hidden");
  img.classList.add("hidden");
  error.innerHTML = `<span class="preview-error-icon">${ICON.image}</span>
    <span class="preview-error-text">${esc(message)}</span>
    ${
      typeof retry === "function"
        ? `<button class="preview-pill-btn" data-viewer-error-retry type="button">${ICON.reset}<span>重试</span></button>`
        : ""
    }`;
  if (typeof retry === "function") {
    error.querySelector("[data-viewer-error-retry]")?.addEventListener("click", (event) => {
      event.stopPropagation();
      retry();
    });
  }
  error.classList.remove("hidden");
}

/**
 * 加载详情页图片：加载完成前只显示浅色加载占位，<img> 保持隐藏；
 * 失败时自动调用 onError 静默切换下一候选，绝不直接抛错打断兜底链。
 */
function setViewerImage(src, { onLoad = null, onError = null } = {}) {
  const img = $("viewer-image");
  const loading = $("viewer-loading");
  const error = $("viewer-error");
  if (!src) {
    onError?.();
    return;
  }
  const attempt = (viewerState.imageAttempt || 0) + 1;
  viewerState.imageAttempt = attempt;
  error.classList.add("hidden");
  error.innerHTML = "";
  loading?.classList.remove("hidden");
  img.onload = null;
  img.onerror = null;
  img.classList.add("hidden");
  img.classList.remove("dragging", "animate");
  img.style.transform = "";
  img.onload = () => {
    if (viewerState.imageAttempt !== attempt) return;
    loading?.classList.add("hidden");
    viewerState.scale = 1;
    viewerState.panX = 0;
    viewerState.panY = 0;
    img.classList.remove("animate");
    img.classList.remove("hidden");
    onLoad?.(img);
  };
  img.onerror = () => {
    if (viewerState.imageAttempt !== attempt) return;
    img.onload = null;
    img.onerror = null;
    img.classList.add("hidden");
    if (typeof onError === "function") {
      onError();
    } else {
      showViewerError("无法加载图片", null);
    }
  };
  img.src = src;
}

function closeViewer() {
  const modal = $("image-viewer-modal");
  if (!modal || modal.classList.contains("hidden")) return;
  viewerState.token += 1;
  viewerState.mode = "";
  viewerState.dragging = false;
  viewerState.pointerId = null;
  modal.classList.remove("open");
  modal.classList.add("closing");
  clearTimeout(viewerState.closeTimer);
  viewerState.closeTimer = setTimeout(() => {
    modal.classList.add("hidden");
    modal.classList.remove("closing");
    modal.setAttribute("aria-hidden", "true");
    const img = $("viewer-image");
    img.onload = null;
    img.onerror = null;
    img.removeAttribute("src");
    img.classList.add("hidden");
    img.style.transform = "";
    $("viewer-actions").innerHTML = "";
    $("viewer-head-actions").innerHTML = "";
    viewerState.mode = "";
    viewerState.scale = 1;
    viewerState.panX = 0;
    viewerState.panY = 0;
    viewerState.dragging = false;
    viewerState.pointerId = null;
    viewerState.onAction = null;
    viewerState.onHeadAction = null;
    const after = viewerState.afterClose;
    viewerState.afterClose = null;
    after?.();
  }, 190);
}

/* ---- remote / local image preview intents ---- */

const REMOTE_IMAGE_AUTO_RETRIES = 2;

function openRemoteImageFileViewer(entry) {
  const root = state.file.root;
  const rel = joinRel(entry.name);
  const target = { root, rel, name: entry.name };
  let autoRetries = 0;
  const load = async () => {
    const token = openViewerShell({
      mode: "remote-image",
      title: entry.name,
      subtitle: `图片预览 · ${formatSize(entry.size)}`,
      loadingText: "正在加载图片预览…",
      actionsHtml: "",
      primaryLabel: "保存原图",
      onPrimary: () => {
        closeViewer();
        downloadRemote(entry, target);
      },
    });
    const stillCurrent = () => token === viewerState.token && viewerState.mode === "remote-image";
    try {
      const preview = await call("read_remote_image_preview", { root, rel }, { quiet: true });
      if (!stillCurrent()) return;
      setViewerImage(preview.dataUrl, {
        onLoad: () => {
          const dims = preview.width > 0 && preview.height > 0 ? `${preview.width} × ${preview.height} · ` : "";
          $("viewer-subtitle").textContent = `${dims}${formatSize(entry.size)}`;
        },
        onError: () => {
          if (!stillCurrent()) return;
          if (autoRetries < REMOTE_IMAGE_AUTO_RETRIES) {
            autoRetries += 1;
            load();
            return;
          }
          showViewerError("图片预览加载失败，请检查连接后重试", () => {
            autoRetries = 0;
            load();
          });
        },
      });
    } catch (err) {
      if (!stillCurrent()) return;
      showViewerError(previewErrorText(err, "无法加载图片预览"), () => {
        autoRetries = 0;
        load();
      });
    }
  };
  load();
}

function openLocalImageViewer(preview) {
  const filePath = preview.path;
  const candidates = [];
  const add = (type, value) => {
    if (!value || candidates.some((candidate) => candidate.type === type && candidate.value === value)) return;
    candidates.push({ type, value });
  };
  add("asset", assetFileSrc(preview.imagePath));
  add("custom", cacheFileSrc(preview.imageFile));
  add("data", preview.imageFile);
  if (!candidates.length) {
    notify("error", "无法加载本地图片预览");
    return;
  }
  const startIndex = Math.max(0, candidates.findIndex((candidate) => candidate.type !== "data"));
  const shell = () => {
    const dims = preview.width && preview.height ? `${preview.width} × ${preview.height} · ` : "";
    openViewerShell({
      mode: "local-image",
      title: preview.name,
      subtitle: `图片预览 · ${dims}${formatSize(preview.size)}`,
      loadingText: "正在加载图片…",
      actionsHtml: "",
      headActionsHtml: `<button class="preview-circle-btn" data-viewer-head="reveal" type="button" title="在资源管理器中定位" aria-label="在资源管理器中定位">${ICON.folder}</button>`,
      primaryLabel: "用系统应用打开",
      onPrimary: () => {
        closeViewer();
        call("open_path", { path: filePath }).catch(() => {});
      },
      onHeadAction: (act) => {
        if (act === "reveal") call("reveal_path", { path: filePath }).catch(() => {});
      },
    });
    return viewerState.token;
  };
  const load = (token) => {
    const tryCandidate = async (index) => {
      if (token !== viewerState.token || viewerState.mode !== "local-image") return;
      if (index >= candidates.length) {
        showViewerError("图片缓存已失效", () => openLocalImageViewer(preview));
        return;
      }
      const candidate = candidates[index];
      if (candidate.type === "data") {
        try {
          const dataUrl = await call("read_cached_image_data_url", { name: candidate.value }, { quiet: true });
          if (token !== viewerState.token || viewerState.mode !== "local-image") return;
          if (dataUrl) {
            setViewerImage(dataUrl, { onError: () => tryCandidate(index + 1) });
            return;
          }
        } catch {
          /* try next candidate */
        }
        tryCandidate(index + 1);
        return;
      }
      setViewerImage(candidate.value, { onError: () => tryCandidate(index + 1) });
    };
    tryCandidate(startIndex);
  };
  load(shell());
}

function openLocalFilePreview(item) {
  if (!item?.path) {
    notify("info", "未记录本地文件路径");
    return;
  }
  const filePath = item.path;
  const token = openPreviewShell({
    kind: "local-loading",
    title: item.name || basename(filePath),
    subtitle: "本地文件",
    bodyHtml: previewLoadingHtml("正在读取文件…"),
    primaryLabel: "用系统应用打开",
    onPrimary: () => {
      closeFilePreview();
      call("open_path", { path: filePath }).catch(() => {});
    },
  });
  filePreviewState.localPath = filePath;
  call("local_file_preview", { path: filePath }, { quiet: true })
    .then((preview) => {
      if (token !== filePreviewState.token) return;
      if (!preview.exists) {
        filePreviewState.kind = "local-missing";
        filePreviewState.retry = null;
        $("preview-title").textContent = preview.name || item.name || "文件预览";
        $("preview-subtitle").textContent = "文件已不存在";
        $("preview-head-actions").innerHTML = "";
        $("preview-body").innerHTML = `<div class="preview-state missing">
          <span class="file-detail-icon tone-default">${ICON.file}</span>
          <strong>原文件已不存在或被移动</strong>
          <span class="preview-missing-hint">传输记录仅保留文件信息，删除记录不会影响其他已保存文件。</span>
          <span class="preview-missing-path">${esc(preview.path || filePath)}</span>
          <button class="preview-pill-btn" data-preview-act="missing-ok" type="button">知道了</button>
        </div>`;
        $("preview-bottom").classList.add("hidden");
        return;
      }
      if (preview.kind === "image") {
        closeFilePreview();
        openLocalImageViewer(preview);
        return;
      }
      const locateHtml = `<button class="preview-circle-btn" data-preview-head="reveal" type="button" title="在资源管理器中定位" aria-label="在资源管理器中定位">${ICON.folder}</button>`;
      $("preview-head-actions").innerHTML = locateHtml;
      filePreviewState.onHeadAction = (act) => {
        if (act === "reveal") call("reveal_path", { path: preview.path }).catch(() => {});
      };
      filePreviewState.onPrimary = () => {
        closeFilePreview();
        call("open_path", { path: preview.path }).catch(() => {});
      };
      $("preview-primary").textContent = "用系统应用打开";
      $("preview-primary").disabled = false;
      if (preview.kind === "text") {
        filePreviewState.kind = "local-text";
        filePreviewState.text = String(preview.text || "");
        filePreviewState.truncated = Boolean(preview.truncated);
        filePreviewState.mono = false;
        filePreviewState.wrap = true;
        filePreviewState.truncatedNote = "仅预览前段内容，可用系统应用打开查看完整文件";
        $("preview-title").textContent = preview.name;
        $("preview-subtitle").textContent = `文本预览 · ${formatSize(Number(preview.totalSize || preview.size || 0))}`;
        renderPreviewTextBody();
      } else {
        filePreviewState.kind = "local-detail";
        filePreviewState.retry = null;
        $("preview-title").textContent = "文件详情";
        $("preview-subtitle").textContent = "";
        $("preview-body").innerHTML = fileDetailHtml({
          name: preview.name,
          size: preview.size,
          modifiedMs: preview.modifiedMs,
          location: preview.path,
        });
      }
    })
    .catch((err) => {
      if (token !== filePreviewState.token) return;
      showPreviewError(friendlyError(err, "读取文件失败"), () => openLocalFilePreview(item));
    });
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

function isImageItem(item) {
  if (!item || item.kind !== "clipboard") return false;
  return Boolean(
    item.thumb_path ||
      item.image_path ||
      item.preview ||
      item.content_hash ||
      item.width ||
      item.height ||
      String(item.title || "").startsWith("图片"),
  );
}

/**
 * 图片加载候选链：assetProtocol（完整路径）→ 自定义 airloomimg 协议（仅缓存文件名）
 * → Rust 命令读取缓存返回 data URL → 旧记录的 preview。逐级失败才显示占位。
 */
function feedImageCandidates(item, preferOriginal = false) {
  const candidates = [];
  const seen = new Set();
  const add = (type, value) => {
    if (!value) return;
    const key = `${type}:${value}`;
    if (seen.has(key)) return;
    seen.add(key);
    candidates.push({ type, value });
  };
  if (!item) return candidates;
  const paths = [];
  const addPath = (value) => {
    const path = String(value || "").trim();
    if (path && !paths.includes(path) && /\.(png|jpe?g|webp|gif|bmp)$/i.test(basename(path))) {
      paths.push(path);
    }
  };
  if (preferOriginal) {
    addPath(item.image_path);
    addPath(item.thumb_path);
  } else {
    addPath(item.thumb_path);
    addPath(item.image_path);
  }
  paths.forEach((path) => add("asset", assetFileSrc(path)));
  paths.forEach((path) => add("custom", cacheFileSrc(basename(path))));
  paths.forEach((path) => add("data", basename(path)));
  if (typeof item.preview === "string") {
    const safePreview = safeDataImageUrl(item.preview);
    if (safePreview) add("inline", safePreview);
  }
  return candidates;
}

const feedImageChannelCache = new Map();

function rememberFeedImageChannel(id, type) {
  if (!id || !type) return;
  if (feedImageChannelCache.has(id)) feedImageChannelCache.delete(id);
  feedImageChannelCache.set(id, type);
  while (feedImageChannelCache.size > 120) {
    const oldest = feedImageChannelCache.keys().next().value;
    feedImageChannelCache.delete(oldest);
  }
}

/** 详情页候选顺序：优先复用列表卡片已经验证成功的加载通道（如 custom / data）。 */
function orderedFeedImageCandidates(item, preferOriginal = false) {
  const candidates = feedImageCandidates(item, preferOriginal);
  const preferred = feedImageChannelCache.get(item?.id);
  if (!preferred) return candidates;
  const first = candidates.filter((candidate) => candidate.type === preferred);
  if (!first.length) return candidates;
  return [...first, ...candidates.filter((candidate) => candidate.type !== preferred)];
}

function imageSrc(item, preferOriginal = false) {
  const first = feedImageCandidates(item, preferOriginal).find((candidate) => candidate.type !== "data");
  return first ? first.value : "";
}

function showFeedImageFallback(card) {
  const frame = card?.querySelector(".feed-image-frame");
  if (!frame) return;
  frame.querySelector("img.feed-img")?.remove();
  if (!frame.querySelector(".feed-image-missing")) {
    const missing = document.createElement("div");
    missing.className = "feed-image-missing";
    missing.innerHTML = `${ICON.image}<span>图片缓存已失效</span>`;
    frame.insertBefore(missing, frame.firstChild);
  }
}

async function tryFeedImageCandidate(card, img, item, index) {
  const candidates = feedImageCandidates(item, false);
  if (!img.isConnected) return;
  if (index >= candidates.length) {
    showFeedImageFallback(card);
    return;
  }
  const candidate = candidates[index];
  img.dataset.attemptIndex = String(index);
  if (candidate.type === "data") {
    try {
      const dataUrl = await call("read_cached_image_data_url", { name: candidate.value }, { quiet: true });
      if (!img.isConnected || Number(img.dataset.attemptIndex) !== index) return;
      if (dataUrl) {
        img.src = dataUrl;
        return;
      }
    } catch {
      /* try next candidate */
    }
    if (img.isConnected && Number(img.dataset.attemptIndex) === index) {
      tryFeedImageCandidate(card, img, item, index + 1);
    }
    return;
  }
  img.src = candidate.value;
}

function bindFeedImageFallback(card, item) {
  const img = card.querySelector("img.feed-img");
  if (!img) return;
  img.dataset.attemptIndex = img.dataset.imgIndex || "0";
  img.addEventListener("load", () => {
    const candidates = feedImageCandidates(item, false);
    const index = Number(img.dataset.attemptIndex || img.dataset.imgIndex || "-1");
    const candidate = candidates[index];
    if (candidate) rememberFeedImageChannel(item.id, candidate.type);
  });
  img.addEventListener("error", () => {
    if (!img.isConnected) return;
    const current = Number(img.dataset.attemptIndex || "0");
    tryFeedImageCandidate(card, img, item, current + 1);
  });
}

function normalizeFeed(raw) {
  const items = Array.isArray(raw) ? raw.filter(Boolean) : [];
  const seenIds = new Set();
  const seenImageHashes = new Map();
  const merged = [];
  for (const original of items) {
    if (!original.id || seenIds.has(original.id)) continue;
    seenIds.add(original.id);
    if (isImageItem(original)) {
      const hashKey = original.content_hash || `preview:${original.preview || original.id}`;
      const existingIndex = seenImageHashes.get(hashKey);
      if (existingIndex !== undefined) {
        const existing = merged[existingIndex];
        if ((Number(original.ts) || 0) > (Number(existing.ts) || 0)) {
          merged[existingIndex] = {
            ...existing,
            ...original,
            content_hash: original.content_hash || existing.content_hash,
            thumb_path: original.thumb_path || existing.thumb_path,
            image_path: original.image_path || existing.image_path,
            preview: original.preview || existing.preview,
            width: original.width || existing.width,
            height: original.height || existing.height,
          };
        } else {
          existing.content_hash = existing.content_hash || original.content_hash;
          existing.thumb_path = existing.thumb_path || original.thumb_path;
          existing.image_path = existing.image_path || original.image_path;
          existing.preview = existing.preview || original.preview;
          existing.width = existing.width || original.width;
          existing.height = existing.height || original.height;
        }
        continue;
      }
      seenImageHashes.set(hashKey, merged.length);
    }
    merged.push({ ...original });
  }
  return merged.sort((a, b) => (Number(b.ts) || 0) - (Number(a.ts) || 0));
}

function cardLead(item) {
  if (item.kind === "notification") {
    // 图标由 hydrateNotificationIcon 在渲染后通过安全 DOM API 注入。
    return `<span class="card-lead notification"><span class="app-icon" data-notif-icon></span></span>`;
  }
  if (item.kind === "file") return `<span class="card-lead file">${ICON.file}</span>`;
  if (isImageItem(item)) return `<span class="card-lead">${ICON.image}</span>`;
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
  menu.classList.remove("hidden");
  const rect = button.getBoundingClientRect();
  const menuW = menu.offsetWidth || 120;
  const menuH = menu.offsetHeight || 44;
  const left = Math.max(10, Math.min(window.innerWidth - menuW - 10, rect.right - menuW));
  const top = Math.min(window.innerHeight - menuH - 10, rect.bottom + 4);
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
}

function clipboardCardControls(item) {
  return `<div class="card-top-right">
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
    icon.innerHTML = "";
    const safeIcon = safeDataImageUrl(item.icon);
    if (safeIcon) {
      icon.appendChild(createImageElement(safeIcon, ""));
    } else {
      icon.innerHTML = ICON.bell;
    }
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
    const textVal = String(item.text || "");
    $("detail-meta").textContent = `${source} · ${formatTime(item.ts)}`;
    $("detail-count").textContent = item.preview ? "图片" : `${textVal.length} 字`;
  }

  const text = String(item.text || "");
  bodyEl.textContent = text;
  bodyEl.classList.toggle("hidden", !text && Boolean(item.preview));

  const images = Array.isArray(item.images) ? [...item.images] : [];
  if (item.preview && !isNotification) {
    images.unshift({ data_url: item.preview });
  }
  imageBox.innerHTML = "";
  for (const image of images) {
    const safe = safeDataImageUrl(image?.data_url);
    if (!safe) continue;
    imageBox.appendChild(createImageElement(safe, "内容图片"));
  }
  imageBox.classList.toggle("hidden", imageBox.childElementCount === 0);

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

function openFeedImageViewer(item) {
  closeCardMenu();
  const candidates = orderedFeedImageCandidates(item, true);
  if (!candidates.length) {
    notify("info", "图片缓存已失效，请重新复制或保存图片");
    return;
  }
  const source = item.source === "peer" ? "手机" : "电脑";
  openViewerShell({
    mode: "feed-image",
    title: item.title || "图片",
    subtitle: `${source} · ${formatTime(item.ts)}`,
    loadingText: "正在加载图片…",
    actionsHtml: `<button class="preview-pill-btn" data-viewer-act="reset" type="button">${ICON.reset}<span>还原</span></button>
      <button class="preview-pill-btn" data-copy-label="1" data-viewer-act="copy" type="button">${ICON.copy}<span>复制原图</span></button>`,
    primaryLabel: "另存为",
    onPrimary: () => saveFeedImage(item),
    onAction: (act, btn) => {
      if (act === "reset") resetViewerTransform(true);
      if (act === "copy") copyFeed(item.id, btn);
    },
  });
  const token = viewerState.token;
  const onLoad = (img) => {
    const dims = img.naturalWidth && img.naturalHeight ? `${img.naturalWidth} × ${img.naturalHeight} · ` : "";
    $("viewer-subtitle").textContent = `${source} · ${dims}${formatTime(item.ts)}`;
  };
  const tryCandidate = async (index) => {
    if (token !== viewerState.token || viewerState.mode !== "feed-image") return;
    if (index >= candidates.length) {
      showViewerError("图片缓存已失效", () => openFeedImageViewer(item));
      return;
    }
    const candidate = candidates[index];
    const handleLoad = (img) => {
      rememberFeedImageChannel(item.id, candidate.type);
      onLoad(img);
    };
    if (candidate.type === "data") {
      try {
        const dataUrl = await call("read_cached_image_data_url", { name: candidate.value }, { quiet: true });
        if (token !== viewerState.token || viewerState.mode !== "feed-image") return;
        if (dataUrl) {
          setViewerImage(dataUrl, { onLoad: handleLoad, onError: () => tryCandidate(index + 1) });
          return;
        }
      } catch {
        /* 静默尝试下一候选 */
      }
      tryCandidate(index + 1);
      return;
    }
    setViewerImage(candidate.value, { onLoad: handleLoad, onError: () => tryCandidate(index + 1) });
  };
  tryCandidate(0);
}

async function saveFeedImage(item) {
  if (!item || item.demo) return;
  try {
    const path = await call("save_feed_image_as", { id: item.id }, { quiet: true });
    if (path) notify("success", `已另存为：${basename(path)}`);
  } catch (err) {
    const raw = String(err?.message || err || "").toLowerCase();
    if (raw.includes("cancel") || raw.includes("已取消")) return;
    notify("error", friendlyError(err, "图片另存失败，请重试"));
  }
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
      if (!button.dataset.copyIdleHtml) button.dataset.copyIdleHtml = button.innerHTML;
      const isImageCopy = button.classList.contains("image-copy") || button.hasAttribute("data-copy-label");
      button.classList.add("copied");
      button.innerHTML = isImageCopy ? `${ICON.check}<span>已复制</span>` : ICON.check;
      clearTimeout(button.copyFeedbackTimer);
      button.copyFeedbackTimer = setTimeout(() => {
        button.classList.remove("copied");
        button.innerHTML = button.dataset.copyIdleHtml || button.innerHTML;
        delete button.dataset.copyIdleHtml;
      }, 1400);
    }
    notify("success", "已复制");
  } catch {
    notify("error", "复制失败");
  }
}

/** One ordering for every feed entry: newest timestamp first, nothing else. */
function sortFeedClient(items) {
  return [...items].sort((a, b) => (Number(b.ts) || 0) - (Number(a.ts) || 0));
}

/** Notifications cluster by package first, falling back to the app name. */
function notificationGroupKey(item) {
  const pkg = String(item.package || "").trim();
  if (pkg) return `pkg:${pkg}`;
  return `app:${String(item.app_name || "").trim().toLowerCase()}`;
}

/**
 * Turns the flat feed into render entries: clipboard cards stay single, all
 * notifications of one app with 2+ items become a collapsible group, and a
 * single notification stays a plain card without a group shell. Groups are
 * keyed by their newest notification, so groups and cards share one ts-desc order.
 */
function buildFeedEntries(items) {
  const groups = new Map();
  const entries = [];
  for (const item of sortFeedClient(items)) {
    const ts = Number(item.ts) || 0;
    if (item.kind !== "notification") {
      entries.push({ type: "card", key: `card:${item.id}`, ts, items: [item] });
      continue;
    }
    const key = notificationGroupKey(item);
    let group = groups.get(key);
    if (!group) {
      group = { type: "group", key, ts, items: [] };
      groups.set(key, group);
      entries.push(group);
    }
    group.items.push(item);
    if (ts > group.ts) group.ts = ts;
  }
  return entries
    .map((entry) => {
      if (entry.type === "group" && entry.items.length === 1) {
        const only = entry.items[0];
        return { type: "card", key: `card:${only.id}`, ts: entry.ts, items: [only] };
      }
      return entry;
    })
    .sort((a, b) => b.ts - a.ts);
}

const FEED_EASE = "cubic-bezier(0.22, 1, 0.36, 1)";
let feedTabSwitchTimer = null;

function playFeedTabSwitch(container) {
  clearTimeout(feedTabSwitchTimer);
  container.classList.remove("feed-tab-switch");
  // Restart the short list-level fade even when two filter changes happen quickly.
  void container.offsetWidth;
  container.classList.add("feed-tab-switch");
  feedTabSwitchTimer = setTimeout(() => container.classList.remove("feed-tab-switch"), 160);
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
            { transform: `translate3d(0, ${dy}px, 0)`, opacity: 0.94 },
            { transform: "translate3d(0, 0, 0)", opacity: 1 },
          ],
          { duration: 180, easing: FEED_EASE, fill: "backwards" },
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
        { clipPath: "inset(0 0 100% 0 round 14px)", opacity: 0, transform: "translate3d(0, -4px, 0)" },
        { clipPath: "inset(0 0 0 0 round 14px)", opacity: 1, transform: "translate3d(0, 0, 0)" },
      ],
      {
        duration: 180,
        easing: FEED_EASE,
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

function feedCardHtml(item, options = {}) {
  const isFile = item.kind === "file";
  const isImage = isImageItem(item);
  const text = String(item.text || "");
  const isNotification = item.kind === "notification";

  if (isImage) {
    const dims = item.width && item.height ? `${item.width} × ${item.height}` : "";
    const candidates = feedImageCandidates(item, false);
    const initialIndex = candidates.findIndex((candidate) => candidate.type !== "data");
    const src = initialIndex >= 0 ? candidates[initialIndex].value : "";
    const source = item.source === "peer" ? "手机" : "电脑";
    return `<article class="feed-card feed-image" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
      <div class="image-card-head">
        <div class="image-card-title">${esc(item.title || "图片")}</div>
        <span class="feed-meta-inline">${source} · ${formatTime(item.ts)}</span>
      </div>
      <div class="feed-image-frame">
        ${
          src
            ? `<img class="feed-img" alt="图片" src="${esc(src)}" data-id="${esc(item.id)}" data-img-index="${initialIndex}" draggable="false" />`
            : `<div class="feed-image-missing">${ICON.image}<span>图片缓存已失效</span></div>`
        }
        ${dims ? `<span class="image-res">${dims}</span>` : ""}
        <div class="image-quick-actions">
          <button class="image-quick-btn image-quick-copy" data-copy-label="1" data-act="copy" data-id="${esc(item.id)}" type="button" title="复制原图">${ICON.copy}<span>复制</span></button>
          <button class="image-quick-btn" data-act="save-image" data-id="${esc(item.id)}" type="button" title="另存为">${ICON.download}<span>另存为</span></button>
          <button class="image-quick-btn danger" data-act="dismiss" data-id="${esc(item.id)}" type="button" title="删除">${ICON.trash}<span>删除</span></button>
        </div>
      </div>
    </article>`;
  }

      if (isNotification) {
        const app = appInfo(item);
        const images = Array.isArray(item.images) ? item.images : [];
        const source = item.source === "peer" ? "手机" : "电脑";
        const groupCount = Number(options.groupCount || 0);
        const hasGroupCount = groupCount > 1;
        const groupToggleKey = options.groupToggleKey || "";
        const groupedCard = hasGroupCount && !groupToggleKey;
        const cardClass = `feed-card notification-card${hasGroupCount ? " has-group-count" : ""}${groupedCard ? " is-grouped" : ""}`;
        const groupedAttrs = groupedCard
          ? ` data-grouped="1" role="button" aria-label="${esc(app.name)} 的 ${groupCount} 条通知，点击展开"`
          : "";
        return `<article class="${cardClass}" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}"${groupedAttrs}>
          <button class="float-icon danger notif-dismiss" data-act="dismiss" data-id="${esc(item.id)}" type="button" title="移除通知">${ICON.x}</button>
          ${cardLead(item)}
          <div class="notification-main card-main">
            <div class="notification-head-row">
              <div class="notification-app-group">
                <span class="app-name">${esc(app.name)}</span>
              </div>
              <div class="notification-head-end">
                ${
                  groupToggleKey
                    ? `<button class="feed-group-collapse" type="button" data-group-toggle="${esc(groupToggleKey)}" aria-expanded="true"><span>收起</span>${ICON.chevronUp}</button>`
                    : ""
                }
                <span class="feed-meta-inline">${source} · ${formatTime(item.ts)}</span>
              </div>
            </div>
            <div class="feed-title">${esc(item.title || app.name)}</div>
            ${text ? `<div class="feed-text short">${esc(text)}</div>` : ""}
            ${
              images.length
                ? `<div class="notification-thumbs" data-notification-thumbs></div>`
                : ""
            }
          </div>
          ${
            hasGroupCount
              ? `<span class="notification-group-count${groupedCard ? "" : " is-placeholder"}" aria-hidden="true">${groupCount} 条</span>`
              : ""
          }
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
        return `<article class="feed-card" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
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
        return `<article class="feed-card" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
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

      return `<article class="feed-card clip-text-card" data-id="${esc(item.id)}" data-kind="${esc(item.kind)}">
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
}

/** 通过 DOM API 填充通知图标，拒绝把图标 data URL 拼进 innerHTML。 */
function hydrateNotificationIcon(card, item) {
  const host = card.querySelector("[data-notif-icon]");
  if (!host) return;
  host.textContent = "";
  const safe = safeDataImageUrl(item.icon);
  if (safe) {
    host.appendChild(createImageElement(safe, ""));
  } else {
    host.innerHTML = ICON.bell;
  }
}

/** 通过 DOM API 填充通知缩略图，避免把 data_url 拼进 innerHTML。 */
function hydrateNotificationThumbs(card, item) {
  const container = card.querySelector(".notification-thumbs");
  if (!container) return;
  const images = Array.isArray(item.images) ? item.images : [];
  container.innerHTML = "";
  for (const image of images.slice(0, 3)) {
    const safe = safeDataImageUrl(image?.data_url);
    if (!safe) continue;
    container.appendChild(createImageElement(safe, "通知图片"));
  }
  if (!container.childElementCount) container.remove();
}

/** 同一 App 多条通知：折叠时仅展示最新一条并在卡片右侧显示浅灰数量胶囊；展开时首条卡片原地保留，其余在下方顺展。 */
function notificationGroupHtml(group) {
  const newest = group.items[0];
  const app = appInfo(newest);
  const count = group.items.length;
  const expanded = state.expandedGroups.has(group.key);
  if (!expanded) {
    return `<section class="feed-group collapsed" data-group-key="${esc(group.key)}" data-group-count="${count}" aria-label="${esc(app.name)} 的 ${count} 条通知">
      <div class="feed-group-cards">${feedCardHtml(newest, { groupCount: count })}</div>
    </section>`;
  }
  return `<section class="feed-group expanded" data-group-key="${esc(group.key)}" data-group-count="${count}" aria-label="${esc(app.name)} 的 ${count} 条通知">
    <div class="feed-group-cards">
      ${feedCardHtml(newest, { groupCount: count, groupToggleKey: group.key })}
      <div class="feed-group-more">${group.items.slice(1).map((item) => feedCardHtml(item)).join("")}</div>
    </div>
  </section>`;
}

function currentNotificationGroups() {
  const allItems = sortFeedClient(state.feed).filter((item) => item.kind !== "file" && !state.dismissed.has(item.id));
  const items = allItems.filter((item) => state.filter === "all" || item.kind === state.filter);
  return buildFeedEntries(items).filter((entry) => entry.type === "group" && entry.items.length > 1);
}

function createGroupCollapseButton(key) {
  const button = document.createElement("button");
  button.className = "feed-group-collapse";
  button.type = "button";
  button.dataset.groupToggle = key;
  button.setAttribute("aria-expanded", "true");
  button.innerHTML = `<span>收起</span>${ICON.chevronUp}`;
  button.addEventListener("click", (event) => {
    event.stopPropagation();
    toggleNotificationGroup(key);
  });
  return button;
}

function toggleNotificationGroup(key) {
  if (!key) return;
  const container = $("feed-list");
  const section = container
    ? [...container.querySelectorAll(".feed-group")].find((el) => el.dataset.groupKey === key)
    : null;
  if (!section || section.dataset.groupBusy === "1") return;
  if (state.expandedGroups.has(key)) {
    collapseNotificationGroupInPlace(section, key);
    return;
  }
  const group = currentNotificationGroups().find((entry) => entry.key === key);
  if (!group) return;
  expandNotificationGroupInPlace(section, key, group);
}

function expandNotificationGroupInPlace(section, key, group) {
  const cards = section.querySelector(".feed-group-cards");
  const firstCard = cards?.querySelector(".feed-card");
  if (!cards || !firstCard) return;
  section.dataset.groupBusy = "1";
  state.expandedGroups.add(key);
  firstCard.classList.remove("is-grouped");
  firstCard.removeAttribute("data-grouped");
  firstCard.removeAttribute("role");
  firstCard.removeAttribute("aria-label");
  delete firstCard.dataset.grouped;
  firstCard.querySelector(".notification-group-count")?.classList.add("is-placeholder");
  const headEnd = firstCard.querySelector(".notification-head-end");
  if (headEnd && !headEnd.querySelector(".feed-group-collapse")) {
    headEnd.prepend(createGroupCollapseButton(key));
  }
  section.classList.remove("collapsed");
  section.classList.add("expanded");

  const more = document.createElement("div");
  more.className = "feed-group-more";
  more.innerHTML = group.items.slice(1).map((item) => feedCardHtml(item)).join("");
  cards.appendChild(more);
  more.querySelectorAll(".feed-card").forEach((card) => bindFeedCard(card));

  const height = more.scrollHeight;
  more.style.overflow = "hidden";
  more.style.height = "0px";
  more.style.marginTop = "0px";
  more.style.opacity = "0";
  if (typeof more.animate !== "function") {
    more.style.removeProperty("overflow");
    more.style.removeProperty("height");
    more.style.removeProperty("margin-top");
    more.style.removeProperty("opacity");
    delete section.dataset.groupBusy;
    return;
  }
  let animation = null;
  let settled = false;
  let safetyTimer = 0;
  const cleanup = () => {
    if (settled) return;
    settled = true;
    clearTimeout(safetyTimer);
    if (animation) {
      animation.onfinish = null;
      animation.oncancel = null;
      animation.cancel();
    }
    more.style.removeProperty("overflow");
    more.style.removeProperty("height");
    more.style.removeProperty("margin-top");
    more.style.removeProperty("opacity");
    delete section.dataset.groupBusy;
  };
  animation = more.animate(
    [
      { height: "0px", marginTop: "0px", opacity: 0 },
      { height: `${height}px`, marginTop: "6px", opacity: 1 },
    ],
    { duration: 180, easing: FEED_EASE, fill: "both" },
  );
  animation.onfinish = cleanup;
  animation.oncancel = cleanup;
  safetyTimer = setTimeout(cleanup, 280);
}

function collapseNotificationGroupInPlace(section, key) {
  const more = section.querySelector(".feed-group-more");
  const firstCard = section.querySelector(".feed-group-cards > .feed-card");
  const count = Number(section.dataset.groupCount || 0);
  if (!more || !firstCard) {
    state.expandedGroups.delete(key);
    renderFeed();
    return;
  }
  state.expandedGroups.delete(key);
  section.dataset.groupBusy = "1";
  const restoreCollapsed = () => {
    more.remove();
    firstCard.querySelector(".feed-group-collapse")?.remove();
    firstCard.classList.add("is-grouped");
    firstCard.dataset.grouped = "1";
    firstCard.setAttribute("role", "button");
    const item = state.feed.find((entry) => entry.id === firstCard.dataset.id);
    const app = appInfo(item || {});
    firstCard.setAttribute("aria-label", `${app.name} 的 ${count} 条通知，点击展开`);
    if (count > 1 && !firstCard.querySelector(".notification-group-count")) {
      const pill = document.createElement("span");
      pill.className = "notification-group-count";
      pill.setAttribute("aria-hidden", "true");
      pill.textContent = `${count} 条`;
      firstCard.appendChild(pill);
    } else {
      firstCard.querySelector(".notification-group-count")?.classList.remove("is-placeholder");
    }
    section.classList.remove("expanded");
    section.classList.add("collapsed");
    delete section.dataset.groupBusy;
  };
  const height = more.getBoundingClientRect().height;
  more.style.overflow = "hidden";
  more.style.height = `${height}px`;
  more.style.marginTop = "6px";
  more.style.opacity = "1";
  if (typeof more.animate !== "function") {
    restoreCollapsed();
    return;
  }
  let animation = null;
  let settled = false;
  let safetyTimer = 0;
  const cleanup = () => {
    if (settled) return;
    settled = true;
    clearTimeout(safetyTimer);
    if (animation) {
      animation.onfinish = null;
      animation.oncancel = null;
      animation.cancel();
    }
    restoreCollapsed();
  };
  animation = more.animate(
    [
      { height: `${height}px`, marginTop: "6px", opacity: 1 },
      { height: "0px", marginTop: "0px", opacity: 0 },
    ],
    { duration: 180, easing: FEED_EASE, fill: "both" },
  );
  animation.onfinish = cleanup;
  animation.oncancel = cleanup;
  safetyTimer = setTimeout(cleanup, 280);
}

function bindFeedCard(card) {
  const id = card.dataset.id;
  const item = state.feed.find((entry) => entry.id === id);
  if (!item) return;
  card.addEventListener("click", (event) => {
    const action = event.target.closest("[data-act]");
    if (action) {
      event.stopPropagation();
      const act = action.dataset.act;
      if (act === "copy") {
        const btn = action.matches(".clip-copy-bare, .image-copy, .image-quick-copy") ? action : null;
        copyFeed(id, btn);
      }
      if (act === "save-image") saveFeedImage(item);
      if (act === "menu") openCardMenu(action, item);
      if (act === "open" && item.text) call("open_url", { url: item.text.trim() }).catch(() => {});
      if (act === "dismiss") removeFeedCard(card, item);
      return;
    }
    const groupSection = card.closest(".feed-group");
    if (groupSection?.dataset.groupBusy === "1") return;
    const collapsedGroup = card.closest(".feed-group.collapsed");
    if (collapsedGroup) {
      toggleNotificationGroup(collapsedGroup.dataset.groupKey);
      return;
    }
    if (item.kind === "file" && item.path) {
      call("reveal_path", { path: item.path }).catch(() => {});
      return;
    }
    if (isImageItem(item)) {
      openFeedImageViewer(item);
      return;
    }
    openFeedDetail(item);
  });
  if (isImageItem(item)) bindFeedImageFallback(card, item);
  if (item.kind === "notification") {
    hydrateNotificationIcon(card, item);
    hydrateNotificationThumbs(card, item);
  }
}

function renderFeed(options = {}) {
  const animateSwitch = options.animateSwitch === true;
  closeCardMenu();
  const container = $("feed-list");
  const sortedFeed = sortFeedClient(state.feed);
  const allItems = sortedFeed.filter((item) => item.kind !== "file" && !state.dismissed.has(item.id));
  // 清理已消失或降为单条的展开分组，保留仍然存在的用户展开选择。
  const validGroups = new Set(
    buildFeedEntries(allItems)
      .filter((entry) => entry.type === "group" && entry.items.length > 1)
      .map((entry) => entry.key),
  );
  for (const key of [...state.expandedGroups]) {
    if (!validGroups.has(key)) state.expandedGroups.delete(key);
  }
  const items = allItems.filter((item) => state.filter === "all" || item.kind === state.filter);
  // Both 全部 and 通知 go through the same app clustering + ts ordering.
  const entries = buildFeedEntries(items);
  const previousRects = new Map(
    [...container.querySelectorAll(".feed-card")].map((card) => [card.dataset.id, card.getBoundingClientRect()]),
  );
  const previousScrollTop = container.scrollTop;
  const activeControl = container.contains(document.activeElement) ? document.activeElement.closest("[data-act]") : null;
  const focusCardId = activeControl?.closest(".feed-card")?.dataset.id || "";
  const focusAction = activeControl?.dataset.act || "";

  if (!entries.length) {
    container.innerHTML = `<div class="feed-empty">
      <div class="empty-stack"><span></span><span></span></div>
      <div class="empty-title">暂无同步记录</div>
      <div class="empty-sub">手机与电脑的剪贴板和通知会出现在这里</div>
    </div>`;
    if (animateSwitch) playFeedTabSwitch(container);
    return;
  }

  container.innerHTML = entries
    .map((entry) => (entry.type === "group" ? notificationGroupHtml(entry) : feedCardHtml(entry.items[0])))
    .join("");

  container.scrollTop = previousScrollTop;
  if (focusCardId && focusAction) {
    const focusCard = [...container.querySelectorAll(".feed-card")].find((card) => card.dataset.id === focusCardId);
    const focusTarget = focusCard ? [...focusCard.querySelectorAll("[data-act]")].find((el) => el.dataset.act === focusAction) : null;
    focusTarget?.focus({ preventScroll: true });
  }
  container.classList.toggle("scrolled", container.scrollTop > 2);
  if (animateSwitch) {
    playFeedTabSwitch(container);
  } else {
    feedTabSwitchTimer && clearTimeout(feedTabSwitchTimer);
    container.classList.remove("feed-tab-switch");
    lockFeedCards(container, previousRects);
    requestAnimationFrame(() => animateFeedCards(container, previousRects));
  }

  container.querySelectorAll("[data-group-toggle]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      toggleNotificationGroup(button.dataset.groupToggle);
    });
  });

  container.querySelectorAll(".feed-card").forEach((card) => bindFeedCard(card));
}

/** Collapses a removed card in place, then lets the feed reflow into the gap. */
function collapseFeedCard(card) {
  return new Promise((resolve) => {
    if (!card || typeof card.animate !== "function") {
      resolve();
      return;
    }
    const style = getComputedStyle(card);
    const parent = card.parentElement;
    const parentGap = parent ? parseFloat(getComputedStyle(parent).rowGap || "0") || 0 : 0;
    const gap = card.nextElementSibling ? parentGap : 0;
    const height = card.getBoundingClientRect().height;
    let animation = null;
    let safetyTimer = 0;
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(safetyTimer);
      if (animation) {
        animation.onfinish = null;
        animation.oncancel = null;
      }
      resolve();
    };
    animation = card.animate(
      [
        {
          height: `${height}px`,
          paddingTop: style.paddingTop,
          paddingBottom: style.paddingBottom,
          marginBottom: "0px",
          opacity: 1,
          transform: "translate3d(0, 0, 0)",
        },
        {
          height: "0px",
          paddingTop: "0px",
          paddingBottom: "0px",
          marginBottom: `${-gap}px`,
          opacity: 0,
          transform: "translate3d(0, -2px, 0)",
        },
      ],
      { duration: 180, easing: FEED_EASE, fill: "forwards" },
    );
    card.style.pointerEvents = "none";
    card.style.overflow = "hidden";
    card.style.boxSizing = "border-box";
    card.style.minHeight = "0";
    animation.onfinish = finish;
    animation.oncancel = finish;
    safetyTimer = setTimeout(finish, 260);
  });
}

async function removeFeedCard(card, item) {
  closeCardMenu();
  if (!item || feedRemoving.has(item.id)) return;
  feedRemoving.add(item.id);
  try {
    if (!item.demo) await call("remove_feed_item", { id: item.id }, { quiet: true });
    // 立即作废删除前已发出的 feed_items 在途请求，防止旧快照覆盖导致条目“复活”。
    state.requestSeq.feed += 1;
    state.dismissed.add(item.id);
    state.feed = state.feed.filter((entry) => entry.id !== item.id);
    const currentCard = [...$("feed-list").querySelectorAll(".feed-card")].find((el) => el.dataset.id === item.id) || card;
    if (currentCard?.isConnected) {
      currentCard.dataset.removing = "1";
      await collapseFeedCard(currentCard);
      currentCard.remove();
    }
    renderFeed();
  } catch (error) {
    notify("error", friendlyError(error, "删除失败，请重试"));
  } finally {
    feedRemoving.delete(item.id);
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
    text: "https://example.com/qingluo-test",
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
  const requestSeq = ++state.requestSeq.feed;
  try {
    const feed = await call("feed_items");
    if (requestSeq !== state.requestSeq.feed) return;
    state.feed = withDemoFeed(normalizeFeed(feed));
    renderFeed();
  } catch {
    if (requestSeq !== state.requestSeq.feed || state.feed.length) return;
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
      transfer.state === "completed" ||
      transfer.state === "failed",
  );
  const bar = $("transfer-bar");
  bar.classList.toggle("hidden", entries.length === 0);
  if (!entries.length) return;
  $("transfer-list").innerHTML = entries
    .map((transfer) => {
      const total = transfer.total || 0;
      const completed = transfer.state === "completed";
      const failed = transfer.state === "failed";
      const percent = completed ? 100 : total ? Math.min(100, Math.round((transfer.transferred / total) * 100)) : 0;
      const paused = transfer.state === "paused";
      const direction = transfer.direction === "receive" ? "接收" : "发送";
      const doneVerb = transfer.direction === "receive" ? "已接收" : "已发送";
      const action = paused ? "resume" : "pause";
      const actionLabel = paused ? "续传" : "暂停";
      const channelLabel = normalizeChannelLabel(transfer.channel);
      const titlePrefix = failed ? "失败" : completed ? doneVerb : direction;
      const percentLabel = failed ? "失败" : completed ? "已完成" : `${percent}%`;
      const failedHint = failed ? friendlyError(transfer.error, "传输失败") : "";
      const inlineError =
        !failed && !completed && transfer.error ? friendlyError(transfer.error, "传输中断") : "";
      return `
        <div class="transfer-item ${completed ? "completed" : ""} ${failed ? "failed" : ""}" data-id="${esc(transfer.transfer_id)}" data-dir="${esc(transfer.direction)}">
          <div class="transfer-main">
            <div class="transfer-title">
              <span class="transfer-name" title="${esc(transfer.name)}">${esc(titlePrefix)} · ${esc(transfer.name)}</span>
              <span class="transfer-channel-tag">${esc(channelLabel)}</span>
              <span class="transfer-percent">${esc(percentLabel)}</span>
            </div>
            <div class="transfer-track">
              <div class="transfer-fill ${paused ? "paused" : ""} ${completed ? "completed" : ""} ${failed ? "failed" : ""}" style="width:${percent}%"></div>
            </div>
            ${completed ? `<div class="transfer-done-hint">${esc(formatSize(total))} · 点击查看传输记录</div>` : ""}
            ${failed ? `<div class="transfer-error-hint" title="${esc(failedHint)}">${esc(failedHint)}</div>` : ""}
            ${inlineError ? `<div class="transfer-percent" style="color:var(--danger)">${esc(inlineError)}</div>` : ""}
          </div>
          <div class="transfer-actions">
            ${
              completed
                ? `<button class="file-action" data-history="${esc(transfer.direction)}">查看</button>`
                : failed
                  ? `<button class="file-action danger" data-close-transfer="${esc(transfer.transfer_id)}">关闭</button>`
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
  $("transfer-list").querySelectorAll("button[data-close-transfer]").forEach((button) => {
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      state.transfers.delete(button.dataset.closeTransfer);
      renderTransfers();
    });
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
  // 失败项保留到用户点击关闭，方便查看失败原因。
  if (update.state === "completed" || update.state === "cancelled") {
    setTimeout(() => {
      const current = state.transfers.get(update.transfer_id);
      if (current && current.state === update.state) {
        state.transfers.delete(update.transfer_id);
        renderTransfers();
      }
    }, 3000);
  }
  renderTransfers();
  if (update.state === "completed") loadTransferHistory();
}

/* ------------------------------ settings ----------------------------- */

let settingsCloseTimer = null;

async function loadTransferHistory() {
  const requestSeq = ++state.requestSeq.history;
  try {
    const history = await call("transfer_history", {}, { quiet: true });
    if (requestSeq !== state.requestSeq.history) return;
    state.history = history;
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

function syncSettingsTopbar() {
  const topbar = document.querySelector(".settings-topbar");
  const body = state.historyView ? $("settings-history-body") : $("settings-main-body");
  if (!topbar || !body) return;
  topbar.classList.toggle("scrolled", !body.classList.contains("hidden") && body.scrollTop > 4);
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
  requestAnimationFrame(syncSettingsTopbar);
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

async function deleteTransferRecord(id) {
  if (!id) return;
  try {
    await call("remove_transfer_history", { id }, { quiet: true });
    // 作废删除前已发出的 transfer_history 在途请求，防止旧快照写回已删记录。
    state.requestSeq.history += 1;
    state.history = state.history.filter((entry) => entry.id !== id);
    updateHistorySummary();
    renderTransferHistory();
    notify("success", "已删除该条记录，本地文件不受影响");
  } catch {
    notify("error", "删除记录失败，请重试");
  }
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
          <div class="history-icon ${isReceive ? "receive" : "send"}">${isReceive ? ICON.download : ICON.upload}</div>
          <div class="history-main">
            <div class="history-name" title="${esc(item.name)}">${esc(item.name)}</div>
            <div class="history-meta">
              <span>${esc(formatSize(item.size))}</span>
              <span>·</span>
              <span>${esc(formatTime(item.ts))}</span>
              <span class="history-channel-tag">${esc(normalizeChannelLabel(item.channel))}</span>
            </div>
            ${hasPath ? `<div class="history-path" title="${esc(item.path)}">${esc(item.path)}</div>` : ""}
          </div>
          <div class="history-card-actions">
            ${hasPath ? `<button class="history-folder-btn history-row-btn" type="button" data-reveal="${esc(item.path)}" title="在资源管理器中定位并选中该文件" aria-label="在资源管理器中定位">${ICON.folder}</button>` : ""}
            <button class="history-delete-btn history-row-btn danger" type="button" data-delete-history="${esc(item.id)}" title="删除记录（不会删除本地文件）" aria-label="删除记录">${ICON.trash}</button>
          </div>
        </div>`;
    })
    .join("");
  list.querySelectorAll(".history-card.clickable").forEach((card) => {
    card.addEventListener("click", (event) => {
      if (event.target.closest("[data-reveal], [data-delete-history]")) return;
      const cardItem = state.history.find((entry) => entry.id === card.dataset.id);
      const path = card.dataset.path;
      if (!path) {
        notify("info", "未记录本地文件路径");
        return;
      }
      if (cardItem) openLocalFilePreview(cardItem);
    });
  });
  list.querySelectorAll("button[data-reveal]").forEach((btn) => {
    btn.addEventListener("click", (event) => {
      event.stopPropagation();
      call("reveal_path", { path: btn.dataset.reveal }).catch(() => {});
    });
  });
  list.querySelectorAll("button[data-delete-history]").forEach((btn) => {
    btn.addEventListener("click", (event) => {
      event.stopPropagation();
      deleteTransferRecord(btn.dataset.deleteHistory);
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
  // Reopening during a save must show the newest queued snapshot, not the
  // last committed state.settings (which lags until the queue drains).
  const settings = settingsDraftBaseline();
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
  $("settings-save-hint")?.classList.remove("show");
  $("set-auto-clipboard").checked = !!settings.auto_clipboard;
  $("set-notifications").checked = !!settings.receive_notifications;
  $("set-notifications-dnd").checked = settings.notify_dnd_fullscreen !== false;
  syncNotificationsDndVisibility();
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
  $("app").classList.add("settings-open");
  syncSwitchVisuals();
  syncSettingsTopbar();
  view.getBoundingClientRect();
  requestAnimationFrame(() => view.classList.add("open"));
}

function closeSettings() {
  const view = $("settings-view");
  if (!view || view.classList.contains("hidden")) return;
  state.historyView = false;
  $("app").classList.remove("settings-open");
  view.classList.add("closing");
  view.classList.remove("open");
  clearTimeout(settingsCloseTimer);
  settingsCloseTimer = setTimeout(() => {
    view.classList.remove("closing");
    view.classList.add("hidden");
    view.setAttribute("aria-hidden", "true");
    syncSettingsSubview();
  }, 185);
}

const SWITCH_PAD = 3;
const SWITCH_REST_W = 22;
const SWITCH_DRAG_W = 26;

function switchMaxX(label, thumbW) {
  return Math.max(0, (label.clientWidth || 46) - SWITCH_PAD * 2 - thumbW);
}

function switchTrackColor(progress) {
  const p = Math.max(0, Math.min(1, progress));
  const r = Math.round(203 + (99 - 203) * p);
  const g = Math.round(213 + (91 - 213) * p);
  const b = Math.round(225 + (255 - 225) * p);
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

function syncNotificationsDndVisibility() {
  const wrap = $("set-notifications-dnd-wrap");
  const receive = $("set-notifications");
  const dnd = $("set-notifications-dnd");
  if (!wrap || !receive) return;
  const open = !!receive.checked;
  wrap.classList.toggle("open", open);
  wrap.setAttribute("aria-hidden", String(!open));
  if (dnd) dnd.disabled = !open;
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
    button.addEventListener("click", async () => {
      draft.roots.splice(Number(button.dataset.removeRoot), 1);
      renderRoots();
      await saveSettings();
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

let settingsSaveHintTimer = 0;
let settingsSaveSeq = 0;
let settingsSavePending = null;
let settingsSaveInFlight = null;
let settingsSaveActive = false;

function settingsSaveInProgress() {
  return settingsSaveActive || settingsSaveInFlight !== null || settingsSavePending !== null;
}

// The newest unsaved intent, if any, is the right starting point when the
// settings view is opened again. Once the queue drains, state.settings is
// authoritative again.
function settingsDraftBaseline() {
  if (settingsSavePending) return settingsSavePending.snapshot;
  if (settingsSaveInFlight) return settingsSaveInFlight.snapshot;
  return state.settings;
}

function setSettingsSaveBusy(busy) {
  const view = $("settings-view");
  if (!view) return;
  if (busy) view.setAttribute("aria-busy", "true");
  else view.removeAttribute("aria-busy");
}

function showSettingsSaveHint(message = "已自动保存") {
  const hint = $("settings-save-hint");
  if (!hint) return;
  hint.textContent = message;
  hint.classList.add("show");
  clearTimeout(settingsSaveHintTimer);
  settingsSaveHintTimer = setTimeout(() => hint.classList.remove("show"), 1600);
}

// Settings saves are single-flight. While one request is in the backend, newer
// edits replace one pending full snapshot. Snapshots are cumulative: callers
// re-read every simple control from the draft before cloning it. Responses are
// applied only while their request is still the newest one; older events and
// older responses never replace the newer state or its controls.
async function flushSettingsSaves() {
  if (settingsSaveActive) return;
  settingsSaveActive = true;
  setSettingsSaveBusy(true);
  try {
    while (settingsSavePending) {
      const request = settingsSavePending;
      settingsSavePending = null;
      settingsSaveInFlight = request;
      let saved = null;
      let failure = null;
      try {
        saved = await call("save_settings", { settings: request.snapshot }, { quiet: true });
      } catch (error) {
        failure = error;
      } finally {
        if (settingsSaveInFlight === request) settingsSaveInFlight = null;
      }
      if (request.seq !== settingsSaveSeq) {
        request.resolve({ status: "superseded" });
        continue;
      }
      if (failure) {
        // A failed latest save never commits, so its simple controls must not
        // keep showing the rejected values. Free-text fields stay in the DOM
        // and draft so the user can correct or retry them.
        restoreCommittedSettingControls();
        notify("error", friendlyError(failure, "操作失败，请重试"));
      } else {
        state.settings = saved;
        // The settings-changed/power-state events formerly emitted by
        // save_settings were stale-prone. The response is authoritative for
        // the controls; do not rewrite free-text edits made while it was in
        // flight. A fresh power_status still reports kernel errors and expiry.
        syncPowerControls();
        if (request.hint) showSettingsSaveHint();
      }
      try {
        await refreshStatus();
      } catch {
        /* refreshStatus reports its own errors */
      }
      // Put the kernel-state query last: power-state events are ignored while
      // this save is active, so this also catches an automatic expiry or a
      // kernel error that happened while the request/refresh was running.
      if (request.seq === settingsSaveSeq) {
        try {
          const status = await call("power_status", {}, { quiet: true });
          if (request.seq === settingsSaveSeq) applyPowerStatus(status);
        } catch {
          /* keep the saved or restored snapshot already shown above */
        }
      }
      request.resolve({ status: failure ? "failed" : "saved" });
    }
  } finally {
    settingsSaveInFlight = null;
    settingsSaveActive = false;
    setSettingsSaveBusy(false);
    if (settingsSavePending) flushSettingsSaves();
  }
}

function saveSettings({ hint = true } = {}) {
  const draft = state.settingsDraft;
  if (!draft) return Promise.resolve({ status: "skipped" });
  // Pull every non-text control into the draft first so a later edit made
  // while a save is in flight is part of the cumulative pending snapshot.
  draft.device_name = $("set-device-name").value.trim() || draft.device_name || "";
  draft.hotkey = $("set-hotkey").value.trim();
  draft.relay = $("set-relay").value.trim();
  draft.save_dir = $("set-save-dir").value.trim();
  draft.auto_clipboard = $("set-auto-clipboard").checked;
  draft.receive_notifications = $("set-notifications").checked;
  draft.notify_dnd_fullscreen = $("set-notifications-dnd").checked;
  draft.context_menu = $("set-context-menu").checked;
  draft.autostart = $("set-autostart").checked;
  draft.transfer_timeout_secs = Number(
    document.querySelector('input[name="timeout"]:checked')?.value || 600,
  );
  draft.transfer_prevent_sleep = $("power-transfer").checked;
  draft.block_sleep = $("power-block").checked;
  draft.allow_mobile_data_transfers = $("set-mobile-data").checked;
  const request = {
    seq: ++settingsSaveSeq,
    snapshot: JSON.parse(JSON.stringify(draft)),
    hint: Boolean(hint),
    resolve: () => {},
  };
  const promise = new Promise((resolve) => {
    request.resolve = resolve;
  });
  if (settingsSavePending) settingsSavePending.resolve({ status: "superseded" });
  settingsSavePending = request;
  if (!settingsSaveActive) flushSettingsSaves();
  return promise;
}

// Roll back only controls that represent committed server state. Text fields
// and the roots list deliberately keep their failed values for correction or
// retry; every control saveSettings reads back is mirrored in the draft.
function restoreCommittedSettingControls() {
  const settings = state.settings;
  if (!settings) return;
  const draft = state.settingsDraft;
  if (draft) {
    draft.auto_clipboard = !!settings.auto_clipboard;
    draft.receive_notifications = !!settings.receive_notifications;
    draft.notify_dnd_fullscreen = !!settings.notify_dnd_fullscreen;
    draft.context_menu = !!settings.context_menu;
    draft.autostart = !!settings.autostart;
    draft.allow_mobile_data_transfers = !!settings.allow_mobile_data_transfers;
    draft.transfer_prevent_sleep = !!settings.transfer_prevent_sleep;
    draft.block_sleep = !!settings.block_sleep;
    draft.transfer_timeout_secs = Number(settings.transfer_timeout_secs);
  }
  $("set-auto-clipboard").checked = !!settings.auto_clipboard;
  $("set-notifications").checked = !!settings.receive_notifications;
  $("set-notifications-dnd").checked = !!settings.notify_dnd_fullscreen;
  syncNotificationsDndVisibility();
  $("set-context-menu").checked = !!settings.context_menu;
  $("set-autostart").checked = !!settings.autostart;
  $("set-mobile-data").checked = !!settings.allow_mobile_data_transfers;
  syncPowerControls();
}

/* ------------------------------- power ------------------------------- */

// Reflect the backend power state into the settings controls without touching
// the text draft, so automatic expiry and timeout changes stay in sync.
function syncPowerControls() {
  const settings = state.settings;
  if (!settings) return;
  $("power-transfer").checked = !!settings.transfer_prevent_sleep;
  $("power-block").checked = !!settings.block_sleep;
  document.querySelectorAll('input[name="timeout"]').forEach((radio) => {
    radio.checked = Number(radio.value) === Number(settings.transfer_timeout_secs);
  });
  syncSwitchVisuals();
}

function applyPowerStatus(status) {
  if (!status) return;
  if (state.status) state.status.power = status;
  if (state.settings) {
    state.settings.transfer_prevent_sleep = !!status.transfer_prevent_sleep;
    state.settings.block_sleep = !!status.block_sleep;
    if (Number(status.timeout_secs) > 0) {
      state.settings.transfer_timeout_secs = Number(status.timeout_secs);
    }
  }
  syncPowerControls();
  const error = status.error || "";
  if (error && error !== lastPowerError) {
    notify("error", `电源防休眠未生效：${error}`);
  }
  lastPowerError = error;
}

/* ------------------------------- status ------------------------------ */

async function refreshStatus() {
  const requestSeq = ++state.requestSeq.status;
  try {
    const wasOnline = peerOnline();
    const status = await call("get_status");
    if (requestSeq !== state.requestSeq.status) return;
    state.status = status;
    const isOnline = peerOnline();
    if (!isOnline) clearThumbCache();
    if (!isOnline && state.file.expanded) {
      renderFileOffline();
    } else if (isOnline && !wasOnline && state.file.expanded) {
      state.file.loaded = false;
      loadRoots();
    }
    syncBrowsing();
    renderHeader();
  } catch {
    /* handled */
  }
}

/* ------------------------------- events ------------------------------ */

function addRuntimeCleanup(cleanup) {
  if (typeof cleanup !== "function") return;
  if (runtimeDisposed) {
    try {
      cleanup();
    } catch {
      /* already disposed */
    }
    return;
  }
  runtimeCleanups.push(cleanup);
}

function cleanupRuntimeListeners() {
  if (runtimeDisposed) return;
  runtimeDisposed = true;
  while (runtimeCleanups.length) {
    try {
      runtimeCleanups.pop()();
    } catch {
      /* keep releasing the rest */
    }
  }
}

async function listenRuntime(event, handler) {
  const unlisten = await listen(event, handler);
  addRuntimeCleanup(unlisten);
}

async function bindEvents() {
  await listenRuntime("peer-state", (event) => {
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
    if (!isOnline) clearThumbCache();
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
    syncBrowsing();
    renderHeader();
  });

  await listenRuntime("transfer", (event) => applyTransfer(event.payload));
  await listenRuntime("history-updated", () => loadTransferHistory());
  await listenRuntime("feed-updated", () => loadFeed());
  await listenRuntime("feed-cleared", () => {
    state.requestSeq.feed += 1;
    state.feed = [];
    renderFeed();
  });
  await listenRuntime("toast", (event) => notify(event.payload.level, event.payload.message));
  await listenRuntime("core-ready", () => refreshStatus());
  // An event has no request sequence, so a delayed whole-settings event from
  // an older save cannot be distinguished from a newer snapshot and must not
  // overwrite it. The save response above is authoritative; automatic expiry
  // is still consumed below through power-state and the unconditional tick.
  await listenRuntime("settings-changed", () => {});
  await listenRuntime("power-state", (event) => {
    if (settingsSaveInProgress()) return;
    applyPowerStatus(event.payload);
  });
  await listenRuntime("power-tick", (event) => {
    if (state.status) state.status.power = event.payload;
  });
  await listenRuntime("window-visibility", (event) => {
    windowHidden = !event.payload;
    syncBrowsing();
  });
  await listenRuntime("wfd-waiting", (event) => {
    setWfdModal(Boolean(event.payload));
  });
  await listenRuntime("firewall-missing", () => showFirewallModal());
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

async function handleClearLocalData() {
  const button = $("clear-local-data");
  if (button.disabled) return;
  const ok = await confirmDialog(
    "清除全部本机数据与防火墙规则",
    "将清除轻络的配对数据、传输记录、本机配置、缓存目录、开机自启项和防火墙入站规则，随后应用自动退出。此操作不可恢复。",
    "确认清除",
  );
  if (!ok) return;
  button.disabled = true;
  button.textContent = "正在清理…";
  try {
    await call("clear_local_data", {}, { quiet: true });
    clearThumbCache();
    notify("success", "已清理防火墙规则与注册表项，应用退出后将清除本机数据与缓存");
    setTimeout(() => {
      call("quit_app", {}, { quiet: true }).catch(() => {});
    }, 700);
  } catch (error) {
    button.disabled = false;
    button.textContent = "清除全部本机数据与防火墙规则";
    notify("error", friendlyError(error, "清理失败，请重试"));
  }
}

function bindUi() {
  window.addEventListener("pagehide", cleanupRuntimeListeners, { once: true });
  $("confirm-ok").addEventListener("click", (event) => handleConfirmClick(true, event));
  $("confirm-cancel").addEventListener("click", (event) => handleConfirmClick(false, event));
  $("state-button").addEventListener("click", onStateButton);
  $("clear-local-data").addEventListener("click", handleClearLocalData);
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
    if (!state.history.length || historyClearBusy) return;
    historyClearBusy = true;
    const button = $("clear-transfer-history");
    try {
      const ok = await confirmDialog("清空传输记录", "将清空本机上的全部文件传输记录，不会删除已保存的文件。", "确认清空");
      if (!ok) return;
      button.disabled = true;
      await call("clear_transfer_history");
      state.requestSeq.history += 1;
      state.history = [];
      updateHistorySummary();
      renderTransferHistory();
      notify("success", "已清空传输记录");
    } catch {
      /* call() already reported the failure; keep the existing history. */
    } finally {
      historyClearBusy = false;
      button.disabled = false;
    }
  });
  $("settings-view").addEventListener("click", (event) => {
    if (event.target === $("settings-view")) closeSettings();
  });
  bindPhysicalSwitches();
  const feedScroll = $("feed-list");
  const syncContentFade = () => feedScroll.classList.toggle("scrolled", feedScroll.scrollTop > 2);
  feedScroll.addEventListener("scroll", syncContentFade, { passive: true });
  syncContentFade();
  ["settings-main-body", "settings-history-body"].forEach((id) => {
    $(id)?.addEventListener("scroll", syncSettingsTopbar, { passive: true });
  });
  window.addEventListener("resize", moveChipPill);
  requestAnimationFrame(moveChipPill);

  const currentWindow = () => window.__TAURI__?.window?.getCurrentWindow?.();
  $("window-min").addEventListener("click", () => currentWindow()?.minimize().catch(() => {}));
  $("window-close").addEventListener("click", () => {
    windowHidden = true;
    syncBrowsing();
    currentWindow()?.hide().catch(() => {});
  });
  document.addEventListener("visibilitychange", () => {
    windowHidden = document.visibilityState === "hidden";
    syncBrowsing();
  });
  window.addEventListener("focus", () => {
    windowHidden = false;
    syncBrowsing();
  });

  $("file-card").addEventListener("click", (event) => {
    if (event.target.closest("#file-upload")) return;
    if (state.file.expanded) return;
    setFileExpanded(true);
    const peerChannel = String(state.status?.peer?.channel || "");
    const nearFieldReady = peerChannel === "wifi_direct" || peerChannel === "lan" ||
      peerChannel === "local_lan" || peerChannel === "bluetooth";
    if (peerOnline() && !nearFieldReady) {
      call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
    }
  });
  $("file-back").addEventListener("click", () => {
    setFileExpanded(false);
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
  $("file-search").addEventListener("click", (event) => {
    event.stopPropagation();
    if (!state.file.root) {
      notify("info", "进入手机目录后可搜索文件");
      return;
    }
    state.file.searchOpen = !state.file.searchOpen;
    if (!state.file.searchOpen) state.file.searchQuery = "";
    syncFileTitle();
    const input = $("file-search-input");
    if (state.file.searchOpen) {
      input.value = state.file.searchQuery;
      input.focus();
      input.select?.();
    } else {
      input.value = "";
    }
    renderFileList({ animation: "fade" });
  });
  $("file-search-input").addEventListener("input", (event) => {
    state.file.searchQuery = event.target.value || "";
    renderFileList();
  });
  $("file-search-input").addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      event.target.blur();
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeFileSearch();
      renderFileList();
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
    renderFileList({ animation: "fade" });
    if (state.file.expanded && !state.file.entries.length) loadDir(state.file.rel);
  });

  $("clear-feed").addEventListener("click", async () => {
    if (!state.feed.length) return;
    const ok = await confirmDialog("清空动态", "将清空本机上的同步记录，不会删除手机中的内容。");
    if (!ok) return;
    try {
      await call("clear_feed");
      state.requestSeq.feed += 1;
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
    renderFeed({ animateSwitch: true });
  });

  $("send-clipboard").addEventListener("click", async () => {
    try {
      await call("send_local_clipboard");
    } catch {
      /* handled */
    }
  });

  $("qr-close").addEventListener("click", () => closeQr());
  $("qr-code").addEventListener("click", copyQrCode);
  $("qr-code").addEventListener("keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      copyQrCode();
    }
  });

  // Power, timeout, tray-menu and autostart all go through the same full
  // snapshot queue as every other setting. Their backend side effects still
  // run inside save_settings, and an older snapshot can no longer land after
  // (and overwrite) one of these changes.
  $("power-transfer").addEventListener("change", (event) => {
    if (event.target.checked) $("power-block").checked = false;
    syncSwitchVisuals();
    saveSettings({ hint: false });
  });

  $("power-block").addEventListener("change", (event) => {
    if (event.target.checked) $("power-transfer").checked = false;
    syncSwitchVisuals();
    saveSettings({ hint: false });
  });

  document.querySelectorAll('input[name="timeout"]').forEach((radio) => {
    radio.addEventListener("change", (event) => {
      if (!event.target.checked) return;
      saveSettings({ hint: false });
    });
  });

  $("set-context-menu").addEventListener("change", () => saveSettings({ hint: false }));
  $("set-autostart").addEventListener("change", () => saveSettings({ hint: false }));

  $("pick-save-dir").addEventListener("click", async () => {
    try {
      const path = await call("choose_save_dir");
      if (path) {
        $("set-save-dir").value = path;
        await saveSettings();
      }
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
      await saveSettings();
    } catch {
      /* handled */
    }
  });

  $("set-auto-clipboard").addEventListener("change", () => saveSettings({ hint: false }));
  $("set-notifications").addEventListener("change", () => {
    syncNotificationsDndVisibility();
    syncSwitchVisuals();
    saveSettings({ hint: false });
  });
  $("set-notifications-dnd").addEventListener("change", () => saveSettings({ hint: false }));
  $("set-mobile-data").addEventListener("change", () => saveSettings({ hint: false }));
  for (const id of ["set-device-name", "set-hotkey", "set-relay", "set-save-dir"]) {
    const input = $(id);
    input.addEventListener("change", () => saveSettings());
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        input.blur();
      }
    });
  }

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
    if (!event.target.closest("#file-menu-popover, [data-file-menu]")) {
      closeFileMenu();
    }
  });
  $("feed-list").addEventListener("scroll", closeCardMenu, { passive: true });
  $("file-list").addEventListener(
    "scroll",
    () => {
      closeCardMenu();
      closeFileMenu();
    },
    { passive: true },
  );
  $("feed-detail-modal").addEventListener("click", (event) => {
    if (event.target === $("feed-detail-modal")) closeFeedDetail();
  });

  $("preview-close").addEventListener("click", closeFilePreview);
  $("file-preview-modal").addEventListener("click", (event) => {
    if (event.target === $("file-preview-modal")) closeFilePreview();
  });
  $("preview-head-actions").addEventListener("click", (event) => {
    const btn = event.target.closest("[data-preview-head]");
    if (!btn) return;
    event.stopPropagation();
    filePreviewState.onHeadAction?.(btn.dataset.previewHead);
  });
  $("preview-body").addEventListener("click", async (event) => {
    const toggle = event.target.closest("[data-preview-toggle]");
    if (toggle) {
      event.stopPropagation();
      if (toggle.dataset.previewToggle === "mono") filePreviewState.mono = !filePreviewState.mono;
      if (toggle.dataset.previewToggle === "wrap") filePreviewState.wrap = !filePreviewState.wrap;
      renderPreviewTextBody();
      return;
    }
    const actEl = event.target.closest("[data-preview-act]");
    if (!actEl) return;
    event.stopPropagation();
    const act = actEl.dataset.previewAct;
    if (act === "copy-text") {
      try {
        await call("copy_text_to_clipboard", { text: filePreviewState.text }, { quiet: true });
        notify("success", "已复制全文");
      } catch {
        notify("error", "复制失败，请重试");
      }
    }
    if (act === "retry") {
      const retry = filePreviewState.retry;
      filePreviewState.retry = null;
      retry?.();
    }
    if (act === "missing-ok") closeFilePreview();
  });

  $("viewer-close").addEventListener("click", closeViewer);
  $("image-viewer-modal").addEventListener("click", (event) => {
    if (event.target === $("image-viewer-modal")) closeViewer();
  });
  $("viewer-head-actions").addEventListener("click", (event) => {
    const btn = event.target.closest("[data-viewer-head]");
    if (!btn) return;
    event.stopPropagation();
    viewerState.onHeadAction?.(btn.dataset.viewerHead);
  });
  $("viewer-actions").addEventListener("click", (event) => {
    const btn = event.target.closest("[data-viewer-act]");
    if (!btn) return;
    event.stopPropagation();
    viewerState.onAction?.(btn.dataset.viewerAct, btn);
  });
  const viewerStage = $("viewer-stage");
  const viewerImage = $("viewer-image");
  viewerStage.addEventListener(
    "wheel",
    (event) => {
      if ($("image-viewer-modal").classList.contains("hidden") || viewerImage.classList.contains("hidden")) return;
      event.preventDefault();
      setViewerScale(viewerState.scale * (event.deltaY < 0 ? 1.12 : 1 / 1.12), event.clientX, event.clientY);
    },
    { passive: false },
  );
  viewerStage.addEventListener("click", (event) => {
    if (event.target === viewerImage) return;
    if (event.target.closest("button")) return;
    if (viewerState.moved || viewerState.dragging) return;
    closeViewer();
  });
  viewerStage.addEventListener("dblclick", (event) => {
    if (event.target !== viewerImage) return;
    event.preventDefault();
    if (viewerState.scale > 1.05) resetViewerTransform(true);
    else setViewerScale(2.5, event.clientX, event.clientY);
  });
  viewerStage.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || viewerState.scale <= 1.001) return;
    if (viewerImage.classList.contains("hidden")) return;
    if (event.target !== viewerImage && event.target !== viewerStage) return;
    event.preventDefault();
    viewerState.dragging = true;
    viewerState.moved = false;
    viewerState.pointerId = event.pointerId;
    viewerState.startX = event.clientX;
    viewerState.startY = event.clientY;
    viewerState.originPanX = viewerState.panX;
    viewerState.originPanY = viewerState.panY;
    try {
      viewerStage.setPointerCapture(event.pointerId);
    } catch {
      /* capture unavailable */
    }
    viewerImage.classList.add("dragging");
  });
  viewerStage.addEventListener("pointermove", (event) => {
    if (!viewerState.dragging || event.pointerId !== viewerState.pointerId) return;
    const dx = event.clientX - viewerState.startX;
    const dy = event.clientY - viewerState.startY;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) viewerState.moved = true;
    viewerState.panX = viewerState.originPanX + dx;
    viewerState.panY = viewerState.originPanY + dy;
    clampViewerPan();
    applyViewerTransform(false);
  });
  const endViewerDrag = (event) => {
    if (!viewerState.dragging) return;
    if (event && viewerState.pointerId !== null && event.pointerId !== viewerState.pointerId) return;
    viewerState.dragging = false;
    viewerState.pointerId = null;
    viewerImage.classList.remove("dragging");
    try {
      if (event && viewerStage.hasPointerCapture?.(event.pointerId)) viewerStage.releasePointerCapture(event.pointerId);
    } catch {
      /* ignore */
    }
  };
  viewerStage.addEventListener("pointerup", endViewerDrag);
  viewerStage.addEventListener("pointercancel", endViewerDrag);

  document.addEventListener("keydown", (event) => {
    if (!$("zero-traffic-modal").classList.contains("hidden")) {
      if (event.key === "Escape" && !event.repeat) {
        event.preventDefault();
        $("zero-traffic-cancel").click();
      }
      return;
    }
    const confirmOpen = !$("confirm-modal").classList.contains("hidden");
    if (confirmOpen && event.repeat && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      return;
    }
    if (event.key !== "Escape") return;
    if (confirmOpen) {
      if (!event.repeat) $("confirm-cancel").click();
      return;
    }
    if (!$("file-preview-modal").classList.contains("hidden")) {
      closeFilePreview();
      return;
    }
    if (!$("image-viewer-modal").classList.contains("hidden")) {
      closeViewer();
      return;
    }
    if (!$("file-menu-popover").classList.contains("hidden")) {
      closeFileMenu();
      return;
    }
    if (!$("card-menu-popover").classList.contains("hidden")) {
      closeCardMenu();
      return;
    }
    if (state.file.searchOpen) {
      closeFileSearch();
      renderFileList();
      return;
    }
    if (state.file.expanded) {
      setFileExpanded(false);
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
    Promise.resolve(
      webview.onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "over") {
          hero.classList.add("dragging");
          if (peerOnline()) call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
        } else if (payload.type === "leave") {
          hero.classList.remove("dragging");
        } else if (payload.type === "drop") {
          finishDrop();
          sendUploadPaths(payload.paths || []);
        }
      }),
    )
      .then((unlisten) => addRuntimeCleanup(unlisten))
      .catch(() => {});
  } catch {
    /* drag & drop unavailable */
  }
  let webDragDepth = 0;
  const onWebDragEnter = (event) => {
    event.preventDefault();
    webDragDepth += 1;
    if (webDragDepth === 1) {
      hero.classList.add("dragging");
      if (peerOnline()) call("prepare_high_speed", {}, { quiet: true }).catch(() => {});
    }
  };
  const onWebDragOver = (event) => {
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  };
  const onWebDragLeave = (event) => {
    event.preventDefault();
    webDragDepth = Math.max(0, webDragDepth - 1);
    if (webDragDepth === 0) hero.classList.remove("dragging");
  };
  const onWebDrop = (event) => {
    event.preventDefault();
    webDragDepth = 0;
    finishDrop();
    const files = Array.from(event.dataTransfer?.files || []);
    if (!files.length) return;
    if (!peerOnline()) {
      setFileExpanded(true);
      renderFileOffline();
      return;
    }
    const paths = files.map((file) => file.path).filter((path) => typeof path === "string" && path.trim());
    if (paths.length) {
      sendUploadPaths(paths);
      return;
    }
    notify("error", "无法读取拖入文件的路径，请点击上传按钮选择文件");
  };
  window.addEventListener("dragenter", onWebDragEnter);
  window.addEventListener("dragover", onWebDragOver);
  window.addEventListener("dragleave", onWebDragLeave);
  window.addEventListener("drop", onWebDrop);
  addRuntimeCleanup(() => {
    window.removeEventListener("dragenter", onWebDragEnter);
    window.removeEventListener("dragover", onWebDragOver);
    window.removeEventListener("dragleave", onWebDragLeave);
    window.removeEventListener("drop", onWebDrop);
    webDragDepth = 0;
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
