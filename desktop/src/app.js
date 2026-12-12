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
  feed: [],
  filter: "all",
  transfers: new Map(),
  file: {
    expanded: false,
    loaded: false,
    roots: [],
    root: "",
    rootLabel: "",
    rel: "",
    entries: [],
    view: "list",
  },
  settingsDraft: null,
  thumbCache: new Map(),
  dragHighlight: false,
};

/* ------------------------------- helpers ------------------------------- */

function notify(level, message) {
  const container = $("toast-container");
  const toast = document.createElement("div");
  toast.className = `toast ${level === "error" ? "error" : ""}`;
  toast.textContent = message;
  container.appendChild(toast);
  setTimeout(() => toast.remove(), 2600);
}

async function call(command, args) {
  try {
    return await invoke(command, args || {});
  } catch (error) {
    notify("error", typeof error === "string" ? error : error?.message || "操作失败");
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

function renderHeader() {
  const button = $("state-button");
  const dot = $("state-dot");
  const name = $("device-name");
  const cta = $("pair-cta");
  const tag = $("channel-tag");

  dot.className = "dot dot-unpaired";
  name.className = "device-name";
  name.textContent = "未配对";
  cta.classList.remove("hidden");
  tag.classList.add("hidden");
  button.title = "点击扫码配对";

  const status = state.status;
  if (!status) return;
  const trusted = trustedList();
  const peer = status.peer;

  if (peer && peer.online) {
    dot.className = "dot dot-online";
    name.className = "device-name";
    name.textContent = peer.device_name || trusted[0]?.device_name || "已配对设备";
    cta.classList.add("hidden");
    tag.textContent = peer.channel_label || "";
    tag.classList.toggle("hidden", !peer.channel_label);
    button.title = "已配对在线";
    return;
  }

  if (trusted.length > 0) {
    dot.className = "dot dot-standby";
    name.className = "device-name standby";
    name.textContent = trusted[0]?.device_name || "已配对设备";
    cta.classList.add("hidden");
    tag.classList.add("hidden");
    button.title = "点击重新连接";
  }
}

async function onStateButton() {
  const status = state.status;
  if (!status) return;
  const trusted = trustedList();
  if (trusted.length === 0) {
    openQr();
    return;
  }
  if (status.peer?.online) return;
  notify("error", "正在重新连接…");
  try {
    const ok = await call("reconnect");
    if (!ok) notify("error", "暂时无法连接，请确认手机端在线");
  } catch {
    /* toast already shown */
  }
}

/* ------------------------------ pairing ------------------------------- */

async function openQr() {
  $("qr-modal").classList.remove("hidden");
  $("qr-image").removeAttribute("src");
  $("qr-code").textContent = "------";
  try {
    const data = await call("pairing_payload");
    fillQr(data);
  } catch {
    $("qr-modal").classList.add("hidden");
  }
}

function fillQr(data) {
  $("qr-image").src = data.qr;
  const code = String(data.code || "");
  $("qr-code").textContent = code.length === 6 ? `${code.slice(0, 3)} ${code.slice(3)}` : code || "------";
  $("qr-device").textContent = `${data.device_name || ""} · ${data.node_id || ""}`;
}

async function refreshQr() {
  try {
    fillQr(await call("refresh_code"));
  } catch {
    /* handled */
  }
}

/* ---------------------------- file browser ---------------------------- */

function setFileExpanded(expanded) {
  state.file.expanded = expanded;
  $("file-body").classList.toggle("hidden", !expanded);
  $("file-chevron").classList.toggle("open", expanded);
  $("file-summary").classList.toggle("hidden", expanded);
  call("set_browsing", { active: expanded && state.file.loaded }).catch(() => {});
  if (expanded && !state.file.loaded) {
    loadRoots();
  }
}

async function loadRoots() {
  try {
    const roots = await call("list_roots");
    state.file.roots = roots;
    if (!roots.length) {
      $("file-list").innerHTML = `<div class="file-empty">手机端尚未开放目录</div>`;
      return;
    }
    state.file.root = roots[0].id;
    state.file.rootLabel = roots[0].label;
    state.file.loaded = true;
    await loadDir("");
  } catch {
    $("file-list").innerHTML = `<div class="file-empty">无法读取手机目录，请确认设备在线</div>`;
  }
}

async function loadDir(rel) {
  if (!state.file.root) return;
  try {
    const entries = await call("list_dir", { root: state.file.root, rel });
    state.file.rel = rel;
    state.file.entries = entries;
    renderBreadcrumb();
    renderFileList();
    if (state.file.expanded) call("set_browsing", { active: true }).catch(() => {});
  } catch {
    /* handled */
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
  const parts = state.file.rel.split("/").filter(Boolean);
  const segments = [state.file.rootLabel, ...parts];
  crumbs.innerHTML = segments
    .map((segment, index) => {
      const target = parts.slice(0, index).join("/");
      const label = index === 0 ? `${segment}${state.file.roots.length > 1 ? " ⇄" : ""}` : segment;
      return `<button data-rel="${esc(target)}" data-root="${index === 0 ? 1 : 0}" title="${index === 0 && state.file.roots.length > 1 ? "点击切换根目录" : esc(segment)}">${esc(label)}</button>`;
    })
    .join('<span class="sep">/</span>');
  crumbs.querySelectorAll("button").forEach((element) => {
    element.addEventListener("click", () => {
      const target = element.dataset.rel || "";
      if (element.dataset.root === "1" && state.file.roots.length > 1) {
        const index = state.file.roots.findIndex((root) => root.id === state.file.root);
        const next = state.file.roots[(index + 1) % state.file.roots.length];
        state.file.root = next.id;
        state.file.rootLabel = next.label;
        loadDir("");
        return;
      }
      loadDir(target);
    });
  });
}

function fileIcon(entry) {
  if (entry.isDir) return "📁";
  if (entry.isImage) return "🖼";
  const name = entry.name.toLowerCase();
  if (/\.(zip|rar|7z|tar|gz)$/.test(name)) return "🗜";
  if (/\.(mp4|mov|mkv|avi|webm)$/.test(name)) return "🎬";
  if (/\.(mp3|wav|flac|aac|m4a)$/.test(name)) return "🎵";
  if (/\.(pdf)$/.test(name)) return "📕";
  if (/\.(docx?|txt|md)$/.test(name)) return "📄";
  return "📄";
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

async function downloadRemote(entry) {
  try {
    const path = await call("download", {
      root: state.file.root,
      rel: joinRel(entry.name),
    });
    notify("success", `已保存到 ${path}`);
  } catch {
    /* handled */
  }
}

function confirmDialog(title, text) {
  return new Promise((resolve) => {
    $("confirm-title").textContent = title;
    $("confirm-text").textContent = text;
    const modal = $("confirm-modal");
    modal.classList.remove("hidden");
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
  try {
    const paths = await call("upload_dialog");
    if (!paths || !paths.length) return;
    const count = await call("upload_paths", { paths });
    if (count > 0) notify("success", `已发送 ${count} 个文件`);
  } catch {
    /* handled */
  }
}

/* ------------------------------- feed -------------------------------- */

function feedIcon(kind) {
  if (kind === "notification") return "🔔";
  if (kind === "file") return "📦";
  return "📋";
}

function renderFeed() {
  const container = $("feed-list");
  const items = state.feed.filter((item) => state.filter === "all" || item.kind === state.filter);
  if (!items.length) {
    container.innerHTML = `<div class="feed-empty">暂无同步记录</div>`;
    return;
  }
  container.innerHTML = items
    .map((item) => {
      const preview = item.preview
        ? `<img class="feed-preview" alt="预览" src="${item.preview}" />`
        : "";
      const body = item.text
        ? `<div class="feed-body">${esc(item.text)}</div>`
        : item.path
          ? `<div class="feed-file-path">${esc(item.path)}</div>`
          : "";
      const title = item.title || (item.kind === "notification" ? "通知" : "剪贴板");
      return `
      <button class="feed-item" data-id="${esc(item.id)}" type="button">
        <div class="feed-icon ${esc(item.kind)}">${feedIcon(item.kind)}</div>
        <div class="feed-main">
          <div class="feed-title">
            <span>${esc(title)}</span>
            <span class="feed-source">${item.source === "peer" ? "手机" : "本机"}</span>
            <span class="feed-time">${formatTime(item.ts)}</span>
          </div>
          ${body}
          ${preview}
        </div>
      </button>`;
    })
    .join("");
  container.querySelectorAll(".feed-item").forEach((element) => {
    element.addEventListener("click", () => {
      const item = state.feed.find((entry) => entry.id === element.dataset.id);
      if (item && item.path && !item.text && !item.preview) {
        call("reveal_path", { path: item.path }).catch(() => {});
        return;
      }
      call("copy_feed", { id: element.dataset.id })
        .then(() => notify("success", "已重新复制"))
        .catch(() => {});
    });
  });
}

async function loadFeed() {
  try {
    state.feed = await call("feed_items");
    renderFeed();
  } catch {
    /* handled */
  }
}

/* ----------------------------- transfers ----------------------------- */

function renderTransfers() {
  const entries = [...state.transfers.values()].filter(
    (transfer) => transfer.state === "active" || transfer.state === "paused",
  );
  const bar = $("transfer-bar");
  bar.classList.toggle("hidden", entries.length === 0);
  if (!entries.length) return;
  $("transfer-list").innerHTML = entries
    .map((transfer) => {
      const total = transfer.total || 0;
      const percent = total ? Math.min(100, Math.round((transfer.transferred / total) * 100)) : 0;
      const paused = transfer.state === "paused";
      const direction = transfer.direction === "receive" ? "接收" : "发送";
      const action = paused ? "resume" : "pause";
      const actionLabel = paused ? "续传" : "暂停";
      return `
        <div class="transfer-item" data-id="${esc(transfer.transfer_id)}">
          <div class="transfer-main">
            <div class="transfer-title">
              <span class="transfer-name" title="${esc(transfer.name)}">${esc(direction)} · ${esc(transfer.name)}</span>
              <span class="transfer-percent">${percent}%</span>
            </div>
            <div class="transfer-track">
              <div class="transfer-fill ${paused ? "paused" : ""}" style="width:${percent}%"></div>
            </div>
            ${transfer.error ? `<div class="transfer-percent" style="color:var(--danger)">${esc(transfer.error)}</div>` : ""}
          </div>
          <div class="transfer-actions">
            <button class="file-action" data-transfer="${esc(transfer.transfer_id)}" data-action="${action}">${actionLabel}</button>
            <button class="file-action danger" data-transfer="${esc(transfer.transfer_id)}" data-action="cancel">取消</button>
          </div>
        </div>`;
    })
    .join("");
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
  state.transfers.set(update.transfer_id, update);
  if (["completed", "failed", "cancelled"].includes(update.state)) {
    setTimeout(() => {
      const current = state.transfers.get(update.transfer_id);
      if (current && current.state === update.state) {
        state.transfers.delete(update.transfer_id);
        renderTransfers();
      }
    }, 2600);
  }
  renderTransfers();
  if (update.state === "completed") loadFeed();
}

/* ------------------------------ settings ----------------------------- */

function openSettings() {
  const settings = state.settings;
  if (!settings) return;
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
  $("set-relay").value = settings.relay || "";
  renderRoots();
  renderPeers();
  $("settings-view").classList.remove("hidden");
}

function closeSettings() {
  $("settings-view").classList.add("hidden");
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
        <span>${esc(peer.device_name || "已配对设备")}</span>
        <span class="path" title="${esc(peer.node_id)}">${esc(String(peer.node_id).slice(0, 12))}…</span>
        <button class="file-action danger" data-forget="${esc(peer.node_id)}">移除</button>
      </div>`,
    )
    .join("");
  container.querySelectorAll("button[data-forget]").forEach((button) => {
    button.addEventListener("click", async () => {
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
  draft.device_name = draft.device_name || "";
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
    state.status = await call("get_status");
    renderHeader();
  } catch {
    /* handled */
  }
}

/* ------------------------------- events ------------------------------ */

async function bindEvents() {
  await listen("peer-state", (event) => {
    const peer = event.payload;
    if (state.status) state.status.peer = peer || null;
    if (!peer || !peer.online) {
      // Keep whatever we know; the top bar renders standby from trusted list.
    }
    renderHeader();
  });

  await listen("transfer", (event) => applyTransfer(event.payload));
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
}

function bindUi() {
  $("state-button").addEventListener("click", onStateButton);
  $("settings-toggle").addEventListener("click", openSettings);
  $("settings-back").addEventListener("click", closeSettings);

  $("file-head").addEventListener("click", () => setFileExpanded(!state.file.expanded));
  $("file-back").addEventListener("click", () => loadDir(parentRel(state.file.rel)));
  $("file-refresh").addEventListener("click", () => loadDir(state.file.rel));
  $("file-upload").addEventListener("click", uploadDialog);
  $("file-view-toggle").addEventListener("click", () => {
    state.file.view = state.file.view === "list" ? "grid" : "list";
    $("file-view-toggle").classList.toggle("active", state.file.view === "grid");
    $("file-view-toggle").textContent = state.file.view === "list" ? "▦" : "☰";
    renderFileList();
    if (state.file.expanded && !state.file.entries.length) loadDir(state.file.rel);
  });

  $("feed-chips").addEventListener("click", (event) => {
    const chip = event.target.closest(".chip");
    if (!chip) return;
    state.filter = chip.dataset.filter;
    document.querySelectorAll(".chip").forEach((element) => element.classList.toggle("active", element === chip));
    renderFeed();
  });

  $("send-clipboard").addEventListener("click", async () => {
    try {
      await call("send_local_clipboard");
    } catch {
      /* handled */
    }
  });

  $("qr-close").addEventListener("click", () => $("qr-modal").classList.add("hidden"));
  $("qr-refresh").addEventListener("click", refreshQr);

  $("power-transfer").addEventListener("change", async (event) => {
    const enabled = event.target.checked;
    if (enabled) $("power-block").checked = false;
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

  $("export-logs").addEventListener("click", async () => {
    try {
      const path = await call("export_logs");
      if (path) notify("success", `日志已导出到 ${path}`);
    } catch {
      /* handled */
    }
  });

  // Drag & drop files onto the card.
  try {
    const webview = window.__TAURI__.webview.getCurrentWebview();
    webview.onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "over") {
        $("file-card").classList.add("dragging");
      } else if (payload.type === "leave") {
        $("file-card").classList.remove("dragging");
      } else if (payload.type === "drop") {
        $("file-card").classList.remove("dragging");
        const paths = payload.paths || [];
        call("upload_paths", { paths })
          .then((count) => {
            if (count > 0) notify("success", `已发送 ${count} 个文件`);
          })
          .catch(() => {});
      }
    });
  } catch {
    /* drag & drop unavailable */
  }
}

/* -------------------------------- boot ------------------------------- */

(async function boot() {
  bindUi();
  await bindEvents();
  try {
    state.settings = await call("get_settings");
  } catch {
    /* handled */
  }
  await refreshStatus();
  await loadFeed();
  try {
    const transfers = await call("transfers");
    transfers.forEach((transfer) => state.transfers.set(transfer.transfer_id, transfer));
    renderTransfers();
  } catch {
    /* handled */
  }
  setInterval(refreshStatus, 4000);
})();
