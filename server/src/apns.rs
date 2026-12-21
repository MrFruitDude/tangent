//! Push to iPhones and iPads through Apple's push service (APNs), INBOX-18.
//!
//! Configured from the environment (an APNs auth key from the Apple Developer account):
//! - `TANGENT_APNS_KEY_FILE` (the `.p8` file) or `TANGENT_APNS_KEY` (its PEM text),
//! - `TANGENT_APNS_KEY_ID`, `TANGENT_APNS_TEAM_ID`,
//! - `TANGENT_APNS_TOPIC`, the iOS app's bundle id (default `org.tangent.Tangent`),
//! - `TANGENT_APNS_URL`, only to send through a proxy or a test double instead of Apple's hosts
//!   (`https://api.push.apple.com`, or `api.sandbox.push.apple.com` for development builds).
//!
//! Requests are HTTP/2 POSTs to `/3/device/<token>` authenticated with a short-lived ES256
//! token (JWT) signed with the key, renewed every 50 minutes as Apple asks. A device Apple calls
//! unregistered (410, or 400 `BadDeviceToken`) is reported as `Gone`, so the caller forgets it.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde_json::{Value as Json, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const DEFAULT_TOPIC: &str = "org.tangent.Tangent";
const PRODUCTION: &str = "https://api.push.apple.com";
const SANDBOX: &str = "https://api.sandbox.push.apple.com";
/// Apple refuses tokens older than an hour and asks for no more than one new token every 20 minutes.
const TOKEN_LIFETIME_SECS: i64 = 50 * 60;

/// One phone or tablet to alert.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub token: String,
    /// `production` or `sandbox` (a development build).
    pub environment: String,
    /// The app's bundle id, when the device said which build it is.
    pub topic: Option<String>,
}

/// What happened to one push.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Sent,
    /// The device is gone (app removed, token expired): stop sending to it.
    Gone(String),
    Failed(String),
}

/// One push as sent (kept by `Push::Capture`).
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub device: Device,
    pub payload: Json,
    pub collapse_id: Option<String>,
    /// A silent (background) push: no alert, it only wakes the app (the device check).
    pub background: bool,
}

pub struct Apns {
    key: EcdsaKeyPair,
    key_id: String,
    team_id: String,
    topic: String,
    base_url: Option<String>,
    client: reqwest::Client,
    token: Mutex<Option<(i64, String)>>,
}

pub enum Push {
    Apns(Box<Apns>),
    /// Tests: pushes are kept in memory; tokens listed in `gone` answer as unregistered.
    Capture { sent: Arc<Mutex<Vec<Sent>>>, gone: Vec<String> },
    None,
}

/// The DER bytes inside a PEM block (or the input itself, when it is not PEM).
pub fn pem_to_der(pem: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(pem);
    if !text.contains("-----BEGIN") {
        return pem.to_vec();
    }
    let b64: String = text.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    base64::engine::general_purpose::STANDARD.decode(b64).unwrap_or_default()
}

