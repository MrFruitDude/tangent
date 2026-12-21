//! Automation access controls and capabilities (AUTO-34 to AUTO-42, AUTO-49).
//!
//! Every rule here is enforced where the run acts (`runs.rs` `RunHooks`, `execute`) or where the
//! automation is saved (`mod.rs` `before_write`), never only in the apps.
//!
//! - **Who can edit** (`automations.editors`, AUTO-34): `everyone` (whoever may manage
//!   automations in its place, the default), `admins` (workspace admins and owners; for a team
//!   automation also the team's owners) or `owner` (only its owner; workspace admins step in
//!   once the owner is no longer active, so nothing is orphaned). Checked on every update and on
//!   the webhook secret calls.
//! - **Team access** (`access.teams`, AUTO-35): the teams a run may read and write. `null` is
//!   the default for its place: a workspace or public-team automation gets every public team; a
//!   private-team automation gets its team plus that team's non-private sub-teams (nested private
//!   teams excluded). A list names the teams. Reads use the owner's access narrowed to those
//!   teams; writes are checked per tool. Workspace-level records (initiatives) stay writable when
//!   the owner sees them, whichever teams are picked (kept from wave 10).
//! - **Capabilities** (`automations.capabilities`):
//!   - `reasoning` (AUTO-36): `auto`, `low`, `medium` or `high`, passed to the AI gateway, which
//!     turns it into the provider's own setting (`ai::providers::apply_reasoning`).
//!   - `web` (AUTO-37): offers `web_fetch` (public pages only, `outbound::guard`).
//!   - `code` (AUTO-38): `none`, `read` (`read_code`, `read_pull_request`) or `write` (also
//!     `start_coding_session`, which delegates an issue to a coding agent with the repository
//!     and instructions). Any code access needs the workspace's repository list (AUTO-39,
//!     `codehost` `automation_repos`, admins, Settings › Automations); every code tool checks
//!     the repository is on it. Pull request triggers need code access (read by default).
//!   - `synced_threads` (AUTO-40): writing to an issue whose thread is synced with an outside
//!     app (a synced chat thread) is refused unless this is on.
//!   - `sources` (AUTO-41): external origins this automation accepts; each must be on the
//!     workspace's trusted list (`automations_trusted_sources`, owners). An event or triage run
//!     on an issue that came from Slack, email, an inbound webhook or GitHub fails unless its
//!     origin is trusted in both places or a workspace member filed it.
//!   - `outside_trigger` (AUTO-42, default on): off confines writes to the item that started
//!     the run. It does not apply to scheduled or webhook runs, or runs without an item.
//!   - `connectors` (AUTO-23 to AUTO-25): MCP connectors the run may call with its owner's
//!     account, which tools of each, and which calls skip approval (`agent::connectors`).
//!   - `admin` (AUTO-49): workspace administration tools (`list_suspended_users`,
//!     `reactivate_user`). Only admins switch it on (or change an automation that has it), and a
//!     run only gets the tools while its owner is still an admin.

use crate::Store;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value as Json, json};
use std::collections::HashSet;

pub const EDITORS: &[&str] = &["everyone", "admins", "owner"];
pub const REASONING: &[&str] = &["auto", "low", "medium", "high"];
pub const CODE: &[&str] = &["none", "read", "write"];
/// External issue origins a workspace can trust (`issues.source` values), with their names.
pub const EXTERNAL_SOURCES: &[(&str, &str)] = &[("slack", "Slack"), ("email", "Email"), ("inbound", "Inbound webhooks"), ("github", "GitHub")];
/// Tools only capabilities offer.
pub const TOOLS: &[&str] = &[
    "web_fetch",
    "read_code",
    "read_pull_request",
    "start_coding_session",
    "list_suspended_users",
    "reactivate_user",
    "delegate_issue",
    // The Slack connector (slack.rs, AUTO-21).
    "slack_list_channels",
    "slack_read_channel",
    "slack_read_message",
    "slack_post_message",
    "slack_add_reaction",
    "slack_remove_reaction",
    "slack_send_dm",
];
/// Capability tools that only read (dry runs and read-only automations still run them).
pub const READS: &[&str] = &["web_fetch", "read_code", "read_pull_request", "list_suspended_users", "slack_list_channels", "slack_read_channel", "slack_read_message"];

