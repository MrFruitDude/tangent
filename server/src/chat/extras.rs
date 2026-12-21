//! Slack beyond the core connector: the workspace-wide Slack settings and what they switch on.
//!
//! - **Settings** (`chat_settings`, admins): agent guidance for the bot (INT-04), whether Slack's
//!   Workflow Builder may mention the bot (INT-05), issue-ID link replies (INT-20), a channel for
//!   every new project (INT-17), and up to ten issue templates offered in Slack's Create issue
//!   form (INT-08). `GET /api/slack` carries them as `settings`; `PATCH /api/slack/settings`
//!   changes them. The MCP address people give Slack's own assistant (INT-06) rides along.
//! - **Agent guidance** (INT-04): the admin's text, the channel's name and the project whose
//!   updates the channel receives go into the agent's channel guidance; filing with the bot's
//!   `file` verb puts the issue in that project.
//! - **Issue-ID links** (INT-20): a message that types `TNG-12` gets a reply in its thread with
//!   the issue's link, once per issue per thread per hour; only issues of public teams.
//! - **Unfurl actions** (INT-19): an issue's preview carries Assign, Comment, Subscribe and Sync
//!   thread; each acts as the Tangent person linked to the Slack account. The preview names
//!   nobody: Assign opens a form with the team's people for that linked person alone.
//! - **View subscriptions** (INT-16): a channel hears when issues enter a saved view and/or are
//!   completed or canceled in it (`chat_subscriptions.target_kind = 'view'`, membership in
//!   `chat_view_members`, seeded when the route is made). A project view's channel (INBOX-27)
//!   hears when a project enters it and when a watched property of a project in it changes (the
//!   same rules as following it in the Inbox, project_views.rs); `chat_view_projects` keeps the
//!   projects in it with their watched values as the channel last heard them.
//! - **Project channels** (INT-17): with the setting on, each new project of a public team gets a
//!   public channel that invites the project's linked members, bookmarks the project, hears its
//!   updates and is renamed with the project (`chat_project_channels`). Projects only private
//!   teams carry get none, and such a channel never carries a private team's news.

use super::slack::{CLIENT_ID, Slack};
use super::{FieldKind, Form, Platform};
use crate::Store;
use crate::store::Mutation;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

/// At most this many templates are offered in Slack (the team's default comes on top).
pub const MAX_TEMPLATES: usize = 10;
/// Issue-ID replies: one per issue per thread in this window.
pub const AUTOLINK_WINDOW_MS: i64 = 60 * 60 * 1000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_settings (
           provider TEXT NOT NULL,
           key TEXT NOT NULL,
           value TEXT NOT NULL,
           PRIMARY KEY (provider, key)
         );
         -- Issue-ID link replies already made: one per issue per thread per hour.
         CREATE TABLE IF NOT EXISTS chat_autolinks (
           provider TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           channel TEXT NOT NULL,
           thread_ts TEXT NOT NULL,
           issue_id TEXT NOT NULL,
           last_ms INTEGER NOT NULL,
           PRIMARY KEY (provider, workspace_id, channel, thread_ts, issue_id)
         );
         -- The projects in a project view a channel subscribes to, with their watched values.
         CREATE TABLE IF NOT EXISTS chat_view_projects (
           subscription_id TEXT NOT NULL,
           project_id TEXT NOT NULL,
           watched TEXT NOT NULL,
           PRIMARY KEY (subscription_id, project_id)
         );
         -- The issues in a view a channel subscribes to, as the poster last saw them.
         CREATE TABLE IF NOT EXISTS chat_view_members (
           subscription_id TEXT NOT NULL,
           issue_id TEXT NOT NULL,
           PRIMARY KEY (subscription_id, issue_id)
         );
         -- The channel made for a project, its current name and who was invited.
         CREATE TABLE IF NOT EXISTS chat_project_channels (
           provider TEXT NOT NULL,
           project_id TEXT NOT NULL,
           workspace_id TEXT NOT NULL,
           channel_id TEXT NOT NULL,
           name TEXT NOT NULL,
           project_name TEXT NOT NULL,
           invited TEXT NOT NULL DEFAULT '[]',
           created_at TEXT NOT NULL,
           PRIMARY KEY (provider, project_id)
         );",
    )
}

// ---- settings ------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub agent_guidance: String,
    pub workflow_mentions: bool,
    pub issue_id_links: bool,
    pub project_channels: bool,
    pub templates: Vec<String>,
}

