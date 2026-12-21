//! Vendor adapters for the inbound endpoint: `POST /api/inbound/<token>/<adapter>`.
//!
//! Each adapter is a payload mapper. It reads one vendor's webhook body (form builders and
//! survey tools), checks the vendor's signature when the address has a signing secret, and
//! turns the response into the same fields the generic JSON body takes (title, description,
//! links, a source id for de-duplication). The issue is then filed by `inbound::file_issue`, so
//! address presets, the system "Inbound" user, sync and webhooks all behave as for the generic
//! endpoint. Fixtures for every adapter live in `server/tests/fixtures/directory/`; see
//! docs/integrations/inbound.md for the payload shapes and the docs each was taken from.

use crate::compat::CompatState;
use crate::inbound::{self, Delivery, Target};
use crate::mime;
use crate::store::Store;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

/// The adapters `/api/inbound/<token>/<adapter>` accepts.
/// The alert, incident and security-finding adapters (`alerts.rs`) are listed after the forms,
/// then the feedback boards (`feedback_hooks.rs`) and the meeting note-takers (`meeting_hooks.rs`).
pub const NAMES: &[&str] = &[
    "tally", "jotform", "fillout", "formspree", "formcrafts", "survicate", "form", //
    "posthog", "incidentio", "rootly", "betterstack", "groundcover", "allquiet", "aikido", "orca", //
    "honeybadger", "spike", "flare", "rollbar", "nightwatch", "datadog", "highlight", //
    "vercel", "netlify",
    "canny", "featurebase",
    "fireflies", "readai", "circleback",
];

/// What an adapter made of a delivery.
pub struct Mapped {
    pub input: Map<String, Json>,
    pub delivery: Delivery,
    /// Where to send a browser after a plain HTML form post (`_next`).
    pub redirect: Option<String>,
    /// An extra `(source, id)` that marks this exact delivery (a vendor's message id), so a
    /// retried delivery is answered without filing or commenting twice.
    pub message: Option<(String, String)>,
}

/// An adapter's answer when it decides not to file anything (a test ping, spam, an event type
/// that is not a response).
pub struct Skip(pub String);

type Outcome = Result<Result<Mapped, Skip>, (StatusCode, String)>;

pub(crate) fn bad(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}

pub async fn receive(State(st): State<CompatState>, Path((token, adapter)): Path<(String, String)>, headers: HeaderMap, body: Bytes) -> Response {
    if adapter == "allquiet" {
        return inbound::respond(crate::alerts::allquiet_api::receive(&st, &token, &headers, &body).await);
    }
    // Meeting note-takers (meeting_hooks.rs): Fireflies needs an outbound call, so these run async.
    if crate::meeting_hooks::NAMES.contains(&adapter.as_str()) {
        return crate::meeting_hooks::receive(st, token, adapter, headers, body).await;
    }
    let store = st.store.clone();
    let public_url = st.config.public_url.clone();
    match tokio::task::spawn_blocking(move || handle(&store, &public_url, &token, &adapter, &headers, &body)).await {
        Ok(r) => r,
        Err(e) => inbound::respond(Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))),
    }
}

