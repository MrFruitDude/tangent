//! Reporting releases from CI (RLS-15 to RLS-17): per-pipeline access keys, path filters, and
//! the REST endpoints the open-source `tangent-release` CLI (`tools/tangent-release`) and
//! its GitHub Action call.
//!
//! - **Access keys** (RLS-15, `release_pipeline_keys`): each pipeline mints its own secrets
//!   (`tangent_rel_…`), stored hashed like every token (`store::hash_token`) and shown once.
//!   Whoever may edit the pipeline (`releases::may_edit_pipeline`, RLS-04) lists, makes and
//!   revokes them; each make and revoke is audited. The CI endpoints accept only these keys:
//!   a personal token, API key or OAuth token is refused with 403, so a CI secret never acts as
//!   a person. A key stops working when it is revoked or its pipeline is deleted (Recently
//!   deleted refuses it; the purge removes it with the pipeline).
//! - **Path filters** (RLS-16, `release_pipelines.path_filters`): glob patterns over repository
//!   paths. `*` matches within one path segment, `**` across segments (`apps/web/**`), `?` one
//!   character, a trailing `/` means everything below, and a leading `!` excludes. A commit
//!   counts when one of its files matches an include pattern (or there are only excludes) and no
//!   exclude; with no filters every commit counts. On the CI endpoint a commit sent without its
//!   file list does not count while filters are set; on code-host pushes such commits still
//!   count (`releases::on_code_event_files`).
//! - **CI endpoints** (RLS-17), all with `Authorization: Bearer <pipeline access key>`:
//!   - `GET /api/releases/ci/pipeline`: the pipeline (name, type, path filters) and its latest
//!     release with a commit, which the CLI scans from.
//!   - `POST /api/releases/ci/sync {commit_sha, name?, version?, commits: [{sha, message,
//!     files?}]}`: issue identifiers in the counted commits' messages join the pipeline's
//!     release (`releases::sync_named`), but only issues of the key's teams ([`key_teams`]: the
//!     pipeline's linked teams, else the public ones); others are answered like unknown ones: continuous pipelines make one completed release per
//!     commit, scheduled ones add to the current release (or the one named by `version`).
//!   - `POST /api/releases/ci/complete {version?, commit_sha?}`: moves the current (or named)
//!     scheduled release to its completed stage, which runs status automations (RLS-10),
//!     carries open issues forward (RLS-05) and fills the changelog (RLS-14).
//!   - `POST /api/releases/ci/update {stage, version?}`: moves it to the named stage.
//!
//! CI writes are the server's own (no person acts), like code-host events.

use crate::store::{Mutation, Store, hash_token};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

pub const KEY_PREFIX: &str = "tangent_rel_";
/// Most keys one pipeline holds at once.
pub const MAX_KEYS: i64 = 20;

// MARK: path filters (RLS-16)

/// Whether `path` matches the glob `pattern` (no leading `!`).
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim().trim_start_matches("./").trim_start_matches('/');
    let pattern = if pattern.ends_with('/') { format!("{pattern}**") } else { pattern.to_string() };
    let path = path.trim_start_matches("./").trim_start_matches('/');
    matches(pattern.as_bytes(), path.as_bytes())
}

