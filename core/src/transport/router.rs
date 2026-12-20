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
/// Wi-Fi Direct setup window. Android's five channel/config attempts share
/// this budget, so allow slow OEM supplicants to fail over without timing out
/// the core-side wait early.
pub const WIFI_DIRECT_SETUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Default user-facing reason when Wi-Fi Direct / SoftAP setup times out.
pub const WIFI_DIRECT_TIMEOUT_REASON: &str =
    "手机接入临时热点超时（请确认在手机弹窗点击连接且未被系统拦截）";
/// An idle Wi-Fi Direct link is torn down after this long.
pub const WIFI_DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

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
    /// Explicit Wi-Fi Direct transfers are allowed to coexist with a LAN
    /// control path; pre-warming still yields to the LAN.
    wifi_forced: bool,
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
            wifi_forced: false,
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
            RouterEvent::IrohChannel(channel) => match channel {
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
            },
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
        self.tick_with_slot(now, None);
    }

    /// Advance timers using the authoritative state of the real WFD slot.
    ///
    /// `wifi_slot_live == Some(false)` means the core verified that no online
    /// [`crate::transport::WfdConnection`] is installed. A router that still
    /// claims `Ready` is stale, so it is failed immediately instead of being
    /// allowed to keep advertising a dead route. `Some(true)` does not bypass
    /// the idle timer: an installed but unused socket is still reclaimed after
    /// [`WIFI_DIRECT_IDLE_TIMEOUT`]. Callers must close/reject an orphan live
    /// slot while the router is not `Ready` before calling this method.
    pub fn tick_with_slot(&mut self, now: Instant, wifi_slot_live: Option<bool>) {
        if self.wifi_direct == WifiDirectState::Ready && wifi_slot_live == Some(false) {
            self.fail_wifi_direct("Wi-Fi Direct connection is no longer active");
        }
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
                        "Wi-Fi Direct idle for 15s; releasing radio".into(),
                    ));
                    self.stop_wifi_direct(true);
                }
            }
        }
        if let (Some(since), Some(pending)) =
            (self.lan_downgrade_since, self.pending_iroh_downgrade)
        {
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

    /// Atomically bind an accepted Wi-Fi Direct connection to the router.
    ///
    /// A connection that arrives while `Starting` (or as a replacement while
    /// already `Ready`) is admitted normally. Once the router has fallen back
    /// to `Off`, the setup timer has already expired; the caller may revive
    /// it only when it still holds a valid, unexpired pending Offer
    /// (`has_valid_pending_offer == true`). The transition to `Ready`, the
    /// reset of the idle clock and the route recomputation happen in one call
    /// so `tick` can never observe a half-attached state. From `Off` the
    /// revived connection is treated as explicitly requested, so it also wins
    /// over an existing LAN control path.
    pub fn wifi_direct_attach_ready(
        &mut self,
        now: Instant,
        has_valid_pending_offer: bool,
    ) -> bool {
        let revive_from_off = match self.wifi_direct {
            WifiDirectState::Off => {
                if !has_valid_pending_offer {
                    return false;
                }
                true
            }
            WifiDirectState::Starting | WifiDirectState::Ready => false,
        };
        self.wifi_direct = WifiDirectState::Ready;
        if revive_from_off {
            self.wifi_forced = true;
        }
        self.fallback_to_iroh = false;
        self.wifi_direct_error = None;
        self.wifi_started_at = None;
        self.wifi_last_activity = Some(now);
        self.push(RouterAction::Diagnostic(
            "Wi-Fi Direct data channel ready".into(),
        ));
        self.recompute(now);
        true
    }

    /// Pins an in-flight or ready Wi-Fi Direct route to the active transfer.
    ///
    /// A LAN path change must not reclaim a tunnel that file data has already
    /// selected, even when the setup started as an opportunistic pre-warm.
    pub fn pin_wifi_direct(&mut self, now: Instant) -> bool {
        if self.wifi_direct == WifiDirectState::Off {
            return false;
        }
        self.wifi_forced = true;
        self.wifi_last_activity = Some(now);
        self.recompute(now);
        true
    }

    /// True when Wi-Fi Direct is in flight or ready and pinned to a transfer.
    pub fn wifi_direct_forced(&self) -> bool {
        self.wifi_forced && self.wifi_direct != WifiDirectState::Off
    }

    pub fn prepare_high_speed(&mut self, now: Instant) -> bool {
        if self.iroh == ChannelKind::Lan {
            self.push(RouterAction::Diagnostic(
                "LAN already active; Wi-Fi Direct not needed".into(),
            ));
            return false;
        }
        self.begin_wifi_direct(now, false, true)
    }

    /// Explicitly requested Wi-Fi Direct (a "Wi-Fi Direct" share): keep the
    /// LAN control path, but start the direct link anyway because the user
    /// chose zero-traffic local transfer.
    pub fn prepare_high_speed_forced(&mut self, now: Instant) -> bool {
        self.begin_wifi_direct(now, true, true)
    }

    /// The peer sent us an offer: join its group instead of advertising one.
    /// Marks the local router as joining so transfers wait for the link without
    /// invoking the host-side `StartWifiDirect` callback.
    pub fn note_wifi_direct_offer(&mut self, now: Instant) -> bool {
        if self.wifi_direct != WifiDirectState::Off {
            self.wifi_forced = true;
            self.wifi_last_activity = Some(now);
            self.wifi_started_at = Some(now);
            return true;
        }
        if !self.iroh_online() && !self.ble_connected {
            self.push(RouterAction::Diagnostic(
                "WFD offer ignored: no control channel online".into(),
            ));
            return false;
        }
        self.wifi_forced = true;
        self.wifi_direct = WifiDirectState::Starting;
        self.fallback_to_iroh = false;
        self.wifi_direct_error = None;
        self.wifi_started_at = Some(now);
        self.wifi_last_activity = Some(now);
        self.push(RouterAction::Diagnostic(
            "Wi-Fi Direct offer received; joining peer group".into(),
        ));
        self.recompute(now);
        true
    }

    fn begin_wifi_direct(&mut self, now: Instant, force: bool, announce: bool) -> bool {
        if self.iroh == ChannelKind::Lan && !force {
            self.push(RouterAction::Diagnostic(
                "LAN already active; Wi-Fi Direct not needed".into(),
            ));
            return false;
        }
        if self.wifi_direct != WifiDirectState::Off {
            if force {
                self.wifi_forced = true;
            }
            self.wifi_last_activity = Some(now);
            return true;
        }
        // Without an online control channel there is no way to deliver the
        // offer, so refuse instead of advertising into the void.
        if !self.iroh_online() && !self.ble_connected {
            self.push(RouterAction::Diagnostic(
                "high-speed request ignored: no control channel online".into(),
            ));
            return false;
        }
        self.wifi_forced = force;
        self.wifi_direct = WifiDirectState::Starting;
        self.fallback_to_iroh = false;
        self.wifi_direct_error = None;
        self.wifi_started_at = Some(now);
        self.wifi_last_activity = Some(now);
        if announce {
            self.push(RouterAction::StartWifiDirect);
        }
        self.recompute(now);
        true
    }

    fn fail_wifi_direct(&mut self, reason: &str) {
        if self.wifi_direct == WifiDirectState::Off {
            // Record the failure anyway: the valve wants the reason even when a
            // watchdog already stopped the attempt.
            self.wifi_direct_error
                .get_or_insert_with(|| reason.to_string());
            return;
        }
        self.wifi_direct = WifiDirectState::Off;
        self.wifi_forced = false;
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
        self.wifi_forced = false;
        self.wifi_direct_error = None;
        self.wifi_started_at = None;
        self.wifi_last_activity = None;
        if notify_host {
            self.push(RouterAction::StopWifiDirect);
        }
    }

    fn recompute(&mut self, now: Instant) {
        let next = if self.iroh == ChannelKind::Lan {
            // A real LAN is strictly better than any pre-warmed near-field
            // fallback. Explicit WFD transfers (forced) keep their direct link
            // until their own idle timeout or the transfer finishes, and use it
            // for data as soon as the group is ready.
            if self.wifi_direct != WifiDirectState::Off && !self.wifi_forced {
                self.stop_wifi_direct(true);
            }
            if self.wifi_direct == WifiDirectState::Ready && self.wifi_forced {
                NearbyRoute::WifiDirect
            } else {
                NearbyRoute::Iroh(ChannelKind::Lan)
            }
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
            ChannelKind::Standby | ChannelKind::LocalLan => NearbyRoute::Standby,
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

        router.tick(t0 + WIFI_DIRECT_SETUP_TIMEOUT + Duration::from_secs(1));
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
        // The group is up: the peer gets a fresh full join window from here.
        let group_ready = at(t0, 11);
        router.wifi_direct_waiting_for_peer(group_ready);
        router.tick(group_ready + WIFI_DIRECT_SETUP_TIMEOUT - Duration::from_secs(1));
        assert!(router.wifi_direct_starting());
        router.tick(group_ready + WIFI_DIRECT_SETUP_TIMEOUT + Duration::from_secs(1));
        assert!(!router.wifi_direct_starting());
        assert_eq!(
            router.last_wifi_direct_error(),
            Some(WIFI_DIRECT_TIMEOUT_REASON)
        );
    }

    #[test]
    fn wifi_direct_ready_routes_data_and_idles_out_after_15s() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        router.on_event(RouterEvent::BleConnected, t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        router.on_event(RouterEvent::WifiDirectReady, at(t0, 2));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);

        router.on_event(RouterEvent::Activity, at(t0, 10));
        router.tick(at(t0, 24));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        router.tick(at(t0, 26));
        assert!(!router.wifi_direct_active());
        assert_eq!(router.route(), NearbyRoute::Bluetooth);
        assert!(actions(&mut router).contains(&RouterAction::StopWifiDirect));
    }

    #[test]
    fn forced_wifi_direct_beats_lan_once_the_group_is_ready() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), t0);
        assert!(!router.prepare_high_speed(at(t0, 1)));
        assert!(router.prepare_high_speed_forced(at(t0, 2)));
        assert!(router.wifi_direct_starting());
        // While the group is still starting the LAN stays selected.
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        router.on_event(RouterEvent::WifiDirectReady, at(t0, 3));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        // An explicit stop clears the forced flag and falls back to LAN.
        router.on_event(RouterEvent::WifiDirectFailed("test".into()), at(t0, 4));
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
    }

    #[test]
    fn pinning_ready_wfd_prevents_lan_preemption_during_transfer() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        assert!(router.wifi_direct_attach_ready(at(t0, 2), false));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        router.drain_actions();

        assert!(router.pin_wifi_direct(at(t0, 3)));
        assert!(router.wifi_direct_forced());
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), at(t0, 4));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        assert!(router.wifi_direct_active());
        assert!(!actions(&mut router).contains(&RouterAction::StopWifiDirect));

        // Once the tunnel fails, the stale forced flag must not revive it.
        router.on_event(RouterEvent::WifiDirectFailed("test".into()), at(t0, 5));
        assert!(!router.wifi_direct_forced());
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
    }

    #[test]
    fn pinning_off_wfd_is_a_noop() {
        let mut router = SmartRouter::new();
        assert!(!router.pin_wifi_direct(Instant::now()));
        assert!(!router.wifi_direct_forced());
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

    #[test]
    fn late_attach_without_pending_offer_is_rejected_after_setup_timeout() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        let timed_out = t0 + WIFI_DIRECT_SETUP_TIMEOUT + Duration::from_secs(1);
        router.tick(timed_out);
        assert!(!router.wifi_direct_active());
        router.drain_actions();

        assert!(!router.wifi_direct_attach_ready(timed_out + Duration::from_secs(1), false));
        assert!(!router.wifi_direct_active());
        assert!(!router.wifi_direct_starting());
        assert_eq!(
            router.last_wifi_direct_error(),
            Some(WIFI_DIRECT_TIMEOUT_REASON)
        );
        assert_ne!(router.route(), NearbyRoute::WifiDirect);
        assert!(router.drain_actions().is_empty());
    }

    #[test]
    fn late_attach_with_valid_pending_offer_revives_and_resets_idle() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::Lan), t0);
        assert!(router.prepare_high_speed_forced(at(t0, 1)));
        router.tick(at(t0, 22));
        assert!(!router.wifi_direct_active());
        assert_eq!(router.route(), NearbyRoute::Iroh(ChannelKind::Lan));
        router.drain_actions();

        assert!(router.wifi_direct_attach_ready(at(t0, 25), true));
        assert!(router.wifi_direct_active());
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        assert_eq!(router.last_wifi_direct_error(), None);
        // The idle clock starts at attach, not at the original prepare.
        router.tick(at(t0, 39));
        assert!(router.wifi_direct_active());
        router.tick(at(t0, 41));
        assert!(!router.wifi_direct_active());
        assert!(actions(&mut router).contains(&RouterAction::StopWifiDirect));
    }

    #[test]
    fn tick_uses_real_slot_state_to_drop_stale_ready_route() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        assert!(router.wifi_direct_attach_ready(at(t0, 2), false));
        assert_eq!(router.route(), NearbyRoute::WifiDirect);
        router.drain_actions();

        router.tick_with_slot(at(t0, 3), Some(false));
        assert!(!router.wifi_direct_active());
        assert!(router.last_wifi_direct_error().is_some());
        assert_ne!(router.route(), NearbyRoute::WifiDirect);
        assert!(actions(&mut router)
            .iter()
            .any(|action| matches!(action, RouterAction::FallbackToIroh(_))));

        // An orphan "live" bit cannot promote an Off router to Ready.
        router.tick_with_slot(at(t0, 4), Some(true));
        assert!(!router.wifi_direct_active());
        assert!(!router.wifi_direct_starting());
    }

    #[test]
    fn live_slot_still_times_out_after_idle_interval() {
        let t0 = Instant::now();
        let mut router = SmartRouter::new();
        router.on_event(RouterEvent::IrohChannel(ChannelKind::RemoteP2p), t0);
        assert!(router.prepare_high_speed(at(t0, 1)));
        assert!(router.wifi_direct_attach_ready(at(t0, 2), false));
        router.tick_with_slot(at(t0, 16), Some(true));
        assert!(router.wifi_direct_active());
        router.tick_with_slot(at(t0, 18), Some(true));
        assert!(!router.wifi_direct_active());
        assert!(actions(&mut router).contains(&RouterAction::StopWifiDirect));
    }
}
