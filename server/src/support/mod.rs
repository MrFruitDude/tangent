//! Support connectors: Zendesk, Intercom and Front (INT-46 to INT-59), and Salesforce's case
//! component (INT-60 to INT-66, `salesforce.rs`).
//!
//! One shared model, three vendors (`vendors.rs`):
//!
//! - **Links**: a ticket or conversation linked to an issue is an external link (an attachment
//!   with `source` = the vendor and `external_id` = its id, `external_links.rs`). An issue holds
//!   any number of tickets and a ticket may sit on several issues.
//! - **Sidebar app** (`sidebar.html`, served at `/support/{provider}/app`): the small page the
//!   vendor shows beside a ticket (Zendesk's ticket sidebar, an Intercom sheet, a Front plugin).
//!   Each support agent signs in once with their own Tangent API key, which the page exchanges
//!   for a short-lived sidebar token, so issues are filed in their name. Every ticket call also
//!   carries a context signed for that ticket by the help desk side (`sidebar.rs`): a Tangent
//!   sign-in alone never reads a ticket through the admin's vendor token. It calls the API
//!   below: list the linked issues (identifier, status, assignee), file a
//!   new issue (team and title required; priority, assignee, labels, a template from the admin's
//!   list and the ticket text optional), search and link an existing issue, unlink, and draft
//!   issues with the built-in model (`draft`).
//! - **Intercom canvas** (`canvas.rs`): Intercom's inbox app shows the linked issues and opens
//!   the sidebar page as a sheet.
//! - **Customer requests** (INT-57): filing or linking makes a customer request on the issue from
//!   the requester and their company, creating the customer when none matches.
//! - **Comment import** (INT-54): linking can copy all or chosen messages into one comment.
//! - **Reopen and internal notes** (`poster.rs`): when a linked issue completes, is canceled,
//!   changes status or gets a comment, the ticket gets an internal note and, as each vendor's
//!   settings say, is reopened.
//! - **Duplicates** (INT-51): marking an issue a duplicate moves its tickets and the comments
//!   imported from them onto the surviving issue, and tells each ticket where it now points.
//!
//! Settings per vendor (`support_settings`, server-only) are read and changed by people who
//! may manage integrations; credentials are a workspace connection (`connections.rs`).
//!
//! ```text
//! POST     /api/support/{provider}/sidebar/session  personal key → sidebar token (`tsb_…`, 8 hours)
//! DELETE   /api/support/{provider}/sidebar/session  sign the sidebar out
//! POST     /api/support/{provider}/sidebar/context  Bearer <vendor-signed context> → the context, checked
//! GET/PUT  /api/support/{provider}/settings
//! POST     /api/support/{provider}/connection      {credentials}: check them with the vendor, save
//! DELETE   /api/support/{provider}/connection
//!   (the ticket routes below need a sidebar token and `X-Tangent-Context` for that ticket)
//! GET      /api/support/{provider}/tickets/{id}    the ticket, its linked issues and the form's choices
//! GET      /api/support/{provider}/search?q=
//! POST     /api/support/{provider}/tickets/{id}/issues
//! POST     /api/support/{provider}/tickets/{id}/links          {issue, import, message_ids}
//! DELETE   /api/support/{provider}/tickets/{id}/links/{issue}
//! POST     /api/support/{provider}/tickets/{id}/draft          {instructions}
//! GET|POST /support/{provider}/app
//! POST     /api/support/intercom/canvas/{initialize|submit}
//! ```

pub mod attributes;
pub mod canvas;
pub mod package;
pub mod poster;
pub mod salesforce;
pub mod sidebar;
pub mod vendors;

use crate::Store;
use crate::compat::CompatState;
use crate::store::external_links::{ExternalLink, upsert};
use crate::store::{Ctx, Mutation, MutationError, record};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json as AxumJson, Router};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use vendors::{Conversation, Creds};

/// Most templates an admin may offer in a support tool's form (INT-49).
pub const MAX_TEMPLATES: usize = 10;
/// Longest admin routing notes for AI drafting.
pub const MAX_ROUTING_NOTES: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Zendesk,
    Intercom,
    Front,
    Salesforce,
}

impl Provider {
    pub const ALL: [Provider; 4] = [Provider::Zendesk, Provider::Intercom, Provider::Front, Provider::Salesforce];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Zendesk => "zendesk",
            Provider::Intercom => "intercom",
            Provider::Front => "front",
            Provider::Salesforce => "salesforce",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Zendesk => "Zendesk",
            Provider::Intercom => "Intercom",
            Provider::Front => "Front",
            Provider::Salesforce => "Salesforce",
        }
    }

    /// What the vendor calls one support thread.
    pub fn noun(self) -> &'static str {
        match self {
            Provider::Zendesk => "ticket",
            Provider::Salesforce => "case",
            _ => "conversation",
        }
    }

    pub fn parse(s: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == s)
    }

    /// Front's form has no templates.
    pub fn templates(self) -> bool {
        self != Provider::Front
    }
}

// ---- settings ---------------------------------------------------------------------------------

/// What one vendor's connector does. Reopening always posts an internal note too; the `note_on_*`
/// switches add notes without reopening.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub reopen_on_completed: bool,
    pub reopen_on_canceled: bool,
    pub reopen_on_comment: bool,
    /// A note when an issue is filed from the ticket.
    pub note_on_created: bool,
    /// A note when a linked issue completes or is canceled.
    pub note_on_closed: bool,
    /// A note on every status change.
    pub note_on_status: bool,
    /// A note for each new comment.
    pub note_on_comment: bool,
    /// The sidebar offers "Draft with AI".
    pub ai_drafting: bool,
    /// Admin guidance for drafting: examples, team routing rules, templates to use.
    pub routing_notes: String,
    /// Templates the form offers, at most `MAX_TEMPLATES`.
    pub template_ids: Vec<String>,
}

