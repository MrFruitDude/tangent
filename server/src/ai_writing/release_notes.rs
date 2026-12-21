//! AI-written release notes (RLS-13): the agent writes a release note from the issues in a
//! release, or in a range of a pipeline's releases, formatted by the pipeline's template, on
//! request or when a release completes.
//!
//! - **Template** (`release_pipelines.notes_template`): Markdown the notes follow (sections,
//!   tone, what to leave out). Without one, [`DEFAULT_TEMPLATE`].
//! - **On request**: `POST /api/releases/notes/generate {release_id}` (a scheduled release),
//!   `{pipeline_id, from_release_id, to_release_id}` (a continuous pipeline's range, by
//!   completion order, both ends included) or `{release_ids}`. Any non-guest may, like writing
//!   a note by hand.
//! - **On completion** (`release_pipelines.ai_notes`): a release entering a completed stage is
//!   queued (`release_note_jobs`, server only) and the worker ([`spawn`]; tests call [`tick`])
//!   writes its note as the person who completed it (the pipeline's creator for CI and
//!   code-host events). It runs after the automatic changelog note (RLS-14), so it rewrites that
//!   note, and stops it refreshing.
//! - **The note.** One note per set of releases: an earlier agent-written or automatic note
//!   covering exactly them is rewritten; a note a person wrote or edited is left alone (on
//!   request a new one is added beside it). `release_notes.ai = {model, at, by}` marks an
//!   agent-written note until a person edits it. Issues stay listed by reference (`issues`).
//! - **Privacy.** A note is read by everyone who sees the pipeline, so the model only sees
//!   issues of public teams; a private team's issues are listed by reference (each reader sees
//!   the ones they may) but never described in the text.

use super::ask_text;
use crate::Store;
use crate::auth::{error, internal};
use crate::compat::CompatState;
use crate::releases::{RELEASE_NOTES, RELEASE_PIPELINES, RELEASES};
use crate::store::{Ctx, read_row, record};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value as Json, json};
use std::sync::Arc;

pub const FEATURE: &str = "release_notes";
/// The longest template a pipeline keeps.
pub const MAX_TEMPLATE: usize = 4_000;
/// Most releases one note covers.
const MAX_RELEASES: usize = 50;
const MAX_ISSUES: usize = 300;

pub const DEFAULT_TEMPLATE: &str = "## Highlights\nOne or two sentences on what matters most to people using the product.\n\n## New\n- One line per new capability.\n\n## Improved\n- One line per improvement.\n\n## Fixed\n- One line per fix.";

const SYSTEM: &str = "You write release notes in Tangent, an issue tracker, for the people who use the product. \
Write from the releases and issues given, following the pipeline's template for structure and tone. Describe each change \
plainly from the user's side; group issues where the template asks; leave out sections with nothing in them. \
Never invent changes. Mention issue identifiers only if the template asks for them. Answer with the notes in Markdown only.";

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS release_note_jobs (
           release_id TEXT PRIMARY KEY,
           requested_by TEXT,
           status TEXT NOT NULL DEFAULT 'pending',
           error TEXT,
           note_id TEXT,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );",
    )
}

/// A release just completed: queue its note when its pipeline writes them.
pub(crate) fn queue(tx: &Transaction<'_>, ctx: &Ctx<'_>, release: &str) -> rusqlite::Result<()> {
    let Some(rel) = read_row(tx, &RELEASES, release)? else { return Ok(()) };
    let Some(p) = read_row(tx, &RELEASE_PIPELINES, rel["pipeline_id"].as_str().unwrap_or_default())? else { return Ok(()) };
    if p["ai_notes"] != true || p["deleted_at"].is_string() {
        return Ok(());
    }
    let by = Some(ctx.actor_id).filter(|a| !a.is_empty()).map(str::to_string);
    tx.execute(
        "INSERT INTO release_note_jobs (release_id, requested_by, status, created_at, updated_at) VALUES (?1, ?2, 'pending', ?3, ?3)
         ON CONFLICT(release_id) DO UPDATE SET requested_by = excluded.requested_by, status = 'pending', error = NULL, updated_at = excluded.updated_at",
        params![release, by, ctx.ts],
    )?;
    KICK.notify_one();
    Ok(())
}