fn handle(store: &Store, public_url: &str, token: &str, adapter: &str, headers: &HeaderMap, body: &[u8]) -> Response {
    let Some(target) = inbound::target_by_token(store, token) else { return inbound::respond(Err((StatusCode::NOT_FOUND, "unknown inbound token".into()))) };
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if let Some(r) = crate::alerts::handle(store, public_url, &target, adapter, headers, body) {
        return r;
    }
    if let Some(r) = crate::preview_feedback::handle(store, public_url, &target, adapter, headers, body) {
        return r;
    }
    // Feedback boards (feedback_hooks.rs): posts, votes as customer requests, status and comments.
    if let Some(r) = crate::feedback_hooks::handle(store, public_url, &target, adapter, headers, body) {
        return r;
    }
    let outcome: Outcome = match adapter {
        "tally" => tally(&target, headers, body),
        "jotform" => jotform(&content_type, body),
        "fillout" => fillout(body),
        "formspree" => formspree(body),
        "formcrafts" => formcrafts(&target, headers, &content_type, body),
        "survicate" => survicate(&target, headers, body),
        "form" => form(store, &content_type, body),
        other => return inbound::respond(Err((StatusCode::NOT_FOUND, format!("unknown adapter '{other}'; use one of {}", NAMES.join(", "))))),
    };
    let mapped = match outcome {
        Err(e) => return inbound::respond(Err(e)),
        Ok(Err(Skip(reason))) => return inbound::respond(Ok((StatusCode::OK, json!({ "skipped": reason })))),
        Ok(Ok(m)) => m,
    };
    if let Some((source, id)) = &mapped.message
        && let Some(issue) = inbound::seen(store, &target.team_id, source, id)
    {
        let identifier = store.with_conn(|c| crate::lookup::issue(c, &issue).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default());
        return inbound::respond(Ok((StatusCode::OK, json!({ "id": issue, "identifier": identifier, "url": format!("{public_url}/issue/{identifier}"), "duplicate": true, "commented": false, "ignored": {} }))));
    }
    let message = mapped.message.clone();
    let redirect = mapped.redirect.clone();
    let result = inbound::file_issue(store, public_url, &target, &mapped.input, mapped.delivery);
    if let (Ok((_, body)), Some((source, id))) = (&result, &message)
        && let Some(issue) = body["id"].as_str()
    {
        inbound::remember(store, &target.team_id, source, id, issue);
    }
    match (result, redirect) {
        (Ok(_), Some(to)) => Redirect::to(&to).into_response(),
        (r, _) => inbound::respond(r),
    }
}

// ---- shared helpers ----------------------------------------------------------------------

pub(crate) fn hmac_bytes(secret: &str, body: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    mac.finalize().into_bytes().to_vec()
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time comparison of two strings.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Check an HMAC-SHA256 signature of the raw body when the address has a signing secret. The
/// header may carry the digest as hex or base64 (vendors differ).
pub(crate) fn check_signature(target: &Target, headers: &HeaderMap, names: &[&str], body: &[u8]) -> Result<(), (StatusCode, String)> {
    let Some(secret) = target.signing_secret.as_deref() else { return Ok(()) };
    let sent = names.iter().find_map(|n| headers.get(*n)).and_then(|v| v.to_str().ok()).map(|s| s.trim().trim_start_matches("sha256=").to_string());
    let Some(sent) = sent else { return Err((StatusCode::UNAUTHORIZED, format!("this address needs a signed delivery ({})", names[0]))) };
    let digest = hmac_bytes(secret, body);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&digest);
    if same(&sent.to_ascii_lowercase(), &hex(&digest)) || same(&sent, &b64) {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "the signature does not match this address's signing secret".into()))
    }
}

/// One answer on a form or survey response, as label and readable text.
struct Answer {
    label: String,
    text: String,
}

pub(crate) fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// Readable text for an arbitrary JSON answer value.
pub(crate) fn text_of(v: &Json) -> String {
    match v {
        Json::Null => String::new(),
        Json::String(s) => s.trim().to_string(),
        Json::Bool(b) => if *b { "Yes".into() } else { "No".into() },
        Json::Number(n) => n.to_string(),
        Json::Array(a) => a.iter().map(text_of).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Json::Object(o) => {
            // A file ({name|filename, url}) reads as its name; other objects as their values.
            if let Some(name) = o.get("name").or(o.get("filename")).and_then(Json::as_str)
                && o.get("url").is_some()
            {
                return name.to_string();
            }
            o.values().map(text_of).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
        }
    }
}

/// Files in an answer (`{name|filename, url}` objects, or bare URLs), as link attachments.
fn files_in(label: &str, v: &Json, links: &mut Vec<(String, String)>) {
    match v {
        Json::Array(a) => a.iter().for_each(|x| files_in(label, x, links)),
        Json::Object(o) => {
            if let Some(url) = o.get("url").and_then(Json::as_str).filter(|u| is_url(u)) {
                let name = o.get("name").or(o.get("filename")).and_then(Json::as_str).unwrap_or(label);
                links.push((format!("{label}: {name}"), url.to_string()));
            }
        }
        _ => {}
    }
}

