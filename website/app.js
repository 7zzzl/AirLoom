/*
 * 轻络 AirLoom 官网交互脚本
 * 读取 config.js，渲染下载卡片、体积对比条与更新日志，并提供轻量微交互。
 */
(function () {
  "use strict";

  const cfg = window.AIRLOOM_CONFIG || {};
  const doc = document;
  const $ = (selector, root = doc) => root.querySelector(selector);
  const $$ = (selector, root = doc) => Array.from(root.querySelectorAll(selector));

  const PLACEHOLDER_PATTERN = /(your-org|YOUR_)/i;

  const ICONS = {
    download:
      '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4.5v10.5"/><path d="m7.5 10.5 4.5 4.5 4.5-4.5"/><path d="M5 19.5h14"/></svg>',
    windows:
      '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="4" y="4.5" width="7" height="7" rx="1.4"/><rect x="13" y="4.5" width="7" height="7" rx="1.4"/><rect x="4" y="13.5" width="7" height="7" rx="1.4"/><rect x="13" y="13.5" width="7" height="7" rx="1.4"/></svg>',
    android:
      '<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M5.5 12a6.5 6.5 0 0 1 13 0v5a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-5Z"/><path d="m7.8 6.2 1.3 2.1M16.2 6.2l-1.3 2.1"/><path d="M9.5 12h.01M14.5 12h.01"/></svg>'
  };

  const HTML_ESCAPES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };

  function esc(value) {
    return String(value == null ? "" : value).replace(/[&<>"']/g, (ch) => HTML_ESCAPES[ch]);
  }

  function isPlaceholderUrl(url) {
    return typeof url === "string" && PLACEHOLDER_PATTERN.test(url);
  }

  function setText(selector, text) {
    const node = $(selector);
    if (node) node.textContent = text;
  }

  /* ------------------------------ 提示条 ------------------------------ */

  let toastTimer = 0;

  function showToast(message) {
    const toast = $("#toast");
    if (!toast) return;
    toast.textContent = message;
    toast.classList.add("is-visible");
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => toast.classList.remove("is-visible"), 2600);
  }

  async function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch (_) {
        // Fall through to the legacy copy path.
      }
    }

    const previousFocus = doc.activeElement;
    const area = doc.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-9999px";
    area.style.opacity = "0";
    doc.body.appendChild(area);
    area.focus();
    area.select();
    area.setSelectionRange(0, area.value.length);

    let copied = false;
    try {
      copied = doc.execCommand("copy");
    } catch (_) {
      copied = false;
    }
    area.remove();
    if (previousFocus && typeof previousFocus.focus === "function") {
      previousFocus.focus({ preventScroll: true });
    }
    return copied;
  }

  function initContacts() {
    const email = ["su", "7zzzl.dev"].join("@");
    const emailValue = $("[data-contact-email]");
    if (emailValue) emailValue.textContent = email;

    const copyButton = $('[data-contact-action="copy-developer-email"]');
    if (copyButton) copyButton.setAttribute("aria-label", "复制开发者邮箱 " + email);

    $$("[data-contact-action]").forEach((button) => {
      button.addEventListener("click", async () => {
        if (button.dataset.contactAction === "copy-developer-email") {
          const copied = await copyText(email);
          showToast(copied ? "已复制邮箱地址" : "复制失败，请手动复制邮箱");
          return;
        }
        if (button.dataset.contactAction === "friend-egg") {
          showToast("该联系人正在摸鱼，暂不接收反馈");
        }
      });
    });
  }

  /* ------------------------------ 基础配置 ------------------------------ */

  function renderConfig() {
    const version = cfg.version || "0.1.0";
    $$('[data-config="version"]').forEach((node) => {
      node.textContent = "v" + version;
    });

    const req = cfg.requirements || {};
    setText('[data-config="req-win"]', req.windows || "Windows 10/11 64 位");
    setText('[data-config="req-android"]', req.android || "Android 10+");
  }

  function initLinks() {
    const targets = { github: cfg.repoUrl, releases: cfg.releasesUrl };
    $$("[data-link]").forEach((anchor) => {
      const url = targets[anchor.dataset.link];
      if (!url) return;
      anchor.setAttribute("href", url);
      if (isPlaceholderUrl(url)) {
        anchor.addEventListener("click", (event) => {
          event.preventDefault();
          showToast("链接尚未配置：请在 website/config.js 中填写真实地址");
        });
      }
    });
  }

  function initDownloadScroll() {
    const download = $("#download");
    if (!download) return;

    $$("[data-scroll-to-download]").forEach((trigger) => {
      trigger.addEventListener("click", (event) => {
        event.preventDefault();
        const reduceMotion = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        download.scrollIntoView({
          behavior: reduceMotion ? "auto" : "smooth",
          block: "start"
        });
        if (window.history && window.history.replaceState) {
          window.history.replaceState(null, "", "#download");
        }
      });
    });
  }

  /* --------------------------- 下载卡片与体积对比 --------------------------- */

  function systemFor(platform) {
    const req = cfg.requirements || {};
    if (platform === "android") {
      return (req.android || "Android 10+") + " · arm64-v8a";
    }
    return req.windows || "Windows 10/11 64 位";
  }

  function renderDownloads() {
    const grid = $("#download-grid");
    if (!grid) return;

    const items = Array.isArray(cfg.downloads) ? cfg.downloads : [];
    if (!items.length) {
      grid.hidden = true;
      const utils = $(".download-utils");
      if (utils) utils.hidden = true;
      return;
    }

    grid.innerHTML = items
      .map((item, index) => {
        const isAndroid = item.platform === "android";
        const icon = isAndroid ? ICONS.android : ICONS.windows;
        const primary = index === 0;
        const name = item.name || "下载";
        const size = item.size || "待发布";
        const system = systemFor(item.platform);
        const downloadId = item.id || "download-" + (index + 1);

        return `
          <article class="dl-card card lift spotlight${primary ? " dl-card--primary" : ""}" data-download-id="${esc(downloadId)}" data-platform="${esc(item.platform || "")}" data-reveal style="--reveal-delay: ${index * 70}ms">
            <div class="dl-head">
              <span class="dl-icon" aria-hidden="true">${icon}</span>
              ${item.badge ? `<span class="dl-badge">${esc(item.badge)}</span>` : ""}
            </div>
            <h3 class="dl-name">${esc(name)}</h3>
            <p class="dl-desc">${esc(item.description || "")}</p>
            <dl class="dl-specs">
              <div class="dl-spec">
                <dt>适用系统</dt>
                <dd>${esc(system)}</dd>
              </div>
              <div class="dl-spec">
                <dt>安装包大小</dt>
                <dd class="mono">${esc(size)}</dd>
              </div>
            </dl>
            <a class="btn dl-btn" href="${esc(item.url || "#")}" target="_blank" rel="noopener noreferrer" aria-label="下载 ${esc(name)}（${esc(size)}）"><span>下载</span>${ICONS.download}</a>
          </article>`;
      })
      .join("");

    $$(".dl-btn", grid).forEach((link) => {
      link.addEventListener("click", (event) => {
        if (isPlaceholderUrl(link.getAttribute("href"))) {
          event.preventDefault();
          showToast("下载直链尚未配置：请在 website/config.js 中填写真实地址");
        }
      });
    });
  }

  function renderSizeBars() {
    const host = $("#size-bars");
    if (!host) return;

    const items = (Array.isArray(cfg.downloads) ? cfg.downloads : []).map((item, index) => ({
      ...item,
      index,
      mb: parseFloat(String(item.size || "").replace(/[^\d.]/g, "")) || 0
    }));

    if (!items.length) {
      const wrap = host.closest(".build-size");
      if (wrap) wrap.hidden = true;
      return;
    }

    const max = Math.max(...items.map((item) => item.mb), 1);
    const sorted = items.slice().sort((a, b) => b.mb - a.mb || a.index - b.index);

    host.innerHTML = sorted
      .map((item) => {
        const pct = Math.max(8, Math.round((item.mb / max) * 100));
        return `
          <div class="size-row">
            <div class="size-row-head">
              <span class="size-name">${esc(item.name || "安装包")}</span>
              <span class="size-val mono">${esc(item.size || "—")}</span>
            </div>
            <div class="size-track" aria-hidden="true"><span class="size-fill" style="--w: ${pct}%"></span></div>
          </div>`;
      })
      .join("");
  }

  /* ------------------------------ 更新日志 ------------------------------ */

  function renderChangelog() {
    const host = $("#changelog-list");
    if (!host) return;

    const entries = Array.isArray(cfg.changelog) ? cfg.changelog : [];
    if (!entries.length) {
      const col = host.closest(".log-col");
      if (col) col.hidden = true;
      return;
    }

    host.innerHTML =
      '<div class="timeline">' +
      entries
        .map((entry, index) => {
          const changes = Array.isArray(entry.changes) ? entry.changes : [];
          return `
            <article class="timeline-item">
              <div class="timeline-head">
                <span class="log-version mono">v${esc(entry.version || "")}</span>
                ${index === 0 ? '<span class="log-badge">最新</span>' : ""}
                ${entry.title ? `<span class="log-title">${esc(entry.title)}</span>` : ""}
              </div>
              <ul class="log-list">
                ${changes.map((line) => `<li>${esc(line)}</li>`).join("")}
              </ul>
            </article>`;
        })
        .join("") +
      "</div>";
  }

  /* ------------------------------ 架构图通道悬停 ------------------------------ */

  function initLaneFocus() {
    const lanes = $(".arch-lanes");
    if (!lanes) return;
    if (!window.matchMedia("(hover: hover) and (pointer: fine)").matches) return;

    $$(".lane-pill[data-lane]", lanes).forEach((pill) => {
      const lane = pill.dataset.lane;
      pill.addEventListener("pointerenter", (event) => {
        if (event.pointerType && event.pointerType !== "mouse") return;
        lanes.dataset.active = lane;
      });
      pill.addEventListener("pointerleave", (event) => {
        if (event.pointerType && event.pointerType !== "mouse") return;
        lanes.removeAttribute("data-active");
      });
    });
  }

  /* ------------------------------ 卡片鼠标追光 ------------------------------ */

  function initSpotlight() {
    const nodes = $$(".spotlight");
    if (!nodes.length) return;

    const finePointer = window.matchMedia("(hover: hover) and (pointer: fine)");
    const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
    if (!finePointer.matches || reduceMotion.matches) return;

    nodes.forEach((node) => {
      let frame = 0;
      let x = 0;
      let y = 0;

      const paint = () => {
        frame = 0;
        node.style.setProperty("--mouse-x", x + "px");
        node.style.setProperty("--mouse-y", y + "px");
      };

      node.addEventListener("pointerenter", (event) => {
        if (event.pointerType && event.pointerType !== "mouse") return;
        node.classList.add("is-lit");
      });

      node.addEventListener("pointermove", (event) => {
        if (event.pointerType && event.pointerType !== "mouse") return;
        const rect = node.getBoundingClientRect();
        x = Math.round(event.clientX - rect.left);
        y = Math.round(event.clientY - rect.top);
        if (!frame) frame = window.requestAnimationFrame(paint);
      });

      node.addEventListener("pointerleave", () => {
        node.classList.remove("is-lit");
        if (frame) {
          window.cancelAnimationFrame(frame);
          frame = 0;
        }
      });
    });
  }

  /* ------------------------------ 滚动入场 ------------------------------ */

  function initReveal() {
    const nodes = $$("[data-reveal]");
    if (!nodes.length) return;

    const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (!("IntersectionObserver" in window) || reduceMotion) {
      nodes.forEach((node) => node.classList.add("is-inview"));
      return;
    }

    // 只有观察器就绪后才隐藏初始状态，脚本失败时内容始终可见
    doc.documentElement.classList.add("reveal-ready");

    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          entry.target.classList.add("is-inview");
          observer.unobserve(entry.target);
        });
      },
      { rootMargin: "0px 0px -6% 0px", threshold: 0.08 }
    );

    nodes.forEach((node) => observer.observe(node));
  }

  /* ------------------------------ 问答网格折叠 ------------------------------ */

  function initAccordions() {
    const items = $$(".faq-item");
    if (!items.length) return;

    const setOpen = (item, open) => {
      const trigger = $(".faq-trigger", item);
      const panel = $(".faq-panel", item);
      item.classList.toggle("is-open", open);
      if (trigger) trigger.setAttribute("aria-expanded", String(open));
      if (panel) {
        panel.toggleAttribute("inert", !open);
        panel.setAttribute("aria-hidden", String(!open));
      }
    };

    items.forEach((item) => {
      const trigger = $(".faq-trigger", item);
      if (!trigger) return;
      trigger.addEventListener("click", () => {
        const willOpen = !item.classList.contains("is-open");
        if (willOpen) {
          items.forEach((other) => {
            if (other !== item && other.classList.contains("is-open")) setOpen(other, false);
          });
        }
        setOpen(item, willOpen);
      });
    });
  }

  /* --------------------------------- 启动 --------------------------------- */

  function init() {
    renderConfig();
    initLinks();
    initContacts();
    renderDownloads();
    initDownloadScroll();
    renderSizeBars();
    renderChangelog();
    initLaneFocus();
    initSpotlight();
    initReveal();
    initAccordions();
  }

  if (doc.readyState === "loading") {
    doc.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
