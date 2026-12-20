//! Zero-residue cleanup for the portable build and the NSIS uninstaller
//! counterpart on the AppData side.
//!
//! Some directories (notably the WebView2 `EBWebView` cache) are locked while
//! the app is running. The portable cleanup therefore removes the registry
//! integrations immediately, removes the firewall rule, and starts a detached,
//! windowless PowerShell helper that waits for this process to exit before
//! deleting the per-user data/cache directories.

use std::env;
use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
use winreg::RegKey;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Per-user directories owned by AirLoom. The legacy `%LOCALAPPDATA%\AirLoom`
/// install directory is handled by the NSIS uninstaller rather than this list.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(appdata) = env::var_os("APPDATA") {
        let base = PathBuf::from(appdata);
        dirs.push(base.join("AirLoom"));
        dirs.push(base.join("app.airloom.desktop"));
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("app.airloom.desktop"));
    }
    dirs
}

/// Remove startup registration and the Explorer context-menu integration.
pub fn clear_integrations() -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
        Ok(run) => {
            for name in ["AirLoom", "airloom-desktop", "app.airloom.desktop"] {
                match run.delete_value(name) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => return Err(format!("删除开机自启项失败：{err}")),
                }
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(format!("打开开机自启键失败：{err}")),
    }
    crate::context_menu::unregister()
}

/// Schedule deletion of per-user data/cache directories after this process
/// exits. Returns after the helper has been successfully started.
pub fn schedule_after_exit_cleanup() -> Result<(), String> {
    let dirs = data_dirs();
    let paths = dirs
        .iter()
        .map(|dir| format!("'{}'", powershell_quote(&dir.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(", ");
    let script = format!(
        "$targetPid = {pid}\n\
         try {{ Wait-Process -Id $targetPid -Timeout 120 -ErrorAction SilentlyContinue }} catch {{}}\n\
         Start-Sleep -Milliseconds 400\n\
         $paths = @({paths})\n\
         foreach ($path in $paths) {{\n\
         \x20 if (-not (Test-Path -LiteralPath $path)) {{ continue }}\n\
         \x20 for ($attempt = 0; $attempt -lt 12; $attempt++) {{\n\
         \x20   try {{ Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop }} catch {{}}\n\
         \x20   if (-not (Test-Path -LiteralPath $path)) {{ break }}\n\
         \x20   Start-Sleep -Milliseconds 500\n\
         \x20 }}\n\
         }}\n",
        pid = std::process::id(),
        paths = paths
    );
    let encoded = encode_powershell(&script);
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("无法启动清理进程：{err}"))
}

fn powershell_quote(value: &str) -> String {
    value.replace('\'', "''")
}

fn encode_powershell(script: &str) -> String {
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    STANDARD.encode(utf16)
}

/// Tauri command backing the portable "清除全部本机数据与防火墙规则" button.
#[tauri::command]
pub async fn clear_local_data() -> Result<String, String> {
    tokio::task::spawn_blocking(|| {
        crate::firewall::remove_rules()?;
        clear_integrations()?;
        schedule_after_exit_cleanup()?;
        Ok("已清理防火墙规则与注册表项，本机数据将在应用退出后清除。".to_string())
    })
    .await
    .map_err(|err| format!("清理任务失败：{err}"))?
}

#[cfg(test)]
mod tests {
    use super::{encode_powershell, powershell_quote};

    #[test]
    fn quotes_apostrophes_for_powershell_literals() {
        assert_eq!(powershell_quote(r"C:\Users\O'Brien"), r"C:\Users\O''Brien");
    }

    #[test]
    fn encodes_utf16le_for_powershell() {
        let encoded = encode_powershell("abc");
        assert_eq!(encoded, "YQBiAGMA");
    }
}
