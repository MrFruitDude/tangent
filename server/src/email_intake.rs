//! Email intake: `POST /api/inbound-email/<provider>` turns an email into an issue.
//!
//! Every inbound address (`/api/inbound-tokens`) has an email local part, so a team, or one
//! template of presets within a team, gets its own address `<alias>@<TANGENT_INBOUND_EMAIL_DOMAIN>`.
//! A mail provider receives the mail for that domain and posts it here:
//!
//! - `postmark`: Postmark's inbound JSON (`FromFull`, `ToFull`, `OriginalRecipient`, `Subject`,
//!   `TextBody`, `HtmlBody`, `Attachments` with base64 `Content`, optional `RawEmail`).
//! - `mailgun`: a Mailgun route's `forward()` post (`multipart/form-data` with `recipient`,
//!   `sender`, `subject`, `body-plain`, `attachment-<n>` files, or `body-mime` for the raw
//!   message), signed with `timestamp`, `token` and `signature`.
//! - `ses`: an SNS notification from an Amazon SES receipt rule (SNS action, UTF-8 or Base64
//!   encoding): `Message` holds `receipt.recipients` and the raw `content`.
//! - `raw`: the raw RFC 5322 message as the body (Cloudflare Email Workers, an SES Lambda, a
//!   `procmail` pipe). The envelope recipient goes in `?to=`, or is read from
//!   `X-Original-To`/`Delivered-To`/`To`.
//!
//! The endpoint is refused unless `TANGENT_INBOUND_EMAIL_SECRET` is set. Senders prove they know
//! it with `?key=<secret>` or HTTP Basic auth (any user, the secret as password); Mailgun posts
//! may instead carry a valid Mailgun signature made with it as the signing key. SNS message
//! signatures (X.509) are not verified; the `key` protects the `ses` route.
//!
//! The issue: the subject (without `Re:`/`Fwd:`) is the title, the text body (or the HTML as
//! text) the description, the sender is noted at the end, and attachments are stored through
//! `files::save` and attached. A forwarded email (an attached `message/rfc822`, or an inline
//! "Forwarded message" block) is filed under its original subject and sender. The Message-ID
//! de-duplicates redeliveries.

use crate::compat::CompatState;
use crate::inbound::{self, Delivery, Target};
use crate::mime::{self, Attachment, Message};
use crate::store::Store;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use base64::Engine;
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

pub const PROVIDERS: &[&str] = &["postmark", "mailgun", "ses", "raw"];

/// One email, whatever the provider sent.
#[derive(Default, Debug)]
pub struct Email {
    /// Envelope or header recipients, in the order they should be tried.
    pub recipients: Vec<String>,
    pub from: Option<(Option<String>, String)>,
    pub subject: String,
    pub text: String,
    pub message_id: Option<String>,
    /// Message-IDs this email answers (`In-Reply-To`, `References`): a reply in the thread of
    /// an email that already filed an issue files nothing (ISS-05).
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
    /// The original of a forward (an attached message), when there is one.
    pub forwarded: Option<Box<Email>>,
    /// An automatic message (an out-of-office or other auto-reply, or bulk/list mail): see
    /// [`is_automatic`]. Ask addresses never file or thread these.
    pub automatic: bool,
}

/// Whether headers mark a message as automatic (RFC 3834 and the common vendor headers):
/// `Auto-Submitted` other than `no` (or `auto-forwarded`: forwarding a company mailbox to an
/// intake address is the documented setup), `Precedence: bulk|list|junk`, `X-Autoreply`,
/// `X-Autorespond`. `get` looks a header up by its lowercase name.
pub fn is_automatic<'a>(get: impl Fn(&str) -> Option<&'a str>) -> bool {
    let value = |n: &str| get(n).map(|v| v.split(';').next().unwrap_or_default().trim().to_ascii_lowercase());
    if value("auto-submitted").is_some_and(|v| !v.is_empty() && v != "no" && v != "auto-forwarded") {
        return true;
    }
    if value("precedence").is_some_and(|v| ["bulk", "list", "junk"].contains(&v.as_str())) {
        return true;
    }
    ["x-autoreply", "x-autorespond"].iter().any(|h| value(h).is_some_and(|v| !v.is_empty() && v != "no" && v != "false"))
}

