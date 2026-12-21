//! Server-only coding environment settings. The client can select a repository by
//! name, never supply a checkout path, container image or host command.
use super::{S, catalog, coding::management::Management};
use crate::{
    Store,
    auth::{error, internal},
    connections,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use uuid::Uuid;

pub(super) fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS coding_environments(
        id TEXT PRIMARY KEY, repo TEXT NOT NULL, creator TEXT NOT NULL,
        revision INTEGER NOT NULL, sealed TEXT NOT NULL,
        archived INTEGER NOT NULL DEFAULT 0, snapshot TEXT, lease TEXT,
        started INTEGER, failed INTEGER NOT NULL DEFAULT 0);
        CREATE UNIQUE INDEX IF NOT EXISTS coding_active_repo ON coding_environments(repo) WHERE archived=0;")?;
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('coding_environments') WHERE name='guide')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        c.execute_batch("ALTER TABLE coding_environments ADD COLUMN guide TEXT;")?;
    }
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('coding_environments') WHERE name='owners')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        c.execute_batch("ALTER TABLE coding_environments ADD COLUMN owners TEXT;")?;
    }
    Ok(())
}

pub(super) fn routes() -> Router<Arc<Store>> {
    Router::new()
        .route("/api/ai/environments", get(list).post(save))
        .route("/api/ai/environments/detect", post(detect))
        .route("/api/ai/environments/{id}/{action}", post(action))
}

const RUNTIMES: &[&str] = &[
    "node:22-alpine",
    "node:24-alpine",
    "python:3.12-alpine",
    "python:3.13-alpine",
    "ruby:3.4-alpine",
    "golang:1.24-alpine",
    "rust:1.89-alpine",
    "php:8.4-cli-alpine",
    "oven/bun:1-alpine",
    "denoland/deno:alpine",
    "eclipse-temurin:21-jdk-alpine",
    "mcr.microsoft.com/dotnet/sdk:9.0-alpine",
];
const SERVICES: &[&str] = &[
    "redis:7-alpine",
    "postgres:16-alpine",
    "mongo:8",
    "clickhouse/clickhouse-server:25.8",
];
const SIZES: &[&str] = &["small", "medium", "large"];
const LEASE_MS: i64 = 360_000;
type Reply = Result<Json<Value>, Response>;
fn bad(msg: &str) -> Response {
    error(StatusCode::BAD_REQUEST, msg)
}
fn stale() -> Response {
    error(
        StatusCode::CONFLICT,
        "Environment changed, archived or preparing. Reload and try again.",
    )
}
pub(super) fn repositories() -> BTreeMap<String, String> {
    let mut repos = std::env::var("TANGENT_CODING_REPOSITORIES")
        .ok()
        .and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s).ok())
        .unwrap_or_default();
    repos.retain(|name, path| !name.is_empty() && std::path::Path::new(path).is_absolute());
    repos
}
pub(super) fn runner() -> Option<String> {
    std::env::var("TANGENT_CODING_RUNNER")
        .ok()
        .filter(|p| std::path::Path::new(p).is_absolute() && std::path::Path::new(p).is_file())
}

#[derive(Serialize, Deserialize)]
struct Variable {
    name: String,
    value: Option<String>,
    secret: bool,
}
#[derive(Serialize, Deserialize)]
struct File {
    path: String,
    contents: String,
}
#[derive(Serialize, Deserialize)]
struct Config {
    runtime: String,
    // Older clients omit this key. An explicit empty array removes extra tools.
    #[serde(default)]
    extra_runtimes: Option<Vec<String>>,
    services: Vec<String>,
    size: String,
    agent: String,
    model: String,
    variables: Vec<Variable>,
    files: Vec<File>,
    // Old sealed settings and clients keep their script-only behavior.
    #[serde(default)]
    auto_install: bool,
    #[serde(default)]
    repository_skills: bool,
    prepare: String,
    guidance: String,
}
#[derive(Deserialize)]
struct Draft {
    id: String,
    revision: i64,
    repo: String,
    config: Config,
}
impl Config {
    fn runtime_summary(&self) -> String {
        std::iter::once(self.runtime.as_str())
            .chain(self.extra_runtimes.iter().flatten().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" + ")
    }

