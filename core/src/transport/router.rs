//! Deterministic near-field routing state machine.
//!
//! Priority is fixed:
//! 1. iroh with a direct LAN path,
//! 2. BLE (control/text) with an on-demand Wi-Fi Direct data channel,
//! 3. iroh remote P2P / relay.
//!
//! The router owns no sockets and performs no I/O. Hosts feed it observations
//! (`iroh` channel changes, BLE connect/disconnect, Wi-Fi Direct setup results)
//! and drain [`RouterAction`]s to actually start/stop hardware. That keeps the
//! timing rules testable without radios and lets Windows and Android share the
//! exact same policy.

use std::time::{Duration, Instant};

use super::ChannelKind;

/// How long a lost BLE link may stay down before remote iroh is woken up.
pub const BLE_RECONNECT_GRACE: Duration = Duration::from_secs(10);
/// Wi-Fi Direct must finish connecting within this window.
pub const WIFI_DIRECT_SETUP_TIMEOUT: Duration = Duration::from_secs(3);
/// An idle Wi-Fi Direct link is torn down after this long.
pub const WIFI_DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// The route currently carrying application traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NearbyRoute {
    Iroh(ChannelKind),
    Bluetooth,
    WifiDirect,
    Standby,
}

impl NearbyRoute {
    pub fn channel(self) -> ChannelKind {
        match self {
            NearbyRoute::Iroh(channel) => channel,
            NearbyRoute::Bluetooth => ChannelKind::Bluetooth,
            NearbyRoute::WifiDirect => ChannelKind::WifiDirect,
            NearbyRoute::Standby => ChannelKind::Standby,
        }
    }

    pub fn is_nearby(self) -> bool {
        matches!(self, NearbyRoute::Bluetooth | NearbyRoute::WifiDirect)
    }
}

/// Hardware / connection observations fed into the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEvent {
    /// The iroh path was reclassified (LAN, remote, relay, standby).
    IrohChannel(ChannelKind),
    BleConnected,
    BleDisconnected,
    WifiDirectReady,
    WifiDirectFailed(String),
    WifiDirectStopped,
    /// UI asked to pre-warm Wi-Fi Direct (file card opened / file dragged in).
    PrepareHighSpeed,
    /// Bytes moved over the near-field link; resets the idle timer.
    Activity,
}

impl RouterEvent {
    pub fn is_iroh_channel(&self) -> bool {
        matches!(self, RouterEvent::IrohChannel(_))
    }
}

