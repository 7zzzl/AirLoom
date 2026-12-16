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

/// Seamless 0s switch: as soon as BLE/RFCOMM drops, SmartRouter yields
/// immediately to an online iroh path (or Standby).
pub const BLE_RECONNECT_GRACE: Duration = Duration::from_secs(0);
/// Hysteresis before downgrading from `Lan` to `RemoteP2p`/`Relay`: prevents
/// hotspot public IPv6 jitter from flapping the route.
pub const LAN_DOWNGRADE_HYSTERESIS: Duration = Duration::from_secs(5);
/// Wi-Fi Direct / WifiNetworkSpecifier setup window (60s phone < 70s core < 80s PC).
pub const WIFI_DIRECT_SETUP_TIMEOUT: Duration = Duration::from_secs(70);
/// Default user-facing reason when Wi-Fi Direct / SoftAP setup times out.
pub const WIFI_DIRECT_TIMEOUT_REASON: &str =
    "手机接入临时热点超时（请确认在手机弹窗点击连接且未被系统拦截）";
/// An idle Wi-Fi Direct link is torn down after this long.
pub const WIFI_DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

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
    /// When `iroh` first appeared to leave `Lan` while still online; only
    /// commits the downgrade after [`LAN_DOWNGRADE_HYSTERESIS`] has elapsed.
    lan_downgrade_since: Option<Instant>,
    pending_iroh_downgrade: Option<ChannelKind>,
    /// Last Wi-Fi Direct failure, kept for the zero-traffic valve so it can tell
    /// `WFD_UNSUPPORTED` apart from a plain timeout.
    wifi_direct_error: Option<String>,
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
            lan_downgrade_since: None,
            pending_iroh_downgrade: None,
            wifi_direct_error: None,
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

    /// True when the iroh control channel is up (LAN, direct P2P or relay).
    pub fn iroh_online(&self) -> bool {
        matches!(
            self.iroh,
            ChannelKind::Lan | ChannelKind::RemoteP2p | ChannelKind::Relay
        )
    }

    /// The last Wi-Fi Direct failure reason, if the last attempt failed.
    pub fn last_wifi_direct_error(&self) -> Option<&str> {
        self.wifi_direct_error.as_deref()
    }

    /// Clears a previously recorded Wi-Fi Direct failure (e.g., once the user
    /// turns phone Wi-Fi back on mid-session).
    pub fn clear_wifi_direct_error(&mut self) {
        self.wifi_direct_error = None;
        self.fallback_to_iroh = false;
    }

    pub fn drain_actions(&mut self) -> Vec<RouterAction> {
        std::mem::take(&mut self.actions)
    }

    /// Feed one observation and recompute the route.
    pub fn on_event(&mut self, event: RouterEvent, now: Instant) {
        match event {
            RouterEvent::IrohChannel(channel) => {
                match channel {
                    ChannelKind::Lan | ChannelKind::Standby => {
                        self.iroh = channel;
                        self.lan_downgrade_since = None;
                        self.pending_iroh_downgrade = None;
                    }
                    ChannelKind::RemoteP2p => {
                        if self.iroh == ChannelKind::Lan {
                            let since = *self.lan_downgrade_since.get_or_insert(now);
                            self.pending_iroh_downgrade = Some(channel);
                            if now.saturating_duration_since(since) >= LAN_DOWNGRADE_HYSTERESIS {
                                self.iroh = channel;
                                self.lan_downgrade_since = None;
                                self.pending_iroh_downgrade = None;
                            }
                        } else {
                            self.iroh = channel;
                            self.lan_downgrade_since = None;
                            self.pending_iroh_downgrade = None;
                        }
                    }
                    other => {
                        self.iroh = other;
                        self.lan_downgrade_since = None;
                        self.pending_iroh_downgrade = None;
                    }
                }
            }
            RouterEvent::BleConnected => {
                self.ble_connected = true;
                self.ble_lost_at = None;
                self.fallback_to_iroh = false;
            }
            RouterEvent::BleDisconnected => {
                if self.ble_connected {
                    self.ble_connected = false;
                    self.ble_lost_at = None;
                    self.push(RouterAction::Diagnostic(
                        "BLE link lost; switching immediately to iroh/standby".into(),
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
                    self.fail_wifi_direct(WIFI_DIRECT_TIMEOUT_REASON);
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
        if let (Some(since), Some(pending)) = (self.lan_downgrade_since, self.pending_iroh_downgrade) {
            if now.saturating_duration_since(since) >= LAN_DOWNGRADE_HYSTERESIS {
                self.lan_downgrade_since = None;
                self.pending_iroh_downgrade = None;
                self.iroh = pending;
                self.push(RouterAction::Diagnostic(format!(
                    "LAN direct unavailable for 5s; downgraded iroh to {}",
                    pending.label()
                )));
            }
        }
        self.recompute(now);
    }

    /// Pre-warm Wi-Fi Direct. Returns false when the LAN is already the best
    /// path. Phase 1: the Bluetooth link is no longer a prerequisite — the iroh
    /// control channel alone is enough to exchange WFD signalling.
    /// Host side: the advertisement reported `Started`, so the peer can now
    /// associate. Restart the setup clock so the PC really waits for the phone
    /// the full `WIFI_DIRECT_SETUP_TIMEOUT`, instead of spending that budget on
    /// access-point startup.
    pub fn wifi_direct_waiting_for_peer(&mut self, now: Instant) {
        if self.wifi_direct == WifiDirectState::Starting {
            self.wifi_started_at = Some(now);
        }
    }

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
        // Without an online control channel there is no way to deliver the
        // offer, so refuse instead of advertising into the void.
        if !self.iroh_online() && !self.ble_connected {
            self.push(RouterAction::Diagnostic(
                "high-speed prewarm ignored: no control channel online".into(),
            ));
            return false;
        }
        self.wifi_direct = WifiDirectState::Starting;
        self.fallback_to_iroh = false;
        self.wifi_direct_error = None;
        self.wifi_started_at = Some(now);
        self.wifi_last_activity = Some(now);
        self.push(RouterAction::StartWifiDirect);
        self.recompute(now);
        true
    }

    fn fail_wifi_direct(&mut self, reason: &str) {
        if self.wifi_direct == WifiDirectState::Off {
            // Record the failure anyway: the valve wants the reason even when a
            // watchdog already stopped the attempt.
            self.wifi_direct_error.get_or_insert_with(|| reason.to_string());
            return;
        }
        self.wifi_direct = WifiDirectState::Off;
        self.fallback_to_iroh = true;
        self.wifi_started_at = None;
        self.wifi_last_activity = None;
        self.wifi_direct_error = Some(reason.to_string());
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
        self.wifi_direct_error = None;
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
    }

    #[test]
    fn ble_disconnect_switches_to_iroh_in_zero_seconds_without_suspending_iroh() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
        router.drain_actions();

        router.on_event(RouterEvent::BleConnected, at(t0, 1));
        assert_eq!(router.route(), NearbyRoute::Bluetooth);

        router.on_event(RouterEvent::BleDisconnected, at(t0, 2));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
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

        router.tick(at(t0, 10));
        assert!(router.wifi_direct_starting());
        assert_eq!(router.route(), NearbyRoute::Bluetooth);

        router.tick(at(t0, 72));
        assert!(!router.wifi_direct_starting());
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
        assert_eq!(
            router.last_wifi_direct_error(),
            Some(WIFI_DIRECT_TIMEOUT_REASON)
        );
        let actions = actions(&mut router);
        assert!(actions
            .iter()
            .any(|a| matches!(a, RouterAction::FallbackToIroh(_))));
    }

    #[test]
    fn wifi_direct_prewarm_does_not_require_ble() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(!router.ble_connected());
        assert!(router.prepare_high_speed(at(t0, 1)));
        assert!(router.wifi_direct_starting());
        let actions = actions(&mut router);
        assert!(actions.contains(&RouterAction::StartWifiDirect));
    }

    #[test]
    fn wifi_direct_host_start_rearms_the_peer_join_window() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        // Access-point startup eats 10s of the original window.
        router.tick(at(t0, 10));
        assert!(router.wifi_direct_starting());
        // The advertisement is up: the phone gets a fresh 70s window from here.
        router.wifi_direct_waiting_for_peer(at(t0, 11));
        router.tick(at(t0, 80));
        assert!(router.wifi_direct_starting());
        router.tick(at(t0, 82));
        assert!(!router.wifi_direct_starting());
        assert_eq!(
            router.last_wifi_direct_error(),
            Some(WIFI_DIRECT_TIMEOUT_REASON)
        );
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

        router.on_event(RouterEvent::Activity, at(t0, 10));
        router.tick(at(t0, 54));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        router.tick(at(t0, 56));
        assert!(!router.wifi_direct_active());
        assert_eq!(router.route(), NearbyRoute::Bluetooth);
        assert!(actions(&mut router).contains(&RouterAction::StopWifiDirect));
    }

    #[test]
    fn lan_downgrade_requires_5s_hysteresis_while_upgrade_is_immediate() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));

        // Upgrade to LAN is immediate.
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), at(t0, 1));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));

        // Transient jitter to RemoteP2p stays on LAN for < 5s.
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), at(t0, 2));
        router.tick(at(t0, 6));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));

        // Re-observing LAN clears the pending downgrade.
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), at(t0, 6));
        router.tick(at(t0, 15));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));

        // Sustained RemoteP2p for 5s commits the downgrade.
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), at(t0, 20));
        router.tick(at(t0, 24));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        router.tick(at(t0, 25));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::RemoteP2p));
    }
}