    fn validate(&mut self, old: Option<&Config>) -> Result<(), Response> {
        if self.extra_runtimes.is_none() {
            self.extra_runtimes = Some(
                old.and_then(|c| c.extra_runtimes.clone())
                    .unwrap_or_default(),
            );
        }
        let mut tools = HashSet::new();
        for image in std::iter::once(&self.runtime).chain(self.extra_runtimes.iter().flatten()) {
            if !RUNTIMES.contains(&image.as_str()) || !tools.insert(image.split(':').next()) {
                return Err(bad("Choose one supported version per runtime."));
            }
        }
        if !SIZES.contains(&self.size.as_str())
            || !["auto", "codex", "claude", "codex_cli"].contains(&self.agent.as_str())
            || self
                .services
                .iter()
                .any(|s| !SERVICES.contains(&s.as_str()))
            || self.services.iter().collect::<HashSet<_>>().len() != self.services.len()
        {
            return Err(bad("Choose a supported runtime, service, agent and size."));
        }
        let mut names = HashSet::new();
        for var in &mut self.variables {
            let name = var.name.as_str();
            if name.is_empty()
                || name.len() > 128
                || name.as_bytes()[0].is_ascii_digit()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || [
                    "HOME", "PATH", "PWD", "SHELL", "USER", "IFS", "ENV", "BASH_ENV",
                ]
                .contains(&name)
                || !names.insert(name)
            {
                return Err(bad(
                    "Use unique variable names with letters, digits and underscores. System names are reserved.",
                ));
            }
            // A blank field on an existing secret means retain. Never allow
            // renaming or changing visibility to retrieve a stored value.
            if var.value.is_none() && var.secret {
                var.value = old
                    .and_then(|o| o.variables.iter().find(|v| v.secret && v.name == name))
                    .and_then(|v| v.value.clone());
            }
            if var
                .value
                .as_ref()
                .is_none_or(|v| v.contains('\0') || (var.secret && v.is_empty()))
            {
                return Err(bad("Enter a value for each new secret."));
            }
        }
        let mut paths = HashSet::new();
        for file in &self.files {
            let path = file.path.as_str();
            if path.len() > 240
                || path
                    .split('/')
                    .any(|part| matches!(part, "" | "." | "..") || part.len() > 90)
                || path.split('/').next() == Some("repo")
                || !path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-./@".contains(&b))
                || !paths.insert(path)
            {
                return Err(bad(
                    "Use unique paths relative to home, outside repo, such as .npmrc.",
                ));
            }
        }
        if paths
            .iter()
            .any(|p| p.match_indices('/').any(|(i, _)| paths.contains(&p[..i])))
        {
            return Err(bad("A file cannot also be a folder."));
        }
        Ok(())
    }
}
fn read_config(key: &[u8; 32], id: &str, encrypted: &str) -> Result<Config, Response> {
    let bytes = connections::open_sealed(key, id, encrypted).map_err(internal)?;
    serde_json::from_slice(&bytes).map_err(|_| internal("Invalid environment settings"))
}
fn denied() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "Only environment owners with repository write access and workspace admins can manage this environment.",
    )
}

