//! Intercom's inbox app (INT-53, INT-55): Intercom calls these with Canvas Kit requests when a
//! teammate opens a conversation, and shows the canvas we answer in the conversation's details
//! sidebar. Everything happens in that canvas (Canvas Kit sheets are Messenger-only, so the inbox
//! app never opens a separate page):
//!
//! - **Home**: the linked issues (identifier and title; status and assignee below), then
//!   "Create issue", "Link existing issue" and, when an admin turned AI drafting on, "Create
//!   with AI". Clicking an issue shows its details with "Open in Tangent" and "Remove link".
//! - **Create**: title, description, team, priority, assignee, labels, a template from the
//!   admin's list and "Include the conversation message"; team and title are required.
//! - **Link**: search by identifier or title; copy nothing, the whole conversation or picked
//!   messages into the issue as a comment.
//! - **Create with AI**: optional instructions for this conversation; the model reads the whole
//!   conversation with the admin's routing notes and drafts one or more issues, each with a
//!   customer request; create one or all.
//!
//! Who acts: every request is signed (`X-Body-Signature`, the HMAC-SHA256 hex of the body with the
//! app's client secret; anything else gets 401), so the teammate named in `admin` is the one
//! viewing the conversation. When their email is an active, non-guest Tangent account, they act as
//! themselves and see what that account sees. Otherwise anyone in Intercom may still file and link,
//! as Tangent's Intercom system user, within the public teams only: a private team never shows in
//! Intercom unless the teammate's own Tangent account belongs to it. Such a teammate sees no
//! member list (the assignee picker offers nobody), as Slack's outsiders. A teammate whose email
//! is a Tangent guest gets nothing: guests can't use support integrations, and the outsider's
//! public-team access could be wider than the guest's own.

use super::{CreateBody, Provider, error, issue_summary};
use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

/// Who files from Intercom when the teammate has no Tangent account.
pub const INTERCOM_USER_ID: &str = "system-intercom";
/// Drafts kept for "Create" after the model answered.
const DRAFT_TTL_MS: i64 = 24 * 3_600_000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS support_canvas_drafts (id TEXT PRIMARY KEY, conversation TEXT NOT NULL, actor TEXT NOT NULL, drafts TEXT NOT NULL, created TEXT NOT NULL DEFAULT '{}', created_ms INTEGER NOT NULL);",
    )
}

fn verify(st: &CompatState, headers: &HeaderMap, body: &[u8]) -> Result<(), Response> {
    let secret = super::connection_id(&st.store, Provider::Intercom)
        .and_then(|id| crate::connections::credentials(&st.store, &id).ok().flatten())
        .and_then(|c| c["client_secret"].as_str().map(str::to_string))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "Intercom is not connected with a client secret"))?;
    let sent = headers.get("x-body-signature").and_then(|v| v.to_str().ok()).unwrap_or_default().trim().to_ascii_lowercase();
    let want = crate::compat::webhooks::sign(&secret, body);
    if sent.len() != want.len() || sent.bytes().zip(want.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
        return Err(error(StatusCode::UNAUTHORIZED, "the request signature does not match"));
    }
    Ok(())
}

// ---- components -------------------------------------------------------------------------------

fn text(t: impl Into<String>, style: &str) -> Json {
    json!({"type": "text", "text": t.into(), "style": style})
}

fn button(id: &str, label: &str, style: &str) -> Json {
    json!({"type": "button", "id": id, "label": label, "style": style, "action": {"type": "submit"}})
}

fn option(id: &str, text: &str) -> Json {
    json!({"type": "option", "id": id, "text": text})
}

/// A dropdown when the choices fit one (2 to 10), else `None`.
fn dropdown(id: &str, label: &str, options: Vec<Json>, value: Option<&str>) -> Option<Json> {
    if !(2..=10).contains(&options.len()) {
        return None;
    }
    let mut d = json!({"type": "dropdown", "id": id, "label": label, "options": options});
    if let Some(v) = value.filter(|v| !v.is_empty()) {
        d["value"] = json!(v);
    }
    Some(d)
}