fn err(status: StatusCode, msg: impl Into<String>) -> (StatusCode, String) {
    (status, msg.into())
}

pub async fn receive(State(st): State<CompatState>, Path(provider): Path<String>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap, body: Bytes) -> Response {
    let store = st.store.clone();
    let config = st.config.clone();
    let r = tokio::task::spawn_blocking(move || handle(&store, &config, &provider, &q, &headers, &body)).await;
    inbound::respond(r.unwrap_or_else(|e| Err(err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))))
}

fn basic_password(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let b64 = raw.strip_prefix("Basic ").or_else(|| raw.strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    text.split_once(':').map(|(_, p)| p.to_string())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// How far a Mailgun `timestamp` may be from the server's clock.
pub const MAILGUN_WINDOW_SECS: i64 = 15 * 60;

/// A Mailgun webhook signature: hex HMAC-SHA256 of `timestamp + token`, keyed with the
/// signing key.
pub fn mailgun_signature(key: &str, timestamp: &str, token: &str) -> String {
    crate::compat::webhooks::sign(key, format!("{timestamp}{token}").as_bytes())
}

pub fn handle(
    store: &Store,
    config: &crate::compat::Config,
    provider: &str,
    q: &HashMap<String, String>,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(StatusCode, Json), (StatusCode, String)> {
    let Some(secret) = config.inbound_email_secret.as_deref() else {
        return Err(err(StatusCode::SERVICE_UNAVAILABLE, "email intake is off: set TANGENT_INBOUND_EMAIL_SECRET"));
    };
    if !PROVIDERS.contains(&provider) {
        return Err(err(StatusCode::NOT_FOUND, format!("unknown provider '{provider}'; use one of {}", PROVIDERS.join(", "))));
    }
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let keyed = q.get("key").is_some_and(|k| same(k, secret)) || basic_password(headers).is_some_and(|p| same(&p, secret));
    let email = match provider {
        "postmark" => {
            if !keyed {
                return Err(err(StatusCode::UNAUTHORIZED, "send the intake secret as ?key= or as the Basic auth password"));
            }
            postmark(body)?
        }
        "mailgun" => {
            let fields = mime::parse_form(&content_type, body).map_err(|e| err(StatusCode::BAD_REQUEST, e))?;
            let get = |n: &str| fields.iter().find(|f| f.name == n && f.filename.is_none()).map(|f| f.text());
            let signed = match (get("timestamp"), get("token"), get("signature")) {
                // A signed post is good for 15 minutes either side, so a captured one cannot be replayed later.
                (Some(ts), Some(tok), Some(sig)) => {
                    let fresh = ts.trim().parse::<i64>().is_ok_and(|t| (store.now_ms() / 1000 - t).abs() <= MAILGUN_WINDOW_SECS);
                    fresh && same(&mailgun_signature(secret, &ts, &tok), sig.trim())
                }
                _ => false,
            };
            if !(keyed || signed) {
                return Err(err(StatusCode::UNAUTHORIZED, "the Mailgun signature does not match or is older than 15 minutes, and no ?key= was given"));
            }
            mailgun(&fields)?
        }
        "ses" => {
            if !keyed {
                return Err(err(StatusCode::UNAUTHORIZED, "send the intake secret as ?key= on the SNS subscription URL"));
            }
            match ses(body)? {
                Ok(e) => e,
                Err(skip) => return Ok((StatusCode::OK, json!({ "skipped": skip }))),
            }
        }
        _ => {
            if !keyed {
                return Err(err(StatusCode::UNAUTHORIZED, "send the intake secret as ?key= or as the Basic auth password"));
            }
            let mut e = from_message(&mime::parse_message(body));
            if let Some(to) = q.get("to") {
                e.recipients.insert(0, to.to_ascii_lowercase());
            }
            e
        }
    };
    file(store, config, email)
}

/// The address an email was sent to: the first recipient whose local part (without `+tag`)
/// is an intake alias, on the intake domain when one is configured.
pub fn target_for(store: &Store, config: &crate::compat::Config, recipients: &[String]) -> Option<(Target, String)> {
    for r in recipients {
        let r = r.trim().trim_matches(['<', '>']).to_ascii_lowercase();
        let Some((local, domain)) = r.rsplit_once('@') else { continue };
        if let Some(d) = config.inbound_email_domain.as_deref()
            && domain != d
        {
            continue;
        }
        let alias = local.split('+').next().unwrap_or(local);
        if let Some(t) = inbound::target_by_email_alias(store, alias) {
            return Some((t, r.clone()));
        }
    }
    None
}

fn clean_subject(s: &str) -> String {
    let mut s = s.trim().to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let cut = ["re:", "fwd:", "fw:", "aw:", "wg:", "tr:"].iter().find(|p| lower.starts_with(**p)).map(|p| p.len());
        match cut {
            Some(n) => s = s[n..].trim().to_string(),
            None => return s,
        }
    }
}

fn who(from: &Option<(Option<String>, String)>) -> String {
    match from {
        Some((Some(n), a)) => format!("{n} <{a}>"),
        Some((None, a)) => a.clone(),
        None => "an unknown sender".into(),
    }
}

/// Inline forwards: "---------- Forwarded message ---------" (Gmail), "Begin forwarded
/// message:" (Apple Mail), "-----Original Message-----" (Outlook). Returns the forwarder's own
/// note, and the original's sender, subject and body.
fn inline_forward(text: &str) -> Option<(String, Email)> {
    let markers = ["---------- Forwarded message ---------", "Begin forwarded message:", "-----Original Message-----", "-------- Original Message --------"];
    let (at, marker) = markers.iter().filter_map(|m| text.find(m).map(|i| (i, *m))).min_by_key(|(i, _)| *i)?;
    let note = text[..at].trim().to_string();
    let rest = &text[at + marker.len()..];
    let mut original = Email::default();
    let mut lines = rest.lines().peekable();
    // Skip blank lines, then read "Name: value" header lines until the first blank line.
    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }
    while let Some(line) = lines.peek() {
        let line = line.trim().trim_start_matches('>').trim();
        if line.is_empty() {
            lines.next();
            break;
        }
        let Some((k, v)) = line.split_once(':') else { break };
        match k.trim().to_ascii_lowercase().as_str() {
            "from" => original.from = mime::addresses(v).into_iter().next().or_else(|| Some((None, v.trim().to_string()))),
            "subject" => original.subject = v.trim().to_string(),
            "date" | "sent" | "to" | "cc" | "reply-to" => {}
            _ => break,
        }
        lines.next();
    }
    if original.subject.is_empty() && original.from.is_none() {
        return None;
    }
    original.text = lines.collect::<Vec<_>>().join("\n").trim().to_string();
    Some((note, original))
}

/// The issue for an email, filed through the address's target.
pub fn file(store: &Store, config: &crate::compat::Config, mut email: Email) -> Result<(StatusCode, Json), (StatusCode, String)> {
    // Email Asks and replies in their threads (ask_email.rs).
    if let Some(answer) = crate::ask_email::receive(store, config, &email) {
        return answer;
    }
    let Some((target, address)) = target_for(store, config, &email.recipients) else {
        return Err(err(StatusCode::NOT_FOUND, format!("no intake address among the recipients ({})", email.recipients.join(", "))));
    };
    // A reply in the thread of an email that already filed an issue does not file another one.
    for r in &email.references {
        if let Some(issue) = inbound::seen(store, &target.team_id, "email", r) {
            let identifier = store.with_conn(|c| crate::lookup::issue(c, &issue).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default());
            return Ok((StatusCode::OK, json!({ "skipped": format!("a reply to the email that filed {identifier}; no new issue"), "identifier": identifier, "address": address })));
        }
    }
    let mut d = Delivery::default();
    // Work out what was forwarded, if anything.
    let mut note = String::new();
    let original = match email.forwarded.take() {
        Some(o) => {
            note = email.text.trim().to_string();
            Some(*o)
        }
        None => match inline_forward(&email.text) {
            Some((n, o)) => {
                note = n;
                Some(o)
            }
            None => None,
        },
    };
    let (subject, body, sender) = match &original {
        Some(o) => (if o.subject.trim().is_empty() { email.subject.clone() } else { o.subject.clone() }, o.text.clone(), o.from.clone()),
        None => (email.subject.clone(), email.text.clone(), email.from.clone()),
    };
    let mut title = clean_subject(&mime::decode_words(&subject));
    if title.is_empty() {
        title = format!("Email from {}", who(&sender));
    }
    let mut description = String::new();
    if !note.is_empty() {
        description.push_str(&format!("{note}\n\n---\n\n"));
    }
    // Very long bodies are cut (a description is not an archive of the thread).
    let body = body.trim();
    match body.char_indices().nth(crate::intake_addresses::MAX_BODY_CHARS) {
        Some((cut, _)) => {
            description.push_str(&body[..cut]);
            description.push_str("\n\n_The email was longer; the rest was cut._");
        }
        None => description.push_str(body),
    }
    description.push_str("\n\n---\n\n");
    match &original {
        Some(_) => description.push_str(&format!("Forwarded by {} to {address}. Originally from {}.", who(&email.from), who(&sender))),
        None => description.push_str(&format!("Emailed by {} to {address}.", who(&email.from))),
    }
    let mut files: Vec<&Attachment> = email.attachments.iter().collect();
    if let Some(o) = &original {
        files.extend(o.attachments.iter());
    }
    let mut skipped = Vec::new();
    for a in files {
        match crate::files::save(store, &a.data, &a.content_type, &a.filename, None) {
            Ok(f) => d.files.push(f["id"].as_str().unwrap_or_default().to_string()),
            Err((_, why)) => skipped.push(json!({ "file": a.filename, "reason": why })),
        }
    }
    if !skipped.is_empty() {
        d.ignored.insert("attachments".into(), Json::Array(skipped));
    }
    if let Some(id) = email.message_id.as_deref().map(|m| m.trim().trim_matches(['<', '>']).to_string()).filter(|m| !m.is_empty()) {
        d.source = Some(("email".into(), id));
    }
    let mut input = Map::new();
    input.insert("title".into(), json!(title));
    input.insert("description".into(), json!(description));
    inbound::file_issue(store, &config.public_url, &target, &input, d).map(|(s, mut b)| {
        b["address"] = json!(address);
        (s, b)
    })
}

/// The Message-IDs in `In-Reply-To` / `References` values, without angle brackets.
fn message_ids<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for v in values {
        for id in v.split(|c: char| c.is_whitespace() || c == ',') {
            let id = id.trim().trim_matches(['<', '>']);
            if !id.is_empty() && !out.iter().any(|o| o == id) {
                out.push(id.to_string());
            }
        }
    }
    out
}