// NULL owners in older rows (and newly created rows) means the creator alone.
fn managers(c: &Connection, id: &str) -> Result<(String, BTreeSet<String>), Response> {
    let (repo, raw) = c
        .query_row(
            "SELECT repo,COALESCE(owners,json_array(creator)) FROM coding_environments WHERE id=?",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(internal)?
        .ok_or_else(stale)?;
    Ok((repo, serde_json::from_str(&raw).map_err(internal)?))
}

fn authorize(c: &Connection, rights: &Management, id: &str) -> Result<BTreeSet<String>, Response> {
    rights.recheck(c)?;
    let (repo, owners) = managers(c, id)?;
    if !rights.manages(&repo, &owners) {
        return Err(denied());
    }
    Ok(owners)
}

fn view(store: &Store, rights: &Management) -> Reply {
    let key = connections::key(store).map_err(internal)?;
    let cutoff = store.now_ms() - LEASE_MS;
    store.with_conn(|c| {
        rights.recheck(c)?;
        let mut repos = repositories();
        repos.retain(|repo,_|rights.repository(repo));
        let mut q=c.prepare("SELECT id,repo,revision,sealed,archived,CASE WHEN archived THEN 'Archived'
            WHEN lease IS NOT NULL AND started>?1 THEN 'Preparing' WHEN failed OR lease IS NOT NULL THEN 'Failed'
            WHEN snapshot IS NOT NULL THEN 'Ready' ELSE 'Needs refresh' END,COALESCE(owners,json_array(creator))
            FROM coding_environments ORDER BY archived,repo,revision DESC").map_err(internal)?;
        let mut rows=q.query([cutoff]).map_err(internal)?;
        let mut environments = vec![];
        while let Some(row)=rows.next().map_err(internal)? {
            let repo:String=row.get(1).map_err(internal)?;
            let archived:bool=row.get(4).map_err(internal)?;
            let owners:BTreeSet<String>=serde_json::from_str(&row.get::<_,String>(6).map_err(internal)?).map_err(internal)?;
            if !rights.manages(&repo,&owners) {
                if !archived { repos.remove(&repo); }
                continue;
            }
            let id:String=row.get(0).map_err(internal)?;
            let revision:i64=row.get(2).map_err(internal)?;
            let state:String=row.get(5).map_err(internal)?;
            let mut config = read_config(&key, &id, &row.get::<_,String>(3).map_err(internal)?)?;
            for v in &mut config.variables {
                if v.secret { v.value = None; }
            }
            environments.push(json!({"id":id,"repo":repo,"revision":revision,"archived":archived,"state":state,"config":config,"owners":owners}));
        }
        let enabled = catalog::all(c).map_err(internal)?;
        let codex_models: Vec<_> = enabled.iter().filter(|m| m.enabled && m.family == "openai").map(|m| m.id.clone()).collect();
        let models: BTreeMap<_,_>=enabled.into_iter()
            .filter(|m|m.enabled).map(|m|(m.id,m.label)).collect();
        Ok(Json(json!({"environments":environments,"repositories":repos.into_keys().collect::<Vec<_>>(),
            "runner":runner().is_some(),"codex_cli":codex_binary().is_some(),"codex_models":codex_models,"multiple_runtimes":true,"runtimes":RUNTIMES,"services":SERVICES,"sizes":SIZES,"models":models})))
    })
}

async fn list(State(store): S, h: HeaderMap) -> Reply {
    let rights = Management::load(&store, &h, None).await?;
    view(&store, &rights)
}
fn parse<T: serde::de::DeserializeOwned>(bytes: &Bytes) -> Result<T, Response> {
    if bytes.len() > 262144 {
        return Err(bad("Environment settings exceed 256 KB."));
    }
    serde_json::from_slice(bytes).map_err(|_| bad("Invalid environment settings."))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detection {
    repo: String,
}

#[derive(Serialize, Deserialize)]
struct InstallPlan {
    manifest: String,
    runtimes: Vec<String>,
    command: String,
    warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

// Only the operator's runner sees the checkout. No secret values, preparation
// scripts, directory names or credentials are needed to preview an installation.
async fn detect(State(store): S, h: HeaderMap, bytes: Bytes) -> Reply {
    let rights = Management::load(&store, &h, None).await?;
    let request: Detection = parse(&bytes)?;
    if !rights.repository(&request.repo) {
        return Err(denied());
    }
    let checkout = repositories()
        .remove(&request.repo)
        .ok_or_else(|| bad("Choose a repository enabled by the server operator."))?;
    let path = runner().ok_or_else(|| bad("Enable a coding runner to detect dependencies."))?;
    let job = json!({"action":"detect","checkout":checkout});
    let plans = tokio::time::timeout(Duration::from_secs(10), inspect(&path, job))
        .await.ok().flatten()
        .ok_or_else(|| bad("Couldn’t detect dependencies. Check the checkout and runner, or use a Prepare script."))?;
    Ok(Json(json!({"plans":plans})))
}

async fn inspect(path: &str, job: Value) -> Option<Vec<InstallPlan>> {
    let report = runner_output(path, job, 16384).await?;
    let plans: Vec<InstallPlan> = serde_json::from_slice(&report).ok()?;
    plans
        .iter()
        .all(|p| {
            !p.runtimes.is_empty() && p.runtimes.iter().all(|r| RUNTIMES.contains(&r.as_str()))
        })
        .then_some(plans)
}

async fn runner_output(path: &str, job: Value, limit: usize) -> Option<Vec<u8>> {
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    child
        .stdin
        .take()?
        .write_all(&serde_json::to_vec(&job).ok()?)
        .await
        .ok()?;
    let mut report = vec![];
    child
        .stdout
        .take()?
        .take(limit as u64 + 1)
        .read_to_end(&mut report)
        .await
        .ok()?;
    if report.len() > limit || !child.wait().await.ok()?.success() {
        return None;
    }
    Some(report)
}

async fn save(State(store): S, h: HeaderMap, bytes: Bytes) -> Reply {
    let Draft {
        id,
        revision,
        repo,
        mut config,
    } = parse(&bytes)?;
    let rights = Management::load(&store, &h, id.is_empty().then_some(&repo)).await?;
    if !id.is_empty() {
        store.with_conn(|c| authorize(c, &rights, &id))?;
    }
    if !repositories().contains_key(&repo) {
        return Err(bad("Choose a repository enabled by the server operator."));
    }
    if config.agent == "codex_cli" && codex_binary().is_none() {
        return Err(bad("Ask the server operator to configure Codex CLI or choose another agent."));
    }
    if !config.model.is_empty()
        && !store
            .with_conn(catalog::all)
            .map_err(internal)?
            .iter()
            .any(|m| m.enabled && m.id == config.model && (config.agent != "codex_cli" || m.family == "openai"))
    {
        return Err(bad("Choose an enabled coding model."));
    }
    let key = connections::key(&store).map_err(internal)?;
    let creating = id.is_empty();
    let id = if creating {
        Uuid::new_v4().to_string()
    } else {
        id
    };
    let old = if creating {
        None
    } else {
        let sealed=store.with_conn(|c|c.query_row("SELECT sealed FROM coding_environments WHERE id=? AND revision=? AND repo=? AND archived=0",params![id,revision,repo],|r|r.get::<_,String>(0)).optional()).map_err(internal)?.ok_or_else(stale)?;
        Some(read_config(&key, &id, &sealed)?)
    };
    config.validate(old.as_ref())?;
    let raw = serde_json::to_vec(&config).map_err(internal)?;
    if raw.len() > 262144 {
        return Err(bad("Environment settings exceed 256 KB."));
    }
    let sealed = connections::seal(&key, &id, &raw).map_err(internal)?;
    let cutoff = store.now_ms() - LEASE_MS;
    let updated=store.with_conn(|c| -> Result<_,Response> {
        if creating {
            rights.recheck(c)?;
            c.execute("INSERT OR IGNORE INTO coding_environments(id,repo,creator,revision,sealed) VALUES(?,?,?,1,?)",params![id,repo,rights.user,sealed]).map_err(internal)
        } else {
            authorize(c,&rights,&id)?;
            c.execute("UPDATE coding_environments SET sealed=?,revision=revision+1,failed=0,lease=NULL,snapshot=NULL,guide=NULL WHERE id=? AND revision=? AND archived=0 AND (lease IS NULL OR started<=?)",params![sealed,id,revision,cutoff]).map_err(internal)
        }
    })?;
    if updated == 0 {
        return Err(if creating {
            error(
                StatusCode::CONFLICT,
                "This repository already has an active environment.",
            )
        } else {
            stale()
        });
    }
    if !creating {
        discard(&id, revision);
    }
    view(&store, &rights)
}

#[derive(Deserialize)]
struct RepositoryGuide {
    root: String,
    skills: BTreeMap<String, String>,
}

impl RepositoryGuide {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let guide: Self = serde_json::from_slice(bytes).ok()?;
        (guide.root.len() <= 16384
            && guide.skills.len() <= 32
            && guide.skills.iter().all(|(name, body)| {
                !name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    && !body.trim().is_empty()
                    && body.len() <= 16384
            }))
        .then_some(guide)
    }
}

/// Only the environment administrators' explicit slash commands can load
/// repository text. It is never added to a general system prompt or tool list.
pub(crate) fn repository_skills(
    store: &Store,
    user: &str,
    requested: Option<&str>,
) -> Vec<crate::agent::skills::Skill> {
    let repos = repositories();
    if repos.is_empty() || runner().is_none() {
        return vec![];
    }
    let rows = store.with_conn(|c| -> rusqlite::Result<Vec<_>> {
        if !crate::auth::role_of(c, user)?.as_deref().is_some_and(crate::access::is_admin_role) {
            return Ok(vec![]);
        }
        c.prepare("SELECT id,repo,snapshot,guide,sealed FROM coding_environments
            WHERE archived=0 AND failed=0 AND lease IS NULL AND snapshot IS NOT NULL AND guide IS NOT NULL ORDER BY repo")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,r.get::<_, String>(3)?,r.get::<_, String>(4)?)))?
            .collect()
    }).unwrap_or_default();
    if rows.is_empty() {
        return vec![];
    }
    let Ok(key) = connections::key(store) else {
        return vec![];
    };
    let mut result = vec![];
    for (id, repo, snapshot, sealed, config) in rows {
        if !repos.contains_key(&repo)
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_/.".contains(&b))
        {
            continue;
        }
        if requested
            .is_some_and(|command| command.split_once('@').map(|(_, r)| r) != Some(repo.as_str()))
        {
            continue;
        }
        let Some(guide) = connections::open_sealed(&key, &snapshot, &sealed)
            .ok()
            .and_then(|bytes| RepositoryGuide::parse(&bytes))
        else {
            continue;
        };
        let Ok(config) = read_config(&key, &id, &config) else {
            continue;
        };
        if !config.repository_skills {
            continue;
        }
        for (name, body) in guide.skills {
            let command = format!("{name}@{repo}");
            if requested.is_some_and(|c| c != command) {
                continue;
            }
            let instructions = if requested.is_some() {
                format!(
                    "Apply these conventions only to {repo} ({}).\nEnvironment guidance:\n{}\nAGENTS.md:\n{}\nSKILL.md:\n{}",
                    config.runtime_summary(),
                    config.guidance,
                    guide.root,
                    body
                )
            } else {
                String::new()
            };
            result.push(crate::agent::skills::Skill {
                id: format!("repository/{id}/{name}"),
                owner_id: String::new(),
                team_id: None,
                name,
                command,
                description: repo.clone(),
                instructions,
            });
        }
    }
    result
}

async fn run(path: &str, job: Value) -> Option<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(330), runner_output(path, job, 131072))
        .await
        .ok()
        .flatten()
}
fn discard(id: &str, revision: i64) {
    if let Some(path) = runner() {
        let job = json!({"action":"discard","id":id,"revision":revision});
        tokio::spawn(async move {
            run(&path, job).await;
        });
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ownership {
    revision: i64,
    expected: BTreeSet<String>,
    owners: BTreeSet<String>,
}

// Compare both the visible config revision and the old owner set. A handoff
// never decrypts or rewrites secrets or changes the snapshot generation.
fn transfer(
    store: &Store,
    h: &HeaderMap,
    rights: &Management,
    id: &str,
    change: Ownership,
) -> Reply {
    let now = store.now_ms();
    store.with_conn(|c| -> Result<(), Response> {
        let tx = c.unchecked_transaction().map_err(internal)?;
        let previous = authorize(&tx, rights, id)?;
        if previous != change.expected {
            return Err(stale());
        }
        if change.owners.is_empty() {
            return Err(bad("Keep at least one owner."));
        }
        for owner in &change.owners {
            if !matches!(
                crate::auth::role_of(&tx, owner)
                    .map_err(internal)?
                    .as_deref(),
                Some("member" | "owner" | "admin")
            ) {
                return Err(bad("Choose active workspace members as owners."));
            }
        }
        let updated = tx
            .execute(
                "UPDATE coding_environments SET owners=? WHERE id=? AND revision=? AND archived=0",
                params![json!(change.owners).to_string(), id, change.revision],
            )
            .map_err(internal)?;
        if updated == 0 {
            return Err(stale());
        }
        crate::audit::log(
            &tx,
            &crate::audit::Origin::from_headers(h),
            now,
            "workspace.environment_owners_changed",
            Some(&rights.user),
            Some(("coding_environment", id)),
            json!({"before":previous,"after":change.owners}),
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)
    })?;
    view(store, rights)
}

#[derive(Deserialize)]
struct Revision {
    revision: i64,
}
async fn action(
    State(store): S,
    h: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    bytes: Bytes,
) -> Reply {
    let rights = Management::load(&store, &h, None).await?;
    if action == "owners" {
        let change: Ownership = parse(&bytes)?;
        return transfer(&store, &h, &rights, &id, change);
    }
    store.with_conn(|c| authorize(c, &rights, &id))?;
    let Revision { revision } = parse(&bytes)?;
    let now = store.now_ms();
    let cutoff = now - LEASE_MS;
    if action == "archive" {
        let n=store.with_conn(|c| -> Result<_,Response> {
        authorize(c,&rights,&id)?;
        c.execute("UPDATE coding_environments SET archived=1,snapshot=NULL,guide=NULL,lease=NULL WHERE id=? AND revision=? AND archived=0 AND (lease IS NULL OR started<=?)",params![id,revision,cutoff]).map_err(internal)
    })?;
        if n == 0 {
            return Err(stale());
        }
        discard(&id, revision);
        return view(&store, &rights);
    }
    if action != "refresh" {
        return Err(bad("Unknown environment action."));
    }
    let path =
        runner().ok_or_else(|| bad("Ask the server operator to enable the coding runner."))?;
    let (repo,sealed)=store.with_conn(|c|c.query_row("SELECT repo,sealed FROM coding_environments WHERE id=? AND revision=? AND archived=0",params![id,revision],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()).map_err(internal)?.ok_or_else(stale)?;
    let checkout = repositories()
        .remove(&repo)
        .ok_or_else(|| bad("Repository no longer enabled."))?;
    let key = connections::key(&store).map_err(internal)?;
    let config = read_config(&key, &id, &sealed)?;
    let collect = config.repository_skills;
    let lease = Uuid::new_v4().to_string();
    let n=store.with_conn(|c| -> Result<_,Response> {
        authorize(c,&rights,&id)?;
        c.execute("UPDATE coding_environments SET lease=?,started=? WHERE id=? AND revision=? AND archived=0 AND (lease IS NULL OR started<=?)",params![lease,now,id,revision,cutoff]).map_err(internal)
    })?;
    if n == 0 {
        return Err(stale());
    }
    let job = json!({"action":"prepare","generation":lease,"id":id,"revision":revision,"checkout":checkout,"config":config});
    let worker = store.clone();
    tokio::spawn(async move {
        let output = run(&path, job).await;
        let guide = output.as_deref().filter(|_| collect).and_then(|bytes| {
            RepositoryGuide::parse(bytes).and_then(|_| connections::seal(&key, &lease, bytes).ok())
        });
        let ok = output.is_some() && (!collect || guide.is_some());
        let _ = worker.with_conn(|c| c.execute(
            "UPDATE coding_environments SET lease=NULL,failed=?,guide=?,snapshot=CASE WHEN ? THEN ? ELSE snapshot END
             WHERE id=? AND revision=? AND lease=? AND archived=0",
            params![!ok,guide,ok,lease,id,revision,lease]));
    });
    view(&store, &rights)
}

pub(super) fn codex_binary() -> Option<String> {
    let path = std::env::var("TANGENT_CODING_CODEX").ok()?;
    let file = std::path::Path::new(&path);
    (file.is_absolute() && file.is_file() && !path.contains([',', '"', '\n', '\r'])).then_some(path)
}

/// An issue run inherits an existing snapshot, never the preparation script
/// or the secret variables used to build it. This value stays server-side.
pub(super) struct Prepared {
    pub(super) size: String,
    runner: String,
    job: Value,
    pub(super) runtime: String,
    pub(super) agent: String,
    pub(super) model: String,
    pub(super) guidance: String,
}

impl Prepared {
    pub(super) fn set_pull(&mut self, pull: Value) {
        self.job["pull"] = pull;
    }

    pub(super) fn open(store: &Store, repository: &str) -> Result<Self, Response> {
        let unavailable =
            || bad("Prepare and refresh this repository in Settings → AI → Coding environments.");
        let name = repository.strip_prefix("github.com/").unwrap_or(repository);
        let enabled = repositories();
        let mut candidates = enabled
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name));
        let (repo, checkout) = candidates.next().ok_or_else(unavailable)?;
        if candidates.next().is_some() {
            return Err(unavailable());
        }
        let (id,revision,generation,sealed) = store.with_conn(|c| c.query_row(
            "SELECT id,revision,snapshot,sealed FROM coding_environments WHERE repo=? AND archived=0 AND failed=0 AND lease IS NULL AND snapshot IS NOT NULL",
            [repo], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?)))
            .optional()).map_err(internal)?.ok_or_else(unavailable)?;
        let mut config = read_config(&connections::key(store).map_err(internal)?, &id, &sealed)?;
        config.variables.retain(|v| !v.secret);
        config.files.clear();
        config.prepare.clear();
        let guidance = std::mem::take(&mut config.guidance);
        let job = json!({"id":id,"revision":revision,"generation":generation,"config":config,"checkout":checkout});
        Ok(Self {
            runner: runner().ok_or_else(unavailable)?,
            job,
            runtime: config.runtime_summary(),
            size: config.size,
            agent: config.agent,
            model: config.model,
            guidance,
        })
    }

    pub(super) fn current(&self, store: &Store) -> bool {
        store.with_conn(|c|c.query_row("SELECT EXISTS(SELECT 1 FROM coding_environments WHERE id=? AND snapshot=? AND archived=0 AND failed=0 AND lease IS NULL)",
            params![self.job["id"].as_str(),self.job["generation"].as_str()],|r|r.get::<_,bool>(0))).unwrap_or(false)
    }

    pub(super) async fn perform(&self, options: Value) -> Option<Vec<u8>> {
        let mut job = self.job.clone();
        let limit = if matches!(options["action"].as_str(), Some("browser" | "patch_browser")) {
            4 * 1024 * 1024
        } else {
            262144
        };
        job.as_object_mut()?.extend(options.as_object()?.clone());
        tokio::time::timeout(
            Duration::from_secs(315),
            runner_output(&self.runner, job, limit),
        )
        .await
        .ok()
        .flatten()
    }
}