const TITLE_LABELS: &[&str] = &["title", "subject", "summary", "issue", "topic", "_subject", "request", "headline"];
const EMAIL_LABELS: &[&str] = &["email", "e-mail", "email address", "your email", "work email", "_replyto"];
const NAME_LABELS: &[&str] = &["name", "full name", "your name", "first name"];

fn find<'a>(answers: &'a [Answer], labels: &[&str]) -> Option<&'a Answer> {
    answers.iter().find(|a| labels.contains(&a.label.trim().to_ascii_lowercase().as_str()) && !a.text.is_empty())
}

/// Build the generic inbound fields from a form's answers: a title from a title-like answer
/// (or "<form>: response from <who>"), and a description listing every answer.
fn issue_from(form_name: &str, answers: &[Answer], footer: &[String]) -> Map<String, Json> {
    let who = find(answers, NAME_LABELS).or(find(answers, EMAIL_LABELS)).map(|a| a.text.clone());
    let title = match find(answers, TITLE_LABELS) {
        Some(a) => a.text.lines().next().unwrap_or_default().to_string(),
        None => match &who {
            Some(w) => format!("{form_name}: response from {w}"),
            None => format!("New {form_name} response"),
        },
    };
    let mut lines: Vec<String> = answers.iter().filter(|a| !a.text.is_empty()).map(|a| format!("**{}:** {}", a.label.trim(), a.text)).collect();
    if lines.is_empty() {
        lines.push("_No answers._".into());
    }
    let mut description = lines.join("\n\n");
    if !footer.is_empty() {
        description.push_str("\n\n---\n\n");
        description.push_str(&footer.join("\n\n"));
    }
    let mut m = Map::new();
    m.insert("title".into(), json!(title));
    m.insert("description".into(), json!(description));
    m
}

pub(crate) fn object(body: &[u8]) -> Result<Map<String, Json>, (StatusCode, String)> {
    match serde_json::from_slice(body) {
        Ok(Json::Object(o)) => Ok(o),
        Ok(_) => Err(bad("the body must be a JSON object")),
        Err(e) => Err(bad(format!("the body is not JSON: {e}"))),
    }
}

pub(crate) fn str_at<'a>(v: &'a Json, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Json::as_str).filter(|s| !s.trim().is_empty())
}

