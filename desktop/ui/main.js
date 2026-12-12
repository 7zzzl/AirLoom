// AirLoom desktop shell — minimal interaction for the scaffold.
// All network/file logic lives in airloom-core (Rust) and will be wired
// through Tauri commands in the next stage; this file never darkens the UI.

const fileCardToggle = document.querySelector("#file-card-toggle");
const fileBody = document.querySelector("#file-body");
const fileHint = document.querySelector("#file-card-hint");

fileCardToggle.addEventListener("click", () => {
  const expanded = fileCardToggle.getAttribute("aria-expanded") === "true";
  fileCardToggle.setAttribute("aria-expanded", String(!expanded));
  fileBody.hidden = expanded;
  fileHint.textContent = expanded ? "点击展开" : "点击收起";
});

const settings = document.querySelector("#settings");
document.querySelector("#settings-button").addEventListener("click", () => {
  if (!settings.open) settings.showModal();
});

document.querySelector("#pair-button").addEventListener("click", () => {
  // Pairing UI (QR / code) arrives with the core FFI bridge.
  fileHint.textContent = "等待 airloom-core 接入";
});
