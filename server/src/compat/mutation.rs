//! Linear mutations, translated into Tangent mutations and applied through `Store::mutate`,
//! the same path as `/api/mutate`, so every write lands in the op log and reaches the apps.

use super::model::{Kind, Obj, Out};
use super::query::{not_found, require_admin};
use super::{Env, forbidden, invalid, unsupported};
use crate::store::{Mutation, now};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

/// Client id recorded on ops written through this API.
pub const CLIENT_ID: &str = "linear-api";

pub(crate) fn input(args: &Map<String, Json>) -> Result<&Map<String, Json>> {
    args.get("input").and_then(Json::as_object).ok_or_else(|| invalid("`input` is required"))
}

pub(crate) fn id_arg(args: &Map<String, Json>) -> Result<&str> {
    args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))
}

/// Copy the Linear input fields Tangent supports into Tangent column names. Any other field
/// with a real value is an error: silently dropping `projectId` would misfile the issue.
pub(crate) fn translate(op: &str, input: &Map<String, Json>, supported: &[(&str, &str)], ignored: &[&str]) -> Result<Map<String, Json>> {
    let mut out = Map::new();
    for (k, v) in input {
        if let Some((_, col)) = supported.iter().find(|(name, _)| name == k) {
            out.insert(col.to_string(), timeless_date(col, v));
        } else if !(v.is_null() || v == &json!(false) || ignored.contains(&k.as_str())) {
            return Err(unsupported(format!("`{op}`: Tangent does not support the input field `{k}` yet")));
        }
    }
    Ok(out)
}

/// A `TimelessDate` input sent as a full timestamp (`2030-02-01T00:00:00.000Z`, what
/// JavaScript's `toISOString()` gives) keeps only its date, as Linear does.
fn timeless_date(col: &str, v: &Json) -> Json {
    match v.as_str() {
        Some(s) if matches!(col, "due_date" | "target_date" | "start_date") && s.len() > 10 && s.as_bytes()[10] == b'T' && crate::time::is_date(&s[..10]) && crate::time::parse_ts(s).is_some() => json!(&s[..10]),
        _ => v.clone(),
    }
}

pub(crate) fn current_seq(env: &Env) -> Result<i64> {
    env.db(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)))
}

pub(crate) fn apply(env: &Env, muts: &[Mutation]) -> Result<i64> {
    // A team-limited API key writes only inside its teams (`keys.rs`).
    if env.caller.teams.is_some() && !env.db(|c| super::keys::writes_within(c, &env.access, muts))? {
        return Err(forbidden("this API key is limited to other teams"));
    }
    // Through a person's grant, new issues record the app (`created_via`, "via CodeRabbit").
    let via = super::apps::grant_app(&env.store, &env.caller);
    let ops = env.store.mutate_via(&env.caller.user_id, Some(CLIENT_ID), muts, Default::default(), via).map_err(|e| invalid(e.message))?;
    match ops.last() {
        Some(op) => Ok(op.seq),
        None => current_seq(env),
    }
}

pub(crate) fn mutation(entity: &str, id: &str, kind: &str, data: Map<String, Json>) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data }
}

pub(crate) fn payload(env: &Env, seq: i64, kind: Kind, id: &str) -> Result<Out> {
    let node = env.row(kind, id)?.map(|r| Box::new(kind.wrap(r)));
    Ok(Out::One(Obj::Payload { sync_id: seq, node, entity_id: Some(id.to_string()) }))
}

pub(crate) fn deleted(seq: i64, id: &str) -> Out {
    Out::One(Obj::Payload { sync_id: seq, node: None, entity_id: Some(id.to_string()) })
}

pub(crate) fn need_write(env: &Env, narrow: Option<&str>) -> Result<()> {
    if env.caller.can_write(narrow) {
        Ok(())
    } else {
        Err(forbidden(format!("this token lacks the `write`{} scope", narrow.map(|n| format!(" or `{n}`")).unwrap_or_default())))
    }
}

