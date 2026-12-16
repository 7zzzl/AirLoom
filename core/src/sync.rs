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

/// Cross-channel dedup of delivered messages, keyed by their `msg_id`.
///
/// Both the iroh control stream and the Bluetooth stream can carry the same
/// logical clipboard entry or notification (for example when a link flips
/// between transports). Every outgoing payload gets a random 128-bit id; the
/// receiver admits an id once and silently drops repeats for [`MESSAGE_TTL`].
pub struct MessageDeduper {
    ttl: Duration,
    entries: Mutex<HashMap<String, Instant>>,
}

impl Default for MessageDeduper {
    fn default() -> Self {
        Self::new(MESSAGE_TTL)
    }
}

impl MessageDeduper {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Removes ids older than the TTL.
    pub fn prune(&self) {
        let now = Instant::now();
        let mut guard = self.lock();
        guard.retain(|_, seen| now.duration_since(*seen) < self.ttl);
    }

    /// Records `id`; returns `true` when it was new (not a duplicate).
    pub fn admit(&self, id: &str) -> bool {
        self.prune();
        let mut guard = self.lock();
        if guard.contains_key(id) {
            return false;
        }
        guard.insert(id.to_string(), Instant::now());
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

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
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
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(deduper.admit(&id));
        assert!(!deduper.admit(&id));
        assert!(deduper.admit("other"));
        assert_eq!(deduper.len(), 2);
    }

    #[test]
    fn message_deduper_expires() {
        let deduper = MessageDeduper::new(Duration::from_millis(30));
        assert!(deduper.admit("k"));
        std::thread::sleep(Duration::from_millis(60));
        assert!(deduper.admit("k"));
    }

    #[test]
    fn message_deduper_clear_and_prune() {
        let deduper = MessageDeduper::default();
        assert!(deduper.is_empty());
        assert!(deduper.admit("a"));
        assert_eq!(deduper.len(), 1);
        deduper.clear();
        assert!(deduper.is_empty());
    }

    #[test]
    fn msg_ids_are_unique() {
        assert_ne!(new_msg_id(), new_msg_id());
    }
}
