//! The event and interaction router: what Tangent does with a chat callback, for any chat
//! product (`Platform`).
//!
//! - Message action "create_issue": a form (team, title, description, priority, assignee, sync
//!   the thread); submitting it files the issue, attaches the message and, when sync is on,
//!   makes the thread a synced thread (`chat_threads`) and says so in the thread.
//! - Message action "link_issue": a form with an issue search; the message is attached to the
//!   chosen issue as a link. Nothing syncs.
//! - A reply in a synced thread becomes a comment on the issue (`notify.rs` does the other
//!   direction).
//! - A top-level message in an Asks channel becomes a triage issue in the channel's team with a
//!   synced thread, and the requester is told the identifier.
//! - Mentions of the bot: `file <title>` (optionally `file KEY <title>`), `link KEY-12`, `help`;
//!   anything else is a question for the built-in agent (`agent::ask`), answered as the linked
//!   Tangent person (their access, their personal guidance, the workspace's agent switches), in
//!   a message only they see. Slack accounts not linked to Tangent are asked to link first.
//! - The slash command `/tangent`: on its own or with `file <title>` it
//!   opens the Create issue form; `help`; `link` says how to link a message; anything else is a
//!   question, as above.
//! - Shared links to this server unfurl as previews when the workspace allows it, for public
//!   teams only (`link_preview.rs`).

use super::slack::{CLIENT_ID, SLACK_USER_ID, field};
use super::{ChatEvent, FieldKind, Form, Person, Platform, Reply};
use crate::Store;
use crate::store::Mutation;
use crate::store::external_links::{ExternalLink, upsert};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

pub struct Ctx {
    pub store: Arc<Store>,
    pub public_url: String,
}

/// Who a chat person is in Tangent: a linked person, or the connector acting for an outsider.
#[derive(Clone, Debug)]
pub struct Who {
    pub actor: String,
    /// Set when `actor` is the connector: the chat author's name, shown as "<name> via Slack".
    pub created_as: Option<Json>,
    pub linked: bool,
}

const PRIORITY_OPTIONS: [(&str, &str); 5] = [("0", "No priority"), ("1", "Urgent"), ("2", "High"), ("3", "Medium"), ("4", "Low")];

/// Do what a callback asks, Web API calls included. Products that must answer quickly (Slack:
/// 3 seconds) answer with [`answer`] first and run this in the background. A failure is told
/// to the person who asked, as a message only they see in that channel.
pub async fn handle<P: Platform>(p: &P, cx: &Ctx, event: ChatEvent) -> Reply {
    let (channel, user) = match &event {
        ChatEvent::MessageAction { channel, user, .. }
        | ChatEvent::Message { channel, user, .. }
        | ChatEvent::Mention { channel, user, .. }
        | ChatEvent::Command { channel, user, .. } => (Some(channel.clone()), Some(user.clone())),
        ChatEvent::FormSubmitted { metadata, user, .. } => (metadata["channel"].as_str().map(str::to_string), Some(user.clone())),
        _ => (None, None),
    };
    let result = match event {
        ChatEvent::MessageAction { callback, trigger, channel, ts, thread_ts, user, text } => message_action(p, cx, &callback, &trigger, &channel, &ts, thread_ts, &user, &text).await,
        ChatEvent::FormSubmitted { callback, user, values, metadata } => {
            let reply = form_submitted(p, cx, &callback, &user, &values, &metadata).await;
            if let Reply::FieldErrors(errors) = &reply {
                // The form was already closed: say what went wrong.
                let text = errors.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>().join(" ");
                report(p, channel.as_deref(), user.as_str(), &text).await;
            }
            return reply;
        }
        ChatEvent::Suggest { field, query, user } => return suggest(p, cx, &field, &query, &user).await,
        ChatEvent::Message { channel, ts, thread_ts, user, text } => message(p, cx, &channel, &ts, thread_ts.as_deref(), &user, &text).await,
        ChatEvent::Mention { channel, ts, thread_ts, user, text } => mention(p, cx, &channel, &ts, thread_ts.as_deref(), &user, &text).await,
        ChatEvent::LinksShared { channel, ts, links } => unfurl(p, cx, &channel, &ts, &links).await,
        ChatEvent::Command { channel, user, text, trigger } => command(p, cx, &channel, &trigger, &user, &text).await,
        ChatEvent::Uninstalled => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("chat event failed: {e}");
        if let Some(user) = &user {
            report(p, channel.as_deref(), user, &format!("Tangent couldn't do that: {e}")).await;
        }
    }
    Reply::Ok
}

/// A message only `user` sees in `channel`, about something that failed after the answer.
async fn report<P: Platform>(p: &P, channel: Option<&str>, user: &str, text: &str) {
    let Some(channel) = channel.filter(|c| !c.is_empty()) else { return };
    if let Err(e) = p.post_private(channel, user, text).await {
        tracing::warn!("couldn't tell the person what failed: {e}");
    }
}

/// The immediate answer to a callback, from the database alone (no Web API calls): field
/// errors on a submitted form and search options come back now; everything else is the
/// returned event, for [`handle`] to run after the answer.
pub fn answer<P: Platform>(p: &P, cx: &Ctx, event: ChatEvent) -> (Reply, Option<ChatEvent>) {
    match event {
        ChatEvent::Suggest { field, query, user } => (search(cx, &field, &query, &who_known(p, cx, &user)), None),
        ChatEvent::FormSubmitted { ref callback, ref user, ref values, .. } => {
            let errors = check_form(cx, callback, &who_known(p, cx, user), values);
            if errors.is_empty() { (Reply::Ok, Some(event)) } else { (Reply::FieldErrors(errors), None) }
        }
        other => (Reply::Ok, Some(other)),
    }
}

/// `who` without asking the chat product: a linked account (confirmed or matched by email
/// before), else an outsider.
fn who_known<P: Platform>(p: &P, cx: &Ctx, external: &str) -> Who {
    let linked: Option<String> = cx
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT cu.user_id FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = ?1 AND cu.workspace_id = ?2 AND cu.external_user_id = ?3 AND u.active = 1",
                params![p.provider(), p.workspace(), external],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    match linked {
        Some(user) => Who { actor: user, created_as: None, linked: true },
        None => Who { actor: SLACK_USER_ID.into(), created_as: None, linked: false },
    }
}