/// What the model reads, and what the note records.
struct Material {
    pipeline: String,
    pipeline_name: String,
    template: String,
    releases: Vec<Json>,
    issues: Vec<Json>,
    prompt: String,
    title: String,
}

fn label_names(c: &Connection, ids: &Json) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![];
    for id in ids.as_array().into_iter().flatten().filter_map(Json::as_str) {
        if let Some(n) = c.query_row("SELECT name FROM labels WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()? {
            out.push(n);
        }
    }
    Ok(out)
}

fn material(c: &Connection, ids: &[String]) -> rusqlite::Result<Result<Material, String>> {
    let mut releases = vec![];
    for id in ids {
        match read_row(c, &RELEASES, id)? {
            Some(r) => releases.push(r),
            None => return Ok(Err(format!("release '{id}' does not exist"))),
        }
    }
    let pipeline = releases[0]["pipeline_id"].as_str().unwrap_or_default().to_string();
    if releases.iter().any(|r| r["pipeline_id"].as_str() != Some(pipeline.as_str())) {
        return Ok(Err("a note covers releases of one pipeline".into()));
    }
    let Some(p) = read_row(c, &RELEASE_PIPELINES, &pipeline)? else { return Ok(Err("no such pipeline".into())) };
    if p["deleted_at"].is_string() {
        return Ok(Err("this pipeline is deleted".into()));
    }
    let template = p["notes_template"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(DEFAULT_TEMPLATE).to_string();
    let n = crate::agent::neutralize;
    let mut prompt = format!("Pipeline: {} ({})\n\nTemplate:\n<<<\n{}\n>>>\n\n", n(p["name"].as_str().unwrap_or_default()), p["type"].as_str().unwrap_or("continuous"), n(&template));
    let mut issues: Vec<Json> = vec![];
    let mut private = 0;
    let mut seen = std::collections::HashSet::new();
    for r in &releases {
        prompt.push_str(&format!(
            "Release {}{} ({}, completed {}):\n",
            n(r["name"].as_str().unwrap_or_default()),
            r["version"].as_str().map(|v| format!(" v{v}")).unwrap_or_default(),
            r["status"].as_str().unwrap_or("-"),
            r["completed_at"].as_str().unwrap_or("not yet")
        ));
        if let Some(d) = r["description"].as_str().filter(|d| !d.trim().is_empty()) {
            prompt.push_str(&format!("Release description: {}\n", n(&d.chars().take(2_000).collect::<String>())));
        }
        let rows: Vec<String> = c
            .prepare("SELECT ir.issue_id FROM issue_releases ir JOIN issues i ON i.id = ir.issue_id WHERE ir.release_id = ?1 AND i.trashed_at IS NULL ORDER BY ir.created_at, i.number")?
            .query_map([r["id"].as_str().unwrap_or_default()], |x| x.get(0))?
            .collect::<Result<_, _>>()?;
        for id in rows {
            if !seen.insert(id.clone()) || issues.len() >= MAX_ISSUES {
                continue;
            }
            let Some(i) = read_row(c, &crate::schema::ISSUES, &id)? else { continue };
            let team = i["team_id"].as_str().unwrap_or_default().to_string();
            issues.push(json!({ "id": id, "team_id": team }));
            if crate::access::team_is_private(c, &team)? {
                private += 1;
                continue;
            }
            let state: Option<(String, String)> = c.query_row("SELECT name, type FROM workflow_states WHERE id = ?1", [i["state_id"].as_str().unwrap_or_default()], |x| Ok((x.get(0)?, x.get(1)?))).optional()?;
            let labels = label_names(c, &i["label_ids"])?;
            let desc: String = i["description"].as_str().unwrap_or_default().chars().take(400).collect();
            prompt.push_str(&format!(
                "- {} {}{}{}{}\n",
                crate::lookup::identifier(c, &i),
                n(i["title"].as_str().unwrap_or_default()),
                state.map(|(s, t)| format!(" [status {s}, {t}]")).unwrap_or_default(),
                if labels.is_empty() { String::new() } else { format!(" [labels {}]", n(&labels.join(", "))) },
                if desc.trim().is_empty() { String::new() } else { format!("\n  {}", n(&desc.replace('\n', " "))) }
            ));
        }
        prompt.push('\n');
    }
    if private > 0 {
        prompt.push_str(&format!("({private} more issue{} from private teams are in these releases; don't mention them.)\n", if private == 1 { "" } else { "s" }));
    }
    prompt.push_str("Write the release notes.");
    let title = match releases.as_slice() {
        [one] => one["name"].as_str().unwrap_or("Release notes").to_string(),
        [first, .., last] => format!("{} – {}", first["name"].as_str().unwrap_or_default(), last["name"].as_str().unwrap_or_default()),
        [] => "Release notes".into(),
    };
    Ok(Ok(Material { pipeline, pipeline_name: p["name"].as_str().unwrap_or_default().to_string(), template, releases, issues, prompt, title }))
}

/// The releases a request names, in completion order.
fn named_releases(c: &Connection, b: &Json) -> rusqlite::Result<Result<Vec<String>, String>> {
    if let Some(r) = b["release_id"].as_str() {
        return Ok(Ok(vec![r.to_string()]));
    }
    if let Some(list) = b["release_ids"].as_array() {
        let ids: Vec<String> = list.iter().filter_map(Json::as_str).map(str::to_string).collect();
        return Ok(if ids.is_empty() { Err("release_ids is empty".into()) } else { Ok(ids) });
    }
    let (Some(p), Some(from), Some(to)) = (b["pipeline_id"].as_str(), b["from_release_id"].as_str(), b["to_release_id"].as_str()) else {
        return Ok(Err("name a release_id, release_ids, or pipeline_id with from_release_id and to_release_id".into()));
    };
    // Releases in completion order (then creation), from one end to the other.
    let order: Vec<String> = c
        .prepare("SELECT id FROM releases WHERE pipeline_id = ?1 ORDER BY COALESCE(completed_at, '9999'), created_at, rowid")?
        .query_map([p], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let (Some(a), Some(z)) = (order.iter().position(|x| x == from), order.iter().position(|x| x == to)) else {
        return Ok(Err("both ends of the range must be releases of that pipeline".into()));
    };
    let (a, z) = if a <= z { (a, z) } else { (z, a) };
    Ok(Ok(order[a..=z].to_vec()))
}

/// Write (or rewrite) the note for `ids` as `user`. Returns the note row.
pub async fn generate(store: &Store, user: &str, ids: Vec<String>, from_completion: bool) -> Result<Json, (StatusCode, String)> {
    if ids.len() > MAX_RELEASES {
        return Err((StatusCode::BAD_REQUEST, format!("a note covers at most {MAX_RELEASES} releases")));
    }
    let mut ids = ids;
    ids.dedup();
    let mat = match store.with_conn(|c| material(c, &ids)) {
        Ok(Ok(m)) => m,
        Ok(Err(m)) => return Err((StatusCode::BAD_REQUEST, m)),
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    };
    let team = store.with_conn(|c| crate::releases::pipeline_teams(c, &mat.pipeline).ok()).and_then(|t| t.into_iter().next());
    let answer = ask_text(store, user, team, FEATURE, SYSTEM.into(), mat.prompt.clone()).await?;
    let ai = json!({ "model": answer.model, "at": crate::time::format_ts(store.now_ms()), "by": user, "template": mat.template != DEFAULT_TEMPLATE });
    let release_ids = json!(mat.releases.iter().map(|r| r["id"].clone()).collect::<Vec<_>>());
    let issues = Json::Array(mat.issues.clone());
    let content = answer.text.trim().to_string();
    let title = mat.title.clone();
    let pipeline = mat.pipeline.clone();
    let out = store.write_internal(user, |tx, ctx| -> rusqlite::Result<Option<String>> {
        // A note covering exactly these releases that the agent or the changelog wrote.
        let notes: Vec<(String, String, bool, Option<String>)> =
            tx.prepare("SELECT id, release_ids, generated, ai FROM release_notes WHERE pipeline_id = ?1 ORDER BY created_at")?.query_map([&pipeline], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        let mut want: Vec<String> = release_ids.as_array().unwrap().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        want.sort();
        let same = |r: &str| {
            let mut have: Vec<String> = serde_json::from_str::<Vec<String>>(r).unwrap_or_default();
            have.sort();
            have == want
        };
        let mine = notes.iter().find(|(_, r, g, a)| same(r) && (*g || a.is_some()));
        let edited = notes.iter().any(|(_, r, g, a)| same(r) && !*g && a.is_none());
        let id = match mine {
            Some((id, ..)) => {
                tx.execute(
                    "UPDATE release_notes SET content = ?2, issues = ?3, generated = 0, ai = ?4, updated_at = ?5 WHERE id = ?1",
                    params![id, content, issues.to_string(), ai.to_string(), ctx.ts],
                )?;
                id.clone()
            }
            None if from_completion && edited => return Ok(None),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO release_notes (id, pipeline_id, title, content, release_ids, issues, generated, ai, creator_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?9, ?9)",
                    params![id, pipeline, title, content, release_ids.to_string(), issues.to_string(), ai.to_string(), user, ctx.ts],
                )?;
                id
            }
        };
        record(tx, ctx, &RELEASE_NOTES, &id, None)?;
        Ok(Some(id))
    });
    match out {
        Ok(Some(id)) => {
            let row = store.with_conn(|c| read_row(c, &RELEASE_NOTES, &id)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?.unwrap_or(Json::Null);
            let _ = &mat.pipeline_name;
            Ok(row)
        }
        Ok(None) => Err((StatusCode::CONFLICT, "a person wrote this release's note; it was left as it is".into())),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

pub async fn route(State(state): State<CompatState>, headers: HeaderMap, bytes: Bytes) -> Response {
    let store = &state.store;
    let user = match crate::auth::signed_in(store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    if !b.is_object() {
        return error(StatusCode::BAD_REQUEST, "body must be a JSON object");
    }
    let ids = match store.with_conn(|c| -> rusqlite::Result<Result<Vec<String>, Response>> {
        if crate::auth::role_of(c, &user)?.is_none_or(|r| r == "guest") {
            return Ok(Err(error(StatusCode::FORBIDDEN, "guests can't write release notes")));
        }
        Ok(named_releases(c, &b)?.map_err(|m| error(StatusCode::BAD_REQUEST, m)))
    }) {
        Ok(Ok(ids)) => ids,
        Ok(Err(r)) => return r,
        Err(e) => return internal(e),
    };
    match generate(store, &user, ids, false).await {
        Ok(note) => (StatusCode::OK, axum::Json(json!({ "note": note }))).into_response(),
        Err((s, m)) => error(s, m),
    }
}

static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static KICK: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Write every queued note once.
pub async fn tick(store: &Store) {
    let _guard = RUNNING.lock().await;
    let jobs: Vec<(String, Option<String>, Option<String>)> = store
        .with_conn(|c| -> rusqlite::Result<Vec<(String, Option<String>, Option<String>)>> {
            c.prepare(
                "SELECT j.release_id, j.requested_by, p.creator_id FROM release_note_jobs j JOIN releases r ON r.id = j.release_id
                 JOIN release_pipelines p ON p.id = r.pipeline_id WHERE j.status = 'pending' ORDER BY j.created_at LIMIT 20",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
        })
        .unwrap_or_default();
    for (release, by, creator) in jobs {
        let now = crate::time::format_ts(store.now_ms());
        let Some(user) = by.or(creator) else {
            let _ = store.with_conn(|c| c.execute("UPDATE release_note_jobs SET status = 'failed', error = 'nobody to write it as', updated_at = ?2 WHERE release_id = ?1", params![release, now]));
            continue;
        };
        let (status, err, note) = match generate(store, &user, vec![release.clone()], true).await {
            Ok(n) => ("done", None, n["id"].as_str().map(str::to_string)),
            Err((StatusCode::CONFLICT, m)) => ("skipped", Some(m), None),
            Err((_, m)) => ("failed", Some(m), None),
        };
        let _ = store.with_conn(|c| c.execute("UPDATE release_note_jobs SET status = ?2, error = ?3, note_id = ?4, updated_at = ?5 WHERE release_id = ?1", params![release, status, err, note, now]));
    }
}

/// Background work: when a release completes, and every minute.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tick(&store).await;
            tokio::select! {
                _ = KICK.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }
        }
    })
}