/// Resolve references Linear lets clients pass by identifier or key, and check label ids.
fn normalize_issue_refs(env: &Env, data: &mut Map<String, Json>, team_id: &str) -> Result<()> {
    if let Some(p) = data.get("parent_id").and_then(Json::as_str).map(str::to_string) {
        let row = env.issue_ref(&p)?.ok_or_else(|| not_found("Issue (parentId)"))?;
        data.insert("parent_id".into(), row["id"].clone());
    }
    if let Some(labels) = data.get("label_ids").and_then(Json::as_array) {
        for l in labels {
            let id = l.as_str().ok_or_else(|| invalid("label ids must be strings"))?;
            let label = env.row(Kind::Label, id)?.ok_or_else(|| not_found("IssueLabel"))?;
            if label["team_id"].as_str().is_some_and(|t| t != team_id) {
                return Err(invalid(format!("label `{}` belongs to another team", label["name"].as_str().unwrap_or(id))));
            }
        }
    }
    Ok(())
}

pub(crate) fn team_id(env: &Env, r: &str) -> Result<String> {
    if let Some(t) = env.row(Kind::Team, r)? {
        return Ok(t["id"].as_str().unwrap_or_default().to_string());
    }
    env.all(Kind::Team)?
        .into_iter()
        .find(|t| t["key"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(r)))
        .and_then(|t| t["id"].as_str().map(str::to_string))
        .ok_or_else(|| not_found("Team"))
}

const ISSUE_FIELDS: &[(&str, &str)] = &[
    ("title", "title"),
    ("description", "description"),
    ("stateId", "state_id"),
    ("priority", "priority"),
    ("assigneeId", "assignee_id"),
    ("estimate", "estimate"),
    ("dueDate", "due_date"),
    ("parentId", "parent_id"),
    ("labelIds", "label_ids"),
    ("sortOrder", "sort_order"),
    ("prioritySortOrder", "priority_sort_order"),
    ("projectId", "project_id"),
    ("cycleId", "cycle_id"),
    ("projectMilestoneId", "milestone_id"),
    ("delegateId", "delegate_id"),
];

fn issue_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, Some("issues:create"))?;
    let input = input(args)?;
    let mut fields = ISSUE_FIELDS.to_vec();
    fields.push(("teamId", "team_id"));
    fields.push(("id", "id"));
    let created_as = super::apps::created_as(env, input)?;
    let mut data = translate("issueCreate", input, &fields, &["preserveSortOrderOnCreate", "createAsUser", "displayIconUrl"])?;
    let id = data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let team = team_id(env, data.get("team_id").and_then(Json::as_str).ok_or_else(|| invalid("`teamId` is required"))?)?;
    data.insert("team_id".into(), json!(team));
    normalize_issue_refs(env, &mut data, &team)?;
    data.retain(|_, v| !v.is_null());
    super::mentions::rewrite(env, &mut data, "description")?;
    let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
    let mut seq = apply(env, &[mutation("issues", &id, "create", data)])?;
    if let Some(c) = created_as {
        seq = super::apps::label_created_as(env, &crate::schema::ISSUES, &id, c)?;
    }
    super::uploads::rehost_external_later(env, "issues", "description", &id, &later);
    payload(env, seq, Kind::Issue, &id)
}

