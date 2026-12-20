//! Persisted desktop preferences (%APPDATA%\AirLoom\settings.json).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RootSetting {
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub device_name: String,
    pub auto_clipboard: bool,
    pub receive_notifications: bool,
    /// 开启「接收手机通知」时，游戏/全屏状态下仅静默收录、不弹系统横幅。
    pub notify_dnd_fullscreen: bool,
    pub autostart: bool,
    pub hotkey: String,
    pub transfer_timeout_secs: u64,
    pub transfer_prevent_sleep: bool,
    pub block_sleep: bool,
    pub save_dir: String,
    pub roots: Vec<RootSetting>,
    pub relay: String,
    pub context_menu: bool,
    /// Opt-in: allow file/image transfers over metered iroh paths. Off by default
    /// so the zero-traffic valve never spends mobile data without consent.
    pub allow_mobile_data_transfers: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: default_device_name(),
            auto_clipboard: true,
            receive_notifications: true,
            notify_dnd_fullscreen: true,
            autostart: false,
            hotkey: "Alt+Shift+A".to_string(),
            transfer_timeout_secs: 600,
            transfer_prevent_sleep: false,
            block_sleep: false,
            save_dir: default_save_dir(),
            roots: Vec::new(),
            relay: String::new(),
            context_menu: false,
            allow_mobile_data_transfers: false,
        }
    }
}

impl Settings {
    /// Keeps only supported values and the fixed two-item power mutual exclusion.
    pub fn sanitize(&mut self) {
        if !matches!(self.transfer_timeout_secs, 300 | 600 | 1800) {
            self.transfer_timeout_secs = 600;
        }
        if self.block_sleep {
            self.transfer_prevent_sleep = false;
        }
        self.device_name = self.device_name.trim().to_string();
        if self.device_name.is_empty() {
            self.device_name = default_device_name();
        }
        if self.device_name.chars().count() > 64 {
            self.device_name = self.device_name.chars().take(64).collect();
        }
        self.relay = self.relay.trim().to_string();
        self.hotkey = self.hotkey.trim().to_string();
        self.roots.retain(|root| !root.path.trim().is_empty());
        for root in &mut self.roots {
            root.path = root.path.trim().to_string();
            root.label = root.label.trim().to_string();
        }
    }
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "轻络 Windows".to_string())
}

pub fn default_save_dir() -> String {
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"));
    home.join("Downloads").join("AirLoom").display().to_string()
}

pub fn data_root() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("AirLoom")
}

pub fn settings_path() -> PathBuf {
    data_root().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        let mut settings: Settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        settings.sanitize();
        settings
    }

    pub fn persist(&self) -> Result<(), String> {
        let path = settings_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, raw).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn game_fullscreen_dnd_defaults_to_enabled() {
        let settings = Settings::default();
        assert!(settings.receive_notifications);
        assert!(settings.notify_dnd_fullscreen);

        let legacy: Settings = serde_json::from_str(r#"{"receive_notifications":true}"#).unwrap();
        assert!(legacy.notify_dnd_fullscreen);
    }

    #[test]
    fn game_fullscreen_dnd_round_trips_serialization() {
        let raw = serde_json::to_string(&Settings {
            notify_dnd_fullscreen: false,
            ..Settings::default()
        })
        .unwrap();
        assert!(raw.contains(r#""notify_dnd_fullscreen":false"#));
        let parsed: Settings = serde_json::from_str(&raw).unwrap();
        assert!(!parsed.notify_dnd_fullscreen);

        let mut settings = Settings::default();
        settings.notify_dnd_fullscreen = false;
        settings.sanitize();
        assert!(!settings.notify_dnd_fullscreen);
    }
}
