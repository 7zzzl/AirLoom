//! 游戏/全屏免打扰检测：系统通知状态 + 前台无边框全屏窗口兜底。

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};

fn is_shell_or_desktop_class(class_name: &str) -> bool {
    matches!(
        class_name.trim().to_ascii_lowercase().as_str(),
        "progman" | "workerw" | "shell_traywnd" | "shell_secondarytraywnd"
    )
}

fn rect_covers_monitor(
    win_left: i32,
    win_top: i32,
    win_right: i32,
    win_bottom: i32,
    mon_left: i32,
    mon_top: i32,
    mon_right: i32,
    mon_bottom: i32,
) -> bool {
    let monitor_width = mon_right.saturating_sub(mon_left);
    let monitor_height = mon_bottom.saturating_sub(mon_top);
    monitor_width > 0
        && monitor_height > 0
        && win_left <= mon_left
        && win_top <= mon_top
        && win_right >= mon_right
        && win_bottom >= mon_bottom
}

fn foreground_window_is_fullscreen() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || hwnd == GetShellWindow() || hwnd == GetDesktopWindow() {
            return false;
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }

        let mut class_buf = [0u16; 256];
        let class_len = GetClassNameW(hwnd, &mut class_buf);
        if class_len > 0 {
            let class_name =
                String::from_utf16_lossy(&class_buf[..(class_len as usize).min(class_buf.len())]);
            if is_shell_or_desktop_class(&class_name) {
                return false;
            }
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }

        let mut window_rect = RECT::default();
        if GetWindowRect(hwnd, &mut window_rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.0.is_null() {
            return false;
        }
        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            return false;
        }
        let screen = monitor_info.rcMonitor;
        rect_covers_monitor(
            window_rect.left,
            window_rect.top,
            window_rect.right,
            window_rect.bottom,
            screen.left,
            screen.top,
            screen.right,
            screen.bottom,
        )
    }
}

/// 命中独占全屏游戏、演示模式或覆盖整个显示器的无边框前台窗口时返回 true。
pub fn is_fullscreen_or_game_active() -> bool {
    if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
        if matches!(
            state,
            QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        ) {
            return true;
        }
    }
    foreground_window_is_fullscreen()
}

#[cfg(test)]
mod tests {
    use super::{is_shell_or_desktop_class, rect_covers_monitor};

    #[test]
    fn shell_and_desktop_classes_are_excluded() {
        assert!(is_shell_or_desktop_class("Progman"));
        assert!(is_shell_or_desktop_class("WorkerW"));
        assert!(is_shell_or_desktop_class("Shell_TrayWnd"));
        assert!(is_shell_or_desktop_class("Shell_SecondaryTrayWnd"));
        assert!(is_shell_or_desktop_class("shell_traywnd"));
        assert!(!is_shell_or_desktop_class("Chrome_WidgetWin_1"));
        assert!(!is_shell_or_desktop_class("UnityWndClass"));
        assert!(!is_shell_or_desktop_class(""));
    }

    #[test]
    fn detects_window_covering_whole_monitor() {
        assert!(rect_covers_monitor(0, 0, 1920, 1080, 0, 0, 1920, 1080));
        assert!(rect_covers_monitor(-8, -8, 1928, 1088, 0, 0, 1920, 1080));
        assert!(rect_covers_monitor(-1920, 0, 0, 1080, -1920, 0, 0, 1080));
        assert!(!rect_covers_monitor(0, 0, 1920, 1040, 0, 0, 1920, 1080));
        assert!(!rect_covers_monitor(0, 0, 1280, 720, 0, 0, 1920, 1080));
        assert!(!rect_covers_monitor(100, 100, 200, 200, 0, 0, 1920, 1080));
        assert!(!rect_covers_monitor(0, 0, 0, 0, 0, 0, 0, 0));
    }
}