/// What intake needs from a parsed MIME message.
pub fn from_message(m: &Message) -> Email {
    let h = &m.headers;
    let mut recipients: Vec<String> = Vec::new();
    for name in ["x-original-to", "delivered-to", "envelope-to", "to", "cc"] {
        for v in h.all(name) {
            recipients.extend(mime::addresses(v).into_iter().map(|(_, a)| a));
        }
    }
    Email {
        recipients,
        from: h.get("from").and_then(|f| mime::addresses(f).into_iter().next()),
        subject: h.text("subject").unwrap_or_default(),
        text: m.body_text(),
        message_id: h.get("message-id").map(str::to_string),
        references: message_ids(h.get("in-reply-to").into_iter().chain(h.get("references"))),
        attachments: m.attachments.iter().filter(|a| !a.data.is_empty()).cloned().collect(),
        forwarded: m.attached.first().map(|o| Box::new(from_message(o))),
        automatic: is_automatic(|n| h.get(n)),
    }
}

fn postmark(body: &[u8]) -> Result<Email, (StatusCode, String)> {
    let o: Json = serde_json::from_slice(body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("the body is not Postmark JSON: {e}")))?;
    let s = |k: &str| o.get(k).and_then(Json::as_str).unwrap_or("").to_string();
    let mut email = match o.get("RawEmail").and_then(Json::as_str).filter(|r| !r.is_empty()) {
        Some(raw) => from_message(&mime::parse_message(raw.as_bytes())),
        None => {
            let header = |name: &str| {
                o.get("Headers").and_then(Json::as_array).into_iter().flatten().find(|h| h["Name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))).and_then(|h| h["Value"].as_str()).map(str::to_string)
            };
            let text = s("TextBody");
            let attachments = o
                .get("Attachments")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .map(|a| Attachment {
                    filename: a["Name"].as_str().unwrap_or("attachment").to_string(),
                    content_type: a["ContentType"].as_str().unwrap_or("application/octet-stream").to_string(),
                    data: mime::base64_decode(a["Content"].as_str().unwrap_or("").as_bytes()),
                    inline: a["ContentID"].as_str().is_some_and(|c| !c.is_empty()),
                })
                .filter(|a| !a.data.is_empty())
                .collect();
            let from = o.get("FromFull").and_then(|f| {
                let a = f["Email"].as_str()?.to_ascii_lowercase();
                Some((f["Name"].as_str().filter(|n| !n.is_empty()).map(str::to_string), a))
            });
            // Postmark sends a forward-as-attachment as an attachment of type message/rfc822.
            let mut email = Email {
                recipients: Vec::new(),
                from: from.or_else(|| mime::addresses(&s("From")).into_iter().next()),
                subject: s("Subject"),
                text: if text.trim().is_empty() { mime::html_to_text(&s("HtmlBody")) } else { text },
                message_id: header("Message-ID").or_else(|| Some(s("MessageID")).filter(|m| !m.is_empty())),
                references: message_ids(header("In-Reply-To").iter().chain(header("References").iter()).map(String::as_str)),
                attachments,
                forwarded: None,
                automatic: {
                    let found: Vec<(String, String)> = ["auto-submitted", "precedence", "x-autoreply", "x-autorespond"].iter().filter_map(|n| header(n).map(|v| (n.to_string(), v))).collect();
                    is_automatic(|n| found.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str()))
                },
            };
            if let Some(i) = email.attachments.iter().position(|a| a.content_type == "message/rfc822") {
                let a = email.attachments.remove(i);
                email.forwarded = Some(Box::new(from_message(&mime::parse_message(&a.data))));
            }
            email
        }
    };
    // Envelope first: who the provider delivered it to, then the header lists.
    let mut recipients = vec![s("OriginalRecipient")];
    for list in ["ToFull", "CcFull", "BccFull"] {
        recipients.extend(o.get(list).and_then(Json::as_array).into_iter().flatten().filter_map(|r| r["Email"].as_str().map(str::to_string)));
    }
    recipients.extend(mime::addresses(&s("To")).into_iter().map(|(_, a)| a));
    recipients.append(&mut email.recipients);
    email.recipients = recipients.into_iter().filter(|r| !r.is_empty()).collect();
    Ok(email)
}