/// Field errors on a submitted form, as `who` may fill it in.
fn check_form(cx: &Ctx, callback: &str, who: &Who, values: &std::collections::HashMap<String, String>) -> Vec<(String, String)> {
    match callback {
        "create_issue" => {
            if values.get("title").map(|s| s.trim()).unwrap_or_default().is_empty() {
                return vec![("title".into(), "Give the issue a title".into())];
            }
            let team = values.get("team").cloned().unwrap_or_default();
            if !cx.store.with_conn(|c| teams_for(c, who)).iter().any(|(id, _, _)| *id == team) {
                return vec![("team".into(), "Pick a team you can file into".into())];
            }
            if let Some(a) = values.get("assignee").filter(|v| v.as_str() != "none" && !v.is_empty())
                && !(who.linked && cx.store.with_conn(|c| team_people(c, &team)).iter().any(|(id, _)| id == a))
            {
                return vec![("assignee".into(), "Pick someone in the chosen team, or leave it unassigned".into())];
            }
            if cx.store.with_conn(|c| super::extras::picked_template(c, &team, values.get("template"))).is_err() {
                return vec![("template".into(), "Pick a template offered for the chosen team".into())];
            }
            vec![]
        }
        "link_issue" => {
            let picked = values.get("issue").cloned().unwrap_or_default();
            let found = cx.store.with_conn(|c| crate::lookup::issue(c, &picked).ok());
            if found.filter(|i| sees_issue(cx, who, i["id"].as_str().unwrap_or_default())).is_none() {
                return vec![("issue".into(), "Pick an issue you can see".into())];
            }
            vec![]
        }
        _ => vec![],
    }
}

// ---- people -------------------------------------------------------------------------------------

/// The Tangent person behind a chat account: a linked account, else a person whose email the
/// chat product reports (remembered as an unconfirmed link), else the connector.
pub async fn who<P: Platform>(p: &P, cx: &Ctx, external: &str) -> (Who, Option<Person>) {
    let linked: Option<String> = cx
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT cu.user_id FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = ?1 AND cu.workspace_id = ?2 AND cu.external_user_id = ?3 AND u.active = 1",
                params![p.provider(), p.workspace(), external],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    if let Some(user) = linked {
        return (Who { actor: user, created_as: None, linked: true }, None);
    }
    let person = p.person(external).await;
    if let Some(email) = person.as_ref().and_then(|x| x.email.clone()) {
        let found: Option<String> = cx
            .store
            .with_conn(|c| c.query_row("SELECT id FROM users WHERE lower(email) = lower(?1) AND kind = 'person' AND active = 1", [&email], |r| r.get(0)).optional())
            .ok()
            .flatten();
        if let Some(user) = found {
            let now = crate::time::format_ts(cx.store.now_ms());
            let _ = cx.store.with_conn(|c| {
                c.execute(
                    "INSERT OR IGNORE INTO chat_users (provider, workspace_id, external_user_id, user_id, confirmed, dm, created_at) VALUES (?1, ?2, ?3, ?4, 0, 0, ?5)",
                    params![p.provider(), p.workspace(), external, user, now],
                )
            });
            return (Who { actor: user, created_as: None, linked: true }, person);
        }
    }
    let name = person.as_ref().map(|x| x.name.clone()).unwrap_or_else(|| "Someone".into());
    let mut created_as = json!({ "name": name });
    if let Some(icon) = person.as_ref().and_then(|x| x.avatar.clone()) {
        created_as["icon_url"] = json!(icon);
    }
    (Who { actor: SLACK_USER_ID.into(), created_as: Some(created_as), linked: false }, person)
}

fn ensure_connector(store: &Store) -> anyhow::Result<()> {
    store.ensure_system_user(SLACK_USER_ID, "Slack", "#4A154B").map(|_| ())
}

/// Teams `who` may file into: theirs, or every public team for an outsider.
fn teams_for(c: &Connection, who: &Who) -> Vec<(String, String, String)> {
    let access = if who.linked { crate::access::Access::for_user(c, &who.actor) } else { crate::access::Access::outsider(c) };
    let Ok(access) = access else { return vec![] };
    let Ok(mut stmt) = c.prepare("SELECT id, key, name FROM teams WHERE archived_at IS NULL ORDER BY name").or_else(|_| c.prepare("SELECT id, key, name FROM teams ORDER BY name")) else { return vec![] };
    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .map(|it| it.filter_map(Result::ok).filter(|(id, _, _)| access.sees_team(id)).collect())
        .unwrap_or_default()
}

/// Active people in `team`, by name (at most 99, Slack's option limit with "Unassigned").
fn team_people(c: &Connection, team: &str) -> Vec<(String, String)> {
    c.prepare(
        "SELECT u.id, u.name FROM users u JOIN team_members m ON m.user_id = u.id WHERE m.team_id = ?1 AND u.kind = 'person' AND u.active = 1 ORDER BY u.name LIMIT 99",
    )
    .and_then(|mut s| s.query_map([team], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
    .unwrap_or_default()
}

fn issue_url(cx: &Ctx, ident: &str) -> String {
    format!("{}/issue/{ident}", cx.public_url.trim_end_matches('/'))
}

/// `https://slack.com/archives/C…/p…`, which Slack redirects to the message, when the product
/// gave no permalink.
fn fallback_permalink(channel: &str, ts: &str) -> String {
    format!("https://slack.com/archives/{channel}/p{}", ts.replace('.', ""))
}

// ---- filing and linking -------------------------------------------------------------------------

/// A chat message an issue is filed from or linked to.
pub struct Origin<'a> {
    pub channel: &'a str,
    /// The thread root.
    pub thread_ts: &'a str,
    pub ts: &'a str,
    pub permalink: String,
    pub author: Option<String>,
    /// The channel's name, when known: links read "#support · Slack message".
    pub channel_name: Option<String>,
}

pub(super) enum Feedback<'a> {
    Message,
    Ask { starter: Option<&'a Person>, text: &'a str, private: bool },
}