impl Apns {
    /// `key` is the PKCS#8 private key (the `.p8` file, PEM or DER).
    pub fn new(key: &[u8], key_id: &str, team_id: &str, topic: &str, base_url: Option<String>) -> anyhow::Result<Self> {
        let der = pem_to_der(key);
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new()).map_err(|_| anyhow::anyhow!("the APNs key is not a P-256 PKCS#8 key (.p8)"))?;
        let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(15)).redirect(reqwest::redirect::Policy::none());
        // Apple's hosts negotiate HTTP/2 over TLS; a plain-http base (a local test double) is
        // spoken to in HTTP/2 directly.
        if base_url.as_deref().is_some_and(|u| u.starts_with("http://")) {
            builder = builder.http2_prior_knowledge();
        }
        Ok(Apns {
            key,
            key_id: key_id.to_string(),
            team_id: team_id.to_string(),
            topic: topic.to_string(),
            base_url: base_url.map(|u| u.trim_end_matches('/').to_string()),
            client: builder.build()?,
            token: Mutex::new(None),
        })
    }

    /// The provider token: `header.claims.signature`, ES256, reused for 50 minutes.
    pub fn token(&self, now_secs: i64) -> anyhow::Result<String> {
        let mut cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, t)) = cached.as_ref()
            && now_secs - at < TOKEN_LIFETIME_SECS
        {
            return Ok(t.clone());
        }
        let header = URL_SAFE_NO_PAD.encode(json!({"alg": "ES256", "kid": self.key_id}).to_string());
        let claims = URL_SAFE_NO_PAD.encode(json!({"iss": self.team_id, "iat": now_secs}).to_string());
        let input = format!("{header}.{claims}");
        let sig = self.key.sign(&SystemRandom::new(), input.as_bytes()).map_err(|_| anyhow::anyhow!("could not sign the APNs token"))?;
        let token = format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
        *cached = Some((now_secs, token.clone()));
        Ok(token)
    }

    fn base(&self, environment: &str) -> &str {
        match &self.base_url {
            Some(u) => u,
            None if environment == "sandbox" => SANDBOX,
            None => PRODUCTION,
        }
    }

    pub async fn send(&self, device: &Device, payload: &Json, collapse_id: Option<&str>, now_secs: i64) -> Outcome {
        self.post(device, payload, collapse_id, false, now_secs).await
    }

    /// A silent push (`apns-push-type: background`, priority 5): the app wakes and handles it,
    /// nothing is shown. The payload carries `aps.content-available = 1`.
    pub async fn send_background(&self, device: &Device, payload: &Json, now_secs: i64) -> Outcome {
        self.post(device, payload, None, true, now_secs).await
    }

    async fn post(&self, device: &Device, payload: &Json, collapse_id: Option<&str>, background: bool, now_secs: i64) -> Outcome {
        let token = match self.token(now_secs) {
            Ok(t) => t,
            Err(e) => return Outcome::Failed(e.to_string()),
        };
        let url = format!("{}/3/device/{}", self.base(&device.environment), device.token);
        let mut req = self
            .client
            .post(url)
            .header("authorization", format!("bearer {token}"))
            .header("apns-topic", device.topic.as_deref().unwrap_or(&self.topic))
            .header("apns-push-type", if background { "background" } else { "alert" })
            .header("apns-priority", if background { "5" } else { "10" })
            // Kept by Apple for a day while the phone is off; after that the inbox has it anyway.
            // A device check is only good for as long as its code (`notify_delivery::VERIFY_TTL_MS`).
            .header("apns-expiration", (now_secs + if background { 600 } else { 24 * 3600 }).to_string())
            .header("content-type", "application/json")
            .body(payload.to_string());
        if let Some(c) = collapse_id {
            req = req.header("apns-collapse-id", c.chars().take(64).collect::<String>());
        }
        match req.send().await {
            Ok(res) => {
                let status = res.status().as_u16();
                let reason = res.bytes().await.ok().and_then(|b| serde_json::from_slice::<Json>(&b).ok()).and_then(|b| b["reason"].as_str().map(str::to_string)).unwrap_or_default();
                match status {
                    200 => Outcome::Sent,
                    410 => Outcome::Gone(if reason.is_empty() { "Unregistered".into() } else { reason }),
                    400 if matches!(reason.as_str(), "BadDeviceToken" | "DeviceTokenNotForTopic") => Outcome::Gone(reason),
                    _ => Outcome::Failed(format!("APNs answered {status} {reason}")),
                }
            }
            Err(e) => Outcome::Failed(format!("could not reach APNs: {}", e.without_url())),
        }
    }
}

impl Push {
    /// Read the `TANGENT_APNS_*` settings. A broken setting is logged and leaves push off.
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let key = match (var("TANGENT_APNS_KEY_FILE"), var("TANGENT_APNS_KEY")) {
            (Some(path), _) => match std::fs::read(&path) {
                Ok(k) => Some(k),
                Err(e) => {
                    tracing::error!("push is off: cannot read TANGENT_APNS_KEY_FILE: {e}");
                    return Push::None;
                }
            },
            (None, Some(pem)) => Some(pem.replace("\\n", "\n").into_bytes()),
            (None, None) => None,
        };
        let (Some(key), Some(key_id), Some(team_id)) = (key, var("TANGENT_APNS_KEY_ID"), var("TANGENT_APNS_TEAM_ID")) else { return Push::None };
        let topic = var("TANGENT_APNS_TOPIC").unwrap_or_else(|| DEFAULT_TOPIC.into());
        match Apns::new(&key, &key_id, &team_id, &topic, var("TANGENT_APNS_URL")) {
            Ok(a) => Push::Apns(Box::new(a)),
            Err(e) => {
                tracing::error!("push is off: {e}");
                Push::None
            }
        }
    }

    /// An in-memory push service for tests, and the list it fills.
    pub fn capture(gone: &[&str]) -> (Self, Arc<Mutex<Vec<Sent>>>) {
        let sent = Arc::new(Mutex::new(vec![]));
        (Push::Capture { sent: sent.clone(), gone: gone.iter().map(|s| s.to_string()).collect() }, sent)
    }

    pub fn is_configured(&self) -> bool {
        !matches!(self, Push::None)
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Push::Apns(_) => "apns",
            Push::Capture { .. } => "test",
            Push::None => "not_configured",
        }
    }

    pub async fn send(&self, device: &Device, payload: &Json, collapse_id: Option<&str>, now_secs: i64) -> Outcome {
        self.deliver(device, payload, collapse_id, false, now_secs).await
    }

    /// A silent push that only wakes the app (see `Apns::send_background`).
    pub async fn send_background(&self, device: &Device, payload: &Json, now_secs: i64) -> Outcome {
        self.deliver(device, payload, None, true, now_secs).await
    }

    async fn deliver(&self, device: &Device, payload: &Json, collapse_id: Option<&str>, background: bool, now_secs: i64) -> Outcome {
        match self {
            Push::Apns(a) => a.post(device, payload, collapse_id, background, now_secs).await,
            Push::Capture { sent, gone } => {
                if gone.contains(&device.token) {
                    return Outcome::Gone("Unregistered".into());
                }
                sent.lock().unwrap_or_else(|e| e.into_inner()).push(Sent { device: device.clone(), payload: payload.clone(), collapse_id: collapse_id.map(str::to_string), background });
                Outcome::Sent
            }
            Push::None => Outcome::Failed("push is not configured on this server".into()),
        }
    }
}