fn get(c: &Connection, key: &str) -> Option<String> {
    c.query_row("SELECT value FROM chat_settings WHERE provider = 'slack' AND key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

fn put(c: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    c.execute("INSERT INTO chat_settings (provider, key, value) VALUES ('slack', ?1, ?2) ON CONFLICT(provider, key) DO UPDATE SET value = excluded.value", params![key, value]).map(|_| ())
}

pub fn settings(c: &Connection) -> Settings {
    let flag = |k: &str, default: bool| get(c, k).map(|v| v == "1").unwrap_or(default);
    Settings {
        agent_guidance: get(c, "agent_guidance").unwrap_or_default(),
        workflow_mentions: flag("workflow_mentions", false),
        issue_id_links: flag("issue_id_links", true),
        project_channels: flag("project_channels", false),
        templates: get(c, "templates").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
    }
}

/// A template Slack may offer: an issue template of the workspace or of a public team
/// (templates of private teams never reach Slack).
pub fn usable_template(c: &Connection, id: &str) -> Option<Json> {
    let row = crate::store::read_row(c, &crate::schema::TEMPLATES, id).ok().flatten()?;
    match row["team_id"].as_str() {
        None => Some(row),
        Some(team) => crate::access::Access::outsider(c).ok()?.sees_team(team).then_some(row),
    }
}

/// The settings as `GET /api/slack` shows them (template names included).
pub fn settings_json(c: &Connection, public_url: &str) -> Json {
    let s = settings(c);
    let templates: Vec<Json> = s
        .templates
        .iter()
        .filter_map(|id| usable_template(c, id))
        .map(|t| json!({ "id": t["id"], "name": t["name"], "team_id": t["team_id"] }))
        .collect();
    json!({
        "agent_guidance": s.agent_guidance, "workflow_mentions": s.workflow_mentions, "issue_id_links": s.issue_id_links,
        "project_channels": s.project_channels, "templates": templates, "max_templates": MAX_TEMPLATES,
        "mcp_url": format!("{}/mcp", public_url.trim_end_matches('/')),
    })
}

/// The settings writes `body` asks for, every field checked first: nothing is written when one
/// is wrong. Errors say what is wrong.
pub fn check_settings(c: &Connection, body: &Json) -> Result<Vec<(&'static str, String)>, String> {
    let mut writes: Vec<(&'static str, String)> = vec![];
    if let Some(on) = body.get("unfurls")
        && !on.is_boolean()
    {
        return Err("unfurls is true or false".into());
    }
    if let Some(g) = body.get("agent_guidance") {
        let g = g.as_str().ok_or("agent_guidance is text")?.trim();
        if g.chars().count() > 4000 {
            return Err("agent guidance is limited to 4000 characters".into());
        }
        writes.push(("agent_guidance", g.to_string()));
    }
    for k in ["workflow_mentions", "issue_id_links", "project_channels"] {
        if let Some(v) = body.get(k) {
            let on = v.as_bool().ok_or(format!("{k} is true or false"))?;
            writes.push((k, if on { "1" } else { "0" }.to_string()));
        }
    }
    if let Some(list) = body.get("templates") {
        let ids: Vec<String> = list.as_array().ok_or("templates is a list of template ids")?.iter().filter_map(Json::as_str).map(str::to_string).collect();
        let mut unique: Vec<String> = vec![];
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        if unique.len() > MAX_TEMPLATES {
            return Err(format!("Slack offers at most {MAX_TEMPLATES} templates (the team's default comes on top)"));
        }
        if let Some(bad) = unique.iter().find(|id| usable_template(c, id).is_none()) {
            return Err(format!("template {bad} doesn't exist or belongs to a private team: private teams' templates never reach Slack"));
        }
        writes.push(("templates", json!(unique).to_string()));
    }
    Ok(writes)
}

/// Apply the settings fields `body` names, after checking all of them ([`check_settings`]).
pub fn save_settings(store: &Store, body: &Json) -> Result<bool, String> {
    store.with_conn(|c| -> Result<bool, String> {
        let writes = check_settings(c, body)?;
        for (k, v) in &writes {
            put(c, k, v).map_err(|e| e.to_string())?;
        }
        Ok(!writes.is_empty())
    })
}

// ---- templates in the Create issue form (INT-08) ---------------------------------------------------

/// The templates the Create issue form offers once `team` is picked: the chosen workspace
/// templates and the team's own, then the team's default (a usable one) when not among them.
pub fn form_templates(c: &Connection, team: Option<&str>) -> Vec<(String, String)> {
    let s = settings(c);
    let mut out: Vec<(String, String)> = s
        .templates
        .iter()
        .filter_map(|id| usable_template(c, id))
        .filter(|t| t["team_id"].as_str().is_none() || t["team_id"].as_str() == team)
        .map(|t| (t["id"].as_str().unwrap_or_default().to_string(), t["name"].as_str().unwrap_or_default().to_string()))
        .collect();
    if let Some(team) = team {
        let default: Option<String> = c.query_row("SELECT default_template_id FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional().ok().flatten().flatten();
        if let Some(t) = default.and_then(|d| usable_template(c, &d))
            && !out.iter().any(|(id, _)| Some(id.as_str()) == t["id"].as_str())
        {
            out.push((t["id"].as_str().unwrap_or_default().to_string(), format!("{} (team default)", t["name"].as_str().unwrap_or_default())));
        }
    }
    out
}

/// The form's Template field, or none when nothing is offered for `team`.
pub fn template_field(c: &Connection, team: Option<&str>, picked: Option<&str>) -> Option<super::Field> {
    let list = form_templates(c, team);
    if list.is_empty() {
        return None;
    }
    let mut options = vec![("none".to_string(), "No template".to_string())];
    options.extend(list);
    let initial = picked.filter(|p| options.iter().any(|(v, _)| v == p)).unwrap_or("none").to_string();
    Some(super::slack::field("template", "Template", FieldKind::Select { options, initial: Some(initial) }, true))
}

/// The template a submitted form picked, when it is one the form may offer for `team`.
pub fn picked_template(c: &Connection, team: &str, value: Option<&String>) -> Result<Option<String>, ()> {
    match value.map(String::as_str).filter(|v| !v.is_empty() && *v != "none") {
        None => Ok(None),
        Some(id) if form_templates(c, Some(team)).iter().any(|(t, _)| t == id) => Ok(Some(id.to_string())),
        Some(_) => Err(()),
    }
}

// ---- agent guidance (INT-04) ------------------------------------------------------------------------

/// The project whose updates `channel` receives, if any (the newest such route).
pub fn channel_project(c: &Connection, workspace: &str, channel: &str) -> Option<(String, String)> {
    c.query_row(
        "SELECT p.id, p.name FROM chat_subscriptions s JOIN projects p ON p.id = s.target_id
         WHERE s.provider = 'slack' AND s.workspace_id = ?1 AND s.channel_id = ?2 AND s.target_kind = 'project' AND s.events LIKE '%project_update%'
           AND p.deleted_at IS NULL ORDER BY s.created_at DESC LIMIT 1",
        params![workspace, channel],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .ok()
    .flatten()
}

/// What the agent is told about filing from this channel: the admin's guidance, the channel,
/// and the project whose updates it receives.
pub fn agent_guidance(c: &Connection, workspace: &str, channel: &str, channel_name: Option<&str>) -> String {
    let mut out = String::new();
    let g = settings(c).agent_guidance;
    if !g.trim().is_empty() {
        out.push_str(&format!("Your workspace's admins wrote this about picking the team, status and project for new issues filed from Slack; follow it:\n{}\n", g.trim()));
    }
    if let Some(n) = channel_name {
        out.push_str(&format!("This conversation is in the Slack channel #{n}.\n"));
    }
    if let Some((_, name)) = channel_project(c, workspace, channel) {
        out.push_str(&format!("This channel receives the updates of the project \"{name}\": unless told otherwise, put new issues in that project.\n"));
    }
    out
}

/// Where the guidance puts an issue the bot's quick `file` verb files: (team, status, project).
#[derive(Debug, Default, PartialEq)]
pub struct Placement {
    pub team: Option<String>,
    pub state: Option<String>,
    pub project: Option<String>,
}

/// The first `{…}` object in a model's answer.
fn json_object(text: &str) -> Option<Json> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    (a < b).then(|| serde_json::from_str(&text[a..=b]).ok()).flatten()
}

/// With agent guidance written, ask the model where `title` goes, the way the guidance says,
/// among the `teams` the filer may use (id, key, name), their statuses and the projects the
/// filer sees (INT-04: the quick `file` verb follows the guidance like agent replies do). Picks
/// outside those are dropped; `None` when there is no guidance or no answer.
pub async fn guided_placement(store: &Arc<Store>, actor: &str, linked: bool, workspace: &str, channel: &str, channel_name: Option<&str>, teams: &[(String, String, String)], title: &str) -> Option<Placement> {
    let (guidance, options, projects) = store.with_conn(|c| {
        if settings(c).agent_guidance.trim().is_empty() {
            return (String::new(), String::new(), vec![]);
        }
        let access = if linked { crate::access::Access::for_user(c, actor) } else { crate::access::Access::outsider(c) };
        let projects: Vec<(String, String, Vec<String>)> = access
            .ok()
            .map(|a| {
                c.prepare("SELECT id, name, team_ids FROM projects WHERE deleted_at IS NULL AND archived_at IS NULL ORDER BY name")
                    .and_then(|mut s| {
                        s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))
                            .map(|it| it.filter_map(Result::ok).collect::<Vec<_>>())
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(id, _, _)| crate::targets::target_scope(c, &crate::targets::Target::Project(id.clone())).map(|sc| a.sees(&sc)).unwrap_or(false))
                    .map(|(id, name, t)| (id, name, t.and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()).unwrap_or_default()))
                    .collect()
            })
            .unwrap_or_default();
        let mut options = String::new();
        for (id, key, name) in teams {
            let states: Vec<String> = c
                .prepare("SELECT name FROM workflow_states WHERE team_id = ?1 AND COALESCE(locked, 0) = 0 ORDER BY position")
                .and_then(|mut s| s.query_map([id], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            let in_team: Vec<&str> = projects.iter().filter(|(_, _, t)| t.contains(id)).map(|(_, n, _)| n.as_str()).collect();
            options.push_str(&format!("- team {key} ({name}); statuses: {}; projects: {}\n", states.join(", "), if in_team.is_empty() { "none".into() } else { in_team.join(", ") }));
        }
        (agent_guidance(c, workspace, channel, channel_name), options, projects)
    });
    if guidance.is_empty() || teams.is_empty() {
        return None;
    }
    let system = format!(
        "You decide where a new issue filed from Slack goes. {guidance}\nThe teams you may pick, with their statuses and projects:\n{options}Answer with only a JSON object: {{\"team\": \"<team key>\", \"status\": \"<status name or null>\", \"project\": \"<project name or null>\"}}."
    );
    let run = crate::ai::gateway::Run { user_id: actor.to_string(), feature: "slack_filing".into(), system: Some(system), prompt: format!("The new issue: {title}"), ..Default::default() };
    let answer = match crate::ai::gateway::start(store, run).await {
        Ok(o) => o.text,
        Err(e) => {
            tracing::debug!("couldn't ask the model where the issue goes: {e:?}");
            return None;
        }
    };
    let pick = json_object(&answer)?;
    let s = |k: &str| pick[k].as_str().map(str::trim).filter(|v| !v.is_empty() && *v != "null").map(str::to_string);
    let team = s("team").and_then(|k| teams.iter().find(|(id, key, name)| key.eq_ignore_ascii_case(&k) || name.eq_ignore_ascii_case(&k) || *id == k).map(|t| t.0.clone()));
    let state = match (&team, s("status")) {
        (Some(t), Some(want)) => store.with_conn(|c| {
            c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND lower(name) = lower(?2) AND COALESCE(locked, 0) = 0", params![t, want], |r| r.get::<_, String>(0)).optional().ok().flatten()
        }),
        _ => None,
    };
    let project = match (&team, s("project")) {
        (Some(t), Some(want)) => projects.iter().find(|(_, n, teams)| n.eq_ignore_ascii_case(&want) && teams.contains(t)).map(|p| p.0.clone()),
        _ => None,
    };
    Some(Placement { team, state, project })
}

// ---- issue-ID links (INT-20) ------------------------------------------------------------------------

/// Identifiers typed in a message (`TNG-12`), in order, without repeats; text inside Slack's
/// `<…>` links is left out (links unfurl instead).
pub fn typed_identifiers(text: &str) -> Vec<String> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        plain.push_str(&rest[..open]);
        plain.push(' ');
        match rest[open..].find('>') {
            Some(close) => rest = &rest[open + close + 1..],
            None => {
                rest = "";
            }
        }
    }
    plain.push_str(rest);
    let re = regex::Regex::new(r"(?:^|[^A-Za-z0-9/_-])([A-Za-z][A-Za-z0-9]{0,9}-[0-9]{1,7})\b").expect("valid");
    let mut out: Vec<String> = vec![];
    for cap in re.captures_iter(&plain) {
        let id = cap[1].to_ascii_uppercase();
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// `typed_identifiers`, keeping only those whose prefix is one of the team `keys`.
/// Words such as `utf-8` or `iso-8601` look like identifiers; they count only when a team has
/// that key.
pub fn typed_identifiers_for(text: &str, keys: &[String]) -> Vec<String> {
    typed_identifiers(text).into_iter().filter(|id| id.rsplit_once('-').is_some_and(|(k, _)| keys.iter().any(|key| key.eq_ignore_ascii_case(k)))).collect()
}

/// Every team key (archived teams' too: their issues keep their identifiers).
fn team_keys(c: &Connection) -> Vec<String> {
    c.prepare("SELECT key FROM teams").and_then(|mut s| s.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect())).unwrap_or_default()
}

/// Reply in the thread with links to the issues a message typed, as the hour-long throttle
/// allows. Only issues of public teams are named (anyone in the channel reads the reply).
pub async fn autolink<P: Platform>(p: &P, cx: &super::actions::Ctx, channel: &str, ts: &str, thread_ts: Option<&str>, text: &str) -> anyhow::Result<()> {
    let ids = cx.store.with_conn(|c| typed_identifiers_for(text, &team_keys(c)));
    if ids.is_empty() || !cx.store.with_conn(|c| settings(c).issue_id_links) {
        return Ok(());
    }
    let root = thread_ts.unwrap_or(ts).to_string();
    let now = cx.store.now_ms();
    let found: Vec<(String, String, String)> = cx.store.with_conn(|c| {
        let Ok(outsider) = crate::access::Access::outsider(c) else { return vec![] };
        let mut out = vec![];
        for id in &ids {
            let Ok(issue) = crate::lookup::issue(c, id) else { continue };
            let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
            if issue["trashed_at"].is_string() || !crate::targets::target_scope(c, &crate::targets::Target::Issue(issue_id.clone())).map(|s| outsider.sees(&s)).unwrap_or(false) {
                continue;
            }
            let last: Option<i64> = c
                .query_row(
                    "SELECT last_ms FROM chat_autolinks WHERE provider = ?1 AND workspace_id = ?2 AND channel = ?3 AND thread_ts = ?4 AND issue_id = ?5",
                    params![p.provider(), p.workspace(), channel, root, issue_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            if last.is_some_and(|l| now - l < AUTOLINK_WINDOW_MS) {
                continue;
            }
            let _ = c.execute(
                "INSERT INTO chat_autolinks (provider, workspace_id, channel, thread_ts, issue_id, last_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(provider, workspace_id, channel, thread_ts, issue_id) DO UPDATE SET last_ms = excluded.last_ms",
                params![p.provider(), p.workspace(), channel, root, issue_id, now],
            );
            let ident = crate::lookup::identifier(c, &issue);
            out.push((issue_id, ident, issue["title"].as_str().unwrap_or_default().to_string()));
        }
        out
    });
    if found.is_empty() {
        return Ok(());
    }
    let base = cx.public_url.trim_end_matches('/');
    let lines: Vec<String> = found.iter().map(|(_, ident, title)| p.link(&format!("{base}/issue/{ident}"), &format!("{ident} {title}"))).collect();
    p.post(channel, Some(&root), &lines.join("\n"), None).await.map(|_| ())
}

// ---- unfurl actions (INT-19) --------------------------------------------------------------------------

/// The actions under an issue's preview: Assign, Comment, Subscribe and Sync thread. The block
/// id carries the issue. The preview is seen by the whole channel (guests and people outside
/// Tangent too), so it names nobody: Assign opens a form only the person who clicked sees, with
/// the team's people for someone linked to Tangent ([`assign_form`], as `create_form`).
pub fn issue_actions(c: &Connection, issue: &Json) -> Json {
    let _ = c;
    let plain = |t: &str| json!({ "type": "plain_text", "text": t, "emoji": true });
    let id = issue["id"].as_str().unwrap_or_default();
    json!({
        "type": "actions", "block_id": format!("tangent_issue:{id}"),
        "elements": [
            { "type": "button", "action_id": "unfurl_assign", "text": plain("Assign…"), "value": id },
            { "type": "button", "action_id": "unfurl_comment", "text": plain("Comment"), "value": id },
            { "type": "button", "action_id": "unfurl_subscribe", "text": plain("Subscribe / Unsubscribe"), "value": id },
            { "type": "button", "action_id": "unfurl_sync", "text": plain("Sync thread"), "value": id },
        ],
    })
}

/// The Assign form for an issue's preview, for the Slack person `user`: the issue's team's people
/// (at most 99), only for someone linked to a Tangent person who sees the issue. `Err` says what
/// to tell them instead.
pub async fn assign_form(slack: &Slack, cx: &super::actions::Ctx, user: &str, issue_id: &str, channel: &str) -> Result<Form, String> {
    let (who, _) = super::actions::who(slack, cx, user).await;
    if !who.linked {
        return Err("Link your Slack account to Tangent to do that: in Tangent, open Settings › Integrations › Slack.".into());
    }
    let store = &cx.store;
    let Some(issue) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten()) else { return Err("That issue no longer exists.".into()) };
    if !store.with_conn(|c| crate::access::user_sees_issue(c, &who.actor, issue_id).unwrap_or(false)) {
        return Err("You can't see that issue in Tangent.".into());
    }
    let (ident, people) = store.with_conn(|c| {
        let people: Vec<(String, String)> = c
            .prepare("SELECT u.id, u.name FROM users u JOIN team_members m ON m.user_id = u.id WHERE m.team_id = ?1 AND u.kind = 'person' AND u.active = 1 ORDER BY u.name LIMIT 99")
            .and_then(|mut s| s.query_map([issue["team_id"].as_str().unwrap_or_default()], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.filter_map(Result::ok).collect()))
            .unwrap_or_default();
        (crate::lookup::identifier(c, &issue), people)
    });
    let mut options = vec![("none".to_string(), "Unassigned".to_string())];
    options.extend(people);
    let initial = issue["assignee_id"].as_str().filter(|a| options.iter().any(|(id, _)| id == a)).unwrap_or("none").to_string();
    Ok(Form {
        callback: "unfurl_assign".into(),
        title: "Assign".into(),
        submit: "Assign".into(),
        metadata: json!({ "issue": issue_id, "channel": channel, "ident": ident }),
        fields: vec![super::slack::field("assignee", &format!("Assignee of {ident}"), FieldKind::Select { options, initial: Some(initial) }, false)],
    })
}

/// Add the issue actions to an unfurl that has none yet (an Ask's carries its own).
pub fn with_issue_actions(c: &Connection, base: &str, p: &crate::link_preview::Preview, mut value: Json) -> Json {
    if p.kind != "issue" {
        return value;
    }
    let Some(blocks) = value["blocks"].as_array_mut() else { return value };
    if blocks.iter().any(|b| b["type"] == "actions") {
        return value;
    }
    let Some(ident) = crate::link_preview::parse(base, &p.url).and_then(|(kind, key)| (kind == "issue").then_some(key)) else {
        return value;
    };
    if let Ok(issue) = crate::lookup::issue(c, &ident) {
        blocks.push(issue_actions(c, &issue));
    }
    value
}

/// A block action on an issue's preview: `(action, issue id, picked value)`.
pub fn parse_issue_action(payload: &Json) -> Option<(String, String, String)> {
    let a = &payload["actions"][0];
    let action = a["action_id"].as_str()?;
    if !action.starts_with("unfurl_") {
        return None;
    }
    let issue = a["block_id"].as_str().and_then(|b| b.strip_prefix("tangent_issue:")).or(a["value"].as_str())?.to_string();
    let value = a["selected_option"]["value"].as_str().or(a["value"].as_str()).unwrap_or_default().to_string();
    Some((action.to_string(), issue, value))
}

/// Run an issue action for the Slack person `user`. Says what to tell them (privately).
pub async fn issue_action(slack: &Slack, cx: &super::actions::Ctx, user: &str, action: &str, issue_id: &str, value: &str, payload: &Json) -> String {
    let (who, _) = super::actions::who(slack, cx, user).await;
    if !who.linked {
        return "Link your Slack account to Tangent to do that: in Tangent, open Settings › Integrations › Slack.".into();
    }
    let store = &cx.store;
    let Some(issue) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten()) else { return "That issue no longer exists.".into() };
    if !store.with_conn(|c| crate::access::user_sees_issue(c, &who.actor, issue_id).unwrap_or(false)) {
        return "You can't see that issue in Tangent.".into();
    }
    let ident = store.with_conn(|c| crate::lookup::identifier(c, &issue));
    let link = slack.link(&format!("{}/issue/{ident}", cx.public_url.trim_end_matches('/')), &format!("{ident} {}", issue["title"].as_str().unwrap_or_default()));
    let write = |m: Mutation| store.mutate_connector(&who.actor, CLIENT_ID, &[m]).map(|_| ()).map_err(|e| e.message);
    let mutation = |entity: &str, id: &str, kind: &str, data: Json| Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() };
    match action {
        "unfurl_assign" => {
            let assignee = (value != "none" && !value.is_empty()).then(|| value.to_string());
            if let Some(a) = &assignee {
                let member: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM team_members WHERE team_id = ?1 AND user_id = ?2", params![issue["team_id"].as_str(), a], |r| r.get(0)).unwrap_or(false));
                if !member {
                    return "Pick someone in the issue's team.".into();
                }
            }
            match write(mutation("issues", issue_id, "update", json!({ "assignee_id": assignee }))) {
                Ok(()) => {
                    let name = assignee.as_deref().and_then(|a| store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [a], |r| r.get::<_, String>(0)).optional().ok().flatten()));
                    match name {
                        Some(n) => format!("Assigned {link} to {n}."),
                        None => format!("{link} is unassigned now."),
                    }
                }
                Err(e) => format!("Couldn't change the assignee: {e}"),
            }
        }
        "unfurl_subscribe" => {
            let existing: Option<String> = store.with_conn(|c| c.query_row("SELECT id FROM issue_subscriptions WHERE issue_id = ?1 AND user_id = ?2", params![issue_id, who.actor], |r| r.get(0)).optional().ok().flatten());
            match existing {
                Some(id) => match write(mutation("issue_subscriptions", &id, "delete", json!({}))) {
                    Ok(()) => format!("You unsubscribed from {link}."),
                    Err(e) => format!("Couldn't unsubscribe: {e}"),
                },
                None => match write(mutation("issue_subscriptions", &uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": issue_id, "user_id": who.actor }))) {
                    Ok(()) => format!("You're subscribed to {link}: its updates reach your inbox."),
                    Err(e) => format!("Couldn't subscribe: {e}"),
                },
            }
        }
        "unfurl_sync" => {
            let container = &payload["container"];
            let channel = container["channel_id"].as_str().or(payload["channel"]["id"].as_str()).unwrap_or_default().to_string();
            let message = container["message_ts"].as_str().unwrap_or_default().to_string();
            let root = container["thread_ts"].as_str().or(payload["message"]["thread_ts"].as_str()).unwrap_or(&message).to_string();
            if channel.is_empty() || root.is_empty() {
                return "Slack didn't say which conversation this is.".into();
            }
            let permalink = slack.permalink(&channel, &root).await.unwrap_or_else(|| format!("https://slack.com/archives/{channel}/p{}", root.replace('.', "")));
            let channel_name = slack.channel_name(&channel).await;
            let origin = super::actions::Origin { channel: &channel, thread_ts: &root, ts: &root, permalink, author: None, channel_name };
            if let Err(e) = store.ensure_system_user(super::slack::SLACK_USER_ID, "Slack", "#4A154B").map(|_| ()).and_then(|_| super::actions::attach_origin(store, slack.provider(), slack.workspace(), &who.actor, issue_id, &origin, true)) {
                return format!("Couldn't sync this thread: {e}");
            }
            let _ = store.with_conn(|c| c.execute("UPDATE chat_threads SET synced = 1 WHERE provider = 'slack' AND channel = ?1 AND thread_ts = ?2 AND issue_id = ?3", params![channel, root, issue_id]));
            let _ = slack.post(&channel, Some(&root), &format!("This thread now syncs with {link}: replies here become comments, and comments on the issue come here."), None).await;
            format!("Synced this thread with {link}.")
        }
        _ => String::new(),
    }
}

/// The Comment form for an issue's preview.
pub fn comment_form(issue_id: &str, ident: &str, channel: &str) -> Form {
    Form {
        callback: "unfurl_comment".into(),
        title: "Comment".into(),
        submit: "Comment".into(),
        metadata: json!({ "issue": issue_id, "channel": channel, "ident": ident }),
        fields: vec![super::slack::field("body", &format!("Comment on {ident}"), FieldKind::Text { initial: String::new(), multiline: true }, false)],
    }
}

/// The Comment form was submitted: comment as the linked person.
pub async fn comment_submitted(slack: &Slack, cx: &super::actions::Ctx, user: &str, values: &HashMap<String, String>, meta: &Json) -> String {
    let (who, _) = super::actions::who(slack, cx, user).await;
    let issue = meta["issue"].as_str().unwrap_or_default();
    if !who.linked || !cx.store.with_conn(|c| crate::access::user_sees_issue(c, &who.actor, issue).unwrap_or(false)) {
        return "Link your Slack account to Tangent to comment from Slack.".into();
    }
    let body = slack.to_markdown(values.get("body").map(String::as_str).unwrap_or_default());
    if body.trim().is_empty() {
        return String::new();
    }
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: json!({ "issue_id": issue, "body": body }).as_object().cloned().unwrap_or_default() };
    match cx.store.mutate_connector(&who.actor, CLIENT_ID, &[m]) {
        Ok(_) => format!("Commented on {}.", meta["ident"].as_str().unwrap_or("the issue")),
        Err(e) => format!("Couldn't comment: {}", e.message),
    }
}