/// A Slack customer selection takes priority over the channel and sender.
/// A repeat link should not duplicate demand. A switch never removes old requests.
pub(super) async fn record_feedback<P: Platform>(
    p: &P, cx: &Ctx, origin: &Origin<'_>, issue: &str, selected: Option<&str>,
    feedback: Feedback<'_>,
) {
    if p.provider() != "slack" || selected == Some("none") { return; }
    let (source, ts, starter, private) = match feedback {
        Feedback::Message => ("slack", origin.ts, None, false),
        Feedback::Ask { starter, text, private } => ("slack_asks", origin.thread_ts, starter.map(|p| (p, text)), private),
    };
    if private && selected.is_none() { return; }
    let allowed = |s: &crate::customers::Settings| s.enabled && (selected.is_some() || s.automatic(source));
    if !cx.store.with_conn(|c| crate::customers::settings(c).is_ok_and(|s| allowed(&s))) { return; }
    let message = if !private && starter.is_none() { p.feedback_message(origin.channel, ts).await } else { None };
    let original = starter.or_else(|| message.as_ref().map(|(person, body)| (person, body.as_str())));
    let name = original.map(|(person, _)| person.name.as_str());
    let email = original.and_then(|(person, _)| person.email.as_deref());
    let quote = original.map(|(_, body)| body).unwrap_or_default();
    let result = cx.store.mutate_computed(SLACK_USER_ID, Some(CLIENT_ID), |c| {
        let config = crate::customers::settings(c)?;
        if !allowed(&config) || c.query_row(
            "SELECT EXISTS(SELECT 1 FROM customer_requests WHERE issue_id = ?1 AND (source_url = ?2 OR ?3))",
            params![issue, origin.permalink, source == "slack_asks"], |r| r.get::<_,bool>(0),
        )? {
            return Ok(vec![]);
        }
        let mut batch = vec![];
        let mut customer = selected.map(str::to_owned);
        if customer.is_none() {
            customer = c.query_row(
                "SELECT o.customer_id FROM slack_ask_channel_options o JOIN intake_channels i ON i.id=o.channel_id
                 JOIN customers cust ON cust.id=o.customer_id WHERE i.kind='slack' AND i.external_ref=?1
                 AND (o.workspace_id IS NULL OR o.workspace_id=?2) LIMIT 1",
                params![origin.channel,p.workspace()], |r| r.get(0),
            ).optional()?;
        }
        if customer.is_none() && let Some(e) = email {
            customer = crate::customers::plan_domain(c, &config, e, &mut batch)?;
        }
        if let Some(id) = customer {
            batch.push(crate::customers::issue_request(&id, issue, quote, name, email, Some(&origin.permalink)));
        }
        Ok(batch)
    });
    if let Err(e) = result {
        tracing::warn!("could not record Slack customer feedback: {}", e.message);
    }
}

pub struct NewIssue {
    pub team_id: String,
    pub title: String,
    pub description: String,
    pub priority: Option<i64>,
    pub assignee: Option<String>,
    pub state_id: Option<String>,
}

pub(crate) fn set_created_as(store: &Store, entity: &'static crate::schema::Entity, id: &str, value: &Json) -> anyhow::Result<()> {
    set_created_as_by(store, SLACK_USER_ID, entity, id, value)
}

/// `set_created_as`, written by another connector's system user (`actor`).
pub(crate) fn set_created_as_by(store: &Store, actor: &str, entity: &'static crate::schema::Entity, id: &str, value: &Json) -> anyhow::Result<()> {
    store.write_internal(actor, |tx, ctx| {
        tx.execute(&format!("UPDATE {} SET created_as = ?1 WHERE id = ?2", entity.name), params![value.to_string(), id])?;
        crate::store::record(tx, ctx, entity, id, None)
    })
}

/// File an issue as `who`, attach the message, and sync the thread when `synced`.
pub fn file_issue(store: &Store, cx: &Ctx, provider: &str, workspace: &str, who: &Who, new: &NewIssue, origin: &Origin<'_>, synced: bool) -> anyhow::Result<(String, String)> {
    let (id, ident) = create_issue(store, who, new)?;
    attach_origin_as(store, provider, workspace, who, &id, origin, synced)?;
    let _ = cx;
    Ok((id, ident))
}

/// File `new` for `who`, with nothing attached yet: (id, identifier).
fn create_issue(store: &Store, who: &Who, new: &NewIssue) -> anyhow::Result<(String, String)> {
    create_issue_from(store, who, new, None, None)
}

/// `create_issue` from an issue template (its properties and sub-issues; its description when
/// none was written) and in a project (INT-04's channel clue), when given.
fn create_issue_from(store: &Store, who: &Who, new: &NewIssue, template: Option<&str>, project: Option<&str>) -> anyhow::Result<(String, String)> {
    ensure_connector(store)?;
    let id = uuid::Uuid::new_v4().to_string();
    let mut data = Map::new();
    data.insert("team_id".into(), json!(new.team_id));
    data.insert("title".into(), json!(new.title));
    if !new.description.trim().is_empty() {
        data.insert("description".into(), json!(new.description));
    }
    if let Some(p) = new.priority {
        data.insert("priority".into(), json!(p));
    }
    if let Some(a) = &new.assignee {
        data.insert("assignee_id".into(), json!(a));
    }
    if let Some(s) = &new.state_id {
        data.insert("state_id".into(), json!(s));
    }
    if let Some(p) = project {
        data.insert("project_id".into(), json!(p));
    }
    let mut subs = vec![];
    if let Some(t) = template {
        let body: Option<String> = store.with_conn(|c| c.query_row("SELECT body FROM templates WHERE id = ?1", [t], |r| r.get(0)).optional())?.flatten();
        if new.description.trim().is_empty()
            && let Some(b) = body.filter(|b| !b.trim().is_empty())
        {
            data.insert("description".into(), json!(b));
        }
        let applied = store.with_conn(|c| crate::intake_addresses::apply_template(c, &who.actor, t, &mut data))?;
        // What the form said wins over the template's presets.
        if let Some(p) = new.priority {
            data.insert("priority".into(), json!(p));
        }
        if let Some(a) = &new.assignee {
            data.insert("assignee_id".into(), json!(a));
        }
        subs = applied.subs;
    }
    let mut muts = vec![Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data }];
    for mut sub in subs {
        sub.insert("parent_id".into(), json!(id));
        muts.push(Mutation { mutation_id: None, entity: "issues".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: sub });
    }
    store.mutate_connector(&who.actor, CLIENT_ID, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    if let Some(ca) = &who.created_as {
        set_created_as(store, &crate::schema::ISSUES, &id, ca)?;
    }
    let ident = store.with_conn(|c| -> rusqlite::Result<String> {
        let row = crate::store::read_row(c, &crate::schema::ISSUES, &id)?.unwrap_or(Json::Null);
        Ok(crate::lookup::identifier(c, &row))
    })?;
    Ok((id, ident))
}

/// Attach the message an issue came from, and with `synced` make its thread a synced thread.
fn attach_origin_as(store: &Store, provider: &str, workspace: &str, who: &Who, id: &str, origin: &Origin<'_>, synced: bool) -> anyhow::Result<()> {
    attach_origin(store, provider, workspace, &who.actor, id, origin, synced)
}

