//! Anti-echo deduplication for clipboard and notification sync.
//!
//! Clipboard: before an incoming payload is written to the local clipboard its
//! SHA-256 digest is registered; the local clipboard watcher then refuses to
//! re-send that digest for a short TTL, which breaks the mirror loop.
//!
//! Notifications: Android can deliver the same notification twice in quick
//! succession; a 2 second sliding window keyed by package + title + body makes
//! the sync idempotent.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Default clipboard anti-echo TTL.
pub const CLIPBOARD_TTL: Duration = Duration::from_secs(3);
/// Default notification dedup window.
pub const NOTIFICATION_WINDOW: Duration = Duration::from_secs(2);

/// SHA-256 digest of a clipboard text payload.
pub fn clipboard_hash_text(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// SHA-256 digest of arbitrary clipboard bytes (e.g. a PNG).
pub fn clipboard_hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// TTL map of recent clipboard digests.
pub struct ClipboardDeduper {
    ttl: Duration,
    entries: Mutex<HashMap<[u8; 32], Instant>>,
}

impl Default for ClipboardDeduper {
    fn default() -> Self {
        Self::new(CLIPBOARD_TTL)
    }
}

impl ClipboardDeduper {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Removes expired digests.
    pub fn prune(&self) {
        let now = Instant::now();
        let mut guard = self.lock();
        guard.retain(|_, seen| now.duration_since(*seen) < self.ttl);
    }

    /// True when the digest was registered within the TTL.
    pub fn is_recent(&self, hash: &[u8; 32]) -> bool {
        self.prune();
        self.lock().contains_key(hash)
    }

    /// Registers a digest (idempotent; refreshes the timestamp).
    pub fn remember(&self, hash: [u8; 32]) {
        self.prune();
        self.lock().insert(hash, Instant::now());
    }

    /// Removes a digest after a failed send so an immediate retry is not
    /// mistaken for an echo of a delivered message.
    pub fn forget(&self, hash: &[u8; 32]) {
        self.lock().remove(hash);
    }

    /// Records a digest unless it is already recent.
    ///
    /// Returns `true` if the digest is new — i.e. the payload should be sent.
    pub fn filter_once(&self, hash: [u8; 32]) -> bool {
        self.prune();
        let mut guard = self.lock();
        if guard.contains_key(&hash) {
            return false;
        }
        guard.insert(hash, Instant::now());
        true
    }

    pub fn len(&self) -> usize {
        self.prune();
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<[u8; 32], Instant>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Sliding-window dedup for notification keys (package + title + body).
pub struct NotificationDeduper {
    window: Duration,
    entries: Mutex<VecDeque<(String, Instant)>>,
}

impl Default for NotificationDeduper {
    fn default() -> Self {
        Self::new(NOTIFICATION_WINDOW)
    }
}

impl NotificationDeduper {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: Mutex::new(VecDeque::new()),
        }
    }

    pub fn window(&self) -> Duration {
        self.window
    }

    /// Drops entries older than the window.
    pub fn prune(&self) {
        let now = Instant::now();
        let mut guard = self.lock();
        while let Some((_, seen)) = guard.front() {
            if now.duration_since(*seen) >= self.window {
                guard.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn is_duplicate(&self, key: &str) -> bool {
        self.prune();
        self.lock().iter().any(|(existing, _)| existing == key)
    }

    /// Records `key`; returns `true` when it was new (not a duplicate).
    pub fn admit(&self, key: &str) -> bool {
        self.prune();
        let mut guard = self.lock();
        if guard.iter().any(|(existing, _)| existing == key) {
            return false;
        }
        guard.push_back((key.to_string(), Instant::now()));
        true
    }

    /// Removes one key so a failed delivery can be retried without waiting
    /// for the short dedup window to expire.
    pub fn forget(&self, key: &str) {
        self.prune();
        let mut guard = self.lock();
        guard.retain(|(existing, _)| existing != key);
    }

    pub fn len(&self) -> usize {
        self.prune();
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<(String, Instant)>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Default lifetime of a `msg_id` in [`MessageDeduper`].
pub const MESSAGE_TTL: Duration = Duration::from_secs(600);
/// Upper bound on remembered ids per peer-core deduper. Once full, the least
/// recently *inserted* id is evicted; duplicates never extend its lifetime.
pub const MESSAGE_DEDUP_MAX_ENTRIES: usize = 8192;

/// Returns true for the wire formats emitted by [`new_msg_id`]: a 128-bit id
/// as 32 ASCII hex digits, or a canonical 36-character hyphenated UUID.
pub fn is_valid_message_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    match bytes.len() {
        32 => bytes.iter().all(u8::is_ascii_hexdigit),
        36 => bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        }),
        _ => false,
    }
}

struct MessageDeduperState {
    seen: HashMap<String, Instant>,
    /// Insertion order, one entry per live key. A duplicate neither inserts
    /// nor refreshes, so the map and queue remain bounded at capacity.
    order: VecDeque<(String, Instant)>,
}

/// Cross-channel dedup of delivered messages, keyed by their `msg_id`.
///
/// Both the iroh control stream and the Bluetooth stream can carry the same
/// logical clipboard entry or notification (for example when a link flips
/// between transports). Every outgoing payload gets a random 128-bit id; the
/// receiver admits an id once and silently drops repeats for [`MESSAGE_TTL`].
/// Untrusted wire ids must have a valid message-id shape, and the table is
/// capped at [`MESSAGE_DEDUP_MAX_ENTRIES`] with expiry handled in the same
/// single mutex acquisition as admission.
pub struct MessageDeduper {
    ttl: Duration,
    max_entries: usize,
    state: Mutex<MessageDeduperState>,
}

impl Default for MessageDeduper {
    fn default() -> Self {
        Self::new(MESSAGE_TTL)
    }
}

impl MessageDeduper {
    pub fn new(ttl: Duration) -> Self {
        Self::with_max_entries(ttl, MESSAGE_DEDUP_MAX_ENTRIES)
    }

    /// Creates a deduper with an explicit capacity (at least one entry).
    pub fn with_max_entries(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            state: Mutex::new(MessageDeduperState {
                seen: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Drops expired entries from the front of the insertion-order queue.
    fn prune_locked(&self, state: &mut MessageDeduperState, now: Instant) {
        while let Some((_, seen)) = state.order.front() {
            if now.duration_since(*seen) >= self.ttl {
                if let Some((id, _)) = state.order.pop_front() {
                    state.seen.remove(&id);
                }
            } else {
                break;
            }
        }
    }

    /// Removes ids older than the TTL in O(expired).
    pub fn prune(&self) {
        let now = Instant::now();
        let mut state = self.lock();
        self.prune_locked(&mut state, now);
    }

    /// Records a validated wire `id`; returns `true` when it was new (not a
    /// duplicate). Malformed ids are rejected without being remembered.
    pub fn admit(&self, id: &str) -> bool {
        if !is_valid_message_id(id) {
            return false;
        }
        self.admit_key(id)
    }

    /// Bounded admission for internal composite keys (`wfd:...`, `offer:...`)
    /// that are generated by the core rather than received as a msg_id.
    pub(crate) fn admit_internal(&self, key: &str) -> bool {
        self.admit_key(key)
    }

    fn admit_key(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut state = self.lock();
        self.prune_locked(&mut state, now);
        if state.seen.contains_key(key) {
            return false;
        }
        while state.seen.len() >= self.max_entries {
            let Some((oldest, _)) = state.order.pop_front() else {
                break;
            };
            state.seen.remove(&oldest);
        }
        state.seen.insert(key.to_string(), now);
        state.order.push_back((key.to_string(), now));
        true
    }

    pub fn len(&self) -> usize {
        self.prune();
        self.lock().seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        let mut state = self.lock();
        state.seen.clear();
        state.order.clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MessageDeduperState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Random 128-bit identifier rendered as 32 lowercase hex characters.
pub fn new_msg_id() -> String {
    use rand::RngCore;

    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::NotificationMsg;

    #[test]
    fn clipboard_hash_is_stable_and_distinct() {
        assert_eq!(clipboard_hash_text("hello"), clipboard_hash_bytes(b"hello"));
        assert_ne!(clipboard_hash_text("hello"), clipboard_hash_text("hello "));
    }

    #[test]
    fn clipboard_deduper_blocks_echo_within_ttl() {
        let deduper = ClipboardDeduper::new(Duration::from_secs(60));
        let hash = clipboard_hash_text("incoming");
        deduper.remember(hash);
        assert!(deduper.is_recent(&hash));
        assert!(!deduper.filter_once(hash));
    }

    #[test]
    fn clipboard_deduper_ttl_expires() {
        let deduper = ClipboardDeduper::new(Duration::from_millis(30));
        let hash = clipboard_hash_text("x");
        deduper.remember(hash);
        std::thread::sleep(Duration::from_millis(60));
        assert!(!deduper.is_recent(&hash));
        assert!(deduper.filter_once(hash));
    }

    #[test]
    fn clipboard_filter_once_admits_new_values() {
        let deduper = ClipboardDeduper::default();
        assert!(deduper.filter_once(clipboard_hash_text("one")));
        assert!(!deduper.filter_once(clipboard_hash_text("one")));
        assert!(deduper.filter_once(clipboard_hash_text("two")));
    }

    #[test]
    fn clipboard_forget_allows_immediate_retry_after_failed_send() {
        let deduper = ClipboardDeduper::new(Duration::from_secs(60));
        let hash = clipboard_hash_text("retry-me");
        assert!(deduper.filter_once(hash));
        assert!(!deduper.filter_once(hash));
        deduper.forget(&hash);
        assert!(deduper.filter_once(hash));
    }

    #[test]
    fn notifications_dedup_on_package_title_body() {
        let deduper = NotificationDeduper::default();
        let a = NotificationMsg {
            package: "com.example".into(),
            title: "Title".into(),
            body: "Body".into(),
            posted_ms: 0,
            ..Default::default()
        };
        let b = NotificationMsg {
            posted_ms: 999,
            ..a.clone()
        };
        assert!(deduper.admit(&a.dedup_key()));
        assert!(deduper.is_duplicate(&b.dedup_key()));
        assert!(!deduper.admit(&b.dedup_key()));

        let different = NotificationMsg {
            body: "Other".into(),
            ..a
        };
        assert!(deduper.admit(&different.dedup_key()));
        assert_eq!(deduper.len(), 2);
    }

    #[test]
    fn notifications_window_expires() {
        let deduper = NotificationDeduper::new(Duration::from_millis(30));
        assert!(deduper.admit("k"));
        std::thread::sleep(Duration::from_millis(60));
        assert!(!deduper.is_duplicate("k"));
        assert!(deduper.admit("k"));
    }

    #[test]
    fn message_deduper_admits_once() {
        let deduper = MessageDeduper::new(Duration::from_secs(60));
        let id = new_msg_id();
        let other = new_msg_id();
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(deduper.admit(&id));
        assert!(!deduper.admit(&id));
        assert!(deduper.admit(&other));
        assert_eq!(deduper.len(), 2);
        // Canonical hyphenated UUIDs are accepted too.
        assert!(deduper.admit("550e8400-e29b-41d4-a716-446655440000"));
    }

    #[test]
    fn message_deduper_rejects_malformed_ids_without_remembering_them() {
        let deduper = MessageDeduper::new(Duration::from_secs(60));
        for bad in [
            "",
            "k",
            "other",
            "short",
            "550e8400-e29b-41d4-a716-44665544000g",
            "550e8400-e29b-41d4-a716446655440000",
            &format!("{} ", new_msg_id()),
            &format!("{}\n", new_msg_id()),
        ] {
            assert!(!deduper.admit(bad), "malformed id accepted: {bad:?}");
        }
        assert!(deduper.is_empty());
        assert!(deduper.admit("ABCDEF0123456789ABCDEF0123456789"));
        assert!(!deduper.admit("ABCDEF0123456789ABCDEF0123456789"));
    }

    #[test]
    fn message_deduper_expires() {
        let deduper = MessageDeduper::new(Duration::from_millis(30));
        assert!(deduper.admit("00000000000000000000000000000001"));
        std::thread::sleep(Duration::from_millis(60));
        assert!(deduper.admit("00000000000000000000000000000001"));
    }

    #[test]
    fn message_deduper_is_bounded_and_evicts_oldest_inserted() {
        let deduper = MessageDeduper::with_max_entries(Duration::from_secs(60), 3);
        let ids = [
            "00000000000000000000000000000001",
            "00000000000000000000000000000002",
            "00000000000000000000000000000003",
            "00000000000000000000000000000004",
        ];
        for id in &ids[..3] {
            assert!(deduper.admit(id));
        }
        // A duplicate must not refresh the oldest entry.
        assert!(!deduper.admit(ids[0]));
        assert_eq!(deduper.len(), 3);
        assert!(deduper.admit(ids[3]));
        assert_eq!(deduper.len(), 3);
        assert_eq!(deduper.max_entries(), 3);
        // Insertion order, not recency: id 1 (not id 2) was evicted.
        assert!(deduper.admit(ids[0]));
        assert_eq!(deduper.len(), 3);
        assert!(!deduper.admit(ids[0]));
    }

    #[test]
    fn message_deduper_internal_keys_are_bounded_too() {
        let deduper = MessageDeduper::with_max_entries(Duration::from_secs(60), 2);
        assert!(deduper.admit_internal("wfd:123"));
        assert!(!deduper.admit_internal("wfd:123"));
        assert!(deduper.admit_internal("offer:abc"));
        assert!(deduper.admit_internal("wfd:456"));
        assert_eq!(deduper.len(), 2);
        assert!(deduper.admit_internal("wfd:123"));
    }

    #[test]
    fn message_deduper_clear_and_prune() {
        let deduper = MessageDeduper::default();
        assert!(deduper.is_empty());
        assert!(deduper.admit("0000000000000000000000000000000a"));
        assert_eq!(deduper.len(), 1);
        deduper.clear();
        assert!(deduper.is_empty());
    }

    #[test]
    fn msg_ids_are_unique() {
        assert_ne!(new_msg_id(), new_msg_id());
    }
}