/// Glob matching by dynamic programming over (pattern position, path position), so time is
/// `O(pattern × path)` whatever the pattern (no backtracking: `a*a*a*…b` or `**/**/…` against a
/// long path stays fast). `ok[i][j]` says whether `p[i..]` matches `s[j..]`; only the rows for
/// `i`, `i+1`, `i+2` and `i+3` are kept.
fn matches(p: &[u8], s: &[u8]) -> bool {
    let n = s.len();
    // rows[k] holds ok[i + k] while row i is filled.
    let mut rows: [Vec<bool>; 4] = std::array::from_fn(|_| vec![false; n + 1]);
    // ok[len(p)][j]: the empty pattern matches only the empty rest.
    rows[0][n] = true;
    let mut i = p.len();
    while i > 0 {
        i -= 1;
        rows.rotate_right(1);
        let (cur, below) = rows.split_at_mut(1);
        let cur = &mut cur[0];
        let next = &below[0]; // ok[i + 1]
        let double = p[i] == b'*' && p.get(i + 1) == Some(&b'*');
        for j in (0..=n).rev() {
            cur[j] = if double {
                // `**` matches nothing, or one more character of any kind; `**/` also matches no directory.
                let after = &below[1]; // ok[i + 2]
                after[j] || (j < n && cur[j + 1]) || (p.get(i + 2) == Some(&b'/') && below[2][j])
            } else {
                match p[i] {
                    b'*' => next[j] || (j < n && s[j] != b'/' && cur[j + 1]),
                    b'?' => j < n && s[j] != b'/' && next[j + 1],
                    c => j < n && s[j] == c && next[j + 1],
                }
            };
        }
    }
    rows[0][0]
}

/// Whether one file path counts under `filters` (see the module notes).
pub fn path_counts(filters: &[String], path: &str) -> bool {
    let (excludes, includes): (Vec<&String>, Vec<&String>) = filters.iter().partition(|f| f.trim_start().starts_with('!'));
    let included = includes.is_empty() || includes.iter().any(|f| glob_match(f, path));
    included && !excludes.iter().any(|f| glob_match(f.trim_start().trim_start_matches('!'), path))
}

/// Whether a commit touching `files` counts toward a pipeline with `filters`.
pub fn commit_counts(filters: &[String], files: &[String]) -> bool {
    filters.is_empty() || files.iter().any(|f| path_counts(filters, f))
}

// MARK: access keys (RLS-15)

fn key_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "pipeline_id": r.get::<_, String>(1)?,
        "name": r.get::<_, String>(2)?,
        "prefix": r.get::<_, String>(3)?,
        "creator_id": r.get::<_, Option<String>>(4)?,
        "created_at": r.get::<_, String>(5)?,
        "last_used_at": r.get::<_, Option<String>>(6)?,
    }))
}

const KEY_COLUMNS: &str = "id, pipeline_id, name, prefix, creator_id, created_at, last_used_at";

pub fn list_keys(c: &Connection, pipeline: &str) -> rusqlite::Result<Vec<Json>> {
    c.prepare(&format!("SELECT {KEY_COLUMNS} FROM release_pipeline_keys WHERE pipeline_id = ?1 ORDER BY created_at, id"))?.query_map([pipeline], key_row)?.collect()
}

/// Mint a key for `pipeline`. Returns the secret (shown once) and its listing row.
pub fn create_key(store: &Store, actor: &str, pipeline: &str, name: &str) -> anyhow::Result<(String, Json)> {
    let secret = crate::auth::secret(KEY_PREFIX);
    let id = uuid::Uuid::new_v4().to_string();
    let prefix = format!("{}…", &secret[..KEY_PREFIX.len() + 4]);
    let ts = crate::time::format_ts(store.now_ms());
    let row = store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute(
            "INSERT INTO release_pipeline_keys (id, pipeline_id, name, token_hash, prefix, creator_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, pipeline, name, hash_token(&secret), prefix, (!actor.is_empty()).then_some(actor), ts],
        )?;
        c.query_row(&format!("SELECT {KEY_COLUMNS} FROM release_pipeline_keys WHERE id = ?1"), [&id], key_row)
    })?;
    Ok((secret, row))
}

/// Who presented `Authorization: Bearer …` to a CI endpoint.
pub enum CiCaller {
    /// A live pipeline's access key: (pipeline id, key id).
    Pipeline(String, String),
    /// A pipeline key whose pipeline is in Recently deleted.
    DeletedPipeline,
    /// A personal token, API key or OAuth token: never accepted here.
    Personal,
    Unknown,
}