fn input(id: &str, label: &str, placeholder: &str, value: &str) -> Json {
    json!({"type": "input", "id": id, "label": label, "placeholder": placeholder, "value": value})
}

fn answer(components: Vec<Json>) -> Response {
    AxumJson(json!({ "canvas": { "content": { "components": components } } })).into_response()
}

// ---- the request ------------------------------------------------------------------------------

struct Req {
    conversation: String,
    email: String,
    component: String,
    values: Json,
}

fn parse(req: &Json) -> Req {
    let id = |v: &Json| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()));
    Req {
        conversation: id(&req["conversation"]["id"]).or_else(|| id(&req["context"]["conversation_id"])).unwrap_or_default(),
        email: req["admin"]["email"].as_str().unwrap_or_default().trim().to_string(),
        component: req["component_id"].as_str().unwrap_or_default().to_string(),
        values: req["input_values"].clone(),
    }
}

impl Req {
    fn s(&self, k: &str) -> String {
        self.values[k].as_str().map(str::trim).unwrap_or_default().to_string()
    }
    fn list(&self, k: &str) -> Vec<String> {
        match &self.values[k] {
            Json::Array(a) => a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            Json::String(s) if !s.is_empty() => vec![s.clone()],
            _ => vec![],
        }
    }
}

/// The Intercom teammate's Tangent account, matched by email: active, a person, not a guest.
fn viewer_of(st: &CompatState, email: &str) -> Option<String> {
    if email.is_empty() {
        return None;
    }
    st.store
        .with_conn(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1) AND active = 1 AND kind = 'person' AND COALESCE(role, 'member') != 'guest'", [email], |r| r.get(0)).optional())
        .ok()
        .flatten()
}

/// Whether the teammate's email is an active Tangent guest. A guest gets no more than a guest
/// may (and guests can't use support integrations), so never the outsider's public-team access.
fn is_guest(st: &CompatState, email: &str) -> bool {
    !email.is_empty()
        && st
            .store
            .with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM users WHERE lower(email) = lower(?1) AND active = 1 AND kind = 'person' AND role = 'guest'", [email], |r| r.get::<_, bool>(0)))
            .unwrap_or(true)
}

/// Who writes: the teammate's own account, else Tangent's Intercom system user.
fn actor_of(st: &CompatState, viewer: Option<&str>) -> String {
    match viewer {
        Some(v) => v.to_string(),
        None => st.store.ensure_system_user(INTERCOM_USER_ID, "Intercom", "#1F8DED").unwrap_or_else(|_| INTERCOM_USER_ID.to_string()),
    }
}

/// The linked issues this viewer can see, as `issue_summary` rows.
fn linked(st: &CompatState, viewer: Option<&str>, conversation: &str) -> Vec<Json> {
    let base = st.config.public_url.clone();
    st.store.with_conn(|c| {
        let Ok(access) = super::access_of(c, viewer) else { return vec![] };
        let ids: Vec<String> = c
            .prepare("SELECT issue_id FROM attachments WHERE source = 'intercom' AND external_id = ?1 ORDER BY created_at")
            .and_then(|mut s| s.query_map(params![conversation], |r| r.get(0))?.collect())
            .unwrap_or_default();
        ids.iter()
            .filter_map(|id| crate::store::read_row(c, &crate::schema::ISSUES, id).ok().flatten())
            .filter(|row| access.sees_row(c, "issues", row).unwrap_or(false))
            .map(|row| issue_summary(c, &base, &row))
            .collect()
    })
}

fn status_line(s: &Json) -> String {
    let status = s["state"]["name"].as_str().unwrap_or("No status");
    format!("{status} · {}", s["assignee"].as_str().unwrap_or("Unassigned"))
}

// ---- canvases ---------------------------------------------------------------------------------