fn issue_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let row = env.issue_ref(id_arg(args)?)?.ok_or_else(|| not_found("Issue"))?;
    let id = row["id"].as_str().unwrap_or_default().to_string();
    let team = row["team_id"].as_str().unwrap_or_default().to_string();
    let input = input(args)?;
    let mut fields = ISSUE_FIELDS.to_vec();
    fields.extend([("teamId", "team_id"), ("addedLabelIds", "+labels"), ("removedLabelIds", "-labels")]);
    let mut data = translate("issueUpdate", input, &fields, &[])?;
    if let Some(t) = data.get("team_id").and_then(Json::as_str) {
        // Moving to another team goes through the store's move (`lifecycle::before_issue_move`:
        // new number, old identifier kept, status and team-bound fields remapped), as the apps do.
        let to = team_id(env, t)?;
        if to == team {
            data.remove("team_id");
        } else {
            data.insert("team_id".into(), json!(to));
        }
    }
    let added = data.remove("+labels");
    let removed = data.remove("-labels");
    if added.is_some() || removed.is_some() {
        let mut labels: Vec<Json> = data.get("label_ids").or(row.get("label_ids")).and_then(Json::as_array).cloned().unwrap_or_default();
        for l in added.as_ref().and_then(Json::as_array).into_iter().flatten() {
            if !labels.contains(l) {
                labels.push(l.clone());
            }
        }
        if let Some(r) = removed.as_ref().and_then(Json::as_array) {
            labels.retain(|l| !r.contains(l));
        }
        data.insert("label_ids".into(), Json::Array(labels));
    }
    if data.get("label_ids").is_some_and(Json::is_null) {
        data.insert("label_ids".into(), json!([]));
    }
    if data.get("description").is_some_and(Json::is_null) {
        data.insert("description".into(), json!(""));
    }
    normalize_issue_refs(env, &mut data, &team)?;
    super::mentions::rewrite(env, &mut data, "description")?;
    let later = super::uploads::rehost_markdown(env, &mut data, "description")?;
    let seq = apply(env, &[mutation("issues", &id, "update", data)])?;
    super::uploads::rehost_external_later(env, "issues", "description", &id, &later);
    payload(env, seq, Kind::Issue, &id)
}

/// `issueArchive` (with `trash: true`, the trash), `issueUnarchive` (out of the archive and
/// the trash) and `issueDelete` (the trash; Tangent purges it 30 days later).
fn issue_archive(env: &Env, args: &Map<String, Json>, archive: bool, trash: bool) -> Result<Out> {
    need_write(env, None)?;
    if args.get("permanentlyDelete").and_then(Json::as_bool) == Some(true) {
        return Err(unsupported("issues are deleted for good 30 days after they go to the trash; `permanentlyDelete` is not supported"));
    }
    let trash = trash || args.get("trash").and_then(Json::as_bool) == Some(true);
    // Only a restore can find an issue in the trash.
    let row = env.issue_ref_in(id_arg(args)?, !archive)?.ok_or_else(|| not_found("Issue"))?;
    let id = row["id"].as_str().unwrap_or_default().to_string();
    let mut data = Map::new();
    if trash {
        data.insert("trashed_at".into(), json!(now()));
    } else if archive {
        data.insert("archived_at".into(), json!(now()));
    } else {
        data.insert("archived_at".into(), Json::Null);
        if row["trashed_at"].is_string() {
            data.insert("trashed_at".into(), Json::Null);
        }
    }
    let seq = apply(env, &[mutation("issues", &id, "update", data)])?;
    if trash {
        // The caller still gets the issue it just trashed (`trashed: true`), as Linear does.
        let node = env.issue_ref_in(&id, true)?.map(|r| Box::new(Kind::Issue.wrap(r)));
        return Ok(Out::One(Obj::Payload { sync_id: seq, node, entity_id: Some(id) }));
    }
    payload(env, seq, Kind::Issue, &id)
}

fn comment_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, Some("comments:create"))?;
    let input = input(args)?;
    let created_as = super::apps::created_as(env, input)?;
    let mut data = translate("commentCreate", input, &[("body", "body"), ("issueId", "issue_id"), ("id", "id"), ("parentId", "parent_id")], &["doNotSubscribeToIssue", "createAsUser", "displayIconUrl"])?;
    let id = data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let issue_ref = data.get("issue_id").and_then(Json::as_str).ok_or_else(|| unsupported("Tangent comments belong to issues: `issueId` is required"))?;
    let issue = env.issue_ref(issue_ref)?.ok_or_else(|| not_found("Issue"))?;
    data.insert("issue_id".into(), issue["id"].clone());
    super::mentions::rewrite(env, &mut data, "body")?;
    let later = super::uploads::rehost_markdown(env, &mut data, "body")?;
    let mut seq = apply(env, &[mutation("comments", &id, "create", data)])?;
    if let Some(c) = created_as {
        seq = super::apps::label_created_as(env, &crate::schema::COMMENTS, &id, c)?;
    }
    super::uploads::rehost_external_later(env, "comments", "body", &id, &later);
    payload(env, seq, Kind::Comment, &id)
}

