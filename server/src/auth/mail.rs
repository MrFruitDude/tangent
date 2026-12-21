//! Outgoing email for invites and sign-in codes.
//!
//! Configured from the environment (see docs/auth.md):
//! - `TANGENT_SMTP_URL` (e.g. `smtps://user:pass@host:465`) and `TANGENT_MAIL_FROM`: send by SMTP.
//! - otherwise `TANGENT_DEV_MAIL_DIR`: write each email as a `.eml` file into that directory.
//! - otherwise email is not configured: invite links are only returned by the API.
//!
//! Nothing here logs a message body: bodies hold sign-in codes and invite links.

use lettre::message::header::{ContentTransferEncoding, ContentType};
use lettre::message::{Body, Mailbox};
use lettre::{AsyncFileTransport, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// The sender used when `TANGENT_MAIL_FROM` is not set.
pub const DEFAULT_FROM: &str = "Tangent <tangent@localhost>";

/// One plain-text email.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Email {
    pub to: String,
    pub subject: String,
    pub body: String,
}

pub enum Mailer {
    Smtp { transport: AsyncSmtpTransport<Tokio1Executor>, from: Mailbox },
    /// Development: each email becomes a `.eml` file in `dir`.
    Dir { transport: AsyncFileTransport<Tokio1Executor>, dir: PathBuf, from: Mailbox },
    /// Tests: emails are kept in memory.
    Capture(Arc<Mutex<Vec<Email>>>),
    /// A launched team server: every email goes out through the launch host that started it
    /// (`POST <launch host>/api/launch/relay/mail`, launch/relay.rs), authenticated as the
    /// team's relay client. Set by `TANGENT_MAIL_RELAY=launch` from the launch's claim.
    Relay { url: String, client_id: String, secret: String },
    None,
}

fn mailbox(from: Option<&str>) -> anyhow::Result<Mailbox> {
    let raw = from.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_FROM);
    raw.parse::<Mailbox>().map_err(|e| anyhow::anyhow!("TANGENT_MAIL_FROM is not a valid address: {e}"))
}

