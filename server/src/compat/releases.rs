//! Releases (`releases.rs`) as Linear's `ReleasePipeline`, `ReleaseStage`, `Release` and
//! `ReleaseNote`: read-only. Linear's schema has these types, so the compatible API answers them;
//! Tangent's own clients, MCP and `POST /api/releases/sync` make the changes, and the release
//! mutations stay unsupported here.
//!
//! Reads go through `Env::all`/`row`/`visible` like the rest of the layer: guests see none of
//! it, and a release's `issues` are the ones the caller sees. A pipeline in Recently deleted is
//! `trashed` and left out of lists (with its releases and notes) unless `includeArchived: true`.
//! A release note's body is not served (Linear's lives in a `DocumentContent`); its title,
//! pipeline and releases are.

use super::model::{Kind, Obj, Out, related};
use super::query::{Scope, by_id, list};
use super::{Env, invalid};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

fn s<'a>(r: &'a Json, k: &str) -> Option<&'a str> {
    r.get(k).and_then(Json::as_str)
}

fn flag(v: &Json) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1))
}

fn pipeline_type(t: Option<&str>) -> Out {
    Out::Enum(if t == Some("scheduled") { "scheduled" } else { "continuous" })
}

fn stage_type(t: Option<&str>) -> Out {
    Out::Enum(match t {
        Some("planned") => "planned",
        Some("completed") => "completed",
        Some("canceled") => "canceled",
        _ => "started",
    })
}

/// Whether the pipeline `id` is in Recently deleted.
fn pipeline_deleted(env: &Env, id: Option<&str>) -> Result<bool> {
    let Some(id) = id else { return Ok(false) };
    Ok(env.db(|c| crate::store::read_row(c, &crate::releases::RELEASE_PIPELINES, id))?.is_some_and(|p| p["deleted_at"].is_string()))
}

/// Rows of live pipelines (`Scope::Sql` binds `?1`; this clause needs no value of its own).
const LIVE: &str = "WHERE pipeline_id IN (SELECT id FROM release_pipelines WHERE deleted_at IS NULL) AND ?1 = ?1";

fn include_archived(args: &Map<String, Json>) -> bool {
    args.get("includeArchived").and_then(Json::as_bool).unwrap_or(false)
}

/// The notes of a release, oldest first, as rows the caller may see.
fn notes_of(env: &Env, release: &str) -> Result<Vec<Obj>> {
    let found = env.db(|c| {
        crate::compat::db::rows(
            c,
            &crate::releases::RELEASE_NOTES,
            "WHERE EXISTS (SELECT 1 FROM json_each(release_notes.release_ids) WHERE value = ?1) ORDER BY created_at",
            [release],
        )
    })?;
    Ok(env.visible(Kind::ReleaseNote, found)?.into_iter().map(|n| Kind::ReleaseNote.wrap(n)).collect())
}

