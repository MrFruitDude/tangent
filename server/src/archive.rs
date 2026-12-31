//! Native archive reads. Keep identifier aliases and historical dimensions available
//! for links and reports. Only an explicit read pulls an archived issue's body.
use crate::access::{Access, Resolver};
use crate::api::{Actor, ApiError, AppState};
use crate::schema::ISSUES;
use crate::store::{Op, row_to_json};
use axum::{Json, extract::State, http::StatusCode};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};

const BATCH: usize = 64;
const FIELDS: &str = "id,team_id,number,title,state_id,priority,assignee_id,creator_id,estimate,due_date,parent_id,label_ids,created_at,updated_at,started_at,completed_at,canceled_at,archived_at,cycle_id,project_id,milestone_id,cycle_added_at,template_id,source,trashed_at,previous_identifiers,recurring_id,sla_started_at,sla_breaches_at,sla_rule_id,delegate_id,delegate_agent_id";

/// One stable integer per live archive entry so FTS rowids survive VACUUM.
/// Store tokens only, never a second copy of the description. All writes, including
/// auto-archive and foreign-key cascades, update the index in the original transaction.
pub(super) fn migrate(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    if !super::first_run_of(tx, "archived_issue_text_v1")? {
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE archive_keys (
            n INTEGER PRIMARY KEY, issue_id TEXT NOT NULL UNIQUE REFERENCES issues(id) ON DELETE CASCADE
         );
         CREATE VIRTUAL TABLE archive_text USING fts5(
            description, content='', contentless_delete=1, detail=none, tokenize='unicode61 remove_diacritics 2'
         );
         CREATE TRIGGER archive_key_added AFTER INSERT ON archive_keys BEGIN
            INSERT INTO archive_text(rowid, description) SELECT new.n, description FROM issues WHERE id = new.issue_id;
         END;
         CREATE TRIGGER archive_key_removed AFTER DELETE ON archive_keys BEGIN
            DELETE FROM archive_text WHERE rowid = old.n;
         END;
         CREATE TRIGGER archive_issue_created AFTER INSERT ON issues
         WHEN new.archived_at IS NOT NULL AND new.trashed_at IS NULL BEGIN
            INSERT INTO archive_keys(issue_id) VALUES (new.id);
         END;
         CREATE TRIGGER archive_issue_changed AFTER UPDATE OF archived_at, trashed_at, description ON issues
         WHEN old.archived_at IS NOT NULL OR new.archived_at IS NOT NULL BEGIN
            DELETE FROM archive_keys WHERE issue_id = old.id;
            INSERT INTO archive_keys(issue_id) SELECT new.id WHERE new.archived_at IS NOT NULL AND new.trashed_at IS NULL;
         END;
         INSERT INTO archive_keys(issue_id) SELECT id FROM issues WHERE archived_at IS NOT NULL AND trashed_at IS NULL;",
    )
}

fn compact(row: &mut Value) {
    if let Some(map) = row.as_object_mut() {
        map.retain(|_, value| !value.is_null());
        map.insert("archive_ref".into(), Value::Bool(true));
    }
}

/// Do the projection before reading bodies out of SQLite, including on first launch.
/// The caller applies exactly the same visibility rules as for the full bootstrap.
pub(super) fn bootstrap(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut rows = crate::compat::db::rows(conn, &ISSUES, "WHERE archived_at IS NULL", [])?;
    rows.extend(references(conn)?);
    Ok(rows)
}

/// Every archived issue as a compact row.
pub(crate) fn references(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut rows = vec![];
    let mut stmt = conn.prepare(&format!("SELECT {FIELDS} FROM issues WHERE archived_at IS NOT NULL"))?;
    let names = stmt.column_names().into_iter().map(String::from).collect::<Vec<_>>();
    for item in stmt.query_map([], |r| Ok(row_to_json(&ISSUES, &names, r)))? {
        let mut row = item?;
        compact(&mut row);
        rows.push(row);
    }
    Ok(rows)
}