/// The home canvas: linked issues and the three actions. `notice` is (text, is_error).
fn home(st: &CompatState, viewer: Option<&str>, conversation: &str, notice: Option<(String, bool)>) -> Vec<Json> {
    let mut out = vec![text("*Tangent issues*", "header")];
    if let Some((t, bad)) = notice {
        out.push(text(t, if bad { "error" } else { "muted" }));
    }
    let items: Vec<Json> = linked(st, viewer, conversation)
        .iter()
        .map(|s| {
            json!({
                "type": "item", "id": format!("issue:{}", s["id"].as_str().unwrap_or_default()),
                "title": format!("{} {}", s["identifier"].as_str().unwrap_or_default(), s["title"].as_str().unwrap_or_default()),
                "subtitle": status_line(s),
                "action": {"type": "submit"},
            })
        })
        .collect();
    if items.is_empty() {
        out.push(text("No issues are linked to this conversation yet.", "muted"));
    } else {
        out.push(json!({"type": "list", "items": items}));
    }
    out.push(button("create", "Create issue", "primary"));
    out.push(button("link", "Link existing issue", "secondary"));
    if st.store.with_conn(|c| super::settings(c, Provider::Intercom)).ai_drafting {
        out.push(button("draft", "Create with AI", "secondary"));
    }
    out
}

/// One linked issue: its properties, open it in Tangent, or remove the link.
fn detail(st: &CompatState, viewer: Option<&str>, conversation: &str, issue: &str) -> Vec<Json> {
    let Some(s) = linked(st, viewer, conversation).into_iter().find(|s| s["id"].as_str() == Some(issue)) else {
        return home(st, viewer, conversation, Some(("That issue is no longer linked here.".into(), true)));
    };
    let priority = match s["priority"].as_i64() {
        Some(1) => "Urgent",
        Some(2) => "High",
        Some(3) => "Medium",
        Some(4) => "Low",
        _ => "No priority",
    };
    vec![
        text(format!("*{}* {}", s["identifier"].as_str().unwrap_or_default(), s["title"].as_str().unwrap_or_default()), "header"),
        text(format!("Status: {}", s["state"]["name"].as_str().unwrap_or("No status")), "paragraph"),
        text(format!("Assignee: {}", s["assignee"].as_str().unwrap_or("Unassigned")), "paragraph"),
        text(format!("Priority: {priority}"), "paragraph"),
        json!({"type": "button", "id": "open", "label": "Open in Tangent", "style": "primary", "action": {"type": "url", "url": s["url"]}}),
        button(&format!("unlink:{issue}"), "Remove link", "secondary"),
        button("home", "Back", "link"),
    ]
}