pub fn ci_caller(store: &Store, headers: &HeaderMap) -> CiCaller {
    let Some(raw) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).map(str::trim) else { return CiCaller::Unknown };
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).unwrap_or(raw).trim();
    if token.is_empty() {
        return CiCaller::Unknown;
    }
    let hash = hash_token(token);
    let found = store.with_conn(|c| -> rusqlite::Result<Option<(String, String, bool)>> {
        c.query_row(
            "SELECT k.id, k.pipeline_id, p.deleted_at IS NOT NULL FROM release_pipeline_keys k JOIN release_pipelines p ON p.id = k.pipeline_id WHERE k.token_hash = ?1",
            [&hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
    });
    match found {
        Ok(Some((_, _, true))) => CiCaller::DeletedPipeline,
        Ok(Some((key, pipeline, false))) => {
            let ts = crate::time::format_ts(store.now_ms());
            let _ = store.with_conn(|c| c.execute("UPDATE release_pipeline_keys SET last_used_at = ?2 WHERE id = ?1", params![key, ts]));
            CiCaller::Pipeline(pipeline, key)
        }
        _ => {
            let personal = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM tokens WHERE token_hash = ?1", [&hash], |r| r.get::<_, bool>(0))).unwrap_or(false)
                || crate::compat::authenticate(store, headers).is_some();
            if personal { CiCaller::Personal } else { CiCaller::Unknown }
        }
    }
}

fn pipeline_from(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    match ci_caller(store, headers) {
        CiCaller::Pipeline(p, _) => Ok(p),
        CiCaller::Personal => Err(crate::auth::error(
            StatusCode::FORBIDDEN,
            "personal API keys and tokens can't report releases; generate an access key in the pipeline's settings (Settings › Releases) and send it as `Authorization: Bearer <key>`",
        )),
        CiCaller::DeletedPipeline => Err(crate::auth::error(StatusCode::FORBIDDEN, "this access key's pipeline is in Recently deleted; restore it first")),
        CiCaller::Unknown => Err(crate::auth::error(StatusCode::UNAUTHORIZED, "send a pipeline access key as `Authorization: Bearer <key>`")),
    }
}

/// The teams whose issues a pipeline's access key may name: the pipeline's linked teams, or every
/// public team when it links none. A key never resolves an identifier in a private team the
/// pipeline isn't linked to, and the CI answer treats such an identifier as unknown, so a key
/// holder can't probe which private issues exist.
pub fn key_teams(c: &Connection, pipeline: &str) -> rusqlite::Result<std::collections::HashSet<String>> {
    let linked = crate::releases::pipeline_teams(c, pipeline)?;
    let ids: Vec<String> = if linked.is_empty() {
        c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL AND private = 0")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    } else {
        let list = Json::Array(linked.into_iter().map(Json::String).collect()).to_string();
        c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL AND id IN (SELECT value FROM json_each(?1))")?.query_map([list], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    Ok(ids.into_iter().collect())
}

// MARK: HTTP

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/releases/pipelines/{id}/keys", get(get_keys).post(post_key))
        .route("/api/releases/pipelines/{id}/keys/{key}", delete(delete_key))
        .route("/api/releases/ci/pipeline", get(ci_pipeline))
        .route("/api/releases/ci/sync", post(ci_sync))
        .route("/api/releases/ci/complete", post(ci_complete))
        .route("/api/releases/ci/update", post(ci_update))
        .with_state(store)
}

/// The signed-in person, if they may edit `pipeline` (RLS-04). 404 for an unknown pipeline.
fn editor(store: &Store, headers: &HeaderMap, pipeline: &str) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let found = store.with_conn(|c| -> rusqlite::Result<Option<bool>> {
        let exists: bool = c.query_row("SELECT COUNT(*) > 0 FROM release_pipelines WHERE id = ?1", [pipeline], |r| r.get(0))?;
        if !exists {
            return Ok(None);
        }
        Ok(Some(crate::releases::may_edit_pipeline(c, &user, &crate::releases::pipeline_teams(c, pipeline)?)?))
    });
    match found {
        Ok(Some(true)) => Ok(user),
        Ok(Some(false)) => Err(crate::auth::error(StatusCode::FORBIDDEN, "only people who can edit this pipeline manage its access keys")),
        Ok(None) => Err(crate::auth::error(StatusCode::NOT_FOUND, format!("no release pipeline '{pipeline}'"))),
        Err(e) => Err(crate::auth::internal(e)),
    }
}

