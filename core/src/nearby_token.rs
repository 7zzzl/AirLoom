//! Privacy-preserving "nearby" codes shown as QR codes for Bluetooth pairing.
//!
//! The code rotates every [`NEARBY_TOKEN_WINDOW_SECS`] (15 minutes) and is a
//! truncated HMAC over the window number, keyed by the X25519 shared secret
//! already derived for the Bluetooth control link. A shoulder-surfed QR code
//! therefore stops working shortly after it is captured, and nobody — not even
//! the relay — can link two windows to the same pair of devices.
//!
//! Receivers accept the previous and next window as well, so codes keep working
//! across a window boundary despite modest clock skew.

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// How long a nearby token stays valid, in seconds (15 minutes).
pub const NEARBY_TOKEN_WINDOW_SECS: u64 = 900;
/// Number of bytes kept from the HMAC digest (20 hex characters).
pub const NEARBY_TOKEN_BYTES: usize = 10;

const NEARBY_TOKEN_DOMAIN: &[u8] = b"AIRLOOM-NEARBY-TOKEN/1";

/// Start of the window containing `now_unix` (UTC seconds).
pub fn window_start(now_unix: u64) -> u64 {
    now_unix / NEARBY_TOKEN_WINDOW_SECS * NEARBY_TOKEN_WINDOW_SECS
}

/// Token for one window, derived from the pair's shared secret.
pub fn token_for(shared: [u8; 32], window_start: u64) -> [u8; NEARBY_TOKEN_BYTES] {
    let mut mac = Hmac::<Sha256>::new_from_slice(&shared).expect("HMAC accepts keys of any length");
    mac.update(NEARBY_TOKEN_DOMAIN);
    mac.update(&window_start.to_be_bytes());
    let digest = mac.finalize().into_bytes();

    let mut token = [0u8; NEARBY_TOKEN_BYTES];
    token.copy_from_slice(&digest[..NEARBY_TOKEN_BYTES]);
    token
}

/// Previous, current, and next window tokens (`now`-1, `now`, `now`+1).
pub fn candidates(shared: [u8; 32], now_unix: u64) -> [[u8; NEARBY_TOKEN_BYTES]; 3] {
    let current = window_start(now_unix);
    let previous = current.saturating_sub(NEARBY_TOKEN_WINDOW_SECS);
    let next = current.saturating_add(NEARBY_TOKEN_WINDOW_SECS);
    [
        token_for(shared, previous),
        token_for(shared, current),
        token_for(shared, next),
    ]
}

/// True when `token` matches the previous, current, or next window.
pub fn matches(shared: [u8; 32], now_unix: u64, token: &[u8]) -> bool {
    if token.len() != NEARBY_TOKEN_BYTES {
        return false;
    }
    candidates(shared, now_unix)
        .iter()
        .any(|candidate| constant_time_eq(candidate, token))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [7u8; 32];

    #[test]
    fn window_boundaries() {
        assert_eq!(window_start(0), 0);
        assert_eq!(window_start(899), 0);
        assert_eq!(window_start(900), 900);
        assert_eq!(window_start(1_800), 1_800);
        assert_eq!(window_start(1_234_567_890), 1_234_567_800);
    }

    #[test]
    fn token_is_ten_deterministic_bytes() {
        let token = token_for(SECRET, 1_800);
        assert_eq!(token.len(), NEARBY_TOKEN_BYTES);
        assert_eq!(token, token_for(SECRET, 1_800));
        assert_ne!(token, token_for(SECRET, 2_700));
        assert_ne!(token, token_for([8u8; 32], 1_800));
    }

    #[test]
    fn token_matches_the_specified_hmac_construction() {
        let window = 1_234_567_800u64;
        let mut mac = Hmac::<Sha256>::new_from_slice(&SECRET).unwrap();
        mac.update(b"AIRLOOM-NEARBY-TOKEN/1");
        mac.update(&window.to_be_bytes());
        let digest = mac.finalize().into_bytes();

        assert_eq!(
            &token_for(SECRET, window)[..],
            &digest[..NEARBY_TOKEN_BYTES]
        );
    }

    #[test]
    fn candidates_are_previous_current_next() {
        let now = 1_000_000;
        let current = window_start(now);
        let all = candidates(SECRET, now);
        assert_eq!(
            all[0],
            token_for(SECRET, current - NEARBY_TOKEN_WINDOW_SECS)
        );
        assert_eq!(all[1], token_for(SECRET, current));
        assert_eq!(
            all[2],
            token_for(SECRET, current + NEARBY_TOKEN_WINDOW_SECS)
        );
    }

    #[test]
    fn candidates_clamp_at_epoch() {
        let all = candidates(SECRET, 0);
        assert_eq!(all[0], token_for(SECRET, 0));
        assert_eq!(all[1], token_for(SECRET, 0));
        assert_eq!(all[2], token_for(SECRET, NEARBY_TOKEN_WINDOW_SECS));
    }

    #[test]
    fn matches_accepts_one_window_of_slack() {
        let now = 1_500_000u64;
        let current = window_start(now);
        for window in [
            current.saturating_sub(NEARBY_TOKEN_WINDOW_SECS),
            current,
            current + NEARBY_TOKEN_WINDOW_SECS,
        ] {
            assert!(matches(SECRET, now, &token_for(SECRET, window)));
        }
        assert!(!matches(
            SECRET,
            now,
            &token_for(SECRET, current + 2 * NEARBY_TOKEN_WINDOW_SECS)
        ));
    }

    #[test]
    fn matches_rejects_garbage_and_other_secrets() {
        let now = 1_500_000u64;
        assert!(!matches(SECRET, now, &[]));
        assert!(!matches(SECRET, now, &[0u8; 9]));
        assert!(!matches(SECRET, now, &[0u8; 11]));
        assert!(!matches(
            [9u8; 32],
            now,
            &token_for(SECRET, window_start(now))
        ));
    }
}