pub(crate) fn id_at(v: &Json, key: &str) -> Option<String> {
    match v.get(key) {
        Some(Json::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Json::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn mapped(input: Map<String, Json>, delivery: Delivery) -> Outcome {
    Ok(Ok(Mapped { input, delivery, redirect: None, message: None }))
}

// ---- Tally -------------------------------------------------------------------------------
// https://tally.so/help/webhooks: `{eventId, eventType: "FORM_RESPONSE", data: {responseId,
// formName, submissionPreviewUrl, fields: [{key, label, type, value, options?}]}}`, signed with
// a base64 HMAC-SHA256 of the body in `Tally-Signature`.

fn tally(target: &Target, headers: &HeaderMap, body: &[u8]) -> Outcome {
    check_signature(target, headers, &["tally-signature"], body)?;
    let o = Json::Object(object(body)?);
    if str_at(&o, "eventType") != Some("FORM_RESPONSE") {
        return Ok(Err(Skip(format!("Tally event '{}' is not a form response", str_at(&o, "eventType").unwrap_or("?")))));
    }
    let data = o.get("data").ok_or_else(|| bad("a Tally delivery has a data object"))?;
    let response = id_at(data, "responseId").or(id_at(data, "submissionId")).ok_or_else(|| bad("data.responseId is missing"))?;
    let form_name = str_at(data, "formName").unwrap_or("Tally form");
    let mut answers = Vec::new();
    let mut d = Delivery::default();
    for f in data.get("fields").and_then(Json::as_array).into_iter().flatten() {
        let label = str_at(f, "label").unwrap_or("Answer").to_string();
        let ty = str_at(f, "type").unwrap_or("");
        let value = f.get("value").cloned().unwrap_or(Json::Null);
        // CHECKBOXES also sends one boolean entry per option; the main entry already lists them.
        if ty == "CHECKBOXES" && value.is_boolean() {
            continue;
        }
        let options: Vec<(String, String)> = f
            .get("options")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| Some((id_at(x, "id")?, str_at(x, "text")?.to_string())))
            .collect();
        let option = |id: &Json| {
            let id = id.as_str().map(str::to_string).unwrap_or_else(|| id.to_string());
            options.iter().find(|(i, _)| *i == id).map(|(_, t)| t.clone()).unwrap_or(id)
        };
        let text = match ty {
            "FILE_UPLOAD" | "SIGNATURE" => {
                files_in(&label, &value, &mut d.links);
                text_of(&value)
            }
            "MULTIPLE_CHOICE" | "DROPDOWN" | "MULTI_SELECT" | "CHECKBOXES" | "RANKING" => match &value {
                Json::Array(ids) => ids.iter().map(option).collect::<Vec<_>>().join(", "),
                other => option(other),
            },
            "MATRIX" => {
                let name = |list: &str, id: &str| {
                    f.get(list).and_then(Json::as_array).into_iter().flatten().find(|x| x["id"].as_str() == Some(id)).and_then(|x| str_at(x, "text")).unwrap_or(id).to_string()
                };
                value
                    .as_object()
                    .map(|rows| {
                        rows.iter()
                            .map(|(row, cols)| {
                                let cols: Vec<String> = cols.as_array().into_iter().flatten().filter_map(Json::as_str).map(|c| name("columns", c)).collect();
                                format!("{}: {}", name("rows", row), cols.join(", "))
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .unwrap_or_default()
            }
            _ => text_of(&value),
        };
        answers.push(Answer { label, text });
    }
    if let Some(url) = str_at(data, "submissionPreviewUrl").filter(|u| is_url(u)) {
        d.links.push(("Tally response".into(), url.to_string()));
    }
    d.source = Some(("tally".into(), response));
    mapped(issue_from(form_name, &answers, &[format!("Submitted through {form_name} (Tally).")]), d)
}

// ---- Jotform -----------------------------------------------------------------------------
// Jotform posts `multipart/form-data` with `formID`, `submissionID`, `formTitle`, `pretty` and
// `rawRequest` (a JSON string of the answers keyed `q<n>_<name>`). Uploads and signatures
// arrive as URLs on Jotform's servers. A redelivery for a submission that was filed before
// (an edit, an approval step) becomes a comment on the first issue.

fn humanize(key: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in key.chars() {
        if c == '_' || c == '-' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_ascii_lowercase();
        out.push(c);
    }
    let mut chars = out.trim().chars();
    match chars.next() {
        Some(f) => f.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// Jotform Workflows' Webhook element (placed after an approval's Approve or Deny outcome, or any
/// other step) posts the key/value pairs the person set up, as JSON or form fields. Tangent's
/// documented template (docs/integrations/inbound.md) names the step and its outcome:
/// `event=workflow`, `step`, `outcome` (approved, denied, completed, …), `submissionID`,
/// `formTitle`, and optionally `actor` and `note`; any other pair is a form answer.
const JOTFORM_WORKFLOW_KEYS: &[&str] = &["event", "step", "outcome", "submissionID", "submission_id", "formTitle", "formID", "actor", "note"];

fn jotform_workflow(pairs: &[(String, String)]) -> Option<Outcome> {
    let get = |n: &str| pairs.iter().find(|(k, _)| k == n).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty());
    let is_workflow = get("event").is_some_and(|e| e.eq_ignore_ascii_case("workflow")) || (get("step").is_some() && get("outcome").is_some() && get("rawRequest").is_none());
    if !is_workflow {
        return None;
    }
    Some((|| {
        let submission = get("submissionID").or(get("submission_id")).ok_or_else(|| bad("submissionID is missing: map the Submission ID into the workflow webhook's body"))?;
        let step = get("step").unwrap_or_else(|| "Workflow step".into());
        let outcome = get("outcome").unwrap_or_else(|| "completed".into());
        let form_title = get("formTitle").unwrap_or_else(|| "Jotform form".into());
        let mut outcome_word = humanize(&outcome);
        if outcome_word.is_empty() {
            outcome_word = "Completed".into();
        }
        let mut line = format!("{step}: {outcome_word}");
        if let Some(a) = get("actor") {
            line.push_str(&format!(" by {a}"));
        }
        let note = get("note");
        let answers: Vec<Answer> = pairs.iter().filter(|(k, v)| !JOTFORM_WORKFLOW_KEYS.contains(&k.as_str()) && !v.trim().is_empty()).map(|(k, v)| Answer { label: k.clone(), text: v.trim().to_string() }).collect();
        let mut footer = vec![format!("Jotform workflow: {line}{}", note.as_ref().map(|n| format!(". “{n}”")).unwrap_or_default())];
        footer.push(format!("Jotform submission {submission} on {form_title}."));
        let mut input = issue_from(&form_title, &answers, &footer);
        input.insert("title".into(), json!(format!("{form_title}: {step} {}", outcome.to_lowercase())));
        let mut d = Delivery::default();
        d.follow_up = Some(format!("Jotform workflow: **{line}**{}", note.as_ref().map(|n| format!("\n\n> {n}")).unwrap_or_default()));
        d.source = Some(("jotform".into(), submission.clone()));
        Ok(Ok(Mapped { input, delivery: d, redirect: None, message: Some(("jotform-workflow".into(), format!("{submission}/{}/{}", step.to_lowercase(), outcome.to_lowercase()))) }))
    })())
}

fn jotform(content_type: &str, body: &[u8]) -> Outcome {
    // A workflow webhook may send JSON.
    if content_type.starts_with("application/json") {
        let o = object(body)?;
        let pairs: Vec<(String, String)> = o.iter().map(|(k, v)| (k.clone(), match v { Json::String(s) => s.clone(), other => text_of(other) })).collect();
        return jotform_workflow(&pairs).unwrap_or_else(|| Err(bad("a Jotform JSON body must be a workflow event (event: workflow)")));
    }
    let fields = mime::parse_form(if content_type.is_empty() { "application/x-www-form-urlencoded" } else { content_type }, body).map_err(bad)?;
    let pairs: Vec<(String, String)> = fields.iter().map(|f| (f.name.clone(), f.text())).collect();
    if let Some(o) = jotform_workflow(&pairs) {
        return o;
    }
    let get = |n: &str| fields.iter().find(|f| f.name == n).map(|f| f.text()).filter(|s| !s.trim().is_empty());
    let submission = get("submissionID").or(get("submission_id")).ok_or_else(|| bad("submissionID is missing"))?;
    let form_title = get("formTitle").unwrap_or_else(|| "Jotform form".into());
    let mut answers = Vec::new();
    let mut d = Delivery::default();
    match get("rawRequest").map(|r| serde_json::from_str::<Json>(&r)) {
        Some(Ok(Json::Object(raw))) => {
            let mut keys: Vec<(u32, &String)> = raw.keys().filter_map(|k| Some((k.strip_prefix('q')?.split('_').next()?.parse().ok()?, k))).collect();
            keys.sort();
            for (_, k) in keys {
                let name = k.split_once('_').map(|(_, n)| n).unwrap_or(k);
                let label = humanize(name);
                let v = &raw[k];
                let text = match v {
                    Json::String(s) if is_url(s) => {
                        d.links.push((format!("{label}"), s.clone()));
                        s.clone()
                    }
                    Json::Array(a) if a.iter().all(|x| x.as_str().is_some_and(is_url)) && !a.is_empty() => {
                        for (i, u) in a.iter().filter_map(Json::as_str).enumerate() {
                            d.links.push((format!("{label} {}", i + 1), u.to_string()));
                        }
                        a.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")
                    }
                    other => text_of(other),
                };
                answers.push(Answer { label, text });
            }
        }
        Some(_) => return Err(bad("rawRequest is not a JSON object")),
        None => {
            // No rawRequest: read the `pretty` summary ("Label:Value, Label:Value").
            for pair in get("pretty").unwrap_or_default().split(", ") {
                if let Some((l, v)) = pair.split_once(':') {
                    answers.push(Answer { label: l.trim().to_string(), text: v.trim().to_string() });
                }
            }
        }
    }
    let footer = vec![format!("Jotform submission {submission} on {form_title}.")];
    let input = issue_from(&form_title, &answers, &footer);
    let summary: Vec<String> = answers.iter().filter(|a| !a.text.is_empty()).map(|a| format!("**{}:** {}", a.label, a.text)).collect();
    d.follow_up = Some(format!("Jotform sent this submission again (edited or moved on in a workflow):\n\n{}", summary.join("\n\n")));
    d.source = Some(("jotform".into(), submission));
    mapped(input, d)
}

// ---- Fillout -----------------------------------------------------------------------------
// Fillout sends a submission as in its `/submissions` API: `{submissionId, submissionTime,
// questions: [{id, name, type, value}], urlParameters, calculations}`, sometimes wrapped as
// `{formId, formName, submission: {…}}`.

fn fillout(body: &[u8]) -> Outcome {
    let o = Json::Object(object(body)?);
    let form_name = str_at(&o, "formName").unwrap_or("Fillout form").to_string();
    let s = o.get("submission").filter(|s| s.is_object()).unwrap_or(&o);
    let submission = id_at(s, "submissionId").ok_or_else(|| bad("submissionId is missing"))?;
    let mut answers = Vec::new();
    let mut d = Delivery::default();
    for q in s.get("questions").and_then(Json::as_array).into_iter().flatten() {
        let label = str_at(q, "name").unwrap_or("Answer").to_string();
        let value = q.get("value").cloned().unwrap_or(Json::Null);
        if str_at(q, "type") == Some("FileUpload") || matches!(&value, Json::Array(a) if a.iter().any(|x| x.get("url").is_some())) {
            files_in(&label, &value, &mut d.links);
        }
        answers.push(Answer { label, text: text_of(&value) });
    }
    for c in s.get("calculations").and_then(Json::as_array).into_iter().flatten() {
        answers.push(Answer { label: str_at(c, "name").unwrap_or("Calculation").to_string(), text: text_of(c.get("value").unwrap_or(&Json::Null)) });
    }
    let params: Vec<String> = s
        .get("urlParameters")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some(format!("{}={}", str_at(p, "name")?, text_of(p.get("value")?))))
        .collect();
    let mut footer = vec![format!("Fillout submission {submission} on {form_name}.")];
    if !params.is_empty() {
        footer.push(format!("URL parameters: {}", params.join(", ")));
    }
    d.source = Some(("fillout".into(), submission));
    mapped(issue_from(&form_name, &answers, &footer), d)
}

// ---- Formspree ---------------------------------------------------------------------------
// https://help.formspree.io/hc/en-us/articles/360015234873-Webhooks: `{form, keys,
// submission: {_date, …fields}}`. There is no submission id, and Formspree retries up to ten
// times, so a delivery is identified by a hash of its form and submission.

fn formspree(body: &[u8]) -> Outcome {
    let o = Json::Object(object(body)?);
    let submission = o.get("submission").and_then(Json::as_object).ok_or_else(|| bad("a Formspree delivery has a submission object"))?;
    let form = str_at(&o, "form").unwrap_or("").to_string();
    let order: Vec<String> = match o.get("keys").and_then(Json::as_array) {
        Some(k) => k.iter().filter_map(Json::as_str).map(str::to_string).collect(),
        None => submission.keys().cloned().collect(),
    };
    let answers: Vec<Answer> = order
        .iter()
        .filter(|k| !k.starts_with('_') || k.as_str() == "_subject" || k.as_str() == "_replyto")
        .filter_map(|k| Some(Answer { label: humanize(k), text: text_of(submission.get(k)?) }))
        .collect();
    let name = if form.is_empty() { "Formspree form".to_string() } else { format!("Formspree form {form}") };
    let date = submission.get("_date").map(text_of).unwrap_or_default();
    let digest: String = hex(&Sha256::digest(format!("{form}\n{}", Json::Object(submission.clone())).as_bytes()));
    let mut d = Delivery::default();
    d.source = Some(("formspree".into(), digest));
    mapped(issue_from(&name, &answers, &[format!("Submitted {date} through {name}.").replace("  ", " ")]), d)
}

// ---- Formcrafts --------------------------------------------------------------------------
// formcrafts.com/help/workflows/webhooks: a Form (`application/x-www-form-urlencoded`) or JSON
// body with `response_id`, `created_at`, `page_url` and the form's fields, optionally signed
// in `X-Formcrafts-Signature` (HMAC-SHA256 of the body). The JSON field layout is not shown in
// public docs, so both a flat object and a `fields: [{label|name, value}]` list are read.

fn formcrafts(target: &Target, headers: &HeaderMap, content_type: &str, body: &[u8]) -> Outcome {
    check_signature(target, headers, &["x-formcrafts-signature"], body)?;
    let o: Map<String, Json> = if content_type.contains("json") || body.first() == Some(&b'{') {
        object(body)?
    } else {
        mime::parse_form(if content_type.is_empty() { "application/x-www-form-urlencoded" } else { content_type }, body)
            .map_err(bad)?
            .into_iter()
            .map(|f| (f.name.clone(), json!(f.text())))
            .collect()
    };
    let o = Json::Object(o);
    let response = id_at(&o, "response_id").ok_or_else(|| bad("response_id is missing"))?;
    let form_name = str_at(&o, "form_name").or(str_at(&o, "form")).unwrap_or("Formcrafts form").to_string();
    let meta = ["response_id", "created_at", "page_url", "form_name", "form", "form_id", "fields"];
    let mut answers = Vec::new();
    let mut d = Delivery::default();
    if let Some(list) = o.get("fields").and_then(Json::as_array) {
        for f in list {
            let label = str_at(f, "label").or(str_at(f, "name")).unwrap_or("Answer").to_string();
            let v = f.get("value").cloned().unwrap_or(Json::Null);
            files_in(&label, &v, &mut d.links);
            answers.push(Answer { label, text: text_of(&v) });
        }
    }
    for (k, v) in o.as_object().into_iter().flatten() {
        if meta.contains(&k.as_str()) {
            continue;
        }
        files_in(&humanize(k), v, &mut d.links);
        answers.push(Answer { label: humanize(k), text: text_of(v) });
    }
    let mut footer = vec![format!("Formcrafts response {response} on {form_name}.")];
    if let Some(page) = str_at(&o, "page_url") {
        footer.push(format!("Page: {page}"));
    }
    d.source = Some(("formcrafts".into(), response));
    mapped(issue_from(&form_name, &answers, &footer), d)
}

// ---- Survicate ---------------------------------------------------------------------------
// `{messageId, deliveryTries, event: {<questionAnswered|surveyCompleted>: {responseUuid,
// survey: {id, name}, url, respondent, question?, questionsAnswered?, …}}}`, signed with a
// lowercase hex HMAC-SHA256 of the body in the `Hmac` header. The first event of a response
// files the issue; later answers to the same response become comments on it.

fn survicate_answer(a: &Json) -> Answer {
    let label = a.get("question").and_then(|q| str_at(q, "body")).or(str_at(a, "body")).unwrap_or("Answer").to_string();
    let mut parts = Vec::new();
    if let Some(c) = a.get("choice") {
        parts.push(text_of(c.get("body").unwrap_or(&Json::Null)));
        if let Some(comment) = str_at(c, "comment") {
            parts.push(format!("({comment})"));
        }
    }
    if let Some(cs) = a.get("choices").and_then(Json::as_array) {
        parts.push(cs.iter().map(|c| text_of(c.get("body").unwrap_or(c))).collect::<Vec<_>>().join(", "));
    }
    for k in ["text", "answer", "value", "rating", "score"] {
        if let Some(v) = a.get(k)
            && !v.is_object()
        {
            parts.push(text_of(v));
        }
    }
    Answer { label, text: parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ") }
}

fn survicate(target: &Target, headers: &HeaderMap, body: &[u8]) -> Outcome {
    check_signature(target, headers, &["hmac"], body)?;
    let o = Json::Object(object(body)?);
    let message = id_at(&o, "messageId");
    let event = o.get("event").and_then(Json::as_object).ok_or_else(|| bad("a Survicate delivery has an event object"))?;
    let Some((name, e)) = event.iter().next() else { return Err(bad("the event object is empty")) };
    let answers: Vec<Answer> = match name.as_str() {
        "questionAnswered" => vec![survicate_answer(e)],
        "surveyCompleted" => e.get("questionsAnswered").and_then(Json::as_array).into_iter().flatten().map(survicate_answer).collect(),
        other => return Ok(Err(Skip(format!("Survicate event '{other}' is not a response")))),
    };
    let response = id_at(e, "responseUuid").ok_or_else(|| bad("responseUuid is missing"))?;
    let survey = e.get("survey").and_then(|s| str_at(s, "name")).unwrap_or("Survicate survey").to_string();
    let respondent = e.get("respondent");
    let who = respondent
        .and_then(|r| r.get("attributes"))
        .and_then(|a| str_at(a, "email").or(str_at(a, "name")))
        .map(str::to_string)
        .or_else(|| respondent.and_then(|r| id_at(r, "id")).map(|id| format!("respondent {id}")));
    let mut input = issue_from(&survey, &answers, &[format!("Survicate response {response} to {survey}.")]);
    if find(&answers, TITLE_LABELS).is_none() {
        input.insert("title".into(), json!(match &who { Some(w) => format!("{survey}: response from {w}"), None => format!("New {survey} response") }));
    }
    let mut d = Delivery::default();
    if let Some(url) = str_at(e, "url").filter(|u| is_url(u)) {
        d.links.push(("Survicate survey".into(), url.to_string()));
    }
    let lines: Vec<String> = answers.iter().filter(|a| !a.text.is_empty()).map(|a| format!("**{}:** {}", a.label, a.text)).collect();
    d.follow_up = Some(if name == "surveyCompleted" { format!("Survey completed.\n\n{}", lines.join("\n\n")) } else { lines.join("\n\n") });
    d.source = Some(("survicate".into(), response));
    Ok(Ok(Mapped { input, delivery: d, redirect: None, message: message.map(|m| ("survicate-message".into(), m)) }))
}

// ---- plain HTML forms ----------------------------------------------------------------------
// Any website form can post straight to the address (`<form method="post" action="…/form">`),
// urlencoded or multipart. `title`/`subject` names the issue, `_next` redirects the browser
// afterwards, a filled `_gotcha` honeypot marks spam, and uploaded files are stored and
// attached when the server has file storage.

fn form(store: &Store, content_type: &str, body: &[u8]) -> Outcome {
    let fields = mime::parse_form(if content_type.is_empty() { "application/x-www-form-urlencoded" } else { content_type }, body).map_err(bad)?;
    let get = |n: &str| fields.iter().find(|f| f.name == n && f.filename.is_none()).map(|f| f.text()).filter(|s| !s.trim().is_empty());
    if get("_gotcha").is_some() {
        return Ok(Err(Skip("spam: the honeypot field was filled".into())));
    }
    let form_name = get("_form").unwrap_or_else(|| "Website form".into());
    let mut answers = Vec::new();
    let mut d = Delivery::default();
    let mut skipped_files = Vec::new();
    for f in &fields {
        if let Some(name) = &f.filename {
            if f.data.is_empty() {
                continue;
            }
            match crate::files::save(store, &f.data, f.content_type.as_deref().unwrap_or("application/octet-stream"), name, None) {
                Ok(file) => d.files.push(file["id"].as_str().unwrap_or_default().to_string()),
                Err((_, why)) => skipped_files.push(json!({ "file": name, "reason": why })),
            }
            continue;
        }
        if f.name.starts_with('_') && f.name != "_subject" && f.name != "_replyto" {
            continue;
        }
        answers.push(Answer { label: humanize(&f.name), text: f.text().trim().to_string() });
    }
    if !skipped_files.is_empty() {
        d.ignored.insert("files".into(), Json::Array(skipped_files));
    }
    let id = get("_id").or(get("entry_id")).or(get("response_id"));
    if let Some(id) = id {
        d.source = Some(("form".into(), id));
    }
    let redirect = get("_next").filter(|u| is_url(u));
    Ok(Ok(Mapped { input: issue_from(&form_name, &answers, &[format!("Sent from {form_name}.")]), delivery: d, redirect, message: None }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_well() {
        assert_eq!(humanize("yourName"), "Your name");
        assert_eq!(humanize("course_interest"), "Course interest");
        assert_eq!(text_of(&json!({"first": "Ada", "last": "Lovelace"})), "Ada Lovelace");
        assert_eq!(text_of(&json!([{"name": "cv.pdf", "url": "https://x"}])), "cv.pdf");
    }
}