/// `attach_origin_as` for an actor id (Asks in Slack attach as the connector).
pub(crate) fn attach_origin(store: &Store, provider: &str, workspace: &str, actor: &str, id: &str, origin: &Origin<'_>, synced: bool) -> anyhow::Result<()> {
    attach(store, provider, actor, id, origin, synced)?;
    if synced {
        let state: Option<String> = store.with_conn(|c| c.query_row("SELECT state_id FROM issues WHERE id = ?1", [id], |r| r.get(0)).optional())?.flatten();
        let now = crate::time::format_ts(store.now_ms());
        store.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO chat_threads (id, provider, workspace_id, issue_id, channel, thread_ts, synced, permalink, last_state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)",
                params![uuid::Uuid::new_v4().to_string(), provider, workspace, id, origin.channel, origin.thread_ts, origin.permalink, state, now],
            )
        })?;
    }
    Ok(())
}

/// Attach a chat message to an issue as a link (source `slack`, one per message per issue).
pub fn attach(store: &Store, provider: &str, actor: &str, issue: &str, origin: &Origin<'_>, synced: bool) -> anyhow::Result<()> {
    let link = ExternalLink {
        issue_id: issue.into(),
        source: provider.into(),
        external_id: format!("{}/{}", origin.channel, origin.ts),
        url: origin.permalink.clone(),
        title: Some(match &origin.author {
            Some(a) => format!("Slack message from {a}"),
            None => "Slack message".into(),
        }),
        subtitle: Some(if synced { "Synced thread".into() } else { "Slack message".into() }),
        metadata: Some({
            let mut m = json!({ "channel": origin.channel, "ts": origin.ts, "thread_ts": origin.thread_ts, "synced": synced });
            if let Some(n) = &origin.channel_name {
                m["channel_name"] = json!(n);
            }
            m
        }),
    };
    upsert(store, actor, Some(CLIENT_ID), &link).map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}

/// Markdown links (and images) as their text: `[the VPN page](https://…)` reads "the VPN page".
pub fn plain_text(md: &str) -> String {
    let mut out = String::new();
    let mut rest = md;
    while let Some(open) = rest.find('[') {
        let Some(mid) = rest[open..].find("](").map(|m| open + m) else { break };
        let Some(close) = rest[mid + 2..].find(')').map(|c| mid + 2 + c) else { break };
        let label = &rest[open + 1..mid];
        if label.contains('[') {
            // Not a link after all (a bracket inside): keep the first bracket and go on.
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
            continue;
        }
        let before = &rest[..open];
        out.push_str(before.strip_suffix('!').unwrap_or(before));
        out.push_str(label);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// An issue title from a message: its first non-empty line, as plain text, up to 80 characters.
fn title_from(text: &str) -> String {
    let plain = plain_text(text);
    let line = plain.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Untitled request");
    let mut t: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        t.push('…');
    }
    t
}

// ---- message actions and forms --------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn message_action<P: Platform>(p: &P, cx: &Ctx, callback: &str, trigger: &str, channel: &str, ts: &str, thread_ts: Option<String>, user: &str, text: &str) -> anyhow::Result<()> {
    let metadata = json!({ "provider": p.provider(), "channel": channel, "ts": ts, "thread_ts": thread_ts.clone().unwrap_or_else(|| ts.to_string()), "author": user });
    match callback {
        "create_issue" => {
            // Open the form at once, from the database: Slack's trigger_id expires 3 seconds
            // after the click, and looking the person up in Slack (users.info) can take longer.
            let known = who_known(p, cx, user);
            let body = p.to_markdown(text);
            let form = create_form(cx, &known, &body, &metadata);
            let view = p.open_form(trigger, &form).await?;
            if known.linked {
                return Ok(());
            }
            // Then the slow part: someone matched by their Slack email gets the assignee list.
            let (found, _) = who(p, cx, user).await;
            if found.linked
                && let Some(view) = view
            {
                // The form may be closed or submitted by now: nothing to tell the person.
                if let Err(e) = p.update_form(&view, &create_form(cx, &found, &body, &metadata)).await {
                    tracing::debug!("couldn't add the assignee list to the open form: {e}");
                }
            }
            Ok(())
        }
        "link_issue" => {
            let form = Form {
                callback: "link_issue".into(),
                title: "Link to issue".into(),
                submit: "Link".into(),
                metadata,
                fields: vec![field("issue", "Issue", FieldKind::Search { placeholder: "Search by title or identifier".into() }, false)],
            };
            p.open_form(trigger, &form).await.map(|_| ())
        }
        _ => Ok(()),
    }
}

/// The "Create issue" form as `who` may fill it in.
fn create_form(cx: &Ctx, who: &Who, body: &str, metadata: &Json) -> Form {
    let values = std::collections::HashMap::from([("title".to_string(), title_from(body)), ("description".to_string(), body.to_string())]);
    create_form_with(cx, who, &values, metadata)
}

/// The "Create issue" form with what was filled in so far (`values` by field id): the team
/// picked (else the first `who` may file into), its people and its templates (INT-08).
fn create_form_with(cx: &Ctx, who: &Who, values: &std::collections::HashMap<String, String>, metadata: &Json) -> Form {
    let v = |k: &str| values.get(k).cloned().unwrap_or_default();
    let (teams, team, people, template) = cx.store.with_conn(|c| {
        let teams = teams_for(c, who);
        let team = teams.iter().find(|(id, _, _)| Some(id) == values.get("team")).or(teams.first()).map(|t| t.0.clone());
        // Names go only to a Slack person linked to someone in Tangent, and only the members of
        // the team the form is on (a team they can see). Outsiders get no assignee list.
        let people = match (who.linked, &team) {
            (true, Some(team)) => team_people(c, team),
            _ => vec![],
        };
        let template = super::extras::template_field(c, team.as_deref(), values.get("template").map(String::as_str));
        (teams, team, people, template)
    });
    let mut fields = vec![field("team", "Team", FieldKind::Select { initial: team, options: teams.into_iter().map(|(id, key, name)| (id, format!("{name} ({key})"))).collect() }, false)];
    fields.extend(template);
    fields.push(field("title", "Title", FieldKind::Text { initial: v("title"), multiline: false }, false));
    fields.push(field("description", "Description", FieldKind::Text { initial: v("description"), multiline: true }, true));
    let priority = values.get("priority").filter(|p| PRIORITY_OPTIONS.iter().any(|(v, _)| v == p)).cloned().unwrap_or_else(|| "0".into());
    fields.push(field("priority", "Priority", FieldKind::Select { options: PRIORITY_OPTIONS.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect(), initial: Some(priority) }, true));
    if who.linked {
        let mut assignees = vec![("none".to_string(), "Unassigned".to_string())];
        assignees.extend(people);
        let initial = values.get("assignee").filter(|a| assignees.iter().any(|(id, _)| id == *a)).cloned().unwrap_or_else(|| "none".into());
        fields.push(field("assignee", "Assignee", FieldKind::Select { options: assignees, initial: Some(initial) }, true));
    }
    // `/tangent` files without a thread: no sync there (INT-21).
    if metadata["ts"].as_str().is_some_and(|t| !t.is_empty()) {
        if metadata["provider"] == "slack" && who.linked {
            let customers = cx.store.with_conn(|c| {
                if crate::customers::is_guest(c, &who.actor).unwrap_or(true) { vec![] } else { super::asks::customers_list(c) }
            });
            if !customers.is_empty() {
                let mut options = vec![("auto".to_owned(), "Automatic".to_owned()), ("none".to_owned(), "No customer".to_owned())];
                options.extend(customers.into_iter().take(98));
                let initial = values.get("customer").cloned().unwrap_or_else(|| "auto".into());
                fields.push(field("customer", "Customer", FieldKind::Select { options, initial: Some(initial) }, true));
            }
        }
        let checked = values.get("sync").is_none_or(|s| s == "yes");
        fields.push(field("sync", "Thread", FieldKind::Checkbox { label: "Sync comments with this thread".into(), checked }, true));
    }
    Form { callback: "create_issue".into(), title: "Create issue".into(), submit: "Create".into(), metadata: metadata.clone(), fields }
}