/// Side effects the host must apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterAction {
    /// Stop application-level remote heartbeats while the near-field link is up.
    SuspendIrohRemote,
    ResumeIrohRemote,
    StartWifiDirect,
    StopWifiDirect,
    /// Wi-Fi Direct failed: continue on iroh instead of blocking the user.
    FallbackToIroh(String),
    RouteChanged(NearbyRoute),
    Diagnostic(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WifiDirectState {
    Off,
    Starting,
    Ready,
}

/// Pure near-field policy engine.
#[derive(Debug)]
pub struct SmartRouter {
    iroh: ChannelKind,
    ble_connected: bool,
    ble_lost_at: Option<Instant>,
    fallback_to_iroh: bool,
    wifi_direct: WifiDirectState,
    wifi_started_at: Option<Instant>,
    wifi_last_activity: Option<Instant>,
    route: NearbyRoute,
    iroh_suspended: bool,
    actions: Vec<RouterAction>,
}

impl Default for SmartRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartRouter {
    pub fn new() -> Self {
        Self {
            iroh: ChannelKind::Standby,
            ble_connected: false,
            ble_lost_at: None,
            fallback_to_iroh: false,
            wifi_direct: WifiDirectState::Off,
            wifi_started_at: None,
            wifi_last_activity: None,
            route: NearbyRoute::Standby,
            iroh_suspended: false,
            actions: Vec::new(),
        }
    }

    pub fn route(&self) -> NearbyRoute {
        self.route
    }

    pub fn iroh_channel(&self) -> ChannelKind {
        self.iroh
    }

    pub fn ble_connected(&self) -> bool {
        self.ble_connected
    }

    pub fn wifi_direct_active(&self) -> bool {
        self.wifi_direct == WifiDirectState::Ready
    }

    pub fn wifi_direct_starting(&self) -> bool {
        self.wifi_direct == WifiDirectState::Starting
    }

    /// True while remote iroh heartbeats should be suppressed.
    pub fn iroh_suspended(&self) -> bool {
        self.iroh_suspended
    }

    pub fn drain_actions(&mut self) -> Vec<RouterAction> {
        std::mem::take(&mut self.actions)
    }

    /// Feed one observation and recompute the route.
    pub fn on_event(&mut self, event: RouterEvent, now: Instant) {
        match event {
            RouterEvent::IrohChannel(channel) => {
                self.iroh = channel;
            }
            RouterEvent::BleConnected => {
                self.ble_connected = true;
                self.ble_lost_at = None;
                self.fallback_to_iroh = false;
            }
            RouterEvent::BleDisconnected => {
                if self.ble_connected {
                    self.ble_connected = false;
                    self.ble_lost_at = Some(now);
                    self.push(RouterAction::Diagnostic(
                        "BLE link lost; holding remote iroh for 10s".into(),
                    ));
                }
            }
            RouterEvent::WifiDirectReady => {
                if self.wifi_direct == WifiDirectState::Starting {
                    self.wifi_direct = WifiDirectState::Ready;
                    self.fallback_to_iroh = false;
                    self.wifi_last_activity = Some(now);
                    self.push(RouterAction::Diagnostic(
                        "Wi-Fi Direct data channel ready".into(),
                    ));
                }
            }
            RouterEvent::WifiDirectFailed(reason) => {
                self.fail_wifi_direct(&reason);
            }
            RouterEvent::WifiDirectStopped => {
                self.stop_wifi_direct(false);
            }
            RouterEvent::PrepareHighSpeed => {
                self.prepare_high_speed(now);
            }
            RouterEvent::Activity => {
                if self.wifi_direct == WifiDirectState::Ready {
                    self.wifi_last_activity = Some(now);
                }
            }
        }
        self.recompute(now);
    }

    /// Advance timers. Hosts call this about once per second.
    pub fn tick(&mut self, now: Instant) {
        if self.wifi_direct == WifiDirectState::Starting {
            if let Some(started) = self.wifi_started_at {
                if now.saturating_duration_since(started) >= WIFI_DIRECT_SETUP_TIMEOUT {
                    self.fail_wifi_direct("Wi-Fi Direct setup timed out after 3s");
                }
            }
        }
        if self.wifi_direct == WifiDirectState::Ready {
            if let Some(last) = self.wifi_last_activity {
                if now.saturating_duration_since(last) >= WIFI_DIRECT_IDLE_TIMEOUT {
                    self.push(RouterAction::Diagnostic(
                        "Wi-Fi Direct idle for 30s; releasing radio".into(),
                    ));
                    self.stop_wifi_direct(true);
                }
            }
        }
        if !self.ble_connected {
            if let Some(lost) = self.ble_lost_at {
                if now.saturating_duration_since(lost) >= BLE_RECONNECT_GRACE {
                    self.ble_lost_at = None;
                    self.push(RouterAction::Diagnostic(
                        "BLE down for 10s; resuming remote iroh P2P".into(),
                    ));
                }
            }
        }
        self.recompute(now);
    }

    /// Pre-warm Wi-Fi Direct. Returns false when the LAN is already the best
    /// path or BLE is not connected (the caller should keep using iroh).
    pub fn prepare_high_speed(&mut self, now: Instant) -> bool {
        if self.iroh == ChannelKind::Lan {
            self.push(RouterAction::Diagnostic(
                "LAN already active; Wi-Fi Direct not needed".into(),
            ));
            return false;
        }
        if self.wifi_direct != WifiDirectState::Off {
            self.wifi_last_activity = Some(now);
            return true;
        }
        if !self.ble_connected {
            self.push(RouterAction::Diagnostic(
                "high-speed prewarm ignored: BLE not connected".into(),
            ));
            return false;
        }
        self.wifi_direct = WifiDirectState::Starting;
        self.fallback_to_iroh = false;
        self.wifi_started_at = Some(now);
        self.wifi_last_activity = Some(now);
        self.push(RouterAction::StartWifiDirect);
        self.recompute(now);
        true
    }

    fn fail_wifi_direct(&mut self, reason: &str) {
        if self.wifi_direct == WifiDirectState::Off {
            return;
        }
        self.wifi_direct = WifiDirectState::Off;
        self.fallback_to_iroh = true;
        self.wifi_started_at = None;
        self.wifi_last_activity = None;
        self.push(RouterAction::FallbackToIroh(reason.to_string()));
        self.push(RouterAction::Diagnostic(format!(
            "Wi-Fi Direct failed ({reason}); falling back to iroh"
        )));
    }

    fn stop_wifi_direct(&mut self, notify_host: bool) {
        if self.wifi_direct == WifiDirectState::Off {
            return;
        }
        self.wifi_direct = WifiDirectState::Off;
        self.wifi_started_at = None;
        self.wifi_last_activity = None;
        if notify_host {
            self.push(RouterAction::StopWifiDirect);
        }
    }

    fn recompute(&mut self, now: Instant) {
        let next = if self.iroh == ChannelKind::Lan {
            // A real LAN is strictly better than any near-field fallback.
            if self.wifi_direct != WifiDirectState::Off {
                self.stop_wifi_direct(true);
            }
            NearbyRoute::Iroh(ChannelKind::Lan)
        } else if self.wifi_direct == WifiDirectState::Ready {
            NearbyRoute::WifiDirect
        } else if self.fallback_to_iroh {
            // Wi-Fi Direct failed: keep BLE for tiny control frames, but move
            // bulk data back to iroh instead of stalling the transfer.
            self.iroh_route()
        } else if self.ble_connected {
            NearbyRoute::Bluetooth
        } else if let Some(lost) = self.ble_lost_at {
            // Grace window: do not wake the remote path yet.
            if now.saturating_duration_since(lost) < BLE_RECONNECT_GRACE {
                NearbyRoute::Standby
            } else {
                self.iroh_route()
            }
        } else {
            self.iroh_route()
        };

        if next != self.route {
            self.route = next;
            self.push(RouterAction::RouteChanged(next));
        }

        let in_ble_grace = self
            .ble_lost_at
            .map(|lost| now.saturating_duration_since(lost) < BLE_RECONNECT_GRACE)
            .unwrap_or(false);
        let should_suspend = (next.is_nearby() || in_ble_grace) && self.iroh != ChannelKind::Lan;
        if should_suspend && !self.iroh_suspended {
            self.iroh_suspended = true;
            self.push(RouterAction::SuspendIrohRemote);
        } else if !should_suspend && self.iroh_suspended {
            self.iroh_suspended = false;
            self.push(RouterAction::ResumeIrohRemote);
        }
    }

    fn iroh_route(&self) -> NearbyRoute {
        match self.iroh {
            ChannelKind::Lan | ChannelKind::RemoteP2p | ChannelKind::Relay => {
                NearbyRoute::Iroh(self.iroh)
            }
            ChannelKind::Bluetooth | ChannelKind::WifiDirect => {
                NearbyRoute::Iroh(ChannelKind::RemoteP2p)
            }
            ChannelKind::Standby => NearbyRoute::Standby,
        }
    }

    fn push(&mut self, action: RouterAction) {
        self.actions.push(action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: Instant, secs: u64) -> Instant {
        now + Duration::from_secs(secs)
    }

    fn actions(router: &mut SmartRouter) -> Vec<RouterAction> {
        router.drain_actions()
    }

    #[test]
    fn lan_beats_nearby_and_never_starts_wifi_direct() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), t0);
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        router.on_event(RouterEvent::BleConnected, t0);
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        assert!(!router.prepare_high_speed(t0));
        assert!(!router.wifi_direct_starting());
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        assert!(!router.iroh_suspended());
    }

    #[test]
    fn ble_suspends_remote_iroh_until_disconnect_grace_expires() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
        router.drain_actions();

        router.on_event(RouterEvent::BleConnected, at(t0, 1));
        assert_eq!(router.route(), NearbyRoute::Bluetooth);
        assert!(router.iroh_suspended());
        assert!(actions(&mut router).contains(&RouterAction::SuspendIrohRemote));

        router.on_event(RouterEvent::BleDisconnected, at(t0, 2));
        router.tick(at(t0, 11));
        assert_eq!(router.route(), NearbyRoute::Standby);
        assert!(router.iroh_suspended());

        router.tick(at(t0, 12));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
        assert!(!router.iroh_suspended());
        assert!(actions(&mut router).contains(&RouterAction::ResumeIrohRemote));
    }

    #[test]
    fn wifi_direct_setup_times_out_and_falls_back() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        router.on_event(RouterEvent::BleConnected, t0);
        router.drain_actions();
        assert!(router.prepare_high_speed(at(t0, 1)));
        assert!(router.wifi_direct_starting());
        assert_eq!(router.route(), NearbyRoute::Bluetooth);

        router.tick(at(t0, 4));
        assert!(!router.wifi_direct_starting());
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
        assert!(!router.iroh_suspended());
        let actions = actions(&mut router);
        assert!(actions
            .iter()
            .any(|a| matches!(a, RouterAction::FallbackToIroh(_))));
        assert!(actions.contains(&RouterAction::ResumeIrohRemote));
    }

    #[test]
    fn wifi_direct_ready_routes_data_and_idles_out_after_30s() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        router.on_event(RouterEvent::BleConnected, t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        router.on_event(RouterEvent::WifiDirectReady, at(t0, 2));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        assert!(router.iroh_suspended());

        router.on_event(RouterEvent::Activity, at(t0, 10));
        router.tick(at(t0, 39));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        router.tick(at(t0, 41));
        assert!(!router.wifi_direct_active());
        assert_eq!(router.route(), NearbyRoute::Bluetooth);
        assert!(actions(&mut router).contains(&RouterAction::StopWifiDirect));
    }
}
