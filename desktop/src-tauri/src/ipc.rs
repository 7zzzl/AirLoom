//! Single-instance IPC and Explorer/CLI entry points.
//!
//! A loopback TCP line protocol avoids a second webview when Explorer invokes
//! the app with `--send-to-phone` or `--copy-image-to-phone`.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use airloom_core::{AirLoomCore, ImageTarget};
use tauri::{AppHandle, Manager};
use tokio::io::AsyncBufReadExt;

use crate::feed::{self, FeedItem};
use crate::state::{self, AppState, toast};

pub const IPC_PORT: u16 = 47_963;

/// Sends argv to a running instance. Returns true when one accepted it.
pub fn forward_if_running(args: &[String]) -> bool {
    if args.is_empty() {
        return false;
    }
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", IPC_PORT)) else {
        return false;
    };
    let Ok(line) = serde_json::to_string(args) else {
        return false;
    };
    if stream.write_all(line.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.write_all(b"\n");
    true
}

/// Starts the loopback listener for a running instance.
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            match tokio::net::TcpListener::bind(("127.0.0.1", IPC_PORT)).await {
                Ok(listener) => {
                    loop {
                        let (socket, _) = match listener.accept().await {
                            Ok(pair) => pair,
                            Err(_) => break,
                        };
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let (reader, _) = socket.into_split();
                            let mut lines = tokio::io::BufReader::new(reader).lines();
                            if let Ok(Some(line)) = lines.next_line().await {
                                if let Ok(args) = serde_json::from_str::<Vec<String>>(&line) {
                                    handle_args(&app, args);
                                }
                            }
                        });
                    }
                }
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    });
}

pub fn handle_args(app: &AppHandle, args: Vec<String>) {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--copy-image-to-phone" => {
                if let Some(path) = iter.next() {
                    let app = app.clone();
                    let path = path.clone();
                    tauri::async_runtime::spawn(async move {
                        send_image(&app, &path).await;
                    });
                }
            }
            "--send-to-phone" => {
                if let Some(path) = iter.next() {
                    let app = app.clone();
                    let path = path.clone();
                    tauri::async_runtime::spawn(async move {
                        send_file(&app, &path).await;
                    });
                }
            }
            _ => {}
        }
    }
}

fn format_for(path: &Path) -> String {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .filter(|ext| !ext.is_empty())
        .unwrap_or_else(|| "png".to_string())
}

async fn send_image(app: &AppHandle, path: &str) -> bool {
    let file = Path::new(path);
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(err) => {
            toast(app, "error", format!("读取图片失败：{err}"));
            return false;
        }
    };
    let core = match app.state::<AppState>().core() {
        Some(core) => core,
        None => {
            toast(app, "error", "核心尚未就绪");
            return false;
        }
    };
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "image.png".to_string());
    match core
        .send_clipboard_image(&bytes, &format_for(file), ImageTarget::Clipboard, Some(name))
        .await
    {
        Ok(()) => {
            let dims = feed::image_dims(&bytes);
            feed::push(
                app,
                FeedItem {
                    id: feed::new_id(),
                    ts: feed::now_ms(),
                    kind: "clipboard".into(),
                    title: "图片 · 本机".into(),
                    text: None,
                    preview: feed::preview_data_url(&bytes),
                    path: Some(path.to_string()),
                    source: "local".into(),
                    width: dims.map(|value| value.0).unwrap_or(0),
                    height: dims.map(|value| value.1).unwrap_or(0),
                    raw: Some(bytes),
                    ..Default::default()
                },
            );
            toast(app, "success", "图片已发送到手机剪贴板");
            true
        }
        Err(err) => {
            toast(app, "error", format!("发送失败：{err}"));
            false
        }
    }
}

async fn send_file(app: &AppHandle, path: &str) -> bool {
    let source = Path::new(path);
    if !source.is_file() {
        toast(app, "error", "只能发送普通文件");
        return false;
    }
    let outbox = state::outbox_dir();
    let _ = std::fs::create_dir_all(&outbox);
    let base = source
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let mut name = base.clone();
    let mut index = 1;
    while outbox.join(&name).exists() {
        name = format!("{}_{index}_{base}", feed::now_ms());
        index += 1;
        if index > 100 {
            break;
        }
    }
    if let Err(err) = std::fs::copy(source, outbox.join(&name)) {
        toast(app, "error", format!("复制到发送区失败：{err}"));
        return false;
    }
    let Some(core) = app.state::<AppState>().core() else {
        toast(app, "error", "核心尚未就绪");
        return false;
    };
    let res = core.push_file("outbox", &name).await;
    let _ = std::fs::remove_file(outbox.join(&name));
    match res {
        Ok(_) => {
            toast(app, "success", "已发送到手机");
            true
        }
        Err(err) => {
            let reason = err.to_string();
            if reason.contains("WFD_ZERO_TRAFFIC_TIMEOUT") || reason.contains("WFD_UNSUPPORTED") {
                toast(
                    app,
                    "error",
                    format!("已暂停以避免消耗移动数据：{reason}（可开启「允许使用移动数据传输文件」或在应用内改用中继）"),
                );
            } else {
                toast(app, "error", format!("发送失败：{reason}"));
            }
            false
        }
    }
}

/// Exposed for the core to keep a strong reference if needed.
#[allow(dead_code)]
pub type SharedCore = Arc<AirLoomCore>;