/// The open Create issue form again after the team changed: its people and templates follow.
pub fn refreshed_create_form<P: Platform>(p: &P, cx: &Ctx, user: &str, values: &std::collections::HashMap<String, String>, metadata: &Json) -> Form {
    create_form_with(cx, &who_known(p, cx, user), values, metadata)
}

/// Where a message is: its permalink, and the channel's name when known.
async fn origin_of<P: Platform>(p: &P, channel: &str, ts: &str) -> (String, Option<String>) {
    let permalink = p.permalink(channel, ts).await.unwrap_or_else(|| fallback_permalink(channel, ts));
    (permalink, p.channel_name(channel).await)
}

async fn form_submitted<P: Platform>(p: &P, cx: &Ctx, callback: &str, user: &str, values: &std::collections::HashMap<String, String>, meta: &Json) -> Reply {
    let channel = meta["channel"].as_str().unwrap_or_default().to_string();
    let ts = meta["ts"].as_str().unwrap_or_default().to_string();
    let thread_ts = meta["thread_ts"].as_str().unwrap_or(&ts).to_string();
    let author_id = meta["author"].as_str().unwrap_or(user).to_string();
    let (who, _) = who(p, cx, user).await;
    match callback {
        "create_issue" => {
            let title = values.get("title").map(|s| s.trim().to_string()).unwrap_or_default();
            if title.is_empty() {
                return Reply::FieldErrors(vec![("title".into(), "Give the issue a title".into())]);
            }
            let team = values.get("team").cloned().unwrap_or_default();
            let allowed = cx.store.with_conn(|c| teams_for(c, &who)).iter().any(|(id, _, _)| *id == team);
            if !allowed {
                return Reply::FieldErrors(vec![("team".into(), "Pick a team you can file into".into())]);
            }
            // Only a linked person assigns, and only to a member of the chosen team.
            let assignee = values.get("assignee").filter(|v| v.as_str() != "none" && !v.is_empty()).cloned();
            if let Some(a) = &assignee
                && !(who.linked && cx.store.with_conn(|c| team_people(c, &team)).iter().any(|(id, _)| id == a))
            {
                return Reply::FieldErrors(vec![("assignee".into(), "Pick someone in the chosen team, or leave it unassigned".into())]);
            }
            let author = p.person(&author_id).await.map(|x| x.name);
            let (permalink, channel_name) = origin_of(p, &channel, &ts).await;
            let new = NewIssue {
                team_id: team,
                title,
                description: values.get("description").cloned().unwrap_or_default(),
                priority: values.get("priority").and_then(|v| v.parse().ok()).filter(|v: &i64| *v > 0),
                assignee,
                state_id: None,
            };
            let synced = values.get("sync").is_some_and(|v| v == "yes");
            let template = match cx.store.with_conn(|c| super::extras::picked_template(c, &new.team_id, values.get("template"))) {
                Ok(t) => t,
                Err(()) => return Reply::FieldErrors(vec![("template".into(), "Pick a template offered for the chosen team".into())]),
            };
            if ts.is_empty() {
                // From `/tangent` (INT-21): the lightweight way. There is no message and no
                // thread to sync; the issue is confirmed only to the person who typed it.
                let (_, ident) = match create_issue_from(&cx.store, &who, &new, template.as_deref(), None) {
                    Ok(x) => x,
                    Err(e) => return Reply::FieldErrors(vec![("title".into(), format!("Couldn't create the issue: {e}"))]),
                };
                let link = p.link(&issue_url(cx, &ident), &format!("{ident} {}", new.title));
                if let Err(e) = p.post_private(&channel, user, &format!("Created {link}.")).await {
                    tracing::warn!("couldn't confirm the new issue: {e}");
                }
                return Reply::Ok;
            }
            let origin = Origin { channel: &channel, thread_ts: &thread_ts, ts: &ts, permalink, author, channel_name };
            let filed = create_issue_from(&cx.store, &who, &new, template.as_deref(), None).and_then(|(id, ident)| attach_origin_as(&cx.store, p.provider(), p.workspace(), &who, &id, &origin, synced).map(|_| (id, ident)));
            match filed {
                Ok((id, ident)) => {
                    let selected = values.get("customer").map(String::as_str).filter(|s| *s != "auto" && !s.is_empty())
                        .filter(|_| who.linked && cx.store.with_conn(|c| !crate::customers::is_guest(c, &who.actor).unwrap_or(true)));
                    record_feedback(p, cx, &origin, &id, selected, Feedback::Message).await;
                    let link = p.link(&issue_url(cx, &ident), &format!("{ident} {}", new.title));
                    let text = if synced {
                        format!("<@{user}> filed {link}. Replies in this thread and comments on the issue stay in sync.")
                    } else {
                        format!("<@{user}> filed {link}.")
                    };
                    if let Err(e) = p.post(&channel, Some(&thread_ts), &text, None).await {
                        tracing::warn!("couldn't post the new issue to the thread: {e}");
                    }
                    Reply::Ok
                }
                Err(e) => Reply::FieldErrors(vec![("title".into(), format!("Couldn't create the issue: {e}"))]),
            }
        }
        "link_issue" => {
            let picked = values.get("issue").cloned().unwrap_or_default();
            let found = cx.store.with_conn(|c| crate::lookup::issue(c, &picked).ok());
            let Some(issue) = found.filter(|i| sees_issue(cx, &who, i["id"].as_str().unwrap_or_default())) else {
                return Reply::FieldErrors(vec![("issue".into(), "Pick an issue you can see".into())]);
            };
            let id = issue["id"].as_str().unwrap_or_default().to_string();
            let ident = cx.store.with_conn(|c| crate::lookup::identifier(c, &issue));
            let author = p.person(&author_id).await.map(|x| x.name);
            let (permalink, channel_name) = origin_of(p, &channel, &ts).await;
            let origin = Origin { channel: &channel, thread_ts: &thread_ts, ts: &ts, permalink, author, channel_name };
            if let Err(e) = ensure_connector(&cx.store).and_then(|_| attach(&cx.store, p.provider(), &who.actor, &id, &origin, false)) {
                return Reply::FieldErrors(vec![("issue".into(), format!("Couldn't link the message: {e}"))]);
            }
            let link = p.link(&issue_url(cx, &ident), &format!("{ident} {}", issue["title"].as_str().unwrap_or_default()));
            record_feedback(p, cx, &origin, &id, None, Feedback::Message).await;
            let _ = p.post_private(&channel, user, &format!("Linked this message to {link}.")).await;
            Reply::Ok
        }
        _ => Reply::Ok,
    }
}

