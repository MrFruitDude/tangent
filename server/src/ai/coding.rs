//! Hosted coding access (AI-16). Workspace approval and a GitHub App installation
//! never replace the requesting person's GitHub authorization.
pub(super) mod management;
mod session;
use super::S;
use crate::{
    Store,
    access::{self, Access},
    audit,
    auth::{self, error, internal},
    github_app, pr_detail,
};
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub(crate) use session::{CODER, start_from_automation};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const KEY: &str = "hosted_coding_access";
type Reply = Result<Json<Value>, Response>;
fn deny(message: &str) -> Response {
    error(StatusCode::FORBIDDEN, message)
}
fn invalid(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, message)
}
fn changed() -> Response {
    error(
        StatusCode::CONFLICT,
        "Coding access changed. Reload and try again.",
    )
}
pub(super) fn routes() -> Router<Arc<Store>> {
    Router::new()
        .route("/api/ai/coding", get(settings).put(update))
        .route("/api/ai/coding/access", post(check))
        .route("/api/ai/coding/sessions", post(session::start))
        .route("/api/ai/coding/restart", post(session::restart))
}

#[derive(Serialize, Deserialize, Default)]
struct Policy {
    revision: u64,
    organizations: BTreeMap<String, Grant>,
}
#[derive(Serialize, Deserialize)]
struct Grant {
    organization_id: u64,
    installation: i64,
    teams: BTreeSet<String>, // empty only for an explicit workspace-wide grant
}
#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Disabled,
    Enabled,
    Teams,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    revision: u64,
    organization: String, // canonical host/login
    mode: Mode,
    teams: BTreeSet<String>,
}

fn policy(c: &Connection) -> Result<Policy, Response> {
    match audit::setting(c, KEY).map_err(internal)? {
        Some(raw) => serde_json::from_str(&raw).map_err(internal),
        None => Ok(Policy::default()),
    }
}

/// Show only prepared checkouts admitted by both code policies. Actual issue and
/// GitHub permissions are checked again for the automation owner at launch.
pub(crate) fn automation_repositories(
    c: &Connection,
    viewer: Option<&str>,
) -> rusqlite::Result<Vec<String>> {
    if let Some(user) = viewer
        && !matches!(
            auth::role_of(c, user)?.as_deref(),
            Some("owner" | "admin" | "member")
        )
    {
        return Ok(vec![]);
    }
    if super::environments::runner().is_none() || !crate::agent::enabled(c) {
        return Ok(vec![]);
    }
    let Ok(access) = policy(c) else {
        return Ok(vec![]);
    };
    let installed = github_app::code_repositories(c)?;
    let configured = super::environments::repositories();
    let allowed = crate::automations::capabilities::repos(c);
    let mut query = c.prepare("SELECT repo FROM coding_environments WHERE archived=0 AND failed=0 AND lease IS NULL AND snapshot IS NOT NULL ORDER BY repo")?;
    let mut result = Vec::new();
    for row in query.query_map([], |r| r.get::<_, String>(0))? {
        let repo = row?;
        if !configured.contains_key(&repo)
            || !github_app::valid_repo(&repo)
            || !allowed
                .iter()
                .any(|v| v == "*" || v.eq_ignore_ascii_case(&repo))
        {
            continue;
        }
        let full = format!("github.com/{repo}").to_ascii_lowercase();
        if let Some((org, _)) = full.rsplit_once('/')
            && let Some(grant) = access.organizations.get(org)
            && installed.contains(&(full, grant.installation))
        {
            // Settings lists environments for the viewer. Saving a shared automation
            // validates configuration independently of who is currently editing it.
            if let Some(user) = viewer
                && !grant.teams.is_empty()
                && !grant
                    .teams
                    .iter()
                    .any(|team| access::is_team_member(c, team, user).unwrap_or(false))
            {
                continue;
            }
            result.push(repo);
        }
    }
    Ok(result)
}

fn identity(c: &Connection, user: &str) -> Result<Option<(String, String)>, Response> {
    c.query_row("SELECT external_id,login FROM user_identities WHERE user_id=? AND provider='github' AND login IS NOT NULL",[user], |r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)
}

fn teams(c: &Connection) -> rusqlite::Result<BTreeMap<String, Value>> {
    c.prepare("SELECT id,key,name FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL")?
        .query_map([], |r| {
            let id: String = r.get(0)?;
            Ok((
                id.clone(),
                json!({"id":id,"key":r.get::<_,String>(1)?,"name":r.get::<_,String>(2)?}),
            ))
        })?
        .collect()
}

fn organizations(c: &Connection) -> Result<BTreeMap<String, i64>, Response> {
    Ok(github_app::code_repositories(c)
        .map_err(internal)?
        .into_iter()
        .filter_map(|(id, installation)| Some((id.rsplit_once('/')?.0.to_owned(), installation)))
        .collect())
}