// ---- view subscriptions (INT-16) ------------------------------------------------------------------

/// Events a channel can hear about a saved view.
pub const VIEW_EVENTS: &[&str] = &["view_entered", "view_closed"];
/// Events a channel can hear about a project view (INBOX-27).
pub const PROJECT_VIEW_EVENTS: &[&str] = &["project_view_entered", "project_view_changed"];

/// The events a channel can hear about view `id`, by the view's kind.
pub fn view_events(c: &Connection, id: &str) -> &'static [&'static str] {
    let kind: Option<String> = c.query_row("SELECT kind FROM views WHERE id = ?1", [id], |r| r.get(0)).optional().ok().flatten().flatten();
    if kind.as_deref() == Some("projects") { PROJECT_VIEW_EVENTS } else { VIEW_EVENTS }
}

/// Whether `user` sees saved view `row` (a personal view only its owner).
pub fn sees_view(c: &Connection, user: &str, row: &Json) -> bool {
    // Issue views (INT-16) and project views (INBOX-27) can be routed; initiative views can't.
    if row["kind"].as_str().is_some_and(|k| k != "issues" && k != "projects") {
        return false;
    }
    if !row["shared"].as_bool().unwrap_or(false) {
        return row["owner_id"].as_str() == Some(user);
    }
    crate::access::Access::for_user(c, user).and_then(|a| a.sees_row(c, "views", row)).unwrap_or(false)
}