fn sees_issue(cx: &Ctx, who: &Who, issue: &str) -> bool {
    cx.store.with_conn(|c| {
        if who.linked {
            crate::access::user_sees_issue(c, &who.actor, issue).unwrap_or(false)
        } else {
            let Ok(a) = crate::access::Access::outsider(c) else { return false };
            crate::targets::target_scope(c, &crate::targets::Target::Issue(issue.into())).map(|s| a.sees(&s)).unwrap_or(false)
        }
    })
}

async fn suggest<P: Platform>(p: &P, cx: &Ctx, field: &str, query: &str, user: &str) -> Reply {
    if field != "issue" {
        return Reply::Options(vec![]);
    }
    let (who, _) = who(p, cx, user).await;
    search(cx, field, query, &who)
}

/// Issues `who` can see matching `query`, for a search field.
fn search(cx: &Ctx, field: &str, query: &str, who: &Who) -> Reply {
    if field != "issue" {
        return Reply::Options(vec![]);
    }
    let found = cx.store.with_conn(|c| -> Vec<(String, String)> {
        let access = if who.linked { crate::access::Access::for_user(c, &who.actor) } else { crate::access::Access::outsider(c) };
        let Ok(access) = access else { return vec![] };
        crate::search::find(c, &access, query, "trashed_at IS NULL", &[], crate::search::Options { comments: false })
            .unwrap_or_default()
            .into_iter()
            .take(20)
            .map(|(row, _)| (row["id"].as_str().unwrap_or_default().to_string(), format!("{} {}", crate::lookup::identifier(c, &row), row["title"].as_str().unwrap_or_default())))
            .map(|(v, l)| (v, l.chars().take(75).collect()))
            .collect()
    });
    Reply::Options(found)
}

// ---- messages ------------------------------------------------------------------------------------

/// A reply in a synced thread becomes a comment; a new message in an Asks channel, a request.
async fn message<P: Platform>(p: &P, cx: &Ctx, channel: &str, ts: &str, thread_ts: Option<&str>, user: &str, text: &str) -> anyhow::Result<()> {
    // Typed issue identifiers get a link in the thread (extras.rs, INT-20).
    if let Err(e) = super::extras::autolink(p, cx, channel, ts, thread_ts, text).await {
        tracing::warn!("couldn't reply with issue links: {e}");
    }
    match thread_ts {
        Some(root) if root != ts => sync_reply(p, cx, channel, ts, root, user, text).await,
        _ => ask(p, cx, channel, ts, user, text).await,
    }
}

async fn sync_reply<P: Platform>(p: &P, cx: &Ctx, channel: &str, ts: &str, root: &str, user: &str, text: &str) -> anyhow::Result<()> {
    let issues: Vec<String> = cx.store.with_conn(|c| -> rusqlite::Result<Vec<String>> {
        c.prepare("SELECT issue_id FROM chat_threads WHERE provider = ?1 AND workspace_id = ?4 AND channel = ?2 AND thread_ts = ?3 AND synced = 1")?
            .query_map(params![p.provider(), channel, root, p.workspace()], |r| r.get(0))?
            .collect()
    })?;
    if issues.is_empty() || text.trim().is_empty() {
        return Ok(());
    }
    let (who, _) = who(p, cx, user).await;
    ensure_connector(&cx.store)?;
    let body = p.to_markdown(text);
    for issue in issues {
        let comment = uuid::Uuid::new_v4().to_string();
        // Claim the message first, so the poster never sends this comment back to the thread.
        let fresh = cx
            .store
            .with_conn(|c| c.execute("INSERT OR IGNORE INTO chat_messages (provider, channel, ts, comment_id) VALUES (?1, ?2, ?3, ?4)", params![p.provider(), channel, ts, comment]))?;
        if fresh == 0 {
            continue; // already mirrored
        }
        let m = Mutation { mutation_id: None, entity: "comments".into(), id: comment.clone(), kind: "create".into(), data: json!({ "issue_id": issue, "body": body }).as_object().cloned().unwrap_or_default() };
        if let Err(e) = cx.store.mutate_connector(&who.actor, CLIENT_ID, &[m]) {
            let _ = cx.store.with_conn(|c| c.execute("DELETE FROM chat_messages WHERE provider = ?1 AND channel = ?2 AND ts = ?3", params![p.provider(), channel, ts]));
            anyhow::bail!(e.message);
        }
        if let Some(ca) = &who.created_as {
            set_created_as(&cx.store, &crate::schema::COMMENTS, &comment, ca)?;
        }
        break; // one message is one comment (a thread syncs with one issue at a time in practice)
    }
    Ok(())
}

async fn ask<P: Platform>(p: &P, cx: &Ctx, channel: &str, ts: &str, user: &str, text: &str) -> anyhow::Result<()> {
    let team: Option<String> = cx
        .store
        .with_conn(|c| c.query_row("SELECT team_id FROM chat_asks WHERE provider = ?1 AND channel_id = ?2 AND workspace_id = ?3", params![p.provider(), channel, p.workspace()], |r| r.get(0)).optional())?;
    let Some(team) = team else { return Ok(()) };
    if text.trim().is_empty() {
        return Ok(());
    }
    let (who, person) = who(p, cx, user).await;
    let body = p.to_markdown(text);
    let state = cx.store.with_conn(|c| crate::store::triage::triage_state(c, &team).ok().flatten());
    let new = NewIssue { team_id: team, title: title_from(&body), description: body, priority: None, assignee: None, state_id: state };
    let starter = match person {
        Some(x) => Some(x),
        None => p.person(user).await,
    };
    let author = starter.as_ref().map(|p| p.name.clone());
    let (permalink, channel_name) = origin_of(p, channel, ts).await;
    let origin = Origin { channel, thread_ts: ts, ts, permalink, author, channel_name };
    let (id, ident) = file_issue(&cx.store, cx, p.provider(), p.workspace(), &who, &new, &origin, true)?;
    record_feedback(p, cx, &origin, &id, None, Feedback::Ask { starter: starter.as_ref(), text: &new.description, private: false }).await;
    let link = p.link(&issue_url(cx, &ident), &ident);
    p.post(channel, Some(ts), &format!("Thanks <@{user}>, your request is {link}. The team will pick it up from triage; replies here reach them, and you'll hear back in this thread."), None).await?;
    Ok(())
}