fn view(store: &Store, user: &str) -> Reply {
    store.with_conn(|c|{
        if !auth::role_of(c,user).map_err(internal)?.as_deref().is_some_and(access::is_admin_role){return Err(deny("Admin access required."));}
        let p=policy(c)?;
        let current=organizations(c)?;
        let available=teams(c).map_err(internal)?;
        let ids:BTreeSet<_>=current.keys().chain(p.organizations.keys()).collect();
        let rows:Vec<_>=ids.into_iter().map(|id|{
            let grant=p.organizations.get(id);
            let mode=match grant {None=>"disabled",Some(g) if g.teams.is_empty()=>"enabled",Some(_)=>"teams"};
            let live=current.get(id).is_some_and(|i|grant.is_none_or(|g|g.installation==*i));
            json!({"id":id,"mode":mode,"connected":live,"teams":grant.map(|g| &g.teams).cloned().unwrap_or_default()})
        }).collect();
        Ok(Json(json!({"revision":p.revision,"organizations":rows,"teams":available.into_values().collect::<Vec<_>>(),
            "login":identity(c,user)?.map(|(_,login)|login)})))
    })
}
async fn settings(axum::extract::State(store): S, h: HeaderMap) -> Reply {
    let user = auth::admin(&store, &h)?;
    view(&store, &user)
}

struct GitHub {
    host: github_app::Host,
    token: String,
    identity: (String, String),
}
impl GitHub {
    async fn get(&self, store: &Store, path: &str) -> Result<Value, Response> {
        pr_detail::call_as(store,None,&self.token,reqwest::Method::GET,&format!("{}{path}",self.host.api_url),None)
            .await.map(|(v,_)|v).map_err(|_|deny("GitHub couldn’t verify access. Check your connected account and GitHub App permissions."))
    }
    async fn linked(store: &Store, user: &str, domain: &str) -> Result<Self, Response> {
        let missing = || deny("Connect your GitHub account in Settings → Account.");
        let identity = store
            .with_conn(|c| identity(c, user))?
            .ok_or_else(missing)?;
        let host = github_app::host_by_domain(store, domain)
            .map_err(internal)?
            .filter(|h| !h.is_server())
            .ok_or_else(|| deny("Connect a supported GitHub App with code access."))?;
        let (token, _) = pr_detail::user_token(store, &host, user)
            .await
            .ok_or_else(missing)?;
        let gh = Self {
            host,
            token,
            identity,
        };
        let account = gh.get(store, "/user").await?;
        if account["id"].as_u64().map(|v| v.to_string()).as_deref() != Some(gh.identity.0.as_str())
        {
            return Err(deny(
                "Reconnect GitHub. The linked account and GitHub token do not match.",
            ));
        }
        Ok(gh)
    }
}

async fn update(axum::extract::State(store): S, h: HeaderMap, body: Bytes) -> Reply {
    let user = auth::admin(&store, &h)?;
    let edit: Edit =
        serde_json::from_slice(&body).map_err(|_| invalid("Invalid coding settings."))?;
    if (edit.mode == Mode::Teams) == edit.teams.is_empty() {
        return Err(invalid(
            "Select teams for restricted access. Clear the selection for other modes.",
        ));
    }
    let (host, org) = edit
        .organization
        .split_once('/')
        .ok_or_else(|| invalid("Choose a GitHub organization."))?;
    let verified = if edit.mode == Mode::Disabled {
        None
    } else {
        let installation = store
            .with_conn(|c| organizations(c))?
            .get(&edit.organization)
            .copied()
            .ok_or_else(|| invalid("Grant code access to an installed repository first."))?;
        let gh = GitHub::linked(&store, &user, host).await?;
        let membership = gh
            .get(&store, &format!("/user/memberships/orgs/{org}"))
            .await?;
        let organization = &membership["organization"];
        if membership["state"] != "active"
            || membership["role"] != "admin"
            || !organization["login"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(org))
        {
            return Err(deny(
                "A GitHub organization owner must enable coding access.",
            ));
        }
        let id = organization["id"]
            .as_u64()
            .ok_or_else(|| deny("GitHub did not confirm the organization."))?;
        Some((
            gh.identity,
            Grant {
                organization_id: id,
                installation,
                teams: edit.teams,
            },
        ))
    };
    let now = store.now_ms();
    store.with_conn(|c| -> Result<(), Response> {
        let tx = c.unchecked_transaction().map_err(internal)?;
        let mut p = policy(&tx)?;
        if p.revision != edit.revision
            || !auth::role_of(&tx, &user)
                .map_err(internal)?
                .as_deref()
                .is_some_and(access::is_admin_role)
        {
            return Err(changed());
        }
        let mut detail = json!({"organization":edit.organization,"enabled":verified.is_some()});
        if let Some((person, grant)) = verified {
            if identity(&tx, &user)? != Some(person)
                || organizations(&tx)?.get(&edit.organization) != Some(&grant.installation)
            {
                return Err(changed());
            }
            let valid = teams(&tx).map_err(internal)?;
            if grant.teams.iter().any(|id| !valid.contains_key(id)) {
                return Err(invalid("Select current workspace teams."));
            }
            detail["teams"] = json!(grant.teams);
            p.organizations.insert(edit.organization, grant);
        } else if p.organizations.remove(&edit.organization).is_none() {
            return Err(changed());
        }
        p.revision += 1;
        audit::set_setting(
            &tx,
            KEY,
            Some(&serde_json::to_string(&p).map_err(internal)?),
        )
        .map_err(internal)?;
        audit::log(
            &tx,
            &audit::Origin::from_headers(&h),
            now,
            "workspace.coding_access_changed",
            Some(&user),
            None,
            detail,
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)
    })?;
    view(&store, &user)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    issue: String,
    repository: String,
}