fn comment_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = id_arg(args)?.to_string();
    let mut data = translate("commentUpdate", input(args)?, &[("body", "body")], &[])?;
    env.row(Kind::Comment, &id)?.ok_or_else(|| not_found("Comment"))?;
    super::mentions::rewrite(env, &mut data, "body")?;
    let later = super::uploads::rehost_markdown(env, &mut data, "body")?;
    let seq = apply(env, &[mutation("comments", &id, "update", data)])?;
    super::uploads::rehost_external_later(env, "comments", "body", &id, &later);
    payload(env, seq, Kind::Comment, &id)
}

fn comment_delete(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let id = id_arg(args)?.to_string();
    // The store allows the author or a workspace admin (`store::before_delete`).
    env.row(Kind::Comment, &id)?.ok_or_else(|| not_found("Comment"))?;
    let seq = apply(env, &[mutation("comments", &id, "delete", Map::new())])?;
    Ok(deleted(seq, &id))
}

fn label_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    if args.get("replaceTeamLabels").and_then(Json::as_bool) == Some(true) {
        return Err(unsupported("`replaceTeamLabels` is not supported by Tangent yet"));
    }
    let mut data = translate("issueLabelCreate", input(args)?, &[("name", "name"), ("color", "color"), ("teamId", "team_id"), ("id", "id")], &[])?;
    let id = data.remove("id").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Some(t) = data.get("team_id").and_then(Json::as_str).map(str::to_string) {
        data.insert("team_id".into(), json!(team_id(env, &t)?));
    }
    data.retain(|_, v| !v.is_null());
    let seq = apply(env, &[mutation("labels", &id, "create", data)])?;
    payload(env, seq, Kind::Label, &id)
}

fn webhook_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    require_admin(env)?;
    let i = input(args)?;
    let url = i.get("url").and_then(Json::as_str).unwrap_or_default();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(invalid("webhook `url` must be an http(s) URL"));
    }
    crate::outbound::guard_literal(&env.store, url).map_err(|e| invalid(format!("webhook `url` can't be used: {e}")))?;
    let team = match i.get("teamId").and_then(Json::as_str) {
        Some(t) => Some(team_id(env, t)?),
        None => None,
    };
    let all_public = i.get("allPublicTeams").and_then(Json::as_bool).unwrap_or(team.is_none());
    // With allPublicTeams, teamId is ignored (Linear's rule).
    let team = if all_public { None } else { team };
    let types = i.get("resourceTypes").cloned().unwrap_or_else(|| json!([]));
    super::webhook_streams::check_team_types(team.as_deref(), &types)?;
    let id = i.get("id").and_then(Json::as_str).map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let secret = match i.get("secret") {
        None | Some(Json::Null) => new_webhook_secret(),
        Some(v) => checked_secret(v)?,
    };
    let enabled = i.get("enabled").and_then(Json::as_bool).unwrap_or(true);
    let ts = now();
    // The quota check and the insert in one transaction, so parallel creates can't both pass.
    env.store.with_conn(|c| -> Result<()> {
        let tx = c.unchecked_transaction()?;
        super::webhook_streams::check_quota(&tx, url, team.as_deref())?;
        tx.execute(
            "INSERT INTO webhooks (id, label, url, secret, team_id, all_public_teams, resource_types, enabled, creator_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            rusqlite::params![id, i.get("label").and_then(Json::as_str), url, secret, team, all_public, types.to_string(), enabled, env.caller.user_id, ts],
        )
        .map_err(|e| invalid(format!("could not create webhook: {e}")))?;
        tx.commit()?;
        Ok(())
    })?;
    payload(env, current_seq(env)?, Kind::Webhook, &id)
}

/// A random webhook signing secret.
pub(crate) fn new_webhook_secret() -> String {
    format!("tangent_wh_{}", uuid::Uuid::new_v4().simple())
}