impl Settings {
    /// Intercom reopens on completion and cancellation and posts notes on creation and closing
    /// unless changed; Zendesk and Front start with everything off.
    pub fn default_for(p: Provider) -> Settings {
        let intercom = p == Provider::Intercom;
        Settings {
            reopen_on_completed: intercom,
            reopen_on_canceled: intercom,
            reopen_on_comment: false,
            note_on_created: intercom,
            note_on_closed: intercom,
            note_on_status: false,
            note_on_comment: false,
            ai_drafting: false,
            routing_notes: String::new(),
            template_ids: vec![],
        }
    }
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS support_settings (provider TEXT PRIMARY KEY, settings TEXT NOT NULL, updated_at TEXT);
         CREATE TABLE IF NOT EXISTS support_seen_states (issue_id TEXT PRIMARY KEY, state_id TEXT);
         CREATE TABLE IF NOT EXISTS support_comment_imports (comment_id TEXT PRIMARY KEY, provider TEXT NOT NULL, external_id TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS support_outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, provider TEXT NOT NULL, external_id TEXT NOT NULL, note TEXT, reopen INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL);",
    )?;
    // The outbox is the poster's retry queue (`poster.rs`): attempts so far, when the next try is
    // due (ms), and the last failure. `seen_at` dates each seen-state row so old ones can be pruned.
    for (table, column, decl) in [
        ("support_outbox", "attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("support_outbox", "next_at", "INTEGER NOT NULL DEFAULT 0"),
        ("support_outbox", "last_error", "TEXT"),
        ("support_seen_states", "seen_at", "INTEGER"),
    ] {
        let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    canvas::migrate(conn)?;
    salesforce::migrate(conn)?;
    sidebar::migrate(conn)
}

pub fn settings(conn: &Connection, p: Provider) -> Settings {
    let mut base = serde_json::to_value(Settings::default_for(p)).unwrap_or_default();
    let stored: Option<String> = conn.query_row("SELECT settings FROM support_settings WHERE provider = ?1", [p.id()], |r| r.get(0)).optional().ok().flatten();
    if let Some(Json::Object(o)) = stored.and_then(|s| serde_json::from_str::<Json>(&s).ok())
        && let Some(b) = base.as_object_mut()
    {
        for (k, v) in o {
            if b.contains_key(&k) {
                b.insert(k, v);
            }
        }
    }
    serde_json::from_value(base).unwrap_or_else(|_| Settings::default_for(p))
}

/// Apply a partial change, checking each field. Returns the new settings.
pub fn change_settings(conn: &Connection, p: Provider, patch: &Json, now: &str) -> Result<Settings, String> {
    let Some(patch) = patch.as_object() else { return Err("send a JSON object".into()) };
    let mut cur = serde_json::to_value(settings(conn, p)).unwrap_or_default();
    let obj = cur.as_object_mut().ok_or("settings")?;
    for (k, v) in patch {
        let Some(old) = obj.get(k) else { return Err(format!("unknown setting `{k}`")) };
        let ok = match old {
            Json::Bool(_) => v.is_boolean(),
            Json::String(_) => v.is_string(),
            Json::Array(_) => v.as_array().is_some_and(|a| a.iter().all(Json::is_string)),
            _ => false,
        };
        if !ok {
            return Err(format!("`{k}` has the wrong type"));
        }
        obj.insert(k.clone(), v.clone());
    }
    let new: Settings = serde_json::from_value(cur).map_err(|e| e.to_string())?;
    if new.routing_notes.chars().count() > MAX_ROUTING_NOTES {
        return Err(format!("routing notes are at most {MAX_ROUTING_NOTES} characters"));
    }
    if p == Provider::Front && (new.ai_drafting || !new.routing_notes.is_empty()) {
        return Err("Front's sidebar has no AI drafting".into());
    }
    if !p.templates() && !new.template_ids.is_empty() {
        return Err(format!("{} issue forms don't offer templates", p.name()));
    }
    let mut seen = std::collections::HashSet::new();
    if !new.template_ids.iter().all(|t| seen.insert(t.clone())) {
        return Err("a template is listed twice".into());
    }
    if new.template_ids.len() > MAX_TEMPLATES {
        return Err(format!("pick at most {MAX_TEMPLATES} templates"));
    }
    for t in &new.template_ids {
        let kind: Option<Option<String>> = conn.query_row("SELECT kind FROM templates WHERE id = ?1", [t], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        if kind.is_none() {
            return Err(format!("template {t} does not exist"));
        }
    }
    conn.execute(
        "INSERT INTO support_settings (provider, settings, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(provider) DO UPDATE SET settings = excluded.settings, updated_at = excluded.updated_at",
        params![p.id(), serde_json::to_string(&new).unwrap_or_default(), now],
    )
    .map_err(|e| e.to_string())?;
    Ok(new)
}

// ---- connections ------------------------------------------------------------------------------

/// The workspace connection for a vendor, if any.
pub fn connection_id(store: &Store, p: Provider) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [p.id()], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
}

/// Ready-to-call credentials for a vendor.
pub fn creds(store: &Store, p: Provider) -> Result<Creds, String> {
    let id = connection_id(store, p).ok_or_else(|| format!("{} is not connected: an admin connects it in Settings › Integrations", p.name()))?;
    let c = crate::connections::credentials(store, &id).map_err(|e| e.to_string())?.ok_or("the connection is gone")?;
    Creds::from_json(p, Some(id), &c)
}

// ---- links ------------------------------------------------------------------------------------

/// Issues `viewer` can see that link this ticket: identifier, title, status, assignee.
pub fn linked_issues(c: &Connection, base: &str, viewer: &str, p: Provider, external_id: &str) -> rusqlite::Result<Vec<Json>> {
    let access = crate::access::Access::for_user(c, viewer)?;
    let ids: Vec<String> = c
        .prepare("SELECT issue_id FROM attachments WHERE source = ?1 AND external_id = ?2 ORDER BY created_at")?
        .query_map(params![p.id(), external_id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = vec![];
    for id in ids {
        let Some(row) = crate::store::read_row(c, &crate::schema::ISSUES, &id)? else { continue };
        if !access.sees_row(c, "issues", &row)? {
            continue;
        }
        out.push(issue_summary(c, base, &row));
    }
    Ok(out)
}

/// What the sidebar shows for one issue.
pub fn issue_summary(c: &Connection, base: &str, row: &Json) -> Json {
    let ident = crate::lookup::identifier(c, row);
    let state: Option<(String, String)> = c
        .query_row("SELECT name, type FROM workflow_states WHERE id = ?1", [row["state_id"].as_str().unwrap_or_default()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .ok()
        .flatten();
    let assignee: Option<String> = row["assignee_id"].as_str().and_then(|a| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get(0)).optional().ok().flatten());
    json!({
        "id": row["id"], "identifier": ident, "title": row["title"], "priority": row["priority"],
        "url": format!("{}/issue/{ident}", base.trim_end_matches('/')),
        "state": state.as_ref().map(|s| json!({"name": s.0, "type": s.1})),
        "assignee": assignee,
    })
}

/// The external link a conversation makes on an issue.
pub fn link_for(p: Provider, conv: &Conversation, issue_id: &str) -> ExternalLink {
    let requester = conv.requester.name.clone().or(conv.requester.email.clone());
    let mut attributes = vec![];
    if let Some(r) = &requester {
        attributes.push(json!({"name": "Requester", "value": r}));
    }
    if let Some(c) = &conv.company.name {
        attributes.push(json!({"name": "Company", "value": c}));
    }
    if let Some(s) = &conv.status {
        attributes.push(json!({"name": "Status", "value": s}));
    }
    for (name, value) in &conv.attributes {
        attributes.push(json!({"name": name, "value": value}));
    }
    ExternalLink {
        issue_id: issue_id.to_string(),
        source: p.id().into(),
        external_id: conv.id.clone(),
        url: conv.url.clone(),
        title: Some(conv.subject.chars().take(250).collect()),
        // Apps show the source and number beside it ("Zendesk #4512 · Jane Cooper").
        subtitle: requester.clone(),
        metadata: Some({
            let mut md = json!({"attributes": attributes, "requester": {"name": conv.requester.name, "email": conv.requester.email}, "company": conv.company.name});
            if let Some(case) = &conv.case {
                md["case"] = case.clone();
            }
            md
        }),
    }
}

/// Markdown for a message quoted into an issue: author, the text, then its files.
fn quote(m: &vendors::Message) -> String {
    let mut out = format!("> **{}:**", m.author.replace(['*', '\n'], ""));
    for line in m.body.trim().lines() {
        out.push_str("\n> ");
        out.push_str(line);
    }
    for (name, url) in &m.attachments {
        let image = [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|e| name.to_ascii_lowercase().ends_with(e));
        let name = name.replace(['[', ']'], "");
        out.push_str(&if image { format!("\n>\n> ![{name}]({url})") } else { format!("\n>\n> [{name}]({url})") });
    }
    out
}

/// The number people know a conversation by: a Salesforce case's CaseNumber (00001026), not
/// its record id; the id for the other help desks.
fn shown_number(conv: &Conversation) -> &str {
    conv.case.as_ref().and_then(|c| c["number"].as_str()).filter(|n| !n.is_empty()).unwrap_or(&conv.id)
}

/// A comment holding the chosen messages (all public ones when `ids` is None).
pub fn import_body(p: Provider, conv: &Conversation, ids: Option<&[String]>) -> Option<String> {
    let picked: Vec<&vendors::Message> = conv.messages.iter().filter(|m| !m.internal && ids.is_none_or(|ids| ids.contains(&m.id))).collect();
    if picked.is_empty() {
        return None;
    }
    let mut out = format!("From {} {} [#{}]({}):", p.name(), p.noun(), shown_number(conv), conv.url);
    for m in picked {
        out.push_str("\n\n");
        out.push_str(&quote(m));
    }
    Some(out)
}

/// Copy messages into a comment on the issue, remembered as imported (the poster never sends
/// it back as a note, and a duplicate merge moves it with the link).
pub fn import_comment(store: &Store, actor: &str, p: Provider, conv: &Conversation, issue_id: &str, ids: Option<&[String]>) -> Result<Option<String>, String> {
    let Some(body) = import_body(p, conv, ids) else { return Ok(None) };
    let id = uuid::Uuid::new_v4().to_string();
    store.with_conn(|c| c.execute("INSERT INTO support_comment_imports (comment_id, provider, external_id) VALUES (?1, ?2, ?3)", params![id, p.id(), conv.id])).map_err(|e| e.to_string())?;
    let m = mutation("comments", &id, "create", json!({ "issue_id": issue_id, "body": body }));
    if let Err(e) = store.mutate_connector(actor, p.id(), &[m]) {
        let _ = store.with_conn(|c| c.execute("DELETE FROM support_comment_imports WHERE comment_id = ?1", [&id]));
        return Err(e.message);
    }
    Ok(Some(id))
}

pub fn mutation(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

// ---- customer requests (INT-57) -----------------------------------------------------------------

/// The customer a conversation belongs to: by the requester's email domain, then the company's
/// id in this vendor, then its domain; otherwise a new customer from the company (or the email
/// domain). `None` when customers are off or nothing identifies one.
pub(crate) fn customer_for(store: &Store, actor: &str, p: Provider, conv: &Conversation) -> Result<Option<String>, String> {
    let s = store.with_conn(crate::customers::settings).map_err(|e| e.to_string())?;
    if !s.automatic(p.id()) {
        return Ok(None);
    }
    let email = conv.requester.email.clone().filter(|e| !crate::customers::is_excluded_email(&s, e));
    if let Some(e) = &email
        && let Some(c) = store.with_conn(|c| crate::customers::customer_for_email(c, e)).map_err(|e| e.to_string())?
    {
        return Ok(Some(c));
    }
    let ext = conv.company.id.as_ref().map(|id| format!("{}:{id}", p.id()));
    let domain = conv.company.domain.clone().or_else(|| email.as_deref().and_then(crate::customers::normalize_domain)).filter(|d| !crate::customers::is_excluded_domain(&s, d));
    let found: Option<String> = store
        .with_conn(|c| -> rusqlite::Result<Option<String>> {
            if let Some(x) = &ext
                && let Some(id) = c.query_row("SELECT c.id FROM customers c, json_each(c.external_ids) j WHERE lower(j.value) = lower(?1) LIMIT 1", [x], |r| r.get(0)).optional()?
            {
                return Ok(Some(id));
            }
            if let Some(d) = &domain {
                return c.query_row("SELECT c.id FROM customers c, json_each(c.domains) j WHERE lower(j.value) = lower(?1) LIMIT 1", [d], |r| r.get(0)).optional();
            }
            Ok(None)
        })
        .map_err(|e| e.to_string())?;
    if found.is_some() {
        return Ok(found);
    }
    let name = conv.company.name.clone().or(domain.clone());
    let Some(name) = name else { return Ok(None) };
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = json!({ "name": name });
    if let Some(d) = &domain {
        data["domains"] = json!([d]);
    }
    if let Some(x) = &ext {
        data["external_ids"] = json!([x]);
    }
    store.mutate_connector(actor, p.id(), &[mutation("customers", &id, "create", data)]).map_err(|e| e.message)?;
    Ok(Some(id))
}

/// Make the customer request a link implies, once per issue and conversation. `body` overrides
/// the quoted text (an AI draft's summary). Returns the request id, if one was made or exists.
pub fn customer_request(store: &Store, actor: &str, p: Provider, conv: &Conversation, issue_id: &str, body: Option<&str>) -> Result<Option<String>, String> {
    let existing: Option<String> = store
        .with_conn(|c| c.query_row("SELECT id FROM customer_requests WHERE issue_id = ?1 AND source_url = ?2", params![issue_id, conv.url], |r| r.get(0)).optional())
        .map_err(|e| e.to_string())?;
    if existing.is_some() {
        return Ok(existing);
    }
    let Some(customer) = customer_for(store, actor, p, conv)? else { return Ok(None) };
    let text = body.map(str::to_string).or_else(|| conv.first_customer_message().map(|m| m.body.trim().chars().take(4000).collect())).unwrap_or_else(|| conv.subject.clone());
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = json!({ "customer_id": customer, "issue_id": issue_id, "body": text, "source_url": conv.url });
    if let Some(n) = &conv.requester.name {
        data["requester_name"] = json!(n);
    }
    if let Some(e) = &conv.requester.email {
        data["requester_email"] = json!(e);
    }
    store.mutate_connector(actor, p.id(), &[mutation("customer_requests", &id, "create", data)]).map_err(|e| e.message)?;
    Ok(Some(id))
}

// ---- duplicates (INT-51) --------------------------------------------------------------------------

/// In the transaction that marks `dup` a duplicate of `canonical`: move the support links and the
/// comments imported from them to `canonical`, and queue a note to each ticket naming the issue
/// it now follows.
pub(crate) fn follow_duplicate(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, dup: &str, canonical: &str) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    if dup == canonical {
        return Ok(());
    }
    let links: Vec<(String, String, String)> = tx
        .prepare("SELECT id, source, external_id FROM attachments WHERE issue_id = ?1 AND source IN ('zendesk', 'intercom', 'front') AND external_id IS NOT NULL")
        .and_then(|mut s| s.query_map([dup], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>())
        .map_err(db)?;
    if links.is_empty() {
        return Ok(());
    }
    let ident = |id: &str| -> String { crate::store::read_row(tx, &crate::schema::ISSUES, id).ok().flatten().map(|r| crate::lookup::identifier(tx, &r)).unwrap_or_default() };
    let (dup_ident, canon_ident) = (ident(dup), ident(canonical));
    let canon_title: String = tx.query_row("SELECT title FROM issues WHERE id = ?1", [canonical], |r| r.get(0)).unwrap_or_default();
    for (id, source, ext) in &links {
        let held: i64 = tx.query_row("SELECT COUNT(*) FROM attachments WHERE issue_id = ?1 AND source = ?2 AND external_id = ?3", params![canonical, source, ext], |r| r.get(0)).map_err(db)?;
        if held > 0 {
            crate::store::delete_cascading(tx, ctx, &crate::schema::ATTACHMENTS, id, m.mutation_id.as_deref()).map_err(db)?;
        } else {
            tx.execute("UPDATE attachments SET issue_id = ?1 WHERE id = ?2", params![canonical, id]).map_err(db)?;
            record(tx, ctx, &crate::schema::ATTACHMENTS, id, m.mutation_id.as_deref()).map_err(db)?;
        }
        let note = format!("{dup_ident} was merged into {canon_ident} \u{201C}{canon_title}\u{201D} as a duplicate. This {} now follows {canon_ident}.", Provider::parse(source).map_or("ticket", |p| p.noun()));
        tx.execute("INSERT INTO support_outbox (provider, external_id, note, reopen, created_at) VALUES (?1, ?2, ?3, 0, ?4)", params![source, ext, note, ctx.ts]).map_err(db)?;
        tx.execute(
            "INSERT INTO support_outbox (provider, external_id, note, reopen, created_at) SELECT ?1, ?2, 'link:' || ?3, 0, ?4 WHERE ?1 = 'front'",
            params![source, ext, canonical, ctx.ts],
        )
        .map_err(db)?;
    }
    let comments: Vec<String> = tx
        .prepare("SELECT c.id FROM comments c JOIN support_comment_imports s ON s.comment_id = c.id WHERE c.issue_id = ?1")
        .and_then(|mut s| s.query_map([dup], |r| r.get(0))?.collect::<Result<Vec<_>, _>>())
        .map_err(db)?;
    for c in comments {
        tx.execute("UPDATE comments SET issue_id = ?1 WHERE id = ?2", params![canonical, c]).map_err(db)?;
        record(tx, ctx, &crate::schema::COMMENTS, &c, m.mutation_id.as_deref()).map_err(db)?;
    }
    Ok(())
}

// ---- HTTP -------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/support/{provider}/sidebar/session", post(sidebar_session).delete(sidebar_signout))
        .route("/api/support/{provider}/sidebar/context", post(sidebar_context))
        .route("/api/customer-attributes", get(attributes::status).post(attributes::run))
        .route("/api/support/{provider}/settings", get(get_settings).put(put_settings))
        .route("/api/support/{provider}/connection", post(connect).delete(disconnect))
        .route("/api/support/{provider}/tickets/{id}", get(ticket))
        .route("/api/support/{provider}/search", get(search))
        .route("/api/support/{provider}/tickets/{id}/issues", post(create_issue))
        .route("/api/support/{provider}/tickets/{id}/links", post(link_issue))
        .route("/api/support/{provider}/tickets/{id}/links/{issue}", delete(unlink_issue))
        .route("/api/support/{provider}/tickets/{id}/draft", post(draft))
        .route("/support/{provider}/app", get(app_page).post(app_page))
        .route("/api/support/intercom/canvas/initialize", post(canvas::initialize))
        .route("/api/support/intercom/canvas/submit", post(canvas::submit))
        .route("/api/support/zendesk/app-package", get(package::zendesk_app_package))
        .merge(salesforce::routes())
}

pub(crate) fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn provider(p: &str) -> Result<Provider, Response> {
    Provider::parse(p).ok_or_else(|| error(StatusCode::NOT_FOUND, "no such support integration; use zendesk, intercom or front"))
}

/// The signed-in person, who must not be a guest (support agents act as themselves).
fn member(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "sign in: send your Tangent API key as `Authorization: Bearer <key>`"))?;
    let guest = st.store.with_conn(|c| crate::customers::is_guest(c, &user)).unwrap_or(true);
    if guest { Err(error(StatusCode::FORBIDDEN, "guests can't use support integrations")) } else { Ok(user) }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.trim();
    raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).map(str::trim)
}

/// The support agent behind a ticket call: a sidebar token for this vendor, plus a ticket
/// context signed by the help desk side for this very ticket (`sidebar.rs`). A personal API key
/// alone is refused: reading or changing a ticket goes through the admin's vendor token, so the
/// call must prove it comes from that ticket's sidebar inside the help desk.
async fn agent(st: &CompatState, headers: &HeaderMap, p: Provider, ticket: &str) -> Result<String, Response> {
    // Salesforce cases are used only through the case component, which carries the user's
    // permission set (`salesforce.rs`).
    if p == Provider::Salesforce {
        return Err(error(StatusCode::FORBIDDEN, "Salesforce cases are used from the Tangent component on the case page (/api/salesforce/cases/…)"));
    }
    let now = st.store.now_ms();
    let token = bearer(headers).unwrap_or_default();
    let user = st.store.with_conn(|c| sidebar::token_user(c, token, p, now)).ok().flatten();
    let Some(user) = user else {
        if crate::api::bearer_user(&st.store, headers).is_some() {
            return Err(error(StatusCode::FORBIDDEN, format!("{} tickets are read only from Tangent's sidebar inside {}: a personal API key can't read or change them", p.name(), p.name())));
        }
        return Err(error(StatusCode::UNAUTHORIZED, "sign in to the sidebar: exchange your Tangent API key at POST /api/support/{provider}/sidebar/session"));
    };
    let sent = headers.get("x-tangent-context").and_then(|v| v.to_str().ok()).unwrap_or_default();
    // Front's plugin SDK signs nothing, so a Front call without a context is let through only
    // when the signed-in person is a Front teammate (same email) with access to one of the
    // conversation's inboxes: they could open it in Front anyway.
    if p == Provider::Front && sent.is_empty() {
        let email: Option<String> = st.store.user(&user).and_then(|u| u["email"].as_str().map(str::to_string));
        let creds = creds(&st.store, p).map_err(|e| error(StatusCode::CONFLICT, e))?;
        return match vendors::front_teammate_sees(&st.store, &creds, email.as_deref().unwrap_or_default(), ticket).await {
            Ok(true) => Ok(user),
            Ok(false) => Err(error(StatusCode::FORBIDDEN, "you are not a Front teammate with access to this conversation (Tangent matches you by email)")),
            Err(e) => Err(error(StatusCode::BAD_GATEWAY, e)),
        };
    }
    let Some(secret) = sidebar::context_secret(&st.store, p) else {
        return Err(error(StatusCode::FORBIDDEN, format!("the {} sidebar isn't set up: an admin saves the app's shared secret with the {} connection", p.name(), p.name())));
    };
    if sent.is_empty() {
        return Err(error(StatusCode::FORBIDDEN, format!("open this from the {} in {}: the call carries no signed {} context", p.noun(), p.name(), p.name())));
    }
    let ctx = sidebar::verify_context(&secret, p, sent, now / 1000).map_err(|m| error(StatusCode::FORBIDDEN, m))?;
    if ctx.ticket != ticket {
        return Err(error(StatusCode::FORBIDDEN, format!("the signed context is for another {}", p.noun())));
    }
    if let Some(e) = &ctx.email {
        let mine: Option<String> = st.store.user(&user).and_then(|u| u["email"].as_str().map(str::to_string));
        if !mine.is_some_and(|m| m.eq_ignore_ascii_case(e)) {
            return Err(error(StatusCode::FORBIDDEN, format!("you are signed in to Tangent as someone other than the {} agent", p.name())));
        }
    }
    Ok(user)
}

/// The person behind a sidebar token or a personal key (search reads only Tangent's issues).
fn sidebar_or_member(st: &CompatState, headers: &HeaderMap, p: Provider) -> Result<String, Response> {
    let now = st.store.now_ms();
    let token = bearer(headers).unwrap_or_default();
    if let Some(u) = st.store.with_conn(|c| sidebar::token_user(c, token, p, now)).ok().flatten() {
        return Ok(u);
    }
    member(st, headers)
}

/// `POST /api/support/{provider}/sidebar/session`: the agent's personal key, sent once, for a
/// sidebar token the page keeps instead.
async fn sidebar_session(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    // `{"consume": true}`: the sidebar signed in by email inside the help desk; that sign-in is
    // used once, for this token, and ends here, whether or not the exchange works (a personal
    // API key is never consumed).
    let consume = serde_json::from_slice::<Json>(&body).ok().is_some_and(|b| b["consume"] == json!(true));
    let end_email_sign_in = || {
        if consume && let Some(sent) = bearer(&headers) {
            let _ = st.store.with_conn(|c| end_email_sign_in(c, sent));
        }
    };
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => {
            end_email_sign_in();
            return r;
        }
    };
    let now = st.store.now_ms();
    match st.store.with_conn(|c| sidebar::mint_token(c, &user, p, now)) {
        Ok((token, expires)) => {
            end_email_sign_in();
            let name = st.store.user(&user).and_then(|u| u["name"].as_str().map(str::to_string));
            (StatusCode::CREATED, AxumJson(json!({ "token": token, "expires_at": crate::time::format_ts(expires), "user": { "id": user, "name": name } }))).into_response()
        }
        Err(e) => {
            end_email_sign_in();
            error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
    }
}

/// End an email sign-in made for the sidebar (never a personal API key or app session).
fn end_email_sign_in(c: &Connection, token: &str) -> rusqlite::Result<usize> {
    c.execute("DELETE FROM tokens WHERE token_hash = ?1 AND label = 'email sign-in'", [crate::store::hash_token(token)])
}

/// Sign the sidebar out: its sidebar token, or an email sign-in it couldn't exchange.
async fn sidebar_signout(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap) -> Response {
    if let Err(r) = provider(&p) {
        return r;
    }
    if let Some(t) = bearer(&headers) {
        let _ = st.store.with_conn(|c| sidebar::revoke_token(c, t).and_then(|_| end_email_sign_in(c, t)));
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /api/support/{provider}/sidebar/context` with `Authorization: Bearer <context>`: the
/// help desk's request proxy (Zendesk's secure requests) signs a context with the app secret;
/// this checks it and hands it back for the sidebar's other calls.
async fn sidebar_context(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let Some(secret) = sidebar::context_secret(&st.store, p) else { return error(StatusCode::FORBIDDEN, format!("the {} sidebar isn't set up", p.name())) };
    let sent = bearer(&headers).unwrap_or_default().to_string();
    match sidebar::verify_context(&secret, p, &sent, st.store.now_ms() / 1000) {
        Ok(c) => AxumJson(json!({ "context": sent, "ticket": c.ticket })).into_response(),
        Err(m) => error(StatusCode::FORBIDDEN, m),
    }
}

/// What the admin enters in the vendor's developer settings to install the sidebar app.
fn setup(base: &str, p: Provider) -> Json {
    let base = base.trim_end_matches('/');
    match p {
        // An app package to upload in Zendesk (`package.rs`).
        Provider::Zendesk => json!({ "package_url": format!("{base}/api/support/zendesk/app-package") }),
        // An inbox app in Intercom's Developer Hub: Canvas Kit initialize and submit URLs.
        Provider::Intercom => json!({ "initialize_url": format!("{base}/api/support/intercom/canvas/initialize"), "submit_url": format!("{base}/api/support/intercom/canvas/submit") }),
        // A sidebar plugin in Front's developer settings, pointing at the hosted page.
        Provider::Front => json!({ "plugin_url": format!("{base}/support/front/app") }),
        // The Lightning component frames this page; its source is in integrations/salesforce.
        Provider::Salesforce => json!({ "component_url": format!("{base}/support/salesforce/component") }),
    }
}

pub(crate) fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let ok = st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
    if ok { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")) }
}

fn settings_answer(st: &CompatState, p: Provider) -> Json {
    let row = connection_id(&st.store, p).and_then(|id| st.store.with_conn(|c| crate::connections::public_row(c, &id)).ok().flatten());
    st.store.with_conn(|c| {
        let templates: Vec<Json> = c
            .prepare("SELECT t.id, t.name, t.team_id, tm.key FROM templates t LEFT JOIN teams tm ON tm.id = t.team_id ORDER BY t.name")
            .and_then(|mut s| s.query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "team_id": r.get::<_, Option<String>>(2)?, "team_key": r.get::<_, Option<String>>(3)?})))?.collect())
            .unwrap_or_default();
        let links: i64 = c.query_row("SELECT COUNT(*) FROM attachments WHERE source = ?1 AND external_id IS NOT NULL", [p.id()], |r| r.get(0)).unwrap_or(0);
        json!({
            "provider": p.id(), "name": p.name(), "connected": row.is_some(), "connection": row,
            "settings": settings(c, p), "templates": templates, "max_templates": MAX_TEMPLATES,
            "supports_templates": p.templates(), "links": links,
            "app_url": format!("{}/support/{}/app", st.config.public_url, p.id()),
            "setup": setup(&st.config.public_url, p),
        })
    })
}

async fn get_settings(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    AxumJson(settings_answer(&st, p)).into_response()
}

async fn put_settings(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(patch) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let now_ms = st.store.now_ms();
    let now = crate::time::format_ts(now_ms);
    let origin = crate::audit::Origin::from_headers(&headers);
    let res = st.store.with_conn(|c| {
        let r = change_settings(c, p, &patch, &now);
        if r.is_ok() {
            let keys: Vec<&String> = patch.as_object().map(|o| o.keys().collect()).unwrap_or_default();
            let _ = crate::audit::log(c, &origin, now_ms, "integration.support_settings_changed", Some(&user), None, json!({ "provider": p.id(), "fields": keys }));
        }
        r
    });
    match res {
        Ok(_) => AxumJson(settings_answer(&st, p)).into_response(),
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

async fn connect(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(mut input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    if let Some(u) = input["api_url"].as_str()
        && !(u.starts_with("https://") || u.starts_with("http://"))
    {
        return error(StatusCode::BAD_REQUEST, "`api_url` must be an http(s) URL");
    }
    let probe = match Creds::from_json(p, None, &input) {
        Ok(c) => c,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let (account, extra) = match vendors::verify(&st.store, &probe).await {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("{} did not accept those credentials: {e}", p.name())),
    };
    if let (Some(o), Some(x)) = (input.as_object_mut(), extra.as_object()) {
        for (k, v) in x {
            o.insert(k.clone(), v.clone());
        }
    }
    if let Some(old) = connection_id(&st.store, p) {
        let _ = crate::connections::delete(&st.store, &old);
    }
    let new = crate::connections::NewConnection { provider: p.id(), user_id: None, account: Some(&account), credentials: &input, created_by: &user };
    if let Err(e) = crate::connections::save(&st.store, &new) {
        return error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.support_connected", Some(&user), None, json!({ "provider": p.id(), "account": account })));
    (StatusCode::CREATED, AxumJson(settings_answer(&st, p))).into_response()
}

async fn disconnect(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(id) = connection_id(&st.store, p) {
        let _ = crate::connections::delete(&st.store, &id);
        let origin = crate::audit::Origin::from_headers(&headers);
        let now = st.store.now_ms();
        let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.support_disconnected", Some(&user), None, json!({ "provider": p.id() })));
    }
    AxumJson(settings_answer(&st, p)).into_response()
}

fn conv_json(conv: &Conversation) -> Json {
    json!({
        "id": conv.id, "url": conv.url, "subject": conv.subject, "status": conv.status,
        "requester": {"name": conv.requester.name, "email": conv.requester.email},
        "company": {"name": conv.company.name, "domain": conv.company.domain},
        "messages": conv.messages.iter().filter(|m| !m.internal).map(|m| json!({"id": m.id, "author": m.author, "body": m.body, "from_customer": m.from_customer})).collect::<Vec<_>>(),
    })
}

/// What the form needs: visible teams, members, labels and the admin's templates.
fn form_choices(c: &Connection, viewer: &str, p: Provider) -> rusqlite::Result<Json> {
    form_choices_for(c, Some(viewer), p)
}

/// What a person may use and see: their own access, or (no Tangent account behind the help desk
/// agent) the public teams only, never a private team.
pub(crate) fn access_of(c: &Connection, viewer: Option<&str>) -> rusqlite::Result<crate::access::Access> {
    match viewer {
        Some(v) => crate::access::Access::for_user(c, v),
        None => crate::access::Access::outsider(c),
    }
}

/// The form's choices for `viewer` (None: someone without a Tangent account, public teams only).
pub(crate) fn form_choices_for(c: &Connection, viewer: Option<&str>, p: Provider) -> rusqlite::Result<Json> {
    let access = access_of(c, viewer)?;
    let teams: Vec<Json> = c
        .prepare("SELECT id, key, name FROM teams WHERE archived_at IS NULL ORDER BY name")
        .or_else(|_| c.prepare("SELECT id, key, name FROM teams ORDER BY name"))?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
        .filter_map(Result::ok)
        .filter(|(id, _, _)| access.sees_team(id))
        .map(|(id, key, name)| json!({"id": id, "key": key, "name": name}))
        .collect();
    // The member list is for people with a Tangent account: someone without one (an Intercom
    // teammate who isn't in Tangent) gets nobody to pick, as Slack's outsiders do.
    let people: Vec<Json> = match viewer {
        None => vec![],
        Some(_) => c
            .prepare("SELECT id, name FROM users WHERE active = 1 AND id NOT LIKE 'system-%' AND COALESCE(role, 'member') != 'guest' ORDER BY name")?
            .query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?})))?
            .collect::<Result<_, _>>()?,
    };
    // Workspace labels, and team labels only from teams the agent sees (a private team's
    // labels stay hidden, as its teams and templates are).
    let labels: Vec<Json> = c
        .prepare("SELECT id, name, team_id FROM labels WHERE archived_at IS NULL AND COALESCE(is_group, 0) = 0 ORDER BY name")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|(_, _, team)| team.as_deref().is_none_or(|t| access.sees_team(t)))
        .map(|(id, name, team)| json!({"id": id, "name": name, "team_id": team}))
        .collect();
    let s = settings(c, p);
    let mut templates = vec![];
    for t in &s.template_ids {
        if let Some(row) = crate::store::read_row(c, &crate::schema::TEMPLATES, t)? {
            if row["team_id"].as_str().is_some_and(|team| !access.sees_team(team)) {
                continue;
            }
            templates.push(json!({"id": row["id"], "name": row["name"], "team_id": row["team_id"], "title": row["title"], "fields": row["fields"]}));
        }
    }
    Ok(json!({ "teams": teams, "people": people, "labels": labels, "templates": templates, "ai_drafting": s.ai_drafting }))
}

async fn ticket(State(st): State<CompatState>, Path((p, id)): Path<(String, String)>, headers: HeaderMap) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match agent(&st, &headers, p, &id).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let conv = match creds(&st.store, p) {
        Ok(c) => vendors::fetch(&st.store, &c, &id).await.map(|c| conv_json(&c)).map_err(|e| json!(e)),
        Err(e) => Err(json!(e)),
    };
    let base = st.config.public_url.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        Ok(json!({
            "provider": p.id(), "name": p.name(), "noun": p.noun(),
            "ticket": conv.as_ref().ok(), "ticket_error": conv.as_ref().err(),
            "linked": linked_issues(c, &base, &user, p, &id)?,
            "form": form_choices(c, &user, p)?,
        }))
    });
    match out {
        Ok(v) => AxumJson(v).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct SearchQ {
    #[serde(default)]
    q: String,
}

async fn search(State(st): State<CompatState>, Path(p): Path<String>, headers: HeaderMap, Query(q): Query<SearchQ>) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match sidebar_or_member(&st, &headers, p) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let base = st.config.public_url.clone();
    let res = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        if q.q.trim().is_empty() {
            return Ok(vec![]);
        }
        let access = crate::access::Access::for_user(c, &user)?;
        let found = crate::search::find(c, &access, q.q.trim(), "issues.archived_at IS NULL", &[], crate::search::Options { comments: false })?;
        Ok(found.into_iter().take(20).map(|(row, _)| issue_summary(c, &base, &row)).collect())
    });
    match res {
        Ok(v) => AxumJson(json!({ "issues": v })).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(crate) struct CreateBody {
    pub(crate) team_id: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) priority: Option<i64>,
    pub(crate) assignee_id: Option<String>,
    pub(crate) label_ids: Option<Vec<String>>,
    pub(crate) state_id: Option<String>,
    pub(crate) template_id: Option<String>,
    pub(crate) include_message: bool,
    /// The quoted text for the customer request (an AI draft's summary).
    pub(crate) customer_request: Option<String>,
}

/// The issue fields a create sends, with a template's presets where the form left a field empty,
/// and a note when the template's agent was left out (it can no longer be delegated the issue).
fn issue_fields(c: &Connection, actor: &str, viewer: Option<&str>, p: Provider, b: &CreateBody, conv: &Conversation) -> Result<(Map<String, Json>, Option<String>), String> {
    let team = b.team_id.clone().filter(|t| !t.is_empty()).ok_or("pick a team")?;
    let team = crate::lookup::team(c, &team).map_err(|_| "no such team".to_string())?["id"].as_str().unwrap_or_default().to_string();
    let access = access_of(c, viewer).map_err(|e| e.to_string())?;
    if !access.sees_team(&team) {
        return Err("no such team".into());
    }
    // The assignee and labels must be ones the viewer's form offers (the canvas maps its picks
    // through the same form; the REST create sends ids, checked here).
    let form = form_choices_for(c, viewer, p).map_err(|e| e.to_string())?;
    let offered = |key: &str, id: &str| form[key].as_array().into_iter().flatten().any(|x| x["id"].as_str() == Some(id));
    if let Some(a) = b.assignee_id.as_deref().filter(|a| !a.is_empty())
        && !offered("people", a)
    {
        return Err("pick an assignee from the form's list".into());
    }
    for l in b.label_ids.iter().flatten().filter(|l| !l.is_empty()) {
        if !offered("labels", l) {
            return Err("pick labels from the form's list".into());
        }
    }
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    let mut title = b.title.clone().unwrap_or_default().trim().to_string();
    let mut description = b.description.clone().unwrap_or_default().trim().to_string();
    let mut skipped_agent = None;
    if let Some(t) = b.template_id.as_ref().filter(|t| !t.is_empty()) {
        if !settings(c, p).template_ids.contains(t) {
            return Err(format!("that template isn't offered in {}", p.name()));
        }
        let row = crate::store::read_row(c, &crate::schema::TEMPLATES, t).map_err(|e| e.to_string())?.ok_or("template does not exist")?;
        if title.is_empty() {
            title = row["title"].as_str().unwrap_or_default().to_string();
        }
        if description.is_empty() {
            description = row["body"].as_str().unwrap_or_default().to_string();
        }
        if let Some(fields) = row["fields"].as_object() {
            for (k, v) in fields {
                if crate::store::templates::PRESET_KEYS.contains(&k.as_str()) && !v.is_null() {
                    data.insert(k.clone(), v.clone());
                }
            }
        }
        // An agent uninstalled or out of reach since the template was saved is skipped, so
        // the issue is still created.
        skipped_agent = crate::agent_apps::skip_unavailable_delegate(c, actor, &mut data).map_err(|e| e.to_string())?;
        data.insert("template_id".into(), json!(t));
    }
    if title.is_empty() {
        return Err("a title is required".into());
    }
    data.insert("title".into(), json!(title.chars().take(250).collect::<String>()));
    if let Some(pr) = b.priority {
        if !(0..=4).contains(&pr) {
            return Err("priority is 0 (none) to 4 (low)".into());
        }
        data.insert("priority".into(), json!(pr));
    }
    if let Some(a) = b.assignee_id.as_ref().filter(|a| !a.is_empty()) {
        data.insert("assignee_id".into(), json!(a));
    }
    if let Some(l) = b.label_ids.as_ref().filter(|l| !l.is_empty()) {
        data.insert("label_ids".into(), json!(l));
    }
    match b.state_id.as_ref().filter(|s| !s.is_empty()) {
        Some(s) => {
            data.insert("state_id".into(), json!(s));
        }
        None if !data.contains_key("state_id") => {
            // Triage when the team uses it; otherwise the team's chosen default status, else its
            // first backlog status (as the vendors' issue forms do).
            let first_backlog = || c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = 'backlog' ORDER BY position LIMIT 1", [&team], |r| r.get::<_, String>(0)).optional();
            let chosen = || c.query_row("SELECT default_state_id FROM teams WHERE id = ?1", [&team], |r| r.get::<_, Option<String>>(0)).optional().map(Option::flatten);
            let state = match crate::store::triage::triage_state(c, &team).map_err(|e| e.to_string())? {
                Some(t) => Some(t),
                None => match chosen().map_err(|e| e.to_string())? {
                    Some(d) => Some(d),
                    None => first_backlog().map_err(|e| e.to_string())?,
                },
            };
            if let Some(s) = state {
                data.insert("state_id".into(), json!(s));
            }
        }
        None => {}
    }
    if b.include_message
        && let Some(m) = conv.first_customer_message()
    {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&quote(m));
    }
    if !description.is_empty() {
        description.push_str("\n\n");
    }
    description.push_str(&format!("From {} {} [#{}]({}).", p.name(), p.noun(), shown_number(conv), conv.url));
    data.insert("description".into(), json!(description));
    Ok((data, skipped_agent))
}

async fn create_issue(State(st): State<CompatState>, Path((p, id)): Path<(String, String)>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match agent(&st, &headers, p, &id).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<CreateBody>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    match file_issue(&st, &user, Some(&user), p, &id, &b).await {
        Ok(v) => (StatusCode::CREATED, AxumJson(v)).into_response(),
        Err((s, m)) => error(s, m),
    }
}

/// File an issue from a ticket as `actor`, within what `viewer` may see (None: a help desk agent
/// without a Tangent account, public teams only): the issue, its link, the customer request and
/// the vendor's note or link. Shared by the hosted sidebar and Intercom's inbox canvas.
pub(crate) async fn file_issue(st: &CompatState, actor: &str, viewer: Option<&str>, p: Provider, id: &str, b: &CreateBody) -> Result<Json, (StatusCode, String)> {
    // The form's required fields, before asking the vendor for anything.
    if b.team_id.as_deref().is_none_or(str::is_empty) {
        return Err((StatusCode::BAD_REQUEST, "pick a team".into()));
    }
    if b.title.as_deref().is_none_or(|t| t.trim().is_empty()) && b.template_id.as_deref().is_none_or(str::is_empty) {
        return Err((StatusCode::BAD_REQUEST, "a title is required".into()));
    }
    let creds = creds(&st.store, p).map_err(|e| (StatusCode::CONFLICT, e))?;
    let conv = vendors::fetch(&st.store, &creds, id).await.map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let (data, skipped_agent) = st.store.with_conn(|c| issue_fields(c, actor, viewer, p, b, &conv)).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let issue_id = uuid::Uuid::new_v4().to_string();
    let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.clone(), kind: "create".into(), data };
    st.store.mutate_connector(actor, p.id(), &[m]).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.message))?;
    let (attachment, _) = upsert(&st.store, actor, Some(p.id()), &link_for(p, &conv, &issue_id)).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.message))?;
    let request = customer_request(&st.store, actor, p, &conv, &issue_id, b.customer_request.as_deref());
    let base = st.config.public_url.clone();
    let summary = st.store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, &issue_id).ok().flatten().map(|r| issue_summary(c, &base, &r))).unwrap_or(Json::Null);
    // The ticket hears about it (Intercom by default) and Front lists the issue in its links.
    let s = st.store.with_conn(|c| settings(c, p));
    let mut vendor_error = None;
    if s.note_on_created {
        let who = st.store.user(actor).and_then(|u| u["name"].as_str().map(str::to_string)).unwrap_or_else(|| "Someone".into());
        let note = format!("Tangent issue {} \u{201C}{}\u{201D} was created from this {} by {who}. {}", summary["identifier"].as_str().unwrap_or_default(), summary["title"].as_str().unwrap_or_default(), p.noun(), summary["url"].as_str().unwrap_or_default());
        vendor_error = vendors::act(&st.store, &creds, &conv.id, Some(&note), false).await.err();
    }
    if let Err(e) = vendors::add_link(&st.store, &creds, &conv.id, summary["url"].as_str().unwrap_or_default()).await {
        vendor_error = Some(e);
    }
    Ok(json!({ "issue": summary, "attachment_id": attachment, "customer_request_id": request.as_ref().ok().cloned().flatten(), "customer_request_error": request.err(), "vendor_error": vendor_error, "skipped_agent": skipped_agent }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LinkBody {
    /// An issue id or identifier.
    issue: String,
    /// `none` (default), `all`, or `selected` with `message_ids`.
    import: Option<String>,
    message_ids: Vec<String>,
}

async fn link_issue(State(st): State<CompatState>, Path((p, id)): Path<(String, String)>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match agent(&st, &headers, p, &id).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(b) = serde_json::from_slice::<LinkBody>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    match link_existing(&st, &user, Some(&user), p, &id, &b.issue, b.import.as_deref().unwrap_or("none"), &b.message_ids).await {
        Ok(v) => AxumJson(v).into_response(),
        Err((s, m)) => error(s, m),
    }
}

/// Link an existing issue `viewer` can see to a ticket as `actor`, copying none, all or the chosen
/// messages into a comment. Shared by the hosted sidebar and Intercom's inbox canvas.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn link_existing(st: &CompatState, actor: &str, viewer: Option<&str>, p: Provider, id: &str, issue_ref: &str, import: &str, message_ids: &[String]) -> Result<Json, (StatusCode, String)> {
    let issue = st
        .store
        .with_conn(|c| -> Result<Json, String> {
            let row = crate::lookup::issue(c, issue_ref)?;
            let access = access_of(c, viewer).map_err(|e| e.to_string())?;
            if access.sees_row(c, "issues", &row).map_err(|e| e.to_string())? { Ok(row) } else { Err(format!("no issue matches '{issue_ref}'")) }
        })
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    match (import, message_ids.is_empty()) {
        ("none" | "all", _) | ("selected", false) => {}
        ("selected", true) => return Err((StatusCode::BAD_REQUEST, "pick the messages to copy".into())),
        _ => return Err((StatusCode::BAD_REQUEST, "import is none, all or selected".into())),
    }
    let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
    let creds = creds(&st.store, p).map_err(|e| (StatusCode::CONFLICT, e))?;
    let conv = vendors::fetch(&st.store, &creds, id).await.map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let (attachment, created) = upsert(&st.store, actor, Some(p.id()), &link_for(p, &conv, &issue_id)).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.message))?;
    let comment = match import {
        "all" => import_comment(&st.store, actor, p, &conv, &issue_id, None),
        "selected" => import_comment(&st.store, actor, p, &conv, &issue_id, Some(message_ids)),
        _ => Ok(None),
    }
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let request = customer_request(&st.store, actor, p, &conv, &issue_id, None);
    let base = st.config.public_url.clone();
    let summary = st.store.with_conn(|c| issue_summary(c, &base, &issue));
    let vendor_error = if created { vendors::add_link(&st.store, &creds, &conv.id, summary["url"].as_str().unwrap_or_default()).await.err() } else { None };
    Ok(json!({
        "issue": summary, "attachment_id": attachment, "created": created, "comment_id": comment,
        "customer_request_id": request.as_ref().ok().cloned().flatten(), "customer_request_error": request.err(), "vendor_error": vendor_error,
    }))
}

async fn unlink_issue(State(st): State<CompatState>, Path((p, id, issue)): Path<(String, String, String)>, headers: HeaderMap) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match agent(&st, &headers, p, &id).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let found: Result<Option<String>, String> = st.store.with_conn(|c| {
        let row = crate::lookup::issue(c, &issue)?;
        let access = crate::access::Access::for_user(c, &user).map_err(|e| e.to_string())?;
        if !access.sees_row(c, "issues", &row).map_err(|e| e.to_string())? {
            return Err(format!("no issue matches '{issue}'"));
        }
        c.query_row("SELECT id FROM attachments WHERE issue_id = ?1 AND source = ?2 AND external_id = ?3", params![row["id"].as_str(), p.id(), id], |r| r.get(0)).optional().map_err(|e| e.to_string())
    });
    match found {
        Ok(Some(att)) => match st.store.mutate_connector(&user, p.id(), &[mutation("attachments", &att, "delete", json!({}))]) {
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => error(StatusCode::UNPROCESSABLE_ENTITY, e.message),
        },
        Ok(None) => error(StatusCode::NOT_FOUND, format!("that issue doesn't link this {}", p.noun())),
        Err(e) => error(StatusCode::NOT_FOUND, e),
    }
}

/// How the drafting model answers.
pub const DRAFT_SYSTEM: &str = "You file issues for a software team from customer support conversations. Read the whole conversation: customer messages, support replies, notes and attachments. Find each separate underlying bug or request; one conversation may hold several. For each, write a short, specific title and a description that states the problem, the steps or context the customer gave, and what they expect, without greetings or the customer's personal details beyond what helps. Pick the team that should own it, using the team keys listed and the admin's routing notes. Use a template only when the routing notes or its name clearly fit. Also write a one or two sentence customer request: what the customer asked for, in their own terms. Answer with JSON only: {\"issues\": [{\"title\": \"…\", \"description\": \"…\", \"team\": \"KEY\", \"template\": \"name or null\", \"priority\": 0-4, \"customer_request\": \"…\"}]}";

#[derive(Deserialize, Default)]
#[serde(default)]
struct DraftBody {
    /// This agent's instructions for this conversation.
    instructions: Option<String>,
    /// The team to prefer when the model names none.
    team_id: Option<String>,
}

/// The first JSON object in a model's answer.
pub fn json_in(text: &str) -> Option<Json> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

async fn draft(State(st): State<CompatState>, Path((p, id)): Path<(String, String)>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let user = match agent(&st, &headers, p, &id).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: DraftBody = serde_json::from_slice(&body).unwrap_or_default();
    match draft_issues(&st, &user, Some(&user), p, &id, b.instructions.as_deref(), b.team_id.as_deref()).await {
        Ok(v) => AxumJson(v).into_response(),
        Err((s, m)) => error(s, m),
    }
}

/// Have the model read the whole ticket and draft one or more issues with a customer request
/// each, routed by the admin's notes and this agent's `instructions`, within the teams `viewer`
/// may see. `{drafts, session_id, ticket}`. Shared by the hosted sidebar and Intercom's canvas.
pub(crate) async fn draft_issues(st: &CompatState, actor: &str, viewer: Option<&str>, p: Provider, id: &str, instructions: Option<&str>, team_id: Option<&str>) -> Result<Json, (StatusCode, String)> {
    let s = st.store.with_conn(|c| settings(c, p));
    if !s.ai_drafting {
        return Err((StatusCode::FORBIDDEN, format!("AI drafting is off: an admin turns it on in Settings › Integrations › {}", p.name())));
    }
    let creds = creds(&st.store, p).map_err(|e| (StatusCode::CONFLICT, e))?;
    let conv = vendors::fetch(&st.store, &creds, id).await.map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let form = st.store.with_conn(|c| form_choices_for(c, viewer, p)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let teams: Vec<Json> = form["teams"].as_array().cloned().unwrap_or_default();
    let templates: Vec<Json> = form["templates"].as_array().cloned().unwrap_or_default();
    let team_lines: Vec<String> = teams.iter().map(|t| format!("- {} ({})", t["key"].as_str().unwrap_or_default(), t["name"].as_str().unwrap_or_default())).collect();
    let template_lines: Vec<String> = templates.iter().map(|t| format!("- {}", t["name"].as_str().unwrap_or_default())).collect();
    let mut prompt = format!("{} {} #{}\n\n{}\n\nTeams:\n{}\n", p.name(), p.noun(), conv.id, conv.transcript(), team_lines.join("\n"));
    if !template_lines.is_empty() {
        prompt.push_str(&format!("\nTemplates:\n{}\n", template_lines.join("\n")));
    }
    if !s.routing_notes.trim().is_empty() {
        prompt.push_str(&format!("\nAdmin routing notes:\n{}\n", s.routing_notes.trim()));
    }
    if let Some(i) = instructions.map(str::trim).filter(|i| !i.is_empty()) {
        prompt.push_str(&format!("\nInstructions from the support agent for this conversation:\n{i}\n"));
    }
    let run = crate::ai::gateway::Run { user_id: actor.to_string(), feature: "support_draft".into(), system: Some(DRAFT_SYSTEM.into()), prompt, ..Default::default() };
    let outcome = match crate::ai::gateway::start(&st.store, run).await {
        Ok(o) => o,
        Err(crate::ai::gateway::RunError::Unavailable(m)) => return Err((StatusCode::CONFLICT, m)),
        Err(e) => return Err((StatusCode::BAD_GATEWAY, format!("the model could not draft: {e:?}"))),
    };
    let Some(answer) = json_in(&outcome.text) else { return Err((StatusCode::BAD_GATEWAY, "the model did not answer with JSON".into())) };
    // The team picked in the form, if the viewer may use it; else the first team they see.
    let fallback = team_id.filter(|t| teams.iter().any(|x| x["id"].as_str() == Some(*t))).map(str::to_string).or_else(|| teams.first().and_then(|t| t["id"].as_str().map(str::to_string)));
    let drafts: Vec<Json> = answer["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .take(10)
        .filter_map(|d| {
            let title = d["title"].as_str().map(str::trim).filter(|t| !t.is_empty())?;
            let team = d["team"].as_str().and_then(|k| teams.iter().find(|t| t["key"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(k.trim()))));
            let team_id = team.and_then(|t| t["id"].as_str().map(str::to_string)).or(fallback.clone());
            let team_key = teams.iter().find(|t| t["id"].as_str() == team_id.as_deref()).map(|t| t["key"].clone());
            let template = d["template"].as_str().and_then(|n| templates.iter().find(|t| t["name"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(n.trim()))));
            Some(json!({
                "title": title.chars().take(250).collect::<String>(),
                "description": d["description"].as_str().unwrap_or_default(),
                "team_id": team_id, "team_key": team_key,
                "template_id": template.map(|t| t["id"].clone()),
                "priority": d["priority"].as_i64().filter(|p| (0..=4).contains(p)),
                "customer_request": d["customer_request"].as_str(),
            }))
        })
        .collect();
    Ok(json!({ "drafts": drafts, "session_id": outcome.session_id, "ticket": conv_json(&conv) }))
}

const APP: &str = include_str!("sidebar.html");

/// The sidebar page. Only the vendor's own sites may frame it (`frame-ancestors`), and the page
/// takes `postMessage` input only from the same origins (`ORIGINS`).
async fn app_page(State(st): State<CompatState>, Path(p): Path<String>) -> Response {
    let p = match provider(&p) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let origins = sidebar::frame_origins(&st.config, p);
    let page = APP
        .replace("{{PROVIDER}}", p.id())
        .replace("{{NAME}}", p.name())
        .replace("{{NOUN}}", p.noun())
        .replace("{{ORIGINS}}", &serde_json::to_string(&origins).unwrap_or_else(|_| "[]".into()).replace('<', "\\u003c"));
    let csp = format!(
        "default-src 'self'; script-src 'self' 'unsafe-inline' https://static.zdassets.com https://dl.frontapp.com; style-src 'self' 'unsafe-inline'; img-src * data:; frame-ancestors {}",
        origins.iter().map(|o| o.replace([';', ',', ' '], "")).collect::<Vec<_>>().join(" ")
    );
    ([("content-security-policy", csp.as_str()), ("referrer-policy", "no-referrer")], Html(page)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_differ_per_vendor() {
        let i = Settings::default_for(Provider::Intercom);
        assert!(i.reopen_on_completed && i.reopen_on_canceled && i.note_on_created && i.note_on_closed && !i.reopen_on_comment && !i.note_on_status);
        let z = Settings::default_for(Provider::Zendesk);
        assert!(!z.reopen_on_completed && !z.note_on_created && z.template_ids.is_empty());
        assert!(!Provider::Front.templates() && Provider::Zendesk.templates());
    }

    #[test]
    fn json_is_found_inside_prose() {
        assert_eq!(json_in("Here: {\"issues\": []} done").unwrap()["issues"], json!([]));
        assert!(json_in("nothing").is_none());
    }
}