/// Only touch the outgoing copy. Mutation acknowledgments, catch-up and live
/// broadcasts all carry the same projection without changing seq or audit history.
pub(crate) fn project(ops: &mut [Op]) {
    ops.iter_mut().filter(|op| op.entity == "issues").filter_map(|op| op.data.as_mut()).for_each(refer);
}

/// An archived issue's row becomes its compact row; any other row stays as it is.
pub(crate) fn refer(row: &mut Value) {
    if !row["archived_at"].is_string() {
        return;
    }
    if let Some(map) = row.as_object_mut() {
        static INDEX: std::sync::LazyLock<std::collections::HashSet<&str>> = std::sync::LazyLock::new(|| FIELDS.split(',').collect());
        map.retain(|key, _| INDEX.contains(key.as_str()));
    }
    compact(row);
}

#[derive(Deserialize, Default)]
pub(crate) struct Read {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    prefixes: Vec<String>,
    after: Option<String>,
}

impl Read {
    fn valid(&self) -> bool {
        if self.prefixes.is_empty() {
            return self.after.is_none() && (1..=BATCH).contains(&self.ids.len()) && self.ids.iter().all(|id| (1..=64).contains(&id.len()));
        }
        self.ids.is_empty()
            && self.prefixes.len() <= 64
            && self.prefixes.iter().all(|p| (1..=64).contains(&p.len()) && p.chars().all(char::is_alphanumeric))
            && self.after.as_ref().is_none_or(|id| id.len() <= 64)
    }

    fn rows(&self, conn: &Connection, actor: &str) -> rusqlite::Result<Value> {
        let access = Access::for_user(conn, actor)?;
        if !self.ids.is_empty() {
            let rows = crate::compat::db::rows(
                conn,
                &ISSUES,
                "WHERE archived_at IS NOT NULL AND trashed_at IS NULL AND id IN (SELECT value FROM json_each(?1))",
                [json!(self.ids).to_string()],
            )?;
            return Ok(json!({"issues":access.filter_rows(conn, "issues", rows)?, "next":null}));
        }
        // The client does the final stemming, phrase matching, ranking and highlighting.
        // A term can match the title and another the body, so any prefix is a candidate.
        let query = self.prefixes.iter().map(|word| format!("\"{word}\"*")).collect::<Vec<_>>().join(" OR ");
        let mut stmt = conn.prepare_cached(
            "SELECT * FROM issues WHERE archived_at IS NOT NULL AND trashed_at IS NULL AND id > ?1
             AND id IN (SELECT k.issue_id FROM archive_text JOIN archive_keys k ON k.n = archive_text.rowid
                        WHERE archive_text MATCH ?2 AND k.issue_id > ?1)
             ORDER BY id",
        )?;
        let names = stmt.column_names().into_iter().map(String::from).collect::<Vec<_>>();
        let mut resolver = Resolver::new(conn);
        let mut rows: Vec<Value> = Vec::new();
        let mut next = Value::Null;
        for row in stmt.query_map(params![self.after.as_deref().unwrap_or(""), query], |r| Ok(row_to_json(&ISSUES, &names, r)))? {
            let row = row?;
            if !access.sees(&resolver.scope("issues", &row)?) {
                continue;
            }
            if rows.len() == BATCH {
                next = rows[BATCH - 1]["id"].clone();
                break;
            }
            rows.push(access.redact("issues", row));
        }
        Ok(json!({"issues":rows, "next":next}))
    }
}

pub(crate) async fn read(State(store): State<AppState>, Actor(actor): Actor, Json(query): Json<Read>) -> Result<Json<Value>, ApiError> {
    if !query.valid() {
        return Err(ApiError(StatusCode::BAD_REQUEST, json!({"message":"Supply 1–64 issue IDs or search prefixes."})));
    }
    let result = tokio::task::spawn_blocking(move || store.with_conn(|conn| query.rows(conn, &actor))).await;
    match result {
        Ok(Ok(rows)) => Ok(Json(rows)),
        _ => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({"message":"Could not load archived issues."}))),
    }
}