/// The create form, keeping what was entered (`r`) and showing `problem`.
fn create_form(st: &CompatState, viewer: Option<&str>, r: Option<&Req>, problem: Option<String>) -> Vec<Json> {
    let form = st.store.with_conn(|c| super::form_choices_for(c, viewer, Provider::Intercom)).unwrap_or_default();
    let v = |k: &str| r.map(|r| r.s(k)).unwrap_or_default();
    let list = |k: &str| r.map(|r| r.list(k)).unwrap_or_default();
    let mut out = vec![text("*Create issue*", "header")];
    if let Some(p) = problem {
        out.push(text(p, "error"));
    }
    let templates = form["templates"].as_array().cloned().unwrap_or_default();
    if !templates.is_empty() {
        let mut opts = vec![option("none", "No template")];
        opts.extend(templates.iter().map(|t| option(t["id"].as_str().unwrap_or_default(), t["name"].as_str().unwrap_or_default())));
        if let Some(d) = dropdown("template", "Template", opts.clone(), Some(&v("template"))) {
            out.push(d);
        } else {
            out.push(json!({"type": "single-select", "id": "template", "label": "Template", "options": opts}));
        }
    }
    out.push(input("title", "Title", "Issue title", &v("title")));
    out.push(json!({"type": "textarea", "id": "description", "label": "Description", "placeholder": "Add a description…", "value": v("description")}));
    let teams = form["teams"].as_array().cloned().unwrap_or_default();
    let team_opts: Vec<Json> = teams.iter().map(|t| option(t["id"].as_str().unwrap_or_default(), &format!("{} ({})", t["name"].as_str().unwrap_or_default(), t["key"].as_str().unwrap_or_default()))).collect();
    match dropdown("team", "Team", team_opts, Some(&v("team"))) {
        Some(d) => out.push(d),
        None => {
            let only = if teams.len() == 1 { teams[0]["key"].as_str().unwrap_or_default().to_string() } else { v("team") };
            out.push(input("team", "Team", "Team key, such as ENG", &only));
        }
    }
    let prio = ["No priority", "Urgent", "High", "Medium", "Low"].iter().enumerate().map(|(i, n)| option(&format!("p{i}"), n)).collect();
    out.extend(dropdown("priority", "Priority", prio, Some(&v("priority"))));
    let people = form["people"].as_array().cloned().unwrap_or_default();
    let mut person_opts = vec![option("none", "Unassigned")];
    person_opts.extend(people.iter().map(|p| option(p["id"].as_str().unwrap_or_default(), p["name"].as_str().unwrap_or_default())));
    match dropdown("assignee", "Assignee", person_opts, Some(&v("assignee"))) {
        Some(d) => out.push(d),
        None => out.push(input("assignee", "Assignee", "Their email (leave empty for none)", &v("assignee"))),
    }
    let labels = form["labels"].as_array().cloned().unwrap_or_default();
    if !labels.is_empty() && labels.len() <= 20 {
        let opts: Vec<Json> = labels.iter().map(|l| option(l["id"].as_str().unwrap_or_default(), l["name"].as_str().unwrap_or_default())).collect();
        out.push(json!({"type": "checkbox", "id": "labels", "label": "Labels", "option": opts, "value": list("labels")}));
    } else if !labels.is_empty() {
        out.push(input("labels", "Labels", "Label names, separated by commas", &v("labels")));
    }
    out.push(json!({"type": "checkbox", "id": "include", "option": [option("include", "Include the conversation message")], "value": list("include")}));
    out.push(button("create_submit", "Create issue", "primary"));
    out.push(button("home", "Cancel", "link"));
    out
}

/// What the create form's values mean, checked against the viewer's form.
fn create_body(st: &CompatState, viewer: Option<&str>, r: &Req) -> Result<CreateBody, String> {
    let form = st.store.with_conn(|c| super::form_choices_for(c, viewer, Provider::Intercom)).map_err(|e| e.to_string())?;
    let find = |key: &str, field: &str, want: &str| form[key].as_array().into_iter().flatten().find(|x| x[field].as_str().is_some_and(|v| v.eq_ignore_ascii_case(want))).and_then(|x| x["id"].as_str().map(str::to_string));
    let team = r.s("team");
    let team_id = if team.is_empty() { None } else { Some(find("teams", "id", &team).or_else(|| find("teams", "key", &team)).ok_or("pick one of the teams listed")?) };
    let priority = r.s("priority").strip_prefix('p').and_then(|n| n.parse::<i64>().ok()).filter(|n| (1..=4).contains(n));
    let who = r.s("assignee");
    let assignee_id = match who.as_str() {
        "" | "none" => None,
        w if w.contains('@') => {
            let id: Option<String> = st.store.with_conn(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1) AND active = 1 AND kind = 'person'", [w], |row| row.get(0)).optional()).ok().flatten();
            Some(id.filter(|id| find("people", "id", id).is_some()).ok_or("no one in Tangent has that email")?)
        }
        w => Some(find("people", "id", w).ok_or("pick someone from the list")?),
    };
    let mut label_ids = vec![];
    for l in r.list("labels").iter().flat_map(|l| l.split(',')).map(str::trim).filter(|l| !l.is_empty()) {
        label_ids.push(find("labels", "id", l).or_else(|| find("labels", "name", l)).ok_or_else(|| format!("no label named {l}"))?);
    }
    let template = r.s("template");
    Ok(CreateBody {
        team_id,
        title: Some(r.s("title")),
        description: Some(r.s("description")),
        priority,
        assignee_id,
        label_ids: Some(label_ids),
        template_id: Some(template).filter(|t| !t.is_empty() && t != "none"),
        include_message: r.list("include").iter().any(|v| v == "include"),
        ..Default::default()
    })
}