/// `GET /api/releases/pipelines/{id}/keys`: `{keys: [{id, name, prefix, created_at, last_used_at, …}]}`.
async fn get_keys(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = editor(&store, &headers, &id) {
        return r;
    }
    match store.with_conn(|c| list_keys(c, &id)) {
        Ok(keys) => crate::auth::reply(StatusCode::OK, json!({ "keys": keys })),
        Err(e) => crate::auth::internal(e),
    }
}

/// `POST /api/releases/pipelines/{id}/keys {"name"?}`: `{key, row}`; the key is shown only here.
async fn post_key(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match editor(&store, &headers, &id) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = if body.is_empty() {
        Map::new()
    } else {
        match crate::auth::json_body(&body, "send {\"name\": a label for the key} or nothing") {
            Ok(i) => i,
            Err(r) => return r,
        }
    };
    let name = input.get("name").and_then(Json::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or("CI").chars().take(80).collect::<String>();
    let state = store.with_conn(|c| -> rusqlite::Result<(bool, i64)> {
        let deleted: bool = c.query_row("SELECT deleted_at IS NOT NULL FROM release_pipelines WHERE id = ?1", [&id], |r| r.get(0))?;
        let n: i64 = c.query_row("SELECT COUNT(*) FROM release_pipeline_keys WHERE pipeline_id = ?1", [&id], |r| r.get(0))?;
        Ok((deleted, n))
    });
    match state {
        Ok((true, _)) => return crate::auth::error(StatusCode::CONFLICT, "that release pipeline is in Recently deleted; restore it first"),
        Ok((_, n)) if n >= MAX_KEYS => return crate::auth::error(StatusCode::CONFLICT, format!("a pipeline holds at most {MAX_KEYS} access keys; revoke one first")),
        Ok(_) => {}
        Err(e) => return crate::auth::internal(e),
    }
    let (secret, row) = match create_key(&store, &user, &id, &name) {
        Ok(k) => k,
        Err(e) => return crate::auth::internal(e),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    let _ = store.with_conn(|c| crate::audit::log(c, &origin, now, "release_pipeline.key_created", Some(&user), None, json!({ "pipeline_id": id, "key_id": row["id"], "name": name })));
    crate::auth::reply(StatusCode::CREATED, json!({ "key": secret, "row": row }))
}

/// `DELETE /api/releases/pipelines/{id}/keys/{key}`: revokes it at once.
async fn delete_key(State(store): State<Arc<Store>>, headers: HeaderMap, Path((id, key)): Path<(String, String)>) -> Response {
    let user = match editor(&store, &headers, &id) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| c.execute("DELETE FROM release_pipeline_keys WHERE id = ?1 AND pipeline_id = ?2", params![key, id])) {
        Ok(0) => crate::auth::error(StatusCode::NOT_FOUND, "no such access key on this pipeline"),
        Ok(_) => {
            let origin = crate::audit::Origin::from_headers(&headers);
            let now = store.now_ms();
            let _ = store.with_conn(|c| crate::audit::log(c, &origin, now, "release_pipeline.key_revoked", Some(&user), None, json!({ "pipeline_id": id, "key_id": key })));
            crate::auth::reply(StatusCode::OK, json!({ "revoked": key }))
        }
        Err(e) => crate::auth::internal(e),
    }
}

fn release_json(c: &Connection, id: &str) -> rusqlite::Result<Json> {
    c.query_row(
        "SELECT r.id, r.name, r.version, r.commit_sha, r.status, s.name FROM releases r LEFT JOIN release_stages s ON s.id = r.stage_id WHERE r.id = ?1",
        [id],
        |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "version": r.get::<_, Option<String>>(2)?,
                "commit_sha": r.get::<_, Option<String>>(3)?, "status": r.get::<_, Option<String>>(4)?, "stage": r.get::<_, Option<String>>(5)?,
            }))
        },
    )
}