/// A note's releases, in their order of completion (else creation).
fn note_releases(env: &Env, r: &Json) -> Result<Vec<Json>> {
    let ids: Vec<String> = r["release_ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    let mut out = vec![];
    for id in ids {
        if let Some(rel) = env.row(Kind::Release, &id)? {
            out.push(rel);
        }
    }
    out.sort_by(|a, b| {
        let key = |x: &Json| s(x, "completed_at").or(s(x, "created_at")).unwrap_or_default().to_string();
        key(a).cmp(&key(b))
    });
    Ok(out)
}

pub fn field(env: &Env, args: &Map<String, Json>, kind: Kind, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = s(r, "id").unwrap_or_default().to_string();
    let url = |path: &str| Out::Val(json!(format!("{}/{path}", env.config.public_url)));
    Ok(Some(match (kind, field) {
        (_, "id") => Out::Val(r["id"].clone()),
        (_, "createdAt") => Out::Val(r["created_at"].clone()),
        (_, "updatedAt") => Out::Val(if r["updated_at"].is_string() { r["updated_at"].clone() } else { r["created_at"].clone() }),
        (_, "archivedAt") => Out::Null,

        // ReleasePipeline
        (Kind::ReleasePipeline, "name") => Out::Val(r["name"].clone()),
        (Kind::ReleasePipeline, "slugId") => Out::Val(json!(s(r, "slug_id").unwrap_or(&id))),
        (Kind::ReleasePipeline, "type") => pipeline_type(s(r, "type")),
        (Kind::ReleasePipeline, "isProduction") => Out::Val(json!(flag(&r["is_production"]))),
        (Kind::ReleasePipeline, "autoGenerateReleaseNotesOnCompletion") => Out::Val(json!(flag(&r["auto_changelog"]))),
        (Kind::ReleasePipeline, "rolloverIssuesOnCompletion") => Out::Val(json!(false)),
        (Kind::ReleasePipeline, "includePathPatterns") => Out::Val(json!([])),
        (Kind::ReleasePipeline, "trashed") => Out::Val(json!(r["deleted_at"].is_string())),
        (Kind::ReleasePipeline, "url") => url(&format!("releases/{}", s(r, "slug_id").unwrap_or(&id))),
        (Kind::ReleasePipeline, "releaseNoteTemplate") => Out::Null,
        (Kind::ReleasePipeline, "approximateReleaseCount") => Out::Val(json!(env.visible(Kind::Release, env.db(|c| crate::compat::db::rows(c, &crate::releases::RELEASES, "WHERE pipeline_id = ?1", [&id]))?)?.len())),
        (Kind::ReleasePipeline, "releases") => Out::One(list(env, Kind::Release, args, Scope::Eq("pipeline_id", id))?),
        (Kind::ReleasePipeline, "stages") => Out::One(list(env, Kind::ReleaseStage, args, Scope::Eq("pipeline_id", id))?),
        (Kind::ReleasePipeline, "teams") => {
            let teams: Vec<String> = r["team_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
            Out::One(list(env, Kind::Team, args, Scope::Ids(teams))?)
        }
        (Kind::ReleasePipeline, "latestReleaseNote") => {
            let found = env.db(|c| crate::compat::db::rows(c, &crate::releases::RELEASE_NOTES, "WHERE pipeline_id = ?1 ORDER BY created_at DESC LIMIT 1", [&id]))?;
            match env.visible(Kind::ReleaseNote, found)?.pop() {
                Some(n) => Out::One(Kind::ReleaseNote.wrap(n)),
                None => Out::Null,
            }
        }

        // ReleaseStage
        (Kind::ReleaseStage, "name") => Out::Val(r["name"].clone()),
        (Kind::ReleaseStage, "color") => Out::Val(json!(s(r, "color").unwrap_or("#8C8F96"))),
        (Kind::ReleaseStage, "frozen") => Out::Val(json!(flag(&r["frozen"]))),
        (Kind::ReleaseStage, "position") => Out::Val(json!(r["position"].as_f64().unwrap_or(0.0))),
        (Kind::ReleaseStage, "type") => stage_type(s(r, "type")),
        (Kind::ReleaseStage, "pipeline") => related(env, Kind::ReleasePipeline, s(r, "pipeline_id"))?,
        (Kind::ReleaseStage, "releases") => Out::One(list(env, Kind::Release, args, Scope::Eq("stage_id", id))?),

        // Release
        (Kind::Release, "name") => Out::Val(r["name"].clone()),
        (Kind::Release, "version") => Out::Val(r["version"].clone()),
        (Kind::Release, "commitSha") => Out::Val(r["commit_sha"].clone()),
        (Kind::Release, "description") => Out::Val(r["description"].clone()),
        (Kind::Release, "startDate") => Out::Val(r["start_date"].clone()),
        (Kind::Release, "targetDate") => Out::Val(r["target_date"].clone()),
        (Kind::Release, "startedAt") => Out::Val(r["started_at"].clone()),
        (Kind::Release, "completedAt") => Out::Val(r["completed_at"].clone()),
        (Kind::Release, "canceledAt") => Out::Val(r["canceled_at"].clone()),
        (Kind::Release, "autoArchivedAt") => Out::Null,
        (Kind::Release, "slugId") => Out::Val(json!(id.split('-').next().unwrap_or(&id))),
        (Kind::Release, "url") => url(&format!("release/{id}")),
        (Kind::Release, "trashed") => Out::Val(json!(pipeline_deleted(env, s(r, "pipeline_id"))?)),
        (Kind::Release, "creator") => related(env, Kind::User, s(r, "creator_id"))?,
        (Kind::Release, "pipeline") => related(env, Kind::ReleasePipeline, s(r, "pipeline_id"))?,
        (Kind::Release, "stage") => related(env, Kind::ReleaseStage, s(r, "stage_id"))?,
        (Kind::Release, "issues") => Out::One(list(env, Kind::Issue, args, Scope::Sql("WHERE id IN (SELECT issue_id FROM issue_releases WHERE release_id = ?1)", id))?),
        (Kind::Release, "issueCount") => {
            let found = env.db(|c| crate::compat::db::rows(c, &crate::schema::ISSUES, "WHERE id IN (SELECT issue_id FROM issue_releases WHERE release_id = ?1)", [&id]))?;
            let with_archived = args.get("includeArchived").and_then(Json::as_bool).unwrap_or(false);
            Out::Val(json!(env.visible(Kind::Issue, found)?.into_iter().filter(|i| with_archived || i["archived_at"].is_null()).count()))
        }
        (Kind::Release, "releaseNotes") => Out::Many(notes_of(env, &id)?),
        (Kind::Release, "currentProgress" | "progressHistory") => Out::Val(json!({})),

        // ReleaseNote
        (Kind::ReleaseNote, "title") => Out::Val(r["title"].clone()),
        (Kind::ReleaseNote, "slugId") => Out::Val(json!(id.split('-').next().unwrap_or(&id))),
        (Kind::ReleaseNote, "url") => url(&format!("releases/{}/changelog#{id}", s(r, "pipeline_id").unwrap_or_default())),
        (Kind::ReleaseNote, "pipeline") => related(env, Kind::ReleasePipeline, s(r, "pipeline_id"))?,
        (Kind::ReleaseNote, "generationStatus") => Out::Null,
        (Kind::ReleaseNote, "releases") => Out::Many(note_releases(env, r)?.into_iter().map(|x| Kind::Release.wrap(x)).collect()),
        (Kind::ReleaseNote, "releaseCount") => Out::Val(json!(note_releases(env, r)?.len())),
        (Kind::ReleaseNote, "firstRelease") => note_releases(env, r)?.into_iter().next().map(|x| Out::One(Kind::Release.wrap(x))).unwrap_or(Out::Null),
        (Kind::ReleaseNote, "lastRelease") => note_releases(env, r)?.pop().map(|x| Out::One(Kind::Release.wrap(x))).unwrap_or(Out::Null),
        _ => return Ok(None),
    }))
}

/// Root queries. Lists leave out releases and notes of pipelines in Recently deleted unless
/// `includeArchived: true` (the pipelines themselves are archived by `deleted_at`).
pub fn query(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    let live = !include_archived(args);
    Ok(Some(match field {
        "releasePipelines" => Out::One(list(env, Kind::ReleasePipeline, args, Scope::All)?),
        "releasePipeline" => {
            let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
            match env.all_in(Kind::ReleasePipeline, true)?.into_iter().find(|p| p["id"] == id || p["slug_id"] == id) {
                Some(p) => Out::One(Kind::ReleasePipeline.wrap(p)),
                None => return Err(super::query::not_found("ReleasePipeline")),
            }
        }
        "releaseStages" if live => Out::One(list(env, Kind::ReleaseStage, args, Scope::Sql(LIVE, String::new()))?),
        "releaseStages" => Out::One(list(env, Kind::ReleaseStage, args, Scope::All)?),
        "releaseStage" => by_id(env, Kind::ReleaseStage, args)?,
        "releases" if live => Out::One(list(env, Kind::Release, args, Scope::Sql(LIVE, String::new()))?),
        "releases" => Out::One(list(env, Kind::Release, args, Scope::All)?),
        "release" => by_id(env, Kind::Release, args)?,
        "releaseNotes" if live => Out::One(list(env, Kind::ReleaseNote, args, Scope::Sql(LIVE, String::new()))?),
        "releaseNotes" => Out::One(list(env, Kind::ReleaseNote, args, Scope::All)?),
        "releaseNote" => by_id(env, Kind::ReleaseNote, args)?,
        _ => return Ok(None),
    }))
}