/// The link form: search, the copy choice, and the conversation's public messages to pick from.
async fn link_form(st: &CompatState, viewer: Option<&str>, r: &Req, problem: Option<String>) -> Vec<Json> {
    let q = r.s("q");
    let mut out = vec![text("*Link existing issue*", "header")];
    if let Some(p) = problem {
        out.push(text(p, "error"));
    }
    out.push(json!({"type": "input", "id": "q", "label": "Find an issue", "placeholder": "Search by ID or title", "value": q, "action": {"type": "submit"}}));
    if !q.is_empty() {
        let base = st.config.public_url.clone();
        let found: Vec<Json> = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
            let access = super::access_of(c, viewer)?;
            let rows = crate::search::find(c, &access, &q, "issues.archived_at IS NULL", &[], crate::search::Options { comments: false })?;
            Ok(rows.into_iter().take(8).map(|(row, _)| issue_summary(c, &base, &row)).collect())
        })
        .unwrap_or_default();
        if found.is_empty() {
            out.push(text("No matching issues.", "muted"));
        } else {
            let items: Vec<Json> = found
                .iter()
                .map(|s| json!({"type": "item", "id": format!("link:{}", s["id"].as_str().unwrap_or_default()), "title": format!("{} {}", s["identifier"].as_str().unwrap_or_default(), s["title"].as_str().unwrap_or_default()), "subtitle": status_line(s), "action": {"type": "submit"}}))
                .collect();
            out.push(json!({"type": "list", "items": items}));
        }
    }
    let import = Some(r.s("import")).filter(|i| !i.is_empty()).unwrap_or_else(|| "none".into());
    out.push(json!({"type": "single-select", "id": "import", "label": "Copy into the issue as a comment", "value": import, "options": [option("none", "Nothing"), option("all", "The whole conversation"), option("selected", "Messages I pick")]}));
    let messages = match super::creds(&st.store, Provider::Intercom) {
        Ok(c) => super::vendors::fetch(&st.store, &c, &r.conversation).await.map(|c| c.messages).unwrap_or_default(),
        Err(_) => vec![],
    };
    let opts: Vec<Json> = messages
        .iter()
        .filter(|m| !m.internal)
        .map(|m| option(&m.id, &format!("{}: {}", m.author, m.body.chars().take(80).collect::<String>())))
        .collect();
    if !opts.is_empty() {
        out.push(json!({"type": "checkbox", "id": "messages", "label": "Messages to copy", "option": opts, "value": r.list("messages")}));
    }
    out.push(button("home", "Back", "link"));
    out
}

fn draft_form(problem: Option<String>, instructions: &str) -> Vec<Json> {
    let mut out = vec![text("*Create with AI*", "header"), text("Tangent reads the whole conversation and drafts the issues it finds, each with a customer request.", "muted")];
    if let Some(p) = problem {
        out.push(text(p, "error"));
    }
    out.push(json!({"type": "textarea", "id": "instructions", "label": "Instructions (optional)", "placeholder": "For example: the export bug belongs to the Data team", "value": instructions}));
    out.push(button("draft_submit", "Draft issues", "primary"));
    out.push(button("home", "Cancel", "link"));
    out
}

fn drafts_canvas(set: &str, drafts: &[Json], created: &Json) -> Vec<Json> {
    let mut out = vec![text(format!("*{} {}*", drafts.len(), if drafts.len() == 1 { "draft" } else { "drafts" }), "header")];
    if drafts.is_empty() {
        out.push(text("The model found nothing to file. Add instructions and try again.", "muted"));
    }
    for (i, d) in drafts.iter().enumerate() {
        out.push(json!({"type": "divider"}));
        out.push(text(format!("*{}*", d["title"].as_str().unwrap_or_default()), "paragraph"));
        let mut meta = d["team_key"].as_str().unwrap_or_default().to_string();
        if let Some(c) = d["customer_request"].as_str().filter(|c| !c.is_empty()) {
            meta.push_str(&format!(" · Customer request: {c}"));
        }
        out.push(text(meta, "muted"));
        out.push(text(d["description"].as_str().unwrap_or_default().chars().take(600).collect::<String>(), "paragraph"));
        match created[i.to_string()].as_str() {
            Some(ident) => out.push(text(format!("Created {ident}"), "muted")),
            None => out.push(button(&format!("draft_create:{set}:{i}"), "Create this issue", "secondary")),
        }
    }
    if drafts.len() > 1 && drafts.iter().enumerate().any(|(i, _)| created[i.to_string()].is_null()) {
        out.push(button(&format!("draft_create_all:{set}"), "Create all", "primary"));
    }
    out.push(button("home", "Back", "link"));
    out
}