impl Mailer {
    /// Read `TANGENT_SMTP_URL`, `TANGENT_MAIL_FROM` and `TANGENT_DEV_MAIL_DIR`. A broken setting
    /// is logged (without the URL, which holds the password) and leaves email unconfigured.
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        if var("TANGENT_SMTP_URL").is_none() && var("TANGENT_MAIL_RELAY").as_deref().map(str::trim) == Some("launch") {
            if let (Some(url), Some(client_id), Some(secret)) = (var("TANGENT_LAUNCH_URL"), var("TANGENT_LAUNCH_RELAY_ID"), var("TANGENT_LAUNCH_RELAY_SECRET")) {
                return Mailer::Relay { url: url.trim().trim_end_matches('/').to_string(), client_id: client_id.trim().into(), secret: secret.trim().into() };
            }
            tracing::error!("TANGENT_MAIL_RELAY=launch needs TANGENT_LAUNCH_URL, TANGENT_LAUNCH_RELAY_ID and TANGENT_LAUNCH_RELAY_SECRET; email is not configured");
            return Mailer::None;
        }
        match Self::from_settings(var("TANGENT_SMTP_URL").as_deref(), var("TANGENT_MAIL_FROM").as_deref(), var("TANGENT_DEV_MAIL_DIR").as_deref()) {
            Ok(m) => m,
            Err(e) => {
                tracing::error!("email is not configured: {e}");
                Mailer::None
            }
        }
    }

    pub fn from_settings(smtp_url: Option<&str>, from: Option<&str>, dev_dir: Option<&str>) -> anyhow::Result<Self> {
        if let Some(url) = smtp_url {
            let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
                .map_err(|e| anyhow::anyhow!("TANGENT_SMTP_URL is not a valid SMTP URL ({e})"))?
                .build();
            return Ok(Mailer::Smtp { transport, from: mailbox(from)? });
        }
        if let Some(dir) = dev_dir {
            return Self::dev_dir(dir, from);
        }
        Ok(Mailer::None)
    }

    /// Write emails as `.eml` files into `dir` (created if missing).
    pub fn dev_dir(dir: impl Into<PathBuf>, from: Option<&str>) -> anyhow::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Mailer::Dir { transport: AsyncFileTransport::<Tokio1Executor>::new(&dir), dir, from: mailbox(from)? })
    }

    /// An in-memory mailer for tests, and the list it fills.
    pub fn capture() -> (Self, Arc<Mutex<Vec<Email>>>) {
        let sent = Arc::new(Mutex::new(vec![]));
        (Mailer::Capture(sent.clone()), sent)
    }

    /// How email goes out, as reported by the API: `smtp`, `dev_mail_dir`, `test` or
    /// `not_configured`.
    pub fn kind(&self) -> &'static str {
        match self {
            Mailer::Smtp { .. } => "smtp",
            Mailer::Dir { .. } => "dev_mail_dir",
            Mailer::Capture(_) => "test",
            Mailer::Relay { .. } => "launch_relay",
            Mailer::None => "not_configured",
        }
    }

    pub fn is_configured(&self) -> bool {
        !matches!(self, Mailer::None)
    }

    pub fn dir(&self) -> Option<&PathBuf> {
        match self {
            Mailer::Dir { dir, .. } => Some(dir),
            _ => None,
        }
    }

    fn message(from: &Mailbox, email: &Email) -> Result<Message, String> {
        Self::message_as(from, email, None)
    }

    fn message_as(from: &Mailbox, email: &Email, reply_to: Option<&str>) -> Result<Message, String> {
        let to: Mailbox = email.to.parse().map_err(|e| format!("{} is not a deliverable address: {e}", email.to))?;
        // Plain 7bit keeps links on one line (readable and greppable in .eml files); lettre
        // picks quoted-printable or base64 when the text needs it (non-ASCII names).
        let body = Body::new_with_encoding(email.body.clone(), ContentTransferEncoding::SevenBit)
            .unwrap_or_else(|_| Body::new(email.body.clone()));
        let mut builder = Message::builder().from(from.clone()).to(to).subject(email.subject.clone());
        if let Some(r) = reply_to {
            let r: Mailbox = r.parse().map_err(|e| format!("{r} is not a deliverable address: {e}"))?;
            builder = builder.reply_to(r);
        }
        builder
            .header(ContentType::TEXT_PLAIN)
            .body(body)
            .map_err(|e| format!("could not build the email: {e}"))
    }

    /// Send one email in someone's name: the sender's display name is `from_name` (same address),
    /// and replies go to `reply_to`. The launch host relays each team server's mail this way.
    pub async fn send_as(&self, email: &Email, from_name: &str, reply_to: Option<&str>) -> Result<(), String> {
        let named = |from: &Mailbox| Mailbox::new(Some(from_name.replace(['\r', '\n', '"'], " ")), from.email.clone());
        match self {
            Mailer::Smtp { transport, from } => {
                let msg = Self::message_as(&named(from), email, reply_to)?;
                transport.send(msg).await.map(|_| ()).map_err(|e| format!("the mail server refused the email: {e}"))
            }
            Mailer::Dir { transport, from, .. } => {
                let msg = Self::message_as(&named(from), email, reply_to)?;
                transport.send(msg).await.map(|_| ()).map_err(|e| format!("could not write the email file: {e}"))
            }
            _ => self.send(email).await,
        }
    }

    /// Send one email. The error is safe to show an admin: it never contains the body.
    pub async fn send(&self, email: &Email) -> Result<(), String> {
        match self {
            Mailer::Relay { url, client_id, secret } => relay_send(url, client_id, secret, email).await,
            Mailer::Smtp { transport, from } => {
                let msg = Self::message(from, email)?;
                transport.send(msg).await.map(|_| ()).map_err(|e| format!("the mail server refused the email: {e}"))
            }
            Mailer::Dir { transport, from, .. } => {
                let msg = Self::message(from, email)?;
                transport.send(msg).await.map(|_| ()).map_err(|e| format!("could not write the email file: {e}"))
            }
            Mailer::Capture(sent) => {
                sent.lock().unwrap_or_else(|e| e.into_inner()).push(email.clone());
                Ok(())
            }
            Mailer::None => Err("email is not configured on this server".into()),
        }
    }
}

/// One email through the launch host's mail relay. Errors say the status only: what the launch
/// host answered is not repeated, and the body is never logged.
async fn relay_send(url: &str, client_id: &str, secret: &str, email: &Email) -> Result<(), String> {
    use base64::Engine;
    let endpoint = format!("{url}/api/launch/relay/mail");
    let (host, addr) = crate::outbound::check(&endpoint, crate::outbound::private_allowed_by_env()).await.map_err(|e| format!("the launch host can't be reached: {e}"))?;
    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(30));
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{client_id}:{secret}"));
    let body = serde_json::json!({ "to": email.to, "subject": email.subject, "text": email.body });
    let res = client
        .post(&endpoint)
        .header("authorization", format!("Basic {basic}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| "the launch host could not be reached".to_string())?;
    if res.status().is_success() { Ok(()) } else { Err(format!("the launch host did not take the email (HTTP {})", res.status().as_u16())) }
}
