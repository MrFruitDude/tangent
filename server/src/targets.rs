//! What comments, reactions and notifications can hang off. Each is one nullable foreign key
//! column per target kind, so SQLite cascades and `schema::dependents` keep working:
//!
//! - a comment has exactly one of [`COMMENT_TARGETS`] set;
//! - a reaction has exactly one of [`REACTION_TARGETS`] set;
//! - a notification names its issue, project and/or project update ([`Target`]).
//!
//! Adding a target kind (an initiative update, a document, a customer) is: a nullable
//! `<target>_id TEXT REFERENCES <table>(id) ON DELETE CASCADE` column in `schema::ADDED_COLUMNS`
//! and on the entity, one line in the lists below, a `dependents` entry for the target, a
//! partial unique index for reactions, and a case in [`target_scope`] so access follows it.

use crate::access::{Access, Scope};
use crate::schema::{self, Entity};
use crate::store::{Mutation, MutationError, fail, read_row};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::{Map, Value as Json};

/// Columns of `comments` that name what the comment is on.
pub const COMMENT_TARGETS: &[(&str, &Entity)] = &[
    ("issue_id", &schema::ISSUES),
    ("project_update_id", &schema::PROJECT_UPDATES),
    // Discussion threads in a project's or initiative's activity feed, and initiative updates.
    ("project_id", &schema::PROJECTS),
    ("initiative_id", &crate::initiatives::INITIATIVES),
    ("initiative_update_id", &crate::initiatives::INITIATIVE_UPDATES),
    // A comment on a page, inline or not (documents.rs).
    ("document_id", &crate::documents::DOCUMENTS),
];

/// Columns of `reactions` that name what the reaction is on.
pub const REACTION_TARGETS: &[(&str, &Entity)] = &[
    ("issue_id", &schema::ISSUES),
    ("comment_id", &schema::COMMENTS),
    ("project_update_id", &schema::PROJECT_UPDATES),
    ("initiative_update_id", &crate::initiatives::INITIATIVE_UPDATES),
];

/// One thing a comment, reaction or notification is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Issue(String),
    Comment(String),
    Project(String),
    ProjectUpdate(String),
    Initiative(String),
    InitiativeUpdate(String),
    Document(String),
}

impl Target {
    /// The `(column, id)` a row stores for this target.
    pub fn column(&self) -> (&'static str, &str) {
        match self {
            Target::Issue(id) => ("issue_id", id),
            Target::Comment(id) => ("comment_id", id),
            Target::Project(id) => ("project_id", id),
            Target::ProjectUpdate(id) => ("project_update_id", id),
            Target::Initiative(id) => ("initiative_id", id),
            Target::InitiativeUpdate(id) => ("initiative_update_id", id),
            Target::Document(id) => ("document_id", id),
        }
    }

    fn from_column(column: &str, id: &str) -> Option<Target> {
        let id = id.to_string();
        Some(match column {
            "issue_id" => Target::Issue(id),
            "comment_id" => Target::Comment(id),
            "project_id" => Target::Project(id),
            "project_update_id" => Target::ProjectUpdate(id),
            "initiative_id" => Target::Initiative(id),
            "initiative_update_id" => Target::InitiativeUpdate(id),
            "document_id" => Target::Document(id),
            _ => return None,
        })
    }
}

/// The one target a row names among `columns` (the first set, in list order).
pub fn target_of(row: &Json, columns: &[(&str, &Entity)]) -> Option<Target> {
    columns.iter().find_map(|(c, _)| row.get(*c).and_then(Json::as_str).and_then(|id| Target::from_column(c, id)))
}

/// What a comment is on.
pub fn comment_target(conn: &Connection, comment_id: &str) -> rusqlite::Result<Option<Target>> {
    Ok(read_row(conn, &schema::COMMENTS, comment_id)?.and_then(|r| target_of(&r, COMMENT_TARGETS)))
}

/// The project a project update belongs to.
pub fn update_project(conn: &Connection, update_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT project_id FROM project_updates WHERE id = ?1", [update_id], |r| r.get(0)).optional()
}

/// Who may see rows hanging off `target` (access.rs): the target's own scope. A target that is
/// gone fails closed (kept from guests).
pub fn target_scope(conn: &Connection, target: &Target) -> rusqlite::Result<Scope> {
    let mut r = crate::access::Resolver::new(conn);
    let row_scope = |r: &mut crate::access::Resolver<'_>, e: &Entity, id: &str| -> rusqlite::Result<Scope> {
        match read_row(conn, e, id)? {
            Some(row) => r.scope(e.name, &row),
            None => Ok(Scope::NonGuest),
        }
    };
    match target {
        Target::Issue(id) => row_scope(&mut r, &schema::ISSUES, id),
        Target::Project(id) => row_scope(&mut r, &schema::PROJECTS, id),
        Target::ProjectUpdate(id) => match update_project(conn, id)? {
            Some(p) => row_scope(&mut r, &schema::PROJECTS, &p),
            None => Ok(Scope::NonGuest),
        },
        // Initiatives are workspace-wide: everyone but guests.
        Target::Initiative(id) => row_scope(&mut r, &crate::initiatives::INITIATIVES, id),
        Target::InitiativeUpdate(id) => row_scope(&mut r, &crate::initiatives::INITIATIVE_UPDATES, id),
        // A page: its place and its own people (documents.rs).
        Target::Document(id) => crate::documents::scope_of(conn, id),
        Target::Comment(id) => match comment_target(conn, id)? {
            Some(t) => target_scope(conn, &t),
            None => Ok(Scope::NonGuest),
        },
    }
}