/// Create drafts `which` of a stored set as `actor`; returns the identifiers made.
async fn create_drafts(st: &CompatState, actor: &str, viewer: Option<&str>, r: &Req, set: &str, which: Option<usize>) -> Result<(Vec<Json>, Json, Vec<String>), String> {
    let row: Option<(String, String, String, String)> = st
        .store
        .with_conn(|c| c.query_row("SELECT conversation, actor, drafts, created FROM support_canvas_drafts WHERE id = ?1", [set], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).optional())
        .map_err(|e| e.to_string())?;
    let Some((conversation, owner, drafts, created)) = row else { return Err("those drafts have expired; draft again".into()) };
    if conversation != r.conversation || owner != actor {
        return Err("those drafts belong to another conversation".into());
    }
    let drafts: Vec<Json> = serde_json::from_str(&drafts).unwrap_or_default();
    let mut created: Json = serde_json::from_str(&created).unwrap_or_else(|_| json!({}));
    let mut made = vec![];
    for (i, d) in drafts.iter().enumerate() {
        if which.is_some_and(|w| w != i) || !created[i.to_string()].is_null() {
            continue;
        }
        let b = CreateBody {
            team_id: d["team_id"].as_str().map(str::to_string),
            title: d["title"].as_str().map(str::to_string),
            description: d["description"].as_str().map(str::to_string),
            priority: d["priority"].as_i64(),
            template_id: d["template_id"].as_str().map(str::to_string),
            customer_request: d["customer_request"].as_str().map(str::to_string),
            ..Default::default()
        };
        let v = super::file_issue(st, actor, viewer, Provider::Intercom, &r.conversation, &b).await.map_err(|(_, m)| m)?;
        let ident = v["issue"]["identifier"].as_str().unwrap_or_default().to_string();
        created[i.to_string()] = json!(ident);
        made.push(ident);
        let _ = st.store.with_conn(|c| c.execute("UPDATE support_canvas_drafts SET created = ?1 WHERE id = ?2", params![created.to_string(), set]));
    }
    Ok((drafts, created, made))
}