// ---- the bot --------------------------------------------------------------------------------------

/// What the bot says when asked for help.
pub const HELP: &str = "Mention me with:\n• `file` and a title to file an issue from this conversation (start the title with a team key, such as `file TNG Printer jams`, to pick the team)\n• `link` and an issue, such as `link TNG-12`, to attach this thread to it\n• anything else to ask a question about your workspace\nOr type `/tangent` to file an issue, or `/tangent` and a question.";
/// What `/tangent help` answers.
pub const COMMAND_HELP: &str = "• `/tangent` (or `/tangent file` and a title) opens the Create issue form; only you see the confirmation\n• `/tangent` and a question asks about your workspace; only you see the answer\n• To link a conversation to an issue, use More actions › Link to issue on a message, or mention me with `link TNG-12` in its thread";
/// What the bot tells someone whose Slack account isn't linked to a Tangent person (INT-03).
pub const LINK_FIRST: &str = "To ask me about your workspace, link your Slack account to Tangent first: in Tangent, open Settings › Integrations › Slack and connect your account. I answer with what you can see in Tangent.";
/// What the bot says to a question when an admin turned off "Enable the agent in Slack" (AUTO-22).
pub const AGENT_OFF: &str = "The Tangent agent is turned off in this Slack workspace, so I can't answer questions here. An admin can turn it on in Tangent: Settings › Integrations › Slack. You can still file an issue with `file` and a title, or with `/tangent`.";
/// Standing instructions for answers that go to Slack.
const SLACK_GUIDANCE: &str = "You are answering in Slack. Keep it short. Use only bold, italics, lists and links from Markdown; no tables or headings.";