/// Whether person `user` can see `target`. Checked before anyone follows it or hears about it.
pub fn user_sees(conn: &Connection, user: &str, target: &Target) -> rusqlite::Result<bool> {
    let access = Access::for_user(conn, user)?;
    // Pages are private to their own people even for someone who sees every team.
    if access.sees_all() && !matches!(target, Target::Document(_) | Target::Comment(_)) {
        return Ok(true);
    }
    Ok(access.sees(&target_scope(conn, target)?))
}

fn str_field<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

/// A new row must name exactly one of `columns`; `what` words the refusal.
pub(crate) fn check_one_target(m: &Mutation, data: &Map<String, Json>, columns: &[(&str, &Entity)], what: &str) -> Result<(), MutationError> {
    let set = columns.iter().filter(|(c, _)| str_field(data, c).is_some_and(|v| !v.is_empty())).count();
    if set != 1 {
        let names: Vec<&str> = columns.iter().map(|(c, _)| *c).collect();
        return fail(m, format!("{what} needs exactly one of {}", names.join(", ")));
    }
    Ok(())
}

/// The target columns never change after a row is created.
pub(crate) fn check_target_fixed(m: &Mutation, data: &Map<String, Json>, before: &Json, columns: &[(&str, &Entity)], what: &str) -> Result<(), MutationError> {
    for (c, _) in columns {
        if data.contains_key(*c) && data[*c] != before[*c] {
            return fail(m, format!("{what} cannot move to another target"));
        }
    }
    Ok(())
}

/// A reply answers a top-level comment on the same target.
pub(crate) fn check_comment_parent(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    let Some(parent) = str_field(data, "parent_id") else { return Ok(()) };
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    let Some(row) = read_row(tx, &schema::COMMENTS, parent).map_err(db)? else { return fail(m, "parent comment does not exist") };
    let mine = target_of(&Json::Object(data.clone()), COMMENT_TARGETS);
    if target_of(&row, COMMENT_TARGETS) != mine {
        return fail(m, if row["issue_id"].is_string() { "the parent comment is on another issue" } else { "the parent comment is on another target" });
    }
    if row["parent_id"].is_string() {
        return fail(m, "replies can only answer a top-level comment");
    }
    Ok(())
}

/// Reactions: one target, a short emoji, the actor as author, never edited.
pub(crate) fn before_create_reaction(ctx_actor: &str, ts: &str, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    check_one_target(m, data, REACTION_TARGETS, "a reaction")?;
    let emoji = str_field(data, "emoji").unwrap_or_default().trim().to_string();
    // An emoji is a few code points (flags, skin tones, ZWJ sequences), or a :shortcode: of a
    // custom emoji. No letters-only words and no whitespace.
    let ok = !emoji.is_empty()
        && emoji.chars().count() <= 16
        && !emoji.chars().any(char::is_whitespace)
        && (emoji.starts_with(':') && emoji.ends_with(':') && emoji.len() > 2 || !emoji.chars().all(|c| c.is_ascii()));
    if !ok {
        return fail(m, "emoji must be one emoji (or a :shortcode:)");
    }
    data.insert("emoji".into(), Json::String(emoji));
    data.insert("user_id".into(), Json::String(ctx_actor.to_string()));
    data.insert("created_at".into(), Json::String(ts.to_string()));
    Ok(())
}

/// Older databases made `comments.issue_id` NOT NULL. Rebuild the table without that constraint
/// (SQLite cannot drop a constraint in place), keeping every column added since, every row, and
/// the rows that point at comments. Does nothing once the column is nullable, so it is cheap on
/// every start.
pub(crate) fn migrate_comments(conn: &mut Connection) -> rusqlite::Result<bool> {
    let notnull: i64 = conn
        .query_row("SELECT \"notnull\" FROM pragma_table_info('comments') WHERE name = 'issue_id'", [], |r| r.get(0))
        .optional()?
        .unwrap_or(0);
    if notnull == 0 {
        return Ok(false);
    }
    let sql: String = conn.query_row("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'comments'", [], |r| r.get(0))?;
    let Some(open) = sql.find('(') else { return Ok(false) };
    let body = &sql[open..];
    if !body.contains("issue_id TEXT NOT NULL") {
        return Ok(false); // a hand-edited schema: leave it alone rather than guess
    }
    let new_sql = format!("CREATE TABLE comments_new {}", body.replacen("issue_id TEXT NOT NULL", "issue_id TEXT", 1));
    // Foreign keys off (outside any transaction, where the pragma takes effect), so dropping the
    // old table does not cascade into replies, thread subscriptions and notifications.
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let result = (|| -> rusqlite::Result<()> {
        let tx = conn.transaction()?;
        tx.execute_batch(&new_sql)?;
        tx.execute_batch(
            "INSERT INTO comments_new SELECT * FROM comments;
             DROP TABLE comments;
             ALTER TABLE comments_new RENAME TO comments;
             CREATE INDEX IF NOT EXISTS comments_issue ON comments(issue_id);",
        )?;
        tx.commit()
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    result.map(|_| true)
}