/// `GET /api/releases/ci/pipeline`: `{pipeline: {id, name, type, slug_id, path_filters}, latest_release}`.
async fn ci_pipeline(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let pipeline = match pipeline_from(&store, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let out = store.with_conn(|c| -> rusqlite::Result<Json> {
        let p = c.query_row("SELECT id, name, type, slug_id, COALESCE(path_filters, '[]') FROM release_pipelines WHERE id = ?1", [&pipeline], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "type": r.get::<_, String>(2)?, "slug_id": r.get::<_, Option<String>>(3)?,
                "path_filters": serde_json::from_str::<Json>(&r.get::<_, String>(4)?).unwrap_or(json!([])),
            }))
        })?;
        let latest: Option<String> = c
            .query_row("SELECT id FROM releases WHERE pipeline_id = ?1 AND commit_sha IS NOT NULL ORDER BY created_at DESC, id DESC LIMIT 1", [&pipeline], |r| r.get(0))
            .optional()?;
        let latest = match latest {
            Some(id) => release_json(c, &id)?,
            None => Json::Null,
        };
        Ok(json!({ "pipeline": p, "latest_release": latest }))
    });
    match out {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

fn input(body: &Bytes, hint: &str) -> Result<Map<String, Json>, Response> {
    if body.is_empty() { Ok(Map::new()) } else { crate::auth::json_body(body, hint) }
}

fn text<'a>(m: &'a Map<String, Json>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty())
}