#[derive(PartialEq)]
struct AccessCheck {
    revision: u64,
    organization_id: u64,
    issue_id: String,
    team: String,
    installation: i64,
}

fn local(
    c: &Connection,
    user: &str,
    issue: &str,
    repository: &str,
) -> Result<AccessCheck, Response> {
    if !crate::agent::enabled(c)
        || !matches!(
            auth::role_of(c, user).map_err(internal)?.as_deref(),
            Some("owner" | "admin" | "member")
        )
    {
        return Err(deny(
            "Coding requires an active workspace member and an enabled agent.",
        ));
    }
    let issue = crate::lookup::issue(c, issue).map_err(|_| deny("Choose an accessible issue."))?;
    let access = Access::for_user(c, user).map_err(internal)?;
    let team = issue["team_id"].as_str().unwrap_or_default();
    if !access.sees_team(team)
        || !c.query_row("SELECT EXISTS(SELECT 1 FROM teams WHERE id=? AND deleted_at IS NULL AND retired_at IS NULL)", [team], |r| r.get::<_,bool>(0)).map_err(internal)?
        || !issue["archived_at"].is_null() || !issue["deleted_at"].is_null()
    {
        return Err(deny("Choose an accessible issue."));
    }
    let unavailable = || deny("Coding is unavailable for this team or repository.");
    let policy = policy(c)?;
    let grant = repository
        .rsplit_once('/')
        .and_then(|(org, _)| policy.organizations.get(org))
        .ok_or_else(unavailable)?;
    if !grant.teams.is_empty()
        && (!grant.teams.contains(team)
            || !access::is_team_member(c, team, user).map_err(internal)?)
    {
        return Err(unavailable());
    }
    if !github_app::code_repositories(c)
        .map_err(internal)?
        .contains(&(repository.to_string(), grant.installation))
    {
        return Err(unavailable());
    }
    Ok(AccessCheck {
        revision: policy.revision,
        organization_id: grant.organization_id,
        issue_id: issue["id"].as_str().unwrap_or_default().into(),
        team: team.into(),
        installation: grant.installation,
    })
}

fn writer(remote: &Value, repo: &str, organization: u64) -> bool {
    remote["owner"]["id"].as_u64() == Some(organization)
        && remote["full_name"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case(repo))
        && remote["permissions"]["push"] == true
}

// Session admission must perform the same live check. A client-side preview is never a grant.
async fn authorize(
    store: &Store,
    user: &str,
    issue: &str,
    repository: &str,
) -> Result<(AccessCheck, GitHub, Value), Response> {
    let (domain, repo) = repository
        .split_once('/')
        .filter(|(_, repo)| github_app::valid_repo(repo))
        .ok_or_else(|| invalid("Enter a GitHub repository as owner/name."))?;
    let access = store.with_conn(|c| local(c, user, issue, repository))?;
    let gh = GitHub::linked(store, user, domain).await?;
    let remote = gh.get(store, &format!("/repos/{repo}")).await?;
    if !writer(&remote, repo, access.organization_id) {
        return Err(deny(
            "Your connected GitHub account needs write access to this repository.",
        ));
    }
    store.with_conn(|c| {
        if identity(c, user)? != Some(gh.identity.clone())
            || local(c, user, issue, repository)? != access
        {
            return Err(changed());
        }
        Ok((access, gh, remote))
    })
}

async fn check(axum::extract::State(store): S, h: HeaderMap, body: Bytes) -> Reply {
    let user = auth::signed_in(&store, &h)?;
    let request: Request =
        serde_json::from_slice(&body).map_err(|_| invalid("Choose an issue and repository."))?;
    let mut repo = request.repository.trim().to_ascii_lowercase();
    if github_app::valid_repo(&repo) {
        repo = format!("github.com/{repo}");
    }
    let (access, _, _) = authorize(&store, &user, &request.issue, &repo).await?;
    Ok(Json(
        json!({"issue":access.issue_id,"repository":repo,"allowed":true}),
    ))
}