/// One canvas request: what was pressed, and the canvas to show next.
async fn respond(st: &CompatState, req: &Json) -> Response {
    let r = parse(req);
    if r.conversation.is_empty() {
        return answer(vec![text("Open a conversation to see its Tangent issues.", "muted")]);
    }
    if is_guest(st, &r.email) {
        return answer(vec![
            text("*Tangent issues*", "header"),
            text("Your Tangent account is a guest account, and guests can't use Tangent from Intercom. Ask a workspace admin if you need member access.", "muted"),
        ]);
    }
    let viewer = viewer_of(st, &r.email);
    let viewer = viewer.as_deref();
    let comp = r.component.as_str();
    let components = match comp {
        "create" => create_form(st, viewer, None, None),
        "create_submit" => match create_body(st, viewer, &r) {
            Err(e) => create_form(st, viewer, Some(&r), Some(e)),
            Ok(b) => {
                let actor = actor_of(st, viewer);
                match super::file_issue(st, &actor, viewer, Provider::Intercom, &r.conversation, &b).await {
                    Ok(v) => home(st, viewer, &r.conversation, Some((format!("Created {}", v["issue"]["identifier"].as_str().unwrap_or_default()), false))),
                    Err((_, m)) => create_form(st, viewer, Some(&r), Some(m)),
                }
            }
        },
        "link" | "q" | "link_search" => link_form(st, viewer, &r, None).await,
        _ if comp.starts_with("link:") => {
            let actor = actor_of(st, viewer);
            let import = Some(r.s("import")).filter(|i| !i.is_empty()).unwrap_or_else(|| "none".into());
            match super::link_existing(st, &actor, viewer, Provider::Intercom, &r.conversation, &comp[5..], &import, &r.list("messages")).await {
                Ok(v) => home(st, viewer, &r.conversation, Some((format!("Linked {}", v["issue"]["identifier"].as_str().unwrap_or_default()), false))),
                Err((_, m)) => link_form(st, viewer, &r, Some(m)).await,
            }
        }
        _ if comp.starts_with("issue:") => detail(st, viewer, &r.conversation, &comp[6..]),
        _ if comp.starts_with("unlink:") => {
            let issue = &comp[7..];
            let actor = actor_of(st, viewer);
            let found = linked(st, viewer, &r.conversation).into_iter().find(|s| s["id"].as_str() == Some(issue));
            let att: Option<String> = found.as_ref().and_then(|_| {
                st.store.with_conn(|c| c.query_row("SELECT id FROM attachments WHERE issue_id = ?1 AND source = 'intercom' AND external_id = ?2", params![issue, r.conversation], |row| row.get(0)).optional()).ok().flatten()
            });
            match (found, att) {
                (Some(s), Some(att)) => match st.store.mutate_connector(&actor, Provider::Intercom.id(), &[super::mutation("attachments", &att, "delete", json!({}))]) {
                    Ok(_) => home(st, viewer, &r.conversation, Some((format!("Removed the link to {}", s["identifier"].as_str().unwrap_or_default()), false))),
                    Err(e) => home(st, viewer, &r.conversation, Some((e.message, true))),
                },
                _ => home(st, viewer, &r.conversation, Some(("That issue is no longer linked here.".into(), true))),
            }
        }
        "draft" => draft_form(None, ""),
        "draft_submit" => {
            let actor = actor_of(st, viewer);
            let instructions = r.s("instructions");
            match super::draft_issues(st, &actor, viewer, Provider::Intercom, &r.conversation, Some(&instructions), None).await {
                Err((_, m)) => draft_form(Some(m), &instructions),
                Ok(v) => {
                    let drafts = v["drafts"].as_array().cloned().unwrap_or_default();
                    let set = uuid::Uuid::new_v4().simple().to_string();
                    let now = st.store.now_ms();
                    let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
                        c.execute("DELETE FROM support_canvas_drafts WHERE created_ms < ?1", [now - DRAFT_TTL_MS])?;
                        c.execute("INSERT INTO support_canvas_drafts (id, conversation, actor, drafts, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)", params![set, r.conversation, actor, Json::Array(drafts.clone()).to_string(), now])?;
                        Ok(())
                    });
                    drafts_canvas(&set, &drafts, &json!({}))
                }
            }
        }
        _ if comp.starts_with("draft_create") => {
            let actor = actor_of(st, viewer);
            let rest = comp.split_once(':').map(|(_, r)| r).unwrap_or_default();
            let (set, which) = match rest.split_once(':') {
                Some((set, n)) => (set, n.parse::<usize>().ok()),
                None => (rest, None),
            };
            match create_drafts(st, &actor, viewer, &r, set, which).await {
                Ok((_, _, made)) if !made.is_empty() => home(st, viewer, &r.conversation, Some((format!("Created {}", made.join(", ")), false))),
                Ok((drafts, created, _)) => drafts_canvas(set, &drafts, &created),
                Err(e) => home(st, viewer, &r.conversation, Some((e, true))),
            }
        }
        _ => home(st, viewer, &r.conversation, None),
    };
    answer(components)
}

pub async fn initialize(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    if let Err(r) = verify(&st, &headers, &body) {
        return r;
    }
    let req: Json = serde_json::from_slice(&body).unwrap_or_default();
    respond(&st, &req).await
}

/// A button, list item or input action pressed in the canvas.
pub async fn submit(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    initialize(State(st), headers, body).await
}