/// One automation's capabilities, with defaults filled in.
#[derive(Clone, Debug, PartialEq)]
pub struct Caps {
    pub reasoning: String,
    pub web: bool,
    pub code: String,
    /// Explicit opt-in to hosted drafts, restricted to this repository.
    pub coding_repo: Option<String>,
    pub synced_threads: bool,
    pub sources: Vec<String>,
    pub outside_trigger: bool,
    pub admin: bool,
    /// The Slack workspace its Slack connector uses (AUTO-21).
    pub slack: Option<String>,
}

impl Default for Caps {
    fn default() -> Self {
        Caps { reasoning: "auto".into(), web: false, code: "none".into(), coding_repo: None, synced_threads: false, sources: vec![], outside_trigger: true, admin: false, slack: None }
    }
}

impl Caps {
    pub fn of(v: &Json) -> Caps {
        let d = Caps::default();
        Caps {
            reasoning: v["reasoning"].as_str().filter(|r| REASONING.contains(r)).unwrap_or(&d.reasoning).to_string(),
            web: v["web"].as_bool().unwrap_or(d.web),
            code: v["code"].as_str().filter(|r| CODE.contains(r)).unwrap_or(&d.code).to_string(),
            coding_repo: v["coding_repo"].as_str().filter(|s| !s.is_empty()).map(str::to_owned),
            synced_threads: v["synced_threads"].as_bool().unwrap_or(d.synced_threads),
            sources: v["sources"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect(),
            outside_trigger: v["outside_trigger"].as_bool().unwrap_or(d.outside_trigger),
            admin: v["admin"].as_bool().unwrap_or(d.admin),
            slack: v["slack"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        }
    }

    pub fn json(&self) -> Json {
        let mut out = json!({
            "reasoning": self.reasoning, "web": self.web, "code": self.code, "synced_threads": self.synced_threads,
            "sources": self.sources, "outside_trigger": self.outside_trigger, "admin": self.admin, "slack": self.slack,
        });
        // Keep legacy rows stable when a client explicitly clears the optional repository.
        if let Some(repo) = &self.coding_repo {
            out["coding_repo"] = json!(repo);
        }
        out
    }

    pub fn reads_code(&self) -> bool {
        self.code != "none"
    }
}

// ---- workspace settings ---------------------------------------------------------------------------

/// The external origins workspace owners trust to trigger automations (AUTO-41).
pub fn trusted_sources(c: &Connection) -> Vec<String> {
    crate::audit::setting(c, "automations_trusted_sources").ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// The repositories automations may access (AUTO-39): the code-host setting pull request
/// triggers already use.
pub fn repos(c: &Connection) -> Vec<String> {
    crate::codehost::Settings::read(c).map(|s| s.automation_repos).unwrap_or_default()
}

pub fn repo_allowed(c: &Connection, repo: &str) -> bool {
    repos(c).iter().any(|r| r == "*" || r.eq_ignore_ascii_case(repo.trim()))
}

// ---- saving ---------------------------------------------------------------------------------------

/// Check `editors` (AUTO-34).
pub fn normalize_editors(v: &Json) -> Result<Json, String> {
    match v {
        Json::Null => Ok(json!("everyone")),
        Json::String(s) if EDITORS.contains(&s.as_str()) => Ok(json!(s)),
        _ => Err("editors must be everyone, admins or owner".into()),
    }
}

/// Merge and check capabilities. `given` is what the write sends (`None`: unchanged), `before`
/// the saved ones, `trigger` the automation's trigger as it will be.
pub fn normalize(c: &Connection, given: Option<&Json>, before: Option<&Json>, trigger: &Json) -> Result<Json, String> {
    let mut merged: Map<String, Json> = before.and_then(Json::as_object).cloned().unwrap_or_default();
    let explicit_code = given.is_some_and(|g| g.get("code").is_some()) || before.is_some_and(|b| b.get("code").is_some_and(|c| !c.is_null()));
    match given {
        None | Some(Json::Null) => {}
        Some(Json::Object(g)) => {
            for (k, v) in g {
                if !["reasoning", "web", "code", "coding_repo", "synced_threads", "sources", "outside_trigger", "admin", "connectors", "slack"].contains(&k.as_str()) {
                    return Err(format!("'{k}' is not an automation capability"));
                }
                merged.insert(k.clone(), v.clone());
            }
        }
        Some(_) => return Err("capabilities must be an object".into()),
    }
    let m = Json::Object(merged.clone());
    let s = |k: &str, allowed: &[&str], name: &str| -> Result<(), String> {
        match &m[k] {
            Json::Null => Ok(()),
            Json::String(v) if allowed.contains(&v.as_str()) => Ok(()),
            _ => Err(format!("{name} must be one of {}", allowed.join(", "))),
        }
    };
    s("reasoning", REASONING, "reasoning")?;
    s("code", CODE, "code access")?;
    for k in ["web", "synced_threads", "outside_trigger", "admin"] {
        if !m[k].is_null() && !m[k].is_boolean() {
            return Err(format!("{k} must be true or false"));
        }
    }
    if !m["sources"].is_null() && !m["sources"].is_array() {
        return Err("sources is a list of trusted trigger sources".into());
    }
    let mut caps = Caps::of(&m);
    // Pull request triggers read code.
    if trigger["type"] == "pull_request" {
        if !explicit_code {
            caps.code = "read".into();
        } else if caps.code == "none" {
            return Err("pull request triggers need code access (Read or Read & write)".into());
        }
    }
    // The Slack connector (AUTO-21): one connected Slack workspace; a Slack trigger brings its own.
    if !m["slack"].is_null() && !m["slack"].is_string() {
        return Err("slack is a Slack workspace id".into());
    }
    if trigger["type"] == "slack" && caps.slack.is_none() {
        caps.slack = trigger["workspace_id"].as_str().map(str::to_string);
    }
    if let Some(w) = &caps.slack
        && let Some(why) = super::slack::refusal(c, w)
    {
        return Err(why);
    }
    if caps.reads_code() && repos(c).is_empty() {
        return Err("an admin must choose the repositories automations may access first (Settings › Automations)".into());
    }
    if !m["coding_repo"].is_null() && !m["coding_repo"].is_string() {
        return Err("Choose a repository for Tangent Code.".into());
    }
    if !caps.reads_code() {
        caps.coding_repo = None;
    }
    if let Some(repo) = &caps.coding_repo
        && !crate::ai::automation_repositories(c, None).map_err(|e| e.to_string())?.contains(repo) {
        return Err("Choose a prepared repository enabled for automations and cloud coding.".into());
    }
    let trusted = trusted_sources(c);
    caps.sources.dedup();
    if let Some(bad) = caps.sources.iter().find(|s| !trusted.contains(s)) {
        return Err(format!("{bad} isn't a trusted trigger source; a workspace owner adds it in Settings › Automations"));
    }
    let mut out = caps.json();
    // MCP connectors attached to the automation (AUTO-23 to AUTO-25), checked against its owner
    // when saved (`mod.rs`).
    let connectors = crate::agent::connectors::normalize_attached(&m["connectors"])?;
    if connectors.as_array().is_some_and(|a| !a.is_empty()) {
        out["connectors"] = connectors;
    }
    Ok(out)
}

/// Why `user` may not edit `row` under its `editors` setting (AUTO-34), if they may not.
pub fn editors_refusal(c: &Connection, user: &str, row: &Json) -> rusqlite::Result<Option<String>> {
    if user.is_empty() {
        return Ok(None);
    }
    let editors = row["editors"].as_str().unwrap_or("everyone");
    let admin = crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role);
    let owner = row["owner_id"].as_str().unwrap_or_default();
    Ok(match editors {
        "admins" => {
            let team_owner = match row["team_id"].as_str() {
                Some(t) => crate::teams::is_team_owner(c, t, user)?,
                None => false,
            };
            (!admin && !team_owner).then(|| {
                if row["team_id"].is_string() { "only workspace admins and this team's owners can edit this automation" } else { "only workspace admins can edit this automation" }.to_string()
            })
        }
        "owner" => {
            let owner_active: bool = c.query_row("SELECT active = 1 FROM users WHERE id = ?1", [owner], |r| r.get(0)).optional()?.unwrap_or(false);
            (user != owner && !(admin && !owner_active)).then(|| "only this automation's owner can edit it".to_string())
        }
        _ => None,
    })
}

/// Why `user` may not change who can edit `row`, if they may not: only its owner, workspace
/// admins and, for a team automation, the team's owners.
pub fn editors_change_refusal(c: &Connection, user: &str, row: &Json) -> rusqlite::Result<Option<String>> {
    if user.is_empty() || row["owner_id"].as_str() == Some(user) || crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role) {
        return Ok(None);
    }
    if let Some(t) = row["team_id"].as_str() {
        if crate::teams::is_team_owner(c, t, user)? {
            return Ok(None);
        }
        return Ok(Some("only the automation's owner, workspace admins and this team's owners can change who can edit it".into()));
    }
    Ok(Some("only the automation's owner and workspace admins can change who can edit it".into()))
}

// ---- team access (AUTO-35) ------------------------------------------------------------------------

/// The teams a run may read and write, and whether that is the default "all public teams" (which
/// also reaches workspace-level records).
pub fn team_scope(c: &Connection, automation: &Json) -> rusqlite::Result<(HashSet<String>, bool)> {
    if let Some(list) = automation["access"]["teams"].as_array() {
        return Ok((list.iter().filter_map(|t| t.as_str().map(str::to_string)).collect(), false));
    }
    let place = automation["team_id"].as_str();
    let private = match place {
        Some(t) => crate::access::team_is_private(c, t)?,
        None => false,
    };
    if !private {
        let ids: Vec<String> = c.prepare("SELECT id FROM teams WHERE COALESCE(private, 0) = 0 AND deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        return Ok((ids.into_iter().collect(), true));
    }
    let team = place.unwrap_or_default().to_string();
    let mut out: HashSet<String> = [team.clone()].into();
    // Sub-teams (subteams.rs): every sub-team below that isn't kept private. A sub-team of a
    // private team is private itself; "restricted" ones (the default) are those the parent's
    // members find and may join, so they count as the team's; a "private" one, and everything
    // below it, stays out.
    let mut frontier = vec![team];
    while let Some(t) = frontier.pop() {
        let kids: Vec<(String, bool, String)> = c
            .prepare_cached("SELECT id, COALESCE(private, 0), COALESCE(subteam_access, 'restricted') FROM teams WHERE parent_team_id = ?1 AND deleted_at IS NULL")?
            .query_map([&t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (k, private, access) in kids {
            if (!private || access == "restricted") && out.insert(k.clone()) {
                frontier.push(k);
            }
        }
    }
    Ok((out, false))
}

/// The owner's access narrowed to the automation's teams: what its runs may read.
pub fn run_access(c: &Connection, user: &str, automation: &Json) -> rusqlite::Result<crate::access::Access> {
    let (teams, _) = team_scope(c, automation)?;
    Ok(crate::access::Access::for_user(c, user)?.narrowed(&teams))
}

// ---- trusted trigger sources (AUTO-41) -------------------------------------------------------------

/// Why this run may not act on the issue that triggered it, if its origin isn't trusted.
pub fn source_refusal(c: &Connection, automation: &Json, run: &Json) -> rusqlite::Result<Option<String>> {
    if !matches!(run["trigger_kind"].as_str(), Some("event" | "triage")) || run["target_kind"] != "issue" {
        return Ok(None);
    }
    let Some(issue) = run["target_id"].as_str() else { return Ok(None) };
    let row: Option<(Option<String>, Option<String>)> = c.query_row("SELECT source, creator_id FROM issues WHERE id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((Some(source), creator)) = row else { return Ok(None) };
    let Some((_, name)) = EXTERNAL_SOURCES.iter().find(|(k, _)| *k == source) else { return Ok(None) };
    // Filed by a workspace member (a linked chat account, a member's email): theirs, not outside.
    if let Some(cr) = creator {
        let member: bool = c
            .query_row("SELECT COUNT(*) > 0 FROM users WHERE id = ?1 AND kind = 'person' AND active = 1 AND role IN ('owner', 'admin', 'member')", [&cr], |r| r.get(0))
            .unwrap_or(false);
        if member {
            return Ok(None);
        }
    }
    let caps = Caps::of(&automation["capabilities"]);
    if !trusted_sources(c).contains(&source) {
        return Ok(Some(format!("This issue came in from {name}, which isn't a trusted trigger source. A workspace owner can trust it in Settings › Automations.")));
    }
    if !caps.sources.contains(&source) {
        return Ok(Some(format!("This issue came in from {name}, which this automation doesn't accept. Turn it on under Trusted trigger sources in the automation's access settings.")));
    }
    Ok(None)
}

// ---- externally synced threads (AUTO-40) -----------------------------------------------------------

/// Whether `issue` has a thread synced with an outside app.
pub fn synced_externally(c: &Connection, issue: &str) -> bool {
    c.query_row("SELECT COUNT(*) > 0 FROM chat_threads WHERE issue_id = ?1 AND synced = 1", [issue], |r| r.get(0)).unwrap_or(false)
}

// ---- the tools capabilities add ----------------------------------------------------------------------

/// The tool definitions an automation with `caps` gets (its owner's role decides admin tools).
pub fn tool_specs(caps: &Caps, owner_admin: bool, write: bool) -> Vec<Json> {
    let s = |desc: &str| json!({ "type": "string", "description": desc });
    let schema_of = |p: Json, req: &[&str]| json!({ "type": "object", "properties": p, "required": req });
    let mut out = vec![];
    if caps.web {
        out.push(json!({ "name": "web_fetch", "description": "Fetch a public web page (http or https) and read its text. Anything you send in the URL leaves the workspace.", "inputSchema": schema_of(json!({ "url": s("The page's full URL.") }), &["url"]) }));
    }
    if caps.reads_code() {
        out.push(json!({ "name": "read_code", "description": "Read one file of a repository this automation may access.", "inputSchema": schema_of(json!({ "repo": s("owner/name."), "path": s("Path in the repository."), "ref": s("Branch, tag or commit (default branch when left out).") }), &["repo", "path"]) }));
        out.push(json!({ "name": "read_pull_request", "description": "Read a pull request's diff in a repository this automation may access.", "inputSchema": schema_of(json!({ "repo": s("owner/name."), "number": { "type": "integer", "description": "The pull request number." } }), &["repo", "number"]) }));
    }
    if caps.code == "write" && write {
        if let Some(repo) = &caps.coding_repo {
            out.push(json!({ "name":"start_coding_session",
                "description":format!("Start Tangent Code on {repo} to implement a change, run tests and open a draft pull request. Report that the session started, not that the change is finished."),
                "inputSchema":schema_of(json!({"issue":s("Issue identifier."),"repo":{"type":"string","enum":[repo]},"instructions":s("Specific change and tests to perform.")}), &["issue","repo","instructions"]) }));
        } else {
            out.push(json!({ "name": "start_coding_session", "description": "Start a coding session: delegate an issue to a coding agent with a repository and instructions. The agent writes the code and opens a pull request.", "inputSchema": schema_of(json!({ "issue": s("Issue identifier."), "agent": s("The coding agent's name."), "repo": s("owner/name of a repository this automation may access."), "instructions": s("What the coding agent should do.") }), &["issue", "agent", "repo", "instructions"]) }));
        }
    }
    if caps.slack.is_some() {
        out.extend(super::slack::tool_specs(write));
    }
    if write {
        out.push(json!({ "name": "delegate_issue", "description": "Hand an issue to an installed agent. The issue must have an active teammate as assignee (set one with assignee): the agent works with that person's identity.", "inputSchema": schema_of(json!({ "issue": s("Issue identifier."), "agent": s("The agent's name."), "assignee": s("Assign this teammate first (name or email), optional when the issue has one.") }), &["issue", "agent"]) }));
    }
    if caps.admin && owner_admin {
        out.push(json!({ "name": "list_suspended_users", "description": "Workspace administration: list suspended people.", "inputSchema": schema_of(json!({}), &[]) }));
        if write {
            out.push(json!({ "name": "reactivate_user", "description": "Workspace administration: reactivate a suspended person.", "inputSchema": schema_of(json!({ "user": s("Their email, name or id.") }), &["user"]) }));
        }
    }
    out
}

/// What the agent is told about its access, in the run's guidance.
pub fn guidance(caps: &Caps, all_public: bool, teams: &[String]) -> String {
    let mut s = String::from("Automation access:\n");
    s.push_str(&if all_public { "- Teams: every public team.\n".to_string() } else { format!("- Teams: only {}.\n", teams.join(", ")) });
    s.push_str(if caps.web { "- Web access: on (web_fetch).\n" } else { "- Web access: off.\n" });
    if let Some(w) = &caps.slack {
        s.push_str(&format!("- Slack: workspace {w} (find and read public channels, read a message from its link, post with @here or @channel, react, send one-way direct messages to full members). You can't read direct messages, search Slack, create channels, edit or delete messages, upload files or use canvases.\n"));
    }
    s.push_str(match caps.code.as_str() {
        "read" => "- Code: read only (read_code, read_pull_request).\n",
        "write" => "- Code: read and write (read_code, read_pull_request, start_coding_session).\n",
        _ => "- Code: none.\n",
    });
    if let Some(repo) = &caps.coding_repo {
        s.push_str(&format!("- Code tools are limited to {repo}.\n"));
    }
    if !caps.outside_trigger {
        s.push_str("- Only change the item that started this run.\n");
    }
    if !caps.synced_threads {
        s.push_str("- Don't write to issues synced with outside apps.\n");
    }
    s
}

/// Answer the arguments' issue as an id, through `access`.
fn issue_id(c: &Connection, access: &crate::access::Access, r: &str) -> Result<Json, String> {
    let row = crate::lookup::issue(c, r)?;
    if !access.sees_row(c, "issues", &row).map_err(|e| e.to_string())? {
        return Err(format!("no issue matches '{r}'"));
    }
    Ok(row)
}

/// Recheck the original run across asynchronous model and sandbox steps. The
/// parent run can finish after handing off, but cancellation or revocation wins.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CodingRun {
    pub id: String,
    pub run: String,
    pub name: String,
}

impl CodingRun {
    pub fn permits(&self, c: &Connection, user: &str, issue: &str, repo: &str) -> rusqlite::Result<bool> {
        let Some(a) = crate::store::read_row(c, &super::AUTOMATIONS, &self.id)? else { return Ok(false) };
        let Some(r) = crate::store::read_row(c, &super::AUTOMATION_RUNS, &self.run)? else { return Ok(false) };
        let caps = Caps::of(&a["capabilities"]);
        Ok(r["automation_id"] == self.id && r["run_as"] == user && r["dry_run"] == false
            && matches!(r["status"].as_str(), Some("running" | "succeeded" | "needs_approval"))
            && a["enabled"] == true && a["draft"] != true && a["owner_id"] == user && a["deleted_at"].is_null()
            && super::Settings::read(c).allows(a["team_id"].as_str())
            && a["access"]["write"] != false && caps.code == "write"
            && caps.coding_repo.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(repo))
            && repo_allowed(c, repo) && source_refusal(c, &a, &r)?.is_none()
            && (caps.synced_threads || !synced_externally(c, issue))
            && (caps.outside_trigger || matches!(r["trigger_kind"].as_str(), Some("schedule" | "webhook"))
                || r["target_id"].is_null() || (r["target_kind"] == "issue" && r["target_id"] == issue))
            && issue_id(c, &run_access(c, user, &a)?, issue).is_ok())
    }
}

/// Run capability tool `name` as `user` (the run's person) for `automation`. The run's hooks have
/// already decided it may.
pub async fn call(store: &std::sync::Arc<Store>, user: &str, automation: &Json, name: &str, args: &Map<String, Json>) -> Result<Json, String> {
    if name.starts_with("slack_") {
        return super::slack::call(store, automation, name, args).await;
    }
    if name == "delegate_issue" {
        return super::handoff::delegate_issue(store, user, automation, args);
    }
    let a = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
    match name {
        "web_fetch" => web_fetch(store, &a("url")).await,
        "read_code" | "read_pull_request" => {
            let repo = a("repo");
            if automation["capabilities"]["coding_repo"].as_str().is_some_and(|r| !r.eq_ignore_ascii_case(&repo))
                || !store.with_conn(|c| repo_allowed(c, &repo)) {
                return Err(format!("{repo} isn't a repository automations may access"));
            }
            let content = if name == "read_code" {
                let r = a("ref");
                crate::github_app::automation_code(store, &repo, Some(&a("path")), (!r.is_empty()).then_some(r.as_str()), None).await?
            } else {
                let n = args.get("number").and_then(|n| n.as_i64().or_else(|| n.as_str().and_then(|s| s.parse().ok()))).ok_or("number is the pull request number")?;
                crate::github_app::automation_code(store, &repo, None, None, Some(n)).await?
            };
            Ok(json!({ "repo": repo, "content": crate::agent::tools::clip(&content, 40_000) }))
        }
        "start_coding_session" if automation["capabilities"]["coding_repo"].is_string() => {
            let repo = a("repo");
            if !automation["capabilities"]["coding_repo"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(&repo)) {
                return Err("Choose the repository selected for this automation.".into());
            }
            let issue = store.with_conn(|c| {
                let access = run_access(c, user, automation).map_err(|e| e.to_string())?;
                issue_id(c, &access, &a("issue"))
            })?;
            let origin = CodingRun {
                id: automation["id"].as_str().ok_or("Missing automation.")?.into(),
                run: automation["_run"].as_str().ok_or("Missing automation run.")?.into(),
                name: automation["name"].as_str().unwrap_or_default().into(),
            };
            crate::ai::start_from_automation(store, user, &issue, repo, a("instructions"), origin).await
        }
        "start_coding_session" => start_coding_session(store, user, automation, args),
        "list_suspended_users" => store.with_conn(|c| -> rusqlite::Result<Json> {
            let rows: Vec<Json> = c
                .prepare("SELECT id, name, email FROM users WHERE kind = 'person' AND active = 0 AND departed_at IS NULL ORDER BY name")?
                .query_map([], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "email": r.get::<_, Option<String>>(2)? })))?
                .collect::<Result<_, _>>()?;
            Ok(json!({ "suspended": rows }))
        }).map_err(|e| e.to_string()),
        "reactivate_user" => {
            let who = a("user");
            let id: Option<String> = store.with_conn(|c| {
                c.query_row(
                    "SELECT id FROM users WHERE kind = 'person' AND active = 0 AND departed_at IS NULL AND (id = ?1 OR lower(email) = lower(?1) OR lower(name) = lower(?1))",
                    [&who],
                    |r| r.get(0),
                )
                .optional()
            }).map_err(|e| e.to_string())?;
            let Some(id) = id else { return Err(format!("no suspended person matches '{who}'")) };
            let change = crate::members::Change { role: None, active: Some(true), depart: false };
            match crate::members::change_many(store, user, crate::audit::Origin::default(), &[(id.clone(), change)]) {
                Ok(Ok(users)) => Ok(json!({ "reactivated": users.first().map(|u| json!({ "id": u["id"], "name": u["name"] })) })),
                Ok(Err((_, m))) => Err(m),
                Err(e) => Err(e.to_string()),
            }
        }
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// `web_fetch` (AUTO-37): a public page, no redirects followed, text only, clipped.
async fn web_fetch(store: &Store, url: &str) -> Result<Json, String> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| e.to_string())?;
    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(20));
    let res = client.get(url).header("user-agent", "Tangent-Automation").send().await.map_err(|_| format!("{host} could not be reached"))?;
    let status = res.status().as_u16();
    let location = res.headers().get("location").and_then(|l| l.to_str().ok()).map(str::to_string);
    let html = res.headers().get("content-type").and_then(|t| t.to_str().ok()).is_some_and(|t| t.contains("html"));
    let bytes = res.bytes().await.map_err(|_| "the page did not arrive".to_string())?;
    let raw = String::from_utf8_lossy(&bytes[..bytes.len().min(512 * 1024)]).to_string();
    let text = if html { crate::mime::html_to_text(&raw) } else { raw };
    Ok(json!({ "url": url, "status": status, "redirect": location, "content": crate::agent::tools::clip(&text, 20_000) }))
}

