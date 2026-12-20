//! Windows firewall diagnostics and one-click inbound allow rule.
//!
//! The temporary Wi-Fi Direct hotspot lands on the Windows "Public" network
//! profile (unidentified network). If the firewall has no enabled inbound allow
//! rule for the current executable covering both Private and Public, the phone
//! connects to the hotspot successfully but its TCP handshake to our listener
//! silently times out. We check silently at startup and only prompt when the
//! rule is genuinely missing.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::{Interface, PCWSTR};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NetFwPolicy2, NET_FW_ACTION_ALLOW,
    NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const RULE_NAME: &str = "AirLoom";

/// Best-effort silent check used at startup. Any API failure is treated as
/// "no prompt" so we never nag the user because of an unrelated COM hiccup.
pub fn is_firewall_allowed() -> bool {
    match check_firewall_rule() {
        Ok(allowed) => allowed,
        Err(err) => {
            eprintln!("[airloom] firewall check skipped: {err}");
            true
        }
    }
}

/// Returns `true` if an enabled inbound allow rule for the current executable
/// covers both the Private and Public profiles.
fn check_firewall_rule() -> Result<bool, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let initialized = init.0 >= 0;
        let result = check_firewall_rule_inner();
        if initialized {
            CoUninitialize();
        }
        result
    }
}

unsafe fn check_firewall_rule_inner() -> Result<bool, String> {
    let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
        .map_err(|err| format!("CoCreateInstance(NetFwPolicy2): {err}"))?;
    let rules: INetFwRules = policy
        .Rules()
        .map_err(|err| format!("NetFwPolicy2.Rules: {err}"))?;
    let exe = std::env::current_exe()
        .map_err(|err| format!("current_exe: {err}"))?;
    let enumerator: IEnumVARIANT = rules
        ._NewEnum()
        .map_err(|err| format!("NetFwRules._NewEnum: {err}"))?
        .cast()
        .map_err(|err| format!("IEnumVARIANT cast: {err}"))?;

    loop {
        let mut item = [VARIANT::default()];
        let mut fetched = 0u32;
        let _ = enumerator.Next(&mut item, &mut fetched);
        if fetched == 0 {
            break;
        }
        let Ok(dispatch) = IDispatch::try_from(&item[0]) else {
            continue;
        };
        let Ok(rule) = dispatch.cast::<INetFwRule>() else {
            continue;
        };
        if rule_matches(&rule, &exe) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn rule_matches(rule: &INetFwRule, exe: &Path) -> bool {
    let enabled = match unsafe { rule.Enabled() } {
        Ok(value) => value.as_bool(),
        Err(_) => return false,
    };
    if !enabled {
        return false;
    }
    match unsafe { rule.Direction() } {
        Ok(direction) if direction == NET_FW_RULE_DIR_IN => {}
        _ => return false,
    }
    match unsafe { rule.Action() } {
        Ok(action) if action == NET_FW_ACTION_ALLOW => {}
        _ => return false,
    }
    let profiles = match unsafe { rule.Profiles() } {
        Ok(value) => value,
        Err(_) => return false,
    };
    let required = NET_FW_PROFILE2_PRIVATE.0 | NET_FW_PROFILE2_PUBLIC.0;
    if profiles & required != required {
        return false;
    }
    let application = match unsafe { rule.ApplicationName() } {
        Ok(value) => value.to_string(),
        Err(_) => return false,
    };
    same_exe(&application, exe)
}

fn same_exe(rule_app: &str, exe: &Path) -> bool {
    let trimmed = rule_app.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }
    let rule_path = Path::new(trimmed);
    if normalize_path(trimmed) == normalize_path(&exe.to_string_lossy()) {
        return true;
    }
    match (std::fs::canonicalize(rule_path), std::fs::canonicalize(exe)) {
        (Ok(left), Ok(right)) => {
            normalize_path(&left.to_string_lossy()) == normalize_path(&right.to_string_lossy())
        }
        _ => false,
    }
}

fn normalize_path(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// Elevates once via `ShellExecuteW` (`runas`, hidden console) to replace any
/// same-named stale rule and add one inbound allow rule for the current exe on
/// both Private and Public profiles. Returns whether the rule is visible after
/// the elevated netsh finishes (bounded wait, no blocking UI thread).
pub fn request_allow() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|err| format!("无法获取当前程序路径：{err}"))?;
    let exe_text = exe.to_string_lossy().replace('/', "\\");
    let params = format!(
        "/C netsh advfirewall firewall delete rule name=\"{RULE_NAME}\" >nul 2>nul & \
         netsh advfirewall firewall add rule name=\"{RULE_NAME}\" dir=in action=allow \
         program=\"{exe_text}\" profile=private,public enable=yes"
    );
    let verb = wide("runas");
    let file = wide("cmd.exe");
    let parameters = wide(&params);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(parameters.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!("请求管理员权限失败（ShellExecuteW={code}）"));
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if check_firewall_rule().unwrap_or(false) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Remove every Windows Firewall rule called `AirLoom`, whether it points at
/// this executable or at an older/legacy copy. Used by the portable cleanup
/// entry; the NSIS uninstaller deletes the same rule directly with netsh.
pub fn remove_rules() -> Result<(), String> {
    if matches!(has_rule_named(), Ok(false)) {
        return Ok(());
    }
    let params = format!(
        "/C netsh advfirewall firewall delete rule name=\"{RULE_NAME}\" >nul 2>nul"
    );
    let verb = wide("runas");
    let file = wide("cmd.exe");
    let parameters = wide(&params);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(parameters.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!(
            "请求管理员权限失败（ShellExecuteW={code}），未删除轻络防火墙规则。"
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if matches!(has_rule_named(), Ok(false)) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(
                "未能删除轻络防火墙规则，请以管理员身份重试或手动删除。".to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn has_rule_named() -> Result<bool, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let initialized = init.0 >= 0;
        let result = has_rule_named_inner();
        if initialized {
            CoUninitialize();
        }
        result
    }
}

unsafe fn has_rule_named_inner() -> Result<bool, String> {
    let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
        .map_err(|err| format!("CoCreateInstance(NetFwPolicy2): {err}"))?;
    let rules: INetFwRules = policy
        .Rules()
        .map_err(|err| format!("NetFwPolicy2.Rules: {err}"))?;
    let enumerator: IEnumVARIANT = rules
        ._NewEnum()
        .map_err(|err| format!("NetFwRules._NewEnum: {err}"))?
        .cast()
        .map_err(|err| format!("IEnumVARIANT cast: {err}"))?;

    loop {
        let mut item = [VARIANT::default()];
        let mut fetched = 0u32;
        let _ = enumerator.Next(&mut item, &mut fetched);
        if fetched == 0 {
            break;
        }
        let Ok(dispatch) = IDispatch::try_from(&item[0]) else {
            continue;
        };
        let Ok(rule) = dispatch.cast::<INetFwRule>() else {
            continue;
        };
        if let Ok(name) = rule.Name() {
            if name.to_string() == RULE_NAME {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