/// The Tangent person a Slack account is linked to, by the person themselves (a confirmed link:
/// they connected it in Tangent, or installed the app). A match by email alone is not enough to
/// let the agent act as someone.
fn linked_person<P: Platform>(p: &P, cx: &Ctx, external: &str) -> Option<String> {
    cx.store
        .with_conn(|c| {
            c.query_row(
                "SELECT cu.user_id FROM chat_users cu JOIN users u ON u.id = cu.user_id WHERE cu.provider = ?1 AND cu.workspace_id = ?2 AND cu.external_user_id = ?3 AND cu.confirmed = 1 AND u.active = 1",
                params![p.provider(), p.workspace(), external],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten()
}

/// A question for the built-in agent (INT-03 "ask", AI-13), answered as the linked person in a
/// message only they see: the answer can draw on teams others in the channel can't see.
async fn ask_agent<P: Platform>(p: &P, cx: &Ctx, channel: &str, user: &str, question: &str) -> anyhow::Result<()> {
    // "Enable the agent in Slack" (AUTO-22): switched off, questions get no agent answer.
    if !agent_on(p, cx) {
        return p.post_private(channel, user, AGENT_OFF).await;
    }
    let Some(person) = linked_person(p, cx, user) else {
        return p.post_private(channel, user, LINK_FIRST).await;
    };
    // The admins' agent guidance and what the channel says about where issues go (INT-04).
    let channel_name = p.channel_name(channel).await;
    let extra = cx.store.with_conn(|c| super::extras::agent_guidance(c, p.workspace(), channel, channel_name.as_deref()));
    let guidance = if extra.is_empty() { SLACK_GUIDANCE.to_string() } else { format!("{SLACK_GUIDANCE}\n{extra}") };
    let surface = crate::agent::code::Surface::Slack;
    let code = (p.provider() == "slack" && crate::agent::code::enabled(&cx.store, &person, surface) && p.internal_code_channel(channel).await).then_some(surface);
    let answer = match crate::agent::ask_in(&cx.store, &cx.public_url, &person, &p.to_markdown(question), Some(&guidance), code).await {
        Ok(a) => p.from_markdown(&a),
        Err(crate::agent::TurnError::Refused(_, m)) => m,
        Err(crate::agent::TurnError::Model(m)) => format!("I couldn't answer that: {m}"),
    };
    p.post_private(channel, user, &answer).await
}

/// Whether an admin left "Enable the agent in Slack" on for this Slack workspace.
fn agent_on<P: Platform>(p: &P, cx: &Ctx) -> bool {
    p.provider() != "slack" || cx.store.with_conn(|c| crate::automations::slack::gate(c, p.workspace()).agent)
}

/// `/tangent <text>`: routed to the same create, link and ask handlers.
async fn command<P: Platform>(p: &P, cx: &Ctx, channel: &str, trigger: &str, user: &str, text: &str) -> anyhow::Result<()> {
    let text = text.trim();
    let (verb, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(v, r)| (v, r.trim()));
    match verb.to_ascii_lowercase().as_str() {
        "" | "file" | "create" | "new" => {
            // No message to file from: the form starts with what was typed as the title, and
            // the issue is announced in the channel when it is filed (`form_submitted`).
            let metadata = json!({ "channel": channel, "ts": "", "thread_ts": "", "author": user });
            let mut form = create_form(cx, &who_known(p, cx, user), rest, &metadata);
            for f in &mut form.fields {
                match (f.id.as_str(), &mut f.kind) {
                    ("title", FieldKind::Text { initial, .. }) if rest.is_empty() => initial.clear(),
                    ("description", FieldKind::Text { initial, .. }) => initial.clear(),
                    _ => {}
                }
            }
            p.open_form(trigger, &form).await.map(|_| ())
        }
        "help" => p.post_private(channel, user, COMMAND_HELP).await,
        "link" => p.post_private(channel, user, "To link a conversation to an issue, use More actions › Link to issue on its message, or mention me with `link TNG-12` in its thread.").await,
        _ => ask_agent(p, cx, channel, user, text).await,
    }
}

async fn mention<P: Platform>(p: &P, cx: &Ctx, channel: &str, ts: &str, thread_ts: Option<&str>, user: &str, text: &str) -> anyhow::Result<()> {
    let root = thread_ts.unwrap_or(ts).to_string();
    let text = text.trim();
    let (verb, rest) = text.split_once(char::is_whitespace).map_or((text, ""), |(v, r)| (v, r.trim()));
    let verb = verb.to_ascii_lowercase();
    match verb.as_str() {
        "" | "help" => {
            p.post(channel, Some(&root), HELP, None).await?;
        }
        "file" | "create" | "new" => {
            let (who, person) = who(p, cx, user).await;
            let teams = cx.store.with_conn(|c| teams_for(c, &who));
            let asks_team: Option<String> = cx.store.with_conn(|c| {
                c.query_row("SELECT team_id FROM chat_asks WHERE provider = ?1 AND channel_id = ?2 AND workspace_id = ?3", params![p.provider(), channel, p.workspace()], |r| r.get(0)).optional().ok().flatten()
            });
            let (first, tail) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
            let by_key = teams.iter().find(|(_, key, _)| key.eq_ignore_ascii_case(first.trim_end_matches(':')));
            let (team, title) = match by_key {
                Some((id, _, _)) if !tail.is_empty() => (Some(id.clone()), tail.to_string()),
                _ => (asks_team.filter(|t| teams.iter().any(|(id, _, _)| id == t)).or_else(|| teams.first().map(|t| t.0.clone())), rest.to_string()),
            };
            let Some(team) = team else {
                p.post(channel, Some(&root), "There's no team I can file into for you.", None).await?;
                return Ok(());
            };
            if title.trim().is_empty() {
                p.post(channel, Some(&root), "Tell me what to call it, such as `file Printer jams`.", None).await?;
                return Ok(());
            }
            let title = p.to_markdown(&title);
            let author = match person {
                Some(x) => Some(x.name),
                None => p.person(user).await.map(|x| x.name),
            };
            let (permalink, channel_name) = origin_of(p, channel, &root).await;
            // The admins' agent guidance picks the team, status and project, as it does for the
            // agent's replies (INT-04). A team key typed before the title still wins.
            let placement = if agent_on(p, cx) {
                super::extras::guided_placement(&cx.store, &who.actor, who.linked, p.workspace(), channel, channel_name.as_deref(), &teams, &title_from(&title)).await.unwrap_or_default()
            } else {
                Default::default()
            };
            let team = match (by_key.is_some() && !tail.is_empty(), placement.team) {
                (false, Some(t)) => t,
                _ => team,
            };
            let state = placement.state.filter(|s| cx.store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM workflow_states WHERE id = ?1 AND team_id = ?2", params![s, team], |r| r.get::<_, bool>(0)).unwrap_or(false)));
            let origin = Origin { channel, thread_ts: &root, ts: &root, permalink: permalink.clone(), author, channel_name };
            let in_team = |c: &Connection, pid: &str| c.query_row("SELECT team_ids FROM projects WHERE id = ?1", [pid], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|t| t.contains(&format!("\"{team}\"")));
            // A channel that hears a project's updates files into that project (INT-04).
            let project = cx.store.with_conn(|c| placement.project.filter(|pid| in_team(c, pid)).or_else(|| super::extras::channel_project(c, p.workspace(), channel).map(|(id, _)| id).filter(|pid| in_team(c, pid))));
            let new = NewIssue { team_id: team, title: title_from(&title), description: format!("Filed from [a Slack conversation]({permalink})."), priority: None, assignee: None, state_id: state };
            let (id, ident) = create_issue_from(&cx.store, &who, &new, None, project.as_deref())?;
            attach_origin_as(&cx.store, p.provider(), p.workspace(), &who, &id, &origin, true)?;
            record_feedback(p, cx, &origin, &id, None, Feedback::Message).await;
            let link = p.link(&issue_url(cx, &ident), &format!("{ident} {}", new.title));
            p.post(channel, Some(&root), &format!("Filed {link}. Replies in this thread and comments on the issue stay in sync."), None).await?;
        }
        "link" => {
            let (who, person) = who(p, cx, user).await;
            let found = cx.store.with_conn(|c| crate::lookup::issue(c, rest.split_whitespace().next().unwrap_or_default()).ok());
            let Some(issue) = found.filter(|i| sees_issue(cx, &who, i["id"].as_str().unwrap_or_default())) else {
                p.post(channel, Some(&root), &format!("I couldn't find an issue called `{rest}` that you can see."), None).await?;
                return Ok(());
            };
            let id = issue["id"].as_str().unwrap_or_default().to_string();
            let ident = cx.store.with_conn(|c| crate::lookup::identifier(c, &issue));
            let (permalink, channel_name) = origin_of(p, channel, &root).await;
            let origin = Origin { channel, thread_ts: &root, ts: &root, permalink, author: person.map(|x| x.name), channel_name };
            ensure_connector(&cx.store)?;
            attach(&cx.store, p.provider(), &who.actor, &id, &origin, false)?;
            record_feedback(p, cx, &origin, &id, None, Feedback::Message).await;
            let link = p.link(&issue_url(cx, &ident), &format!("{ident} {}", issue["title"].as_str().unwrap_or_default()));
            p.post(channel, Some(&root), &format!("Linked this thread to {link}."), None).await?;
        }
        _ => ask_agent(p, cx, channel, user, text).await?,
    }
    Ok(())
}

// ---- unfurls --------------------------------------------------------------------------------------

async fn unfurl<P: Platform>(p: &P, cx: &Ctx, channel: &str, ts: &str, links: &[String]) -> anyhow::Result<()> {
    // Ask links follow the Asks switch (ASK-23), other links the workspace's.
    let general = p.unfurls_enabled();
    let previews: Vec<_> = cx.store.with_conn(|c| links.iter().filter(|u| super::asks::may_unfurl(c, &cx.public_url, u, general)).filter_map(|u| crate::link_preview::preview(c, &cx.public_url, &crate::link_preview::Reader::Outsider, u)).map(|mut pv| {
        // Unfurls are keyed by the exact URL Slack sent.
        if let Some(orig) = links.iter().find(|l| crate::link_preview::parse(&cx.public_url, l) == crate::link_preview::parse(&cx.public_url, &pv.url)) {
            pv.url = orig.clone();
        }
        pv
    }).collect());
    if previews.is_empty() {
        return Ok(());
    }
    p.unfurl(channel, ts, &previews).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_are_plain_text() {
        assert_eq!(super::title_from("My VPN token expired and I can't reach [the VPN page](https://wiki.example/vpn).\nMore"), "My VPN token expired and I can't reach the VPN page.");
        assert_eq!(super::plain_text("See ![shot](https://x/y.png) and [c] [d](u)"), "See shot and [c] d");
    }
}