/// `POST /api/releases/ci/sync`: see the module notes. Answers `{release, issues: [identifiers
/// added or already there], commits: {received, counted}}`.
async fn ci_sync(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let pipeline = match pipeline_from(&store, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let input = match input(&body, "send {\"commit_sha\", \"name\"?, \"version\"?, \"commits\": [{\"sha\", \"message\", \"files\"}]}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let commits: Vec<&Json> = input.get("commits").and_then(Json::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    if commits.len() > 5000 {
        return crate::auth::error(StatusCode::PAYLOAD_TOO_LARGE, "send at most 5000 commits at a time");
    }
    let head = text(&input, "commit_sha").map(str::to_string).or_else(|| commits.first().and_then(|c| c["sha"].as_str()).map(str::to_string));
    let filters: Vec<String> = match store.with_conn(|c| c.query_row("SELECT COALESCE(path_filters, '[]') FROM release_pipelines WHERE id = ?1", [&pipeline], |r| r.get::<_, String>(0))) {
        Ok(f) => serde_json::from_str(&f).unwrap_or_default(),
        Err(e) => return crate::auth::internal(e),
    };
    let mut counted = 0;
    let mut refs: Vec<String> = vec![];
    for c in &commits {
        let files: Option<Vec<String>> = c["files"].as_array().map(|a| a.iter().filter_map(Json::as_str).map(str::to_string).collect());
        let counts = filters.is_empty() || files.as_ref().is_some_and(|f| commit_counts(&filters, f));
        if !counts {
            continue;
        }
        counted += 1;
        for (key, n) in crate::codehost::identifiers(c["message"].as_str().unwrap_or_default()) {
            let r = format!("{key}-{n}");
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
    }
    let ids = match store.with_conn(|c| -> rusqlite::Result<Vec<(String, String)>> {
        let teams = key_teams(c, &pipeline)?;
        let mut out = vec![];
        for r in &refs {
            // An identifier outside the key's teams is answered like one that doesn't exist.
            if let Ok(issue) = crate::lookup::issue(c, r)
                && issue["team_id"].as_str().is_some_and(|t| teams.contains(t))
            {
                let id = issue["id"].as_str().unwrap_or_default().to_string();
                if !out.iter().any(|(i, _)| i == &id) {
                    out.push((id, crate::lookup::identifier(c, &issue)));
                }
            }
        }
        Ok(out)
    }) {
        Ok(i) => i,
        Err(e) => return crate::auth::internal(e),
    };
    // A path-filtered push that touched nothing of this pipeline makes no release.
    if !filters.is_empty() && counted == 0 && !commits.is_empty() {
        return crate::auth::reply(StatusCode::OK, json!({ "release": null, "issues": [], "commits": { "received": commits.len(), "counted": 0 }, "skipped": "no commit touches this pipeline's paths" }));
    }
    let issue_ids: Vec<String> = ids.iter().map(|(i, _)| i.clone()).collect();
    let (name, version) = (text(&input, "name").map(str::to_string), text(&input, "version").map(str::to_string));
    let result = store.write_internal_try("", |tx, ctx| crate::releases::sync_named(tx, ctx, &pipeline, name.as_deref(), version.as_deref(), head.as_deref(), &issue_ids));
    match result {
        Ok(Ok(release)) => match store.with_conn(|c| release_json(c, &release)) {
            Ok(r) => crate::auth::reply(
                StatusCode::OK,
                json!({ "release": r, "issues": ids.iter().map(|(_, k)| k).collect::<Vec<_>>(), "commits": { "received": commits.len(), "counted": counted } }),
            ),
            Err(e) => crate::auth::internal(e),
        },
        Ok(Err(msg)) => crate::auth::error(StatusCode::UNPROCESSABLE_ENTITY, msg),
        Err(e) => crate::auth::internal(e),
    }
}

/// The release a CI `complete` or `update` acts on: the one carrying `version`, else the
/// current release of a scheduled pipeline (the earliest one in a started stage).
fn target_release(c: &Connection, pipeline: &str, version: Option<&str>) -> rusqlite::Result<Result<String, String>> {
    if let Some(v) = version {
        return Ok(c
            .query_row("SELECT id FROM releases WHERE pipeline_id = ?1 AND (version = ?2 OR name = ?2) ORDER BY version = ?2 DESC LIMIT 1", params![pipeline, v], |r| r.get(0))
            .optional()?
            .ok_or_else(|| format!("no release '{v}' in this pipeline")));
    }
    let kind: String = c.query_row("SELECT type FROM release_pipelines WHERE id = ?1", [pipeline], |r| r.get(0))?;
    if kind != "scheduled" {
        return Ok(Err("continuous pipelines complete each release when it syncs; name a version to move one".into()));
    }
    Ok(c
        .query_row(
            "SELECT r.id FROM releases r JOIN release_stages s ON s.id = r.stage_id WHERE r.pipeline_id = ?1 AND s.type = 'started' \
             ORDER BY COALESCE(r.start_date, '9999'), r.created_at, r.id LIMIT 1",
            [pipeline],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| "this pipeline has no release in progress".to_string()))
}

/// Move a release to `stage` as the server, through the same checks and hooks as any write.
fn move_release(store: &Store, pipeline: &str, version: Option<&str>, stage: StageRef<'_>, sha: Option<&str>) -> Response {
    let result = store.write_internal_try("", |tx, ctx| -> rusqlite::Result<Result<String, String>> {
        let release = match target_release(tx, pipeline, version)? {
            Ok(r) => r,
            Err(e) => return Ok(Err(e)),
        };
        let stage_id: Option<String> = match stage {
            StageRef::Completed => tx
                .query_row("SELECT id FROM release_stages WHERE pipeline_id = ?1 AND type = 'completed' ORDER BY position, created_at LIMIT 1", [pipeline], |r| r.get(0))
                .optional()?,
            StageRef::Named(n) => tx
                .query_row("SELECT id FROM release_stages WHERE pipeline_id = ?1 AND lower(name) = lower(?2) ORDER BY position LIMIT 1", params![pipeline, n], |r| r.get(0))
                .optional()?,
        };
        let Some(stage_id) = stage_id else { return Ok(Err("this pipeline has no such stage".into())) };
        let mut data = Map::new();
        data.insert("stage_id".into(), json!(stage_id));
        if let Some(h) = sha {
            data.insert("commit_sha".into(), json!(h));
        }
        let m = Mutation { mutation_id: None, entity: "releases".into(), id: release.clone(), kind: "update".into(), data };
        match crate::store::apply_internal(tx, ctx, &m) {
            Ok(()) => Ok(Ok(release)),
            Err(e) => Ok(Err(e.message)),
        }
    });
    match result {
        Ok(Ok(release)) => match store.with_conn(|c| release_json(c, &release)) {
            Ok(r) => crate::auth::reply(StatusCode::OK, json!({ "release": r })),
            Err(e) => crate::auth::internal(e),
        },
        Ok(Err(msg)) => crate::auth::error(StatusCode::UNPROCESSABLE_ENTITY, msg),
        Err(e) => crate::auth::internal(e),
    }
}

enum StageRef<'a> {
    Completed,
    Named(&'a str),
}

/// `POST /api/releases/ci/complete {version?, commit_sha?}`.
async fn ci_complete(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let pipeline = match pipeline_from(&store, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let input = match input(&body, "send {\"version\"?, \"commit_sha\"?}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    move_release(&store, &pipeline, text(&input, "version"), StageRef::Completed, text(&input, "commit_sha"))
}

/// `POST /api/releases/ci/update {stage, version?}`.
async fn ci_update(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let pipeline = match pipeline_from(&store, &headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let input = match input(&body, "send {\"stage\": a stage name, \"version\"?}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(stage) = text(&input, "stage") else { return crate::auth::error(StatusCode::BAD_REQUEST, "send the stage to move the release to") };
    move_release(&store, &pipeline, text(&input, "version"), StageRef::Named(stage), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_follow_path_segments() {
        assert!(glob_match("apps/web/**", "apps/web/src/main.ts"));
        assert!(glob_match("apps/web/", "apps/web/a.ts"));
        assert!(!glob_match("apps/web/**", "apps/webby/a.ts"));
        assert!(glob_match("**/*.swift", "apple/macOS/App.swift"));
        assert!(glob_match("**/*.swift", "App.swift"));
        assert!(!glob_match("*.swift", "apple/App.swift"));
        assert!(glob_match("server/src/?.rs", "server/src/a.rs"));
        assert!(glob_match("docs/**/README.md", "docs/README.md"));
        let f = vec!["mobile/**".to_string(), "!mobile/docs/**".to_string()];
        assert!(path_counts(&f, "mobile/app/x.swift"));
        assert!(!path_counts(&f, "mobile/docs/x.md"));
        assert!(!path_counts(&f, "web/x.ts"));
        assert!(path_counts(&["!docs/**".to_string()], "web/x.ts"));
        assert!(commit_counts(&[], &[]));
        assert!(!commit_counts(&f, &[]));
        assert!(glob_match("a**b", "a/x/y/b"));
        assert!(glob_match("**", ""));
        assert!(!glob_match("src/*", "src/a/b"));
        assert!(glob_match("src/**/", "src/a/b"));
    }

    /// Wave 26 fix: the old recursive matcher backtracked exponentially on patterns like
    /// `*a*a*a…b` or `**/**/…`. Each case here must finish well under a second.
    #[test]
    fn pathological_globs_finish_fast() {
        let cases: Vec<(String, String)> = vec![
            (format!("{}b", "*a".repeat(30)), "a".repeat(120)),
            (format!("{}x", "**/".repeat(30)), format!("{}y", "d/".repeat(200))),
            (format!("{}?z", "**".repeat(60)), "q".repeat(400)),
        ];
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (p, s) in &cases {
                let _ = tx.send(glob_match(p, s));
            }
        });
        for n in 0..3 {
            let matched = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or_else(|_| panic!("glob case {n} took longer than 2s (exponential backtracking)"));
            assert!(!matched, "case {n} should not match");
        }
    }
}