/// `start_coding_session` (AUTO-38, read and write): delegate the issue to a coding agent and
/// hand it the repository and instructions as the session's first prompt.
fn start_coding_session(store: &Store, user: &str, automation: &Json, args: &Map<String, Json>) -> Result<Json, String> {
    let a = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
    let (repo, agent_name, instructions) = (a("repo"), a("agent"), a("instructions"));
    if instructions.is_empty() {
        return Err("say what the coding agent should do".into());
    }
    let (issue, agent) = store.with_conn(|c| -> Result<(Json, String), String> {
        if !repo_allowed(c, &repo) {
            return Err(format!("{repo} isn't a repository automations may access"));
        }
        let access = run_access(c, user, automation).map_err(|e| e.to_string())?;
        let issue = issue_id(c, &access, &a("issue"))?;
        let team = issue["team_id"].as_str().unwrap_or_default().to_string();
        let candidates: Vec<String> = c
            .prepare("SELECT id FROM users WHERE kind = 'system' AND agent IS NOT NULL AND lower(name) = lower(?1)")
            .and_then(|mut s| s.query_map([&agent_name], |r| r.get(0))?.collect())
            .map_err(|e| e.to_string())?;
        for id in candidates {
            if let Some(ag) = crate::agent_apps::agent(c, &id).map_err(|e| e.to_string())?
                && ag.assignable
                && crate::agent_apps::reaches(c, &ag, &team).map_err(|e| e.to_string())?
            {
                return Ok((issue, id));
            }
        }
        Err(format!("no coding agent named '{agent_name}' can work in this issue's team"))
    })?;
    let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
    let m: crate::store::Mutation = serde_json::from_value(json!({ "entity": "issues", "id": issue_id, "kind": "update", "data": { "delegate_id": agent } })).map_err(|e| e.to_string())?;
    store.mutate(user, Some(super::CLIENT), &[m]).map_err(|e| e.message)?;
    let body = format!("Repository: {repo}\n\n{instructions}");
    let session = store
        .write_internal(user, |tx, ctx| -> rusqlite::Result<Option<String>> {
            let s: Option<String> = tx
                .query_row("SELECT id FROM agent_sessions WHERE issue_id = ?1 AND app_user_id = ?2 ORDER BY created_at DESC, rowid DESC LIMIT 1", [&issue_id, &agent], |r| r.get(0))
                .optional()?;
            if let Some(s) = &s {
                crate::agent_apps::prompt(tx, ctx, s, &body, None, None)?;
            }
            Ok(s)
        })
        .map_err(|e| e.to_string())?;
    let ident = store.with_conn(|c| crate::lookup::identifier(c, &issue));
    Ok(json!({ "issue": ident, "agent": agent_name, "repo": repo, "session": session }))
}