fn mailgun(fields: &[mime::FormField]) -> Result<Email, (StatusCode, String)> {
    let get = |n: &str| fields.iter().find(|f| f.name == n && f.filename.is_none()).map(|f| f.text()).filter(|s| !s.is_empty());
    let mut email = match get("body-mime") {
        Some(raw) => from_message(&mime::parse_message(raw.as_bytes())),
        None => {
            let mut e = Email {
                recipients: Vec::new(),
                from: get("from").and_then(|f| mime::addresses(&f).into_iter().next()).or_else(|| get("sender").map(|s| (None, s.to_ascii_lowercase()))),
                subject: get("subject").unwrap_or_default(),
                text: get("body-plain").or_else(|| get("body-html").map(|h| mime::html_to_text(&h))).unwrap_or_default(),
                message_id: get("Message-Id").or(get("message-id")),
                references: message_ids(get("In-Reply-To").iter().chain(get("References").iter()).map(String::as_str)),
                attachments: fields
                    .iter()
                    .filter(|f| f.filename.is_some() && !f.data.is_empty())
                    .map(|f| Attachment {
                        filename: f.filename.clone().unwrap_or_default(),
                        content_type: f.content_type.clone().unwrap_or_else(|| "application/octet-stream".into()),
                        data: f.data.clone(),
                        inline: false,
                    })
                    .collect(),
                forwarded: None,
                automatic: {
                    // Mailgun posts the headers as a JSON list of [name, value] pairs.
                    let pairs: Vec<(String, String)> = get("message-headers")
                        .and_then(|h| serde_json::from_str::<Vec<(String, String)>>(&h).ok())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, v)| (k.to_ascii_lowercase(), v))
                        .collect();
                    is_automatic(|n| pairs.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str()))
                },
            };
            if let Some(i) = e.attachments.iter().position(|a| a.content_type == "message/rfc822") {
                let a = e.attachments.remove(i);
                e.forwarded = Some(Box::new(from_message(&mime::parse_message(&a.data))));
            }
            e
        }
    };
    let mut recipients: Vec<String> = get("recipient").map(|r| r.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default();
    recipients.append(&mut email.recipients);
    email.recipients = recipients;
    Ok(email)
}