/// Whether `issue` is in saved view `view`, as `viewer` (the route's maker) sees it.
fn in_view(c: &Connection, view: &Json, issue: &Json, viewer: Option<&str>, now_ms: i64) -> bool {
    let Ok(filter) = crate::viewfilter::ViewFilter::parse(view.get("filters").unwrap_or(&json!({}))) else { return false };
    if !crate::saved_views::scope_holds(c, view, issue).unwrap_or(false) {
        return false;
    }
    let id = issue["id"].as_str().unwrap_or_default();
    let Ok(entities) = crate::saved_views::issue_entities(c, id, issue, None) else { return false };
    let snap = crate::viewfilter::Snapshot::from_entities(&entities, viewer);
    filter.matches(issue, &snap, now_ms, &jiff::tz::TimeZone::UTC)
}

/// Remember which issues a new view route starts with, so only later arrivals are news.
pub fn seed_view_members(c: &Connection, subscription: &str, now_ms: i64) -> rusqlite::Result<()> {
    let row: Option<(String, Option<String>)> = c.query_row("SELECT target_id, created_by FROM chat_subscriptions WHERE id = ?1 AND target_kind = 'view'", [subscription], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((view_id, creator)) = row else { return Ok(()) };
    let Some(view) = crate::store::read_row(c, &crate::schema::VIEWS, &view_id)? else { return Ok(()) };
    if view["kind"] == "projects" {
        return seed_view_projects(c, subscription, &view, creator.as_deref().unwrap_or_default(), now_ms);
    }
    c.execute("DELETE FROM chat_view_members WHERE subscription_id = ?1", [subscription])?;
    let mut stmt = c.prepare("SELECT id FROM issues WHERE trashed_at IS NULL")?;
    let ids: Vec<String> = stmt.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
    for id in ids {
        let Some(issue) = crate::store::read_row(c, &crate::schema::ISSUES, &id)? else { continue };
        if in_view(c, &view, &issue, creator.as_deref(), now_ms) {
            c.execute("INSERT OR IGNORE INTO chat_view_members (subscription_id, issue_id) VALUES (?1, ?2)", params![subscription, id])?;
        }
    }
    Ok(())
}

/// The view routes' messages for one issue write: entered (`view_entered`) and completed or
/// canceled while in the view (`view_closed`). `closed_now`: the issue just moved to a
/// completed or canceled status.
pub fn plan_views(c: &Connection, base: &str, row: &Json, link: &str, closed: Option<(&str, &str)>, now_ms: i64, out: &mut Vec<super::notify::Planned>) {
    let Ok(mut stmt) = c.prepare_cached(
        "SELECT id, provider, workspace_id, target_id, channel_id, events, created_by FROM chat_subscriptions \
         WHERE target_kind = 'view' AND target_id NOT IN (SELECT id FROM views WHERE kind = 'projects')",
    ) else {
        return;
    };
    let routes: Vec<(String, String, String, String, String, String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let issue_id = row["id"].as_str().unwrap_or_default();
    for (sub, provider, workspace, view_id, channel, events, creator) in routes {
        let Some(view) = crate::store::read_row(c, &crate::schema::VIEWS, &view_id).ok().flatten() else { continue };
        let events: Vec<String> = serde_json::from_str(&events).unwrap_or_default();
        // The route's maker must still see the view and the issue: the channel hears only that.
        let maker = creator.as_deref().unwrap_or_default();
        let visible = !row["trashed_at"].is_string() && sees_view(c, maker, &view) && crate::access::user_sees_issue(c, maker, issue_id).unwrap_or(false);
        let now = visible && in_view(c, &view, row, creator.as_deref(), now_ms);
        let was: bool = c.query_row("SELECT COUNT(*) > 0 FROM chat_view_members WHERE subscription_id = ?1 AND issue_id = ?2", params![sub, issue_id], |r| r.get(0)).unwrap_or(false);
        let _ = if now {
            c.execute("INSERT OR IGNORE INTO chat_view_members (subscription_id, issue_id) VALUES (?1, ?2)", params![sub, issue_id])
        } else {
            c.execute("DELETE FROM chat_view_members WHERE subscription_id = ?1 AND issue_id = ?2", params![sub, issue_id])
        };
        if !visible {
            continue;
        }
        let view_name = view["name"].as_str().unwrap_or("a view");
        let view_link = format!("[{}]({}/view/{})", view_name.replace(['[', ']'], ""), base.trim_end_matches('/'), view_id);
        let text = match closed {
            Some((state_name, state_type)) if was || now => {
                if !events.iter().any(|e| e == "view_closed") {
                    continue;
                }
                let verb = if state_type == "completed" { "was completed" } else { "was canceled" };
                format!("{link} {verb} ({state_name}) in {view_link}")
            }
            _ if now && !was => {
                if !events.iter().any(|e| e == "view_entered") {
                    continue;
                }
                format!("{link} was added to {view_link}")
            }
            _ => continue,
        };
        out.push(super::notify::Planned { provider, workspace, channel, thread: None, text, author: None, comment: None, thread_state: None });
    }
}

/// A project view route starts from the projects its maker sees in the view now.
fn seed_view_projects(c: &Connection, subscription: &str, view: &Json, maker: &str, now_ms: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM chat_view_projects WHERE subscription_id = ?1", [subscription])?;
    let access = crate::access::Access::for_user(c, maker)?;
    let projects = crate::compat::db::rows(c, &crate::schema::PROJECTS, "WHERE deleted_at IS NULL", [])?;
    for p in access.filter_rows(c, "projects", projects)? {
        if crate::project_views::project_listed_for(c, view, &p, maker, now_ms)? {
            let watched = crate::project_views::watched_values(c, &p)?;
            c.execute("INSERT OR REPLACE INTO chat_view_projects (subscription_id, project_id, watched) VALUES (?1, ?2, ?3)", params![subscription, p["id"].as_str(), watched.to_string()])?;
        }
    }
    Ok(())
}

/// The project view routes' messages for one project write (INBOX-27): `project_view_entered`
/// when it now matches and did not, `project_view_changed` when it was in the view and a watched
/// property changed (also when that takes it out). Only what the route's maker sees.
pub fn plan_project_views(c: &Connection, base: &str, row: &Json, link: &str, now_ms: i64, out: &mut Vec<super::notify::Planned>) {
    let Ok(mut stmt) = c.prepare_cached(
        "SELECT s.id, s.provider, s.workspace_id, s.target_id, s.channel_id, s.events, s.created_by FROM chat_subscriptions s JOIN views v ON v.id = s.target_id \
         WHERE s.target_kind = 'view' AND v.kind = 'projects'",
    ) else {
        return;
    };
    let routes: Vec<(String, String, String, String, String, String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let project = row["id"].as_str().unwrap_or_default();
    let Ok(watched) = crate::project_views::watched_values(c, row) else { return };
    for (sub, provider, workspace, view_id, channel, events, creator) in routes {
        let Some(view) = crate::store::read_row(c, &crate::schema::VIEWS, &view_id).ok().flatten() else { continue };
        let events: Vec<String> = serde_json::from_str(&events).unwrap_or_default();
        let maker = creator.as_deref().unwrap_or_default();
        let visible = sees_view(c, maker, &view) && crate::access::Access::for_user(c, maker).and_then(|a| a.sees_row(c, "projects", row)).unwrap_or(false);
        let now = visible && crate::project_views::project_listed_for(c, &view, row, maker, now_ms).unwrap_or(false);
        let was: Option<Json> = c
            .query_row("SELECT watched FROM chat_view_projects WHERE subscription_id = ?1 AND project_id = ?2", params![sub, project], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .and_then(|w| serde_json::from_str(&w).ok());
        let _ = if now {
            c.execute("INSERT OR REPLACE INTO chat_view_projects (subscription_id, project_id, watched) VALUES (?1, ?2, ?3)", params![sub, project, watched.to_string()])
        } else {
            c.execute("DELETE FROM chat_view_projects WHERE subscription_id = ?1 AND project_id = ?2", params![sub, project])
        };
        if !visible {
            continue;
        }
        let view_name = view["name"].as_str().unwrap_or("a view");
        let view_link = format!("[{}]({}/view/{})", view_name.replace(['[', ']'], ""), base.trim_end_matches('/'), view_id);
        let text = match &was {
            None if now => {
                if !events.iter().any(|e| e == "project_view_entered") {
                    continue;
                }
                format!("{link} was added to {view_link}")
            }
            Some(before) => {
                let fields = crate::project_views::watched_changes(before, &watched);
                if fields.is_empty() || !events.iter().any(|e| e == "project_view_changed") {
                    continue;
                }
                format!("{link}: {} changed in {view_link}", crate::project_views::fields_sentence(&fields))
            }
            None => continue,
        };
        out.push(super::notify::Planned { provider, workspace, channel, thread: None, text, author: None, comment: None, thread_state: None });
    }
}

// ---- project channels (INT-17) -----------------------------------------------------------------------

/// A Slack channel name for a project: lowercase letters, digits and dashes, at most 80.
pub fn channel_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(80).collect();
    if out.is_empty() { "project".into() } else { out }
}

/// The Slack ids of a project's people (lead, members, creator) who linked their Slack account
/// in `workspace`.
fn project_people(c: &Connection, workspace: &str, project: &Json) -> Vec<String> {
    let mut users: Vec<String> = project["member_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
    for k in ["lead_id", "creator_id"] {
        if let Some(u) = project[k].as_str() {
            users.push(u.to_string());
        }
    }
    let mut out = vec![];
    for u in users {
        let ext: Option<String> = c
            .query_row("SELECT external_user_id FROM chat_users WHERE provider = 'slack' AND workspace_id = ?1 AND user_id = ?2 ORDER BY confirmed DESC LIMIT 1", params![workspace, u], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        if let Some(e) = ext
            && !out.contains(&e)
        {
            out.push(e);
        }
    }
    out
}

/// Whether a public team carries `project` (what anyone in a Slack channel may hear about).
pub fn public_project(c: &Connection, project: &Json) -> bool {
    let Ok(public) = crate::access::visible_team_ids(c, "") else { return false };
    project["team_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).any(|t| public.contains(t))
}

/// Whether `channel` is a channel Tangent made for a project: its routes carry public teams'
/// news only, whoever made the project (`notify.rs`).
pub fn is_project_channel(c: &Connection, provider: &str, channel: &str) -> bool {
    c.query_row("SELECT COUNT(*) > 0 FROM chat_project_channels WHERE provider = ?1 AND channel_id = ?2", params![provider, channel], |r| r.get(0)).unwrap_or(false)
}

enum ChannelWork {
    Create { project: Json },
    Rename { project: Json, channel: String, workspace: String },
    Invite { project: Json, channel: String, workspace: String, invited: Vec<String> },
}

/// What project ops ask of project channels.
fn channel_work(c: &Connection, op: &crate::store::Op) -> Option<ChannelWork> {
    if op.entity != "projects" {
        return None;
    }
    let row = op.data.as_ref()?;
    if row["deleted_at"].is_string() || row["trashed_at"].is_string() {
        return None;
    }
    let id = row["id"].as_str()?;
    let existing: Option<(String, String, String, String)> = c
        .query_row("SELECT workspace_id, channel_id, project_name, invited FROM chat_project_channels WHERE provider = 'slack' AND project_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()
        .ok()
        .flatten();
    let project = crate::store::read_row(c, &crate::schema::PROJECTS, id).ok().flatten()?;
    // A channel is seen by people Tangent knows nothing about: only projects of public teams
    // get one, and one that moved into private teams is left alone (not even renamed).
    if !public_project(c, &project) {
        return None;
    }
    match existing {
        None => {
            let created_now = row.get("created_at").and_then(Json::as_str) == Some(op.created_at.as_str());
            (created_now && settings(c).project_channels).then_some(ChannelWork::Create { project })
        }
        Some((workspace, channel, old_name, invited)) => {
            if project["name"].as_str().is_some_and(|n| n != old_name) {
                return Some(ChannelWork::Rename { project, channel, workspace });
            }
            let invited: Vec<String> = serde_json::from_str(&invited).unwrap_or_default();
            let people = project_people(c, &workspace, &project);
            people.iter().any(|p| !invited.contains(p)).then_some(ChannelWork::Invite { project, channel, workspace, invited })
        }
    }
}

/// Make, rename and fill project channels for a batch of ops (the poster's part).
pub async fn project_channels(store: &Arc<Store>, config: &Arc<crate::compat::Config>, batch: &[crate::store::Op]) {
    // One piece of work per project per batch (a rename and an edit in one batch rename once).
    let work: Vec<ChannelWork> = store.with_conn(|c| {
        let mut seen = std::collections::HashSet::new();
        batch.iter().filter(|op| op.entity == "projects" && seen.insert(op.id.clone())).filter_map(|op| channel_work(c, op)).collect()
    });
    for w in work {
        match w {
            ChannelWork::Create { project } => {
                let Some(install) = store.with_conn(super::slack::installs).into_iter().next() else { continue };
                let Some(slack) = Slack::for_workspace(store, config, &install.workspace_id, true) else { continue };
                let pid = project["id"].as_str().unwrap_or_default().to_string();
                // Someone else's write may have made it meanwhile.
                if store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM chat_project_channels WHERE provider = 'slack' AND project_id = ?1", [&pid], |r| r.get::<_, bool>(0)).unwrap_or(true)) {
                    continue;
                }
                let name = project["name"].as_str().unwrap_or("project").to_string();
                let slug = channel_slug(&name);
                let mut made = slack.call("conversations.create", json!({ "name": slug, "is_private": false })).await;
                if made.as_ref().is_err_and(|e| e.to_string().contains("name_taken")) {
                    made = slack.call("conversations.create", json!({ "name": format!("{}-{}", slug.chars().take(70).collect::<String>(), project["identifier"].as_str().unwrap_or("p").to_lowercase()), "is_private": false })).await;
                }
                let made = match made {
                    Ok(m) => m,
                    Err(e) => {
                        tracing::warn!("couldn't make a Slack channel for project {name}: {e}");
                        continue;
                    }
                };
                let channel = made["channel"]["id"].as_str().unwrap_or_default().to_string();
                let channel_name = made["channel"]["name"].as_str().unwrap_or(&slug).to_string();
                if channel.is_empty() {
                    continue;
                }
                super::slack::remember_channel(store, &install.workspace_id, &channel, &channel_name);
                let url = format!("{}/project/{}", config.public_url.trim_end_matches('/'), project["identifier"].as_str().unwrap_or(&pid));
                let _ = slack.call("bookmarks.add", json!({ "channel_id": channel, "title": name, "type": "link", "link": url })).await;
                let people = store.with_conn(|c| project_people(c, &install.workspace_id, &project));
                if !people.is_empty() {
                    let _ = slack.call("conversations.invite", json!({ "channel": channel, "users": people.join(",") })).await;
                }
                let now = crate::time::format_ts(store.now_ms());
                let creator = project["creator_id"].as_str().map(str::to_string);
                let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                    c.execute(
                        "INSERT OR IGNORE INTO chat_project_channels (provider, project_id, workspace_id, channel_id, name, project_name, invited, created_at) VALUES ('slack', ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![pid, install.workspace_id, channel, channel_name, name, json!(people).to_string(), now],
                    )?;
                    // The channel hears the project's updates (as a route with no maker: public
                    // teams' news only, `notify::route_sees`).
                    c.execute(
                        "INSERT OR IGNORE INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, channel_name, events, created_by, created_at)
                         VALUES (?1, 'slack', ?2, 'project', ?3, ?4, ?5, '[\"project_update\"]', ?6, ?7)",
                        params![uuid::Uuid::new_v4().to_string(), install.workspace_id, pid, channel, channel_name, creator, now],
                    )?;
                    Ok(())
                });
            }
            ChannelWork::Rename { project, channel, workspace } => {
                let Some(slack) = Slack::for_workspace(store, config, &workspace, true) else { continue };
                let name = project["name"].as_str().unwrap_or_default().to_string();
                let slug = channel_slug(&name);
                match slack.call("conversations.rename", json!({ "channel": channel, "name": slug })).await {
                    Ok(out) => {
                        let new = out["channel"]["name"].as_str().unwrap_or(&slug).to_string();
                        super::slack::remember_channel(store, &workspace, &channel, &new);
                        let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                            c.execute("UPDATE chat_project_channels SET name = ?2, project_name = ?3 WHERE provider = 'slack' AND project_id = ?1", params![project["id"].as_str(), new, name])?;
                            c.execute("UPDATE chat_subscriptions SET channel_name = ?2 WHERE provider = 'slack' AND channel_id = ?1", params![channel, new])?;
                            Ok(())
                        });
                    }
                    Err(e) => tracing::warn!("couldn't rename the Slack channel of project {name}: {e}"),
                }
            }
            ChannelWork::Invite { project, channel, workspace, mut invited } => {
                let Some(slack) = Slack::for_workspace(store, config, &workspace, true) else { continue };
                let people = store.with_conn(|c| project_people(c, &workspace, &project));
                let new: Vec<String> = people.into_iter().filter(|p| !invited.contains(p)).collect();
                if new.is_empty() {
                    continue;
                }
                let _ = slack.call("conversations.invite", json!({ "channel": channel, "users": new.join(",") })).await;
                invited.extend(new);
                let _ = store.with_conn(|c| c.execute("UPDATE chat_project_channels SET invited = ?2 WHERE provider = 'slack' AND project_id = ?1", params![project["id"].as_str(), json!(invited).to_string()]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_identifiers_skip_links_and_repeats() {
        assert_eq!(typed_identifiers("see TNG-12 and tng-12, also <https://x.io/issue/TNG-9|TNG-9> and ENG-3."), vec!["TNG-12", "ENG-3"]);
        assert!(typed_identifiers("utf-8 is not an issue, nor x/TNG-4").iter().all(|i| i != "TNG-4"));
    }

    /// Wave 30 fix (defect 8): `utf-8` and the like aren't issue ids unless a team has that key.
    #[test]
    fn typed_identifiers_need_a_team_key() {
        let keys = vec!["TNG".to_string()];
        assert_eq!(typed_identifiers_for("utf-8 and TNG-2, iso-8601", &keys), vec!["TNG-2"]);
        assert_eq!(typed_identifiers_for("utf-8", &["UTF".to_string()]), vec!["UTF-8"]);
    }

    #[test]
    fn channel_slugs_are_slack_names() {
        assert_eq!(channel_slug("Faster search: v2!"), "faster-search-v2");
        assert_eq!(channel_slug("!!"), "project");
    }
}