/// A secret given by the caller: it signs every delivery, so it cannot be empty or blank.
fn checked_secret(v: &Json) -> Result<String> {
    match v.as_str() {
        Some(s) if !s.trim().is_empty() => Ok(s.to_string()),
        _ => Err(invalid("a webhook `secret` cannot be empty: leave it out to get a random one")),
    }
}

fn webhook_update(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    require_admin(env)?;
    let id = id_arg(args)?.to_string();
    // An installed app's webhook is the app's to change (its settings), not this list's.
    let current = env.row(Kind::Webhook, &id)?.ok_or_else(|| not_found("Webhook"))?;
    let i = input(args)?;
    if i.get("secret").is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty())) {
        return Err(invalid("webhook `secret` cannot be blank"));
    }
    if let Some(url) = i.get("url") {
        let url = url.as_str().unwrap_or_default();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(invalid("webhook `url` must be an http(s) URL"));
        }
        crate::outbound::guard_literal(&env.store, url).map_err(|e| invalid(format!("webhook `url` can't be used: {e}")))?;
    }
    if let Some(v) = i.get("secret") {
        checked_secret(v)?;
    }
    let team = current["team_id"].as_str();
    if let Some(types) = i.get("resourceTypes") {
        super::webhook_streams::check_team_types(team, types)?;
    }
    let reenable = i.get("enabled").and_then(Json::as_bool) == Some(true);
    // One transaction: the one-per-URL-per-scope check and the change can't interleave with
    // another create or update.
    env.store.with_conn(|c| -> Result<()> {
        let tx = c.unchecked_transaction()?;
        if let Some(url) = i.get("url").and_then(Json::as_str) {
            super::webhook_streams::check_unique(&tx, url, team, Some(&id))?;
        }
        for (k, col) in [("label", "label"), ("url", "url"), ("secret", "secret"), ("enabled", "enabled"), ("resourceTypes", "resource_types")] {
            if let Some(v) = i.get(k) {
                let value: rusqlite::types::Value = match v {
                    Json::Bool(b) => (*b as i64).into(),
                    Json::String(s) => s.clone().into(),
                    Json::Array(_) => v.to_string().into(),
                    _ => rusqlite::types::Value::Null,
                };
                tx.execute(&format!("UPDATE webhooks SET {col} = ?1, updated_at = ?2 WHERE id = ?3"), rusqlite::params![value, now(), id])?;
            }
        }
        // Turning a webhook on gives it a fresh start (API-15).
        if reenable {
            super::webhook_streams::reenabled(&tx, &id)?;
        }
        tx.commit()?;
        Ok(())
    })?;
    payload(env, current_seq(env)?, Kind::Webhook, &id)
}

fn webhook_delete(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    require_admin(env)?;
    let id = id_arg(args)?.to_string();
    // An installed app's webhook goes with the app's install, not from this list.
    let n = env.db(|c| c.execute("DELETE FROM webhooks WHERE id = ?1 AND app_client_id IS NULL", [&id]))?;
    if n == 0 {
        return Err(not_found("Webhook"));
    }
    Ok(deleted(current_seq(env)?, &id))
}

pub fn root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "issueCreate" => issue_create(env, args)?,
        "issueUpdate" => issue_update(env, args)?,
        "issueArchive" => issue_archive(env, args, true, false)?,
        "issueUnarchive" => issue_archive(env, args, false, false)?,
        "issueDelete" => issue_archive(env, args, true, true)?,
        "commentCreate" => comment_create(env, args)?,
        "commentUpdate" => comment_update(env, args)?,
        "commentDelete" => comment_delete(env, args)?,
        "issueLabelCreate" => label_create(env, args)?,
        "webhookCreate" => webhook_create(env, args)?,
        "webhookUpdate" => webhook_update(env, args)?,
        "webhookDelete" => webhook_delete(env, args)?,
        "webhookRotateSecret" => super::webhook_streams::rotate_secret(env, args)?,
        _ => return super::entities::mutation(env, args, field),
    }))
}