/// An SNS delivery of an SES receipt. `Err` is a reason to skip (a subscription confirmation,
/// which an operator confirms by opening `SubscribeURL`; this server never fetches it).
fn ses(body: &[u8]) -> Result<Result<Email, String>, (StatusCode, String)> {
    let o: Json = serde_json::from_slice(body).map_err(|e| err(StatusCode::BAD_REQUEST, format!("the body is not an SNS message: {e}")))?;
    match o["Type"].as_str() {
        Some("SubscriptionConfirmation") => return Ok(Err(format!("SNS subscription confirmation: confirm it by opening {}", o["SubscribeURL"].as_str().unwrap_or("its SubscribeURL")))),
        Some("Notification") => {}
        other => return Err(err(StatusCode::BAD_REQUEST, format!("unexpected SNS message type {other:?}"))),
    }
    let m: Json = serde_json::from_str(o["Message"].as_str().unwrap_or("")).map_err(|e| err(StatusCode::BAD_REQUEST, format!("the SNS Message is not an SES notification: {e}")))?;
    if m["notificationType"].as_str() != Some("Received") {
        return Ok(Err(format!("SES notification {:?} is not a received email", m["notificationType"].as_str())));
    }
    let content = m["content"].as_str().ok_or_else(|| err(StatusCode::BAD_REQUEST, "the SES notification has no content: use an SNS action, not S3"))?;
    let raw = if m["receipt"]["action"]["encoding"].as_str() == Some("BASE64") { mime::base64_decode(content.as_bytes()) } else { content.as_bytes().to_vec() };
    let mut email = from_message(&mime::parse_message(&raw));
    let mut recipients: Vec<String> = m["receipt"]["recipients"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
    recipients.append(&mut email.recipients);
    email.recipients = recipients;
    Ok(Ok(email))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_lose_reply_prefixes() {
        assert_eq!(clean_subject("Fwd: RE: Fw:  Broken login"), "Broken login");
        assert_eq!(clean_subject("Refund request"), "Refund request");
    }

    #[test]
    fn inline_forwards_are_found() {
        let text = "Can someone look at this?\n\n---------- Forwarded message ---------\nFrom: Jane Doe <jane@customer.test>\nDate: Mon, 7 Dec 2026\nSubject: Export is empty\nTo: support@example.com\n\nThe CSV export has no rows.\n";
        let (note, o) = inline_forward(text).unwrap();
        assert_eq!(note, "Can someone look at this?");
        assert_eq!(o.subject, "Export is empty");
        assert_eq!(o.from, Some((Some("Jane Doe".into()), "jane@customer.test".into())));
        assert_eq!(o.text, "The CSV export has no rows.");
    }
}
