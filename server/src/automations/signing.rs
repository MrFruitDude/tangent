//! Standard Webhooks signatures for inbound automation webhooks (AUTO-18).
//!
//! A sender may sign instead of sending the secret as a bearer token: `webhook-id`,
//! `webhook-timestamp` (Unix seconds) and `webhook-signature` (space-separated `v1,<base64>`
//! entries) headers, where each signature is HMAC-SHA256 over `"{id}.{timestamp}.{body}"` keyed
//! with the base64 after the secret's `whsec_` prefix. Timestamps more than five minutes from the
//! server's clock are refused, so a captured request can't be replayed later; the id also
//! dedupes retries (AUTO-17).

use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// How far a signed timestamp may be from now, either way.
pub const TOLERANCE_SECS: i64 = 5 * 60;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// A new secret in the Standard Webhooks format: `whsec_` and 32 random bytes in base64.
pub fn new_secret() -> String {
    let mut bytes = [0u8; 32];
    if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).is_err() {
        // The system RNG failing is not something to carry on from quietly with a weak key.
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        bytes[..16].copy_from_slice(a.as_bytes());
        bytes[16..].copy_from_slice(b.as_bytes());
    }
    format!("whsec_{}", B64.encode(bytes))
}

/// The HMAC key of a secret: the base64 after `whsec_`; an older secret's own bytes.
fn key_of(secret: &str) -> Vec<u8> {
    secret.strip_prefix("whsec_").and_then(|k| B64.decode(k).ok()).unwrap_or_else(|| secret.as_bytes().to_vec())
}

/// `v1,<base64>` for this message.
pub fn sign(secret: &str, id: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(&key_of(secret)).expect("HMAC accepts any key length");
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(body);
    format!("v1,{}", B64.encode(mac.finalize().into_bytes()))
}

/// Why a signed request is refused, if it is.
pub fn verify(secret: &str, id: &str, timestamp: &str, signatures: &str, body: &[u8], now_ms: i64) -> Result<(), &'static str> {
    if id.trim().is_empty() {
        return Err("signed requests need a webhook-id header");
    }
    let ts: i64 = timestamp.trim().parse().map_err(|_| "webhook-timestamp must be Unix seconds")?;
    if (now_ms / 1000 - ts).abs() > TOLERANCE_SECS {
        return Err("webhook-timestamp is too far from now");
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(&key_of(secret)).expect("HMAC accepts any key length");
    mac.update(format!("{}.{ts}.", id.trim()).as_bytes());
    mac.update(body);
    let expected = mac.finalize().into_bytes();
    let ok = signatures.split_whitespace().filter_map(|s| s.strip_prefix("v1,")).filter_map(|s| B64.decode(s).ok()).any(|given| {
        // Constant time for equal lengths.
        given.len() == expected.len() && given.iter().zip(expected.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    });
    if ok { Ok(()) } else { Err("no signature matches") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_follow_the_standard_webhooks_scheme() {
        // The specification's published example.
        let secret = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
        let body = br#"{"test": 2432232314}"#;
        assert_eq!(sign(secret, "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, body), "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
        let now = 1614265330 * 1000;
        let good = sign(secret, "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, body);
        assert!(verify(secret, "msg_p5jXN8AQM9LWM0D4loKWxJek", "1614265330", &format!("v1,x {good}"), body, now).is_ok());
        assert!(verify(secret, "msg_other", "1614265330", &good, body, now).is_err());
        assert!(verify(secret, "msg_p5jXN8AQM9LWM0D4loKWxJek", "1614265330", &good, body, now + 301_000).is_err());
        assert!(new_secret().starts_with("whsec_") && key_of(&new_secret()).len() == 32);
    }
}
