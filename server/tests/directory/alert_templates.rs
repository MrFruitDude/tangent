//! The groundcover and All Quiet webhook templates in docs/integrations/inbound.md, read from
//! that file and rendered here with values that break hand-built JSON (a quote, a line break, a
//! backslash), the three ways a template engine can paste them: escaped as JSON (Jinja2's
//! `tojson`), HTML-escaped (Handlebars' `{{value}}`) and as they are. Each body is posted to
//! the adapter and the issue must carry the exact values.
//!
//! No real Jinja2 or Handlebars engine runs here: `render_jinja` and `render_handlebars` cover
//! only what the two documented templates use (variables, `| tojson`, `{{#each}}`, `@last`).

use crate::alerts::{comments, state_type};
use crate::kit::*;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
enum Paste {
    /// The engine escapes values for JSON (`| tojson`).
    Json,
    /// Handlebars' default `{{value}}`: & < > " ' ` = become entities, the rest stays raw.
    Html,
    /// Pasted as they are (a `"{{ value }}"` template, or `{{{value}}}`).
    Raw,
}

const TITLE: &str = "Disk \"sda1\" at 91%, <critical> & rising";
const DETAILS: &str = "line one\nline two C:\\Data\\logs";

fn doc_block(marker: &str) -> String {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/integrations/inbound.md")).unwrap();
    let at = doc.find(marker).unwrap_or_else(|| panic!("{marker:?} is not in inbound.md"));
    let rest = &doc[at..];
    let start = rest.find("```json\n").unwrap() + "```json\n".len();
    let end = rest[start..].find("\n```").unwrap();
    rest[start..start + end].to_string()
}

fn lookup<'a>(model: &'a Value, path: &str) -> &'a Value {
    path.split('.').map(|p| p.trim_matches(|c| c == '[' || c == ']')).fold(model, |v, k| &v[k])
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;").replace('`', "&#x60;").replace('=', "&#x3D;")
}

/// `{{ name }}` and `{{ name | tojson }}` over `model`. With `Paste::Raw`, a `tojson` scalar is
/// written as `"{{ name }}"` instead (the fallback the doc gives); objects keep `tojson`.
fn render_jinja(template: &str, model: &Value, paste: Paste) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let close = rest[open..].find("}}").unwrap() + open;
        let inner = rest[open + 2..close].trim();
        let (name, tojson) = match inner.strip_suffix("| tojson") {
            Some(n) => (n.trim(), true),
            None => (inner, false),
        };
        let v = lookup(model, name);
        out.push_str(&match (tojson, paste, v) {
            (true, Paste::Raw, Value::String(s)) => format!("\"{s}\""),
            (true, _, v) => serde_json::to_string(v).unwrap(),
            (false, _, v) => plain(v),
        });
        rest = &rest[close + 2..];
    }
    out.push_str(rest);
    out
}

fn substitute(template: &str, ctx: &Value, paste: Paste) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let close = rest[open..].find("}}").unwrap() + open;
        let value = plain(lookup(ctx, rest[open + 2..close].trim()));
        out.push_str(&match paste {
            Paste::Html => html(&value),
            Paste::Json => {
                let quoted = serde_json::to_string(&value).unwrap();
                quoted[1..quoted.len() - 1].to_string()
            }
            Paste::Raw => value,
        });
        rest = &rest[close + 2..];
    }
    out.push_str(rest);
    out
}

/// Handlebars, as far as the All Quiet template goes: `{{#each attributes}}…{{/each}}` with
/// `{{#unless @last}}…{{/unless}}` inside, and `{{path.to.value}}`.
fn render_handlebars(template: &str, model: &Value, paste: Paste) -> String {
    let (open, close) = ("{{#each attributes}}", "{{/each}}");
    let mut text = template.to_string();
    if let (Some(a), Some(b)) = (text.find(open), text.find(close)) {
        let inner = text[a + open.len()..b].to_string();
        let items = model["attributes"].as_array().unwrap();
        let mut each = String::new();
        for (i, item) in items.iter().enumerate() {
            let (u, v) = (inner.find("{{#unless @last}}").unwrap(), inner.find("{{/unless}}").unwrap());
            let sep = if i + 1 == items.len() { "" } else { &inner[u + "{{#unless @last}}".len()..v] };
            let body = format!("{}{}{}", &inner[..u], sep, &inner[v + "{{/unless}}".len()..]);
            each.push_str(&substitute(&body, item, paste));
        }
        text = format!("{}{}{}", &text[..a], each, &text[b + close.len()..]);
    }
    substitute(&text, model, paste)
}

/// The `body.json` object of All Quiet's request template: what reaches Tangent.
fn allquiet_body(template: &str) -> String {
    let at = template.find("\"json\":").unwrap() + "\"json\":".len();
    let start = at + template[at..].find('{').unwrap();
    // Balance braces outside the `{{ }}` tags.
    let (mut depth, mut i, b) = (0i32, start, template.as_bytes());
    loop {
        if template[i..].starts_with("{{") {
            i += template[i..].find("}}").unwrap() + 2;
            continue;
        }
        match b[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return template[start..=i].to_string();
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// DIR-327 groundcover: the documented Generic Webhook body, with `tojson` and with the quoted
/// fallback, files the alert with the exact summary and description, and resolves it.
#[tokio::test]
async fn groundcover_template_survives_hostile_values() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "groundcover"})).await;
    let template = doc_block("groundcover's Generic Webhook body (Jinja2");
    assert!(template.contains("{{ summary | tojson }}"), "{template}");
    for (n, paste) in [Paste::Json, Paste::Raw].into_iter().enumerate() {
        let model = |status: &str| {
            json!({
                "status": status, "fingerprint": format!("fp-{n}"), "alertname": "Disk \"usage\"", "severity": "S1",
                "value": "91.5%", "threshold": "90", "timestamp": "2026-12-08T10:00:00Z",
                "labels": {"cluster": "prod-eu", "path": "C:\\Data", "note": "say \"hi\""},
                "summary": TITLE, "description": DETAILS,
                "urls": {"issue": "https://app.groundcover.test/issues/9", "monitor": "https://app.groundcover.test/monitors/7"},
            })
        };
        let body = render_jinja(&template, &model("alerting"), paste);
        if paste == Paste::Raw {
            assert!(serde_json::from_str::<Value>(&body).is_err(), "the raw paste is not JSON on its own: {body}");
        }
        let r = inbound.adapter("groundcover", "application/json", body.into_bytes(), &[]).await;
        assert_eq!(r.status, 201, "{}", r.body);
        let ident = r.body["identifier"].as_str().unwrap().to_string();
        let issue = s.issue(&ident);
        assert_eq!(issue["title"], TITLE);
        assert_eq!(issue["priority"], 1, "S1");
        let d = issue["description"].as_str().unwrap();
        for part in [format!("**Details:** {DETAILS}"), "**Alert:** Disk \"usage\"".into(), "**Value:** 91.5%".into(), "`path=C:\\Data`".into()] {
            assert!(d.contains(&part), "{part:?} in {d}");
        }
        let r = inbound.adapter("groundcover", "application/json", render_jinja(&template, &model("resolved"), paste).into_bytes(), &[]).await;
        assert_eq!(r.body["transition"], "resolved", "{}", r.body);
        assert_eq!(state_type(&s, &ident), "completed");
    }
}

/// DIR-185 All Quiet: the documented outbound request's `body.json`, rendered with Handlebars'
/// default escaping and raw, files the incident with the exact title and attributes; a later
/// render with `Status: Resolved` resolves it; an incident with no id is refused.
#[tokio::test]
async fn allquiet_template_survives_hostile_values() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "All Quiet", "signing_secret": "allquiet-header-secret"})).await;
    let request = doc_block("All Quiet's outbound webhook request");
    // The request itself is the documented shape: method, url, headers (with the secret), body.json.
    for k in ["\"method\": \"POST\"", "/allquiet\"", "\"X-Tangent-Secret\"", "\"json\": {"] {
        assert!(request.contains(k), "{k} in {request}");
    }
    let template = allquiet_body(&request);
    let secret = [("x-tangent-secret", "allquiet-header-secret".to_string())];
    for (n, paste) in [Paste::Html, Paste::Raw, Paste::Json].into_iter().enumerate() {
        let model = |status: &str, severity: &str| {
            let attrs = json!([
                {"name": "Severity", "value": severity, "isImage": false},
                {"name": "Status", "value": status, "isImage": false},
                {"name": "Service", "value": "billing-worker", "isImage": false},
                {"name": "Details", "value": DETAILS, "isImage": false},
            ]);
            let by_name: serde_json::Map<String, Value> = attrs.as_array().unwrap().iter().map(|a| (a["name"].as_str().unwrap().to_string(), a.clone())).collect();
            json!({"id": format!("6f1d2c3b-4a59-4e8d-b7c6-00000000000{n}"), "title": TITLE, "attributes": attrs, "attributesByName": by_name})
        };
        let body = render_handlebars(&template, &model("Open", "Critical"), paste);
        let r = inbound.adapter("allquiet", "application/json", body.clone().into_bytes(), &secret).await;
        assert_eq!(r.status, 201, "{body}\n{}", r.body);
        let ident = r.body["identifier"].as_str().unwrap().to_string();
        let issue = s.issue(&ident);
        assert_eq!(issue["title"], TITLE, "{body}");
        assert_eq!(issue["priority"], 1, "Critical");
        let d = issue["description"].as_str().unwrap();
        for part in [format!("**Details:** {DETAILS}"), "**Service:** billing-worker".into()] {
            assert!(d.contains(&part), "{part:?} in {d}");
        }
        let r = inbound.adapter("allquiet", "application/json", render_handlebars(&template, &model("Open", "Warning"), paste).into_bytes(), &secret).await;
        assert_eq!(r.body["updated"], json!(["priority"]), "{}", r.body);
        let r = inbound.adapter("allquiet", "application/json", render_handlebars(&template, &model("Resolved", "Warning"), paste).into_bytes(), &secret).await;
        assert_eq!(r.body["transition"], "resolved", "{}", r.body);
        assert_eq!(comments(&s, &ident), vec!["Resolved in All Quiet.".to_string()]);
    }
    let mut no_id = json!({"id": "", "title": "x", "attributes": [], "attributesByName": {}});
    no_id["attributes"] = json!([{"name": "Status", "value": "Open"}]);
    let r = inbound.adapter("allquiet", "application/json", render_handlebars(&template, &no_id, Paste::Html).into_bytes(), &secret).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(s.issue_count(), 3);
}
