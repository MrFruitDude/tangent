//! Documents: pages with a Markdown body that live somewhere and are seen by that place's people.
//!
//! - **Pages** (`documents`): a title, an icon, a Markdown `body`, and where the page lives. A top
//!   page sits in exactly one place: nowhere (`personal`, private to its creator), the workspace
//!   (`workspace`), a team, a project, an initiative or an issue. `location` is derived by SQLite
//!   from those columns (a generated column), so it is right after any write, cascades included.
//! - **Nesting** (DOC-04): a page with `parent_id` is a sub-page. It has no place of its own: it
//!   lives, and is seen, where its top page lives. Pages nest at most [`MAX_DEPTH`] levels.
//!   Moving a page under another clears its place; detaching it (`parent_id` null) gives it its
//!   old top page's place, so detaching never changes who sees it.
//! - **Sharing** (DOC-05, `document_shares`): a person, with `edit` or `view` access, on a page
//!   and so on its sub-pages. Anyone who may edit a page shares it, except guests, who change
//!   sharing only on their own pages. Anyone may remove a share made with them.
//! - **Who sees a page** (DOC-06): the people of its top page's place (a team's audience, a
//!   project's teams' audience, everyone but guests for the workspace, an initiative's audience
//!   (its private lead team's members, else everyone but guests), an issue's team), plus the
//!   creators of the page and its ancestors, plus everyone it or an ancestor is shared with.
//!   That is the set scope `access::Scope::Users`: ops carry it, so the op log, the WebSocket,
//!   bootstrap and every other read surface filter pages like any other row. When a write
//!   changes who sees a page (a move, a share, a detach, or its host changing audience: an issue
//!   moving team, a project's teams changing, an initiative's lead team changing, the host being
//!   deleted), [`after_write`] re-sends the page, its sub-pages and their rows to the new
//!   audience, and sends per-person deletes (their alerts about it included) to whoever lost it.
//! - **Editing**: the page's creators and edit shares always; the place's people by default; view
//!   shares never. Guests never move other people's pages (that would change their sharing).
//! - **Followers** (DOC-12, `document_subscriptions`): the creator follows automatically; anyone
//!   who sees a page follows it or adds someone who sees it. Followers hear about comments and
//!   big edits ([`BIG_EDIT`] characters or more; one unread alert per editor). Mentions in a page
//!   alert the person mentioned.
//! - **Comments** (DOC-13): comments with `document_id`, threaded and resolvable like every
//!   comment (`comments.rs`), optionally anchored to a quote of the page's body.
//! - **Initiative resources** (INIT-11): `project_links` take `initiative_id` as well as
//!   `project_id` ([`migrate`] rebuilds older tables so `project_id` may be null).

use crate::access::{Access, Resolver, Scope};
use crate::inbox::{mentioned_users, notify_about};
use crate::schema::{self, Entity, Kind::*, OnDelete, ro, w};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use crate::targets::Target;
use rusqlite::{Connection, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashSet;

pub static DOCUMENTS: Entity = Entity {
    name: "documents",
    fields: &[
        schema::req("title", Text),
        w("icon", Text),
        w("color", Text),
        w("body", Text),
        w("parent_id", Text),
        // Where a top page lives: at most one of these (none: private to its creator).
        w("workspace", Bool),
        w("team_id", Text),
        w("project_id", Text),
        w("initiative_id", Text),
        w("issue_id", Text),
        // A team page's cycle (CYC-23, team_home.rs).
        w("cycle_id", Text),
        // personal, workspace, team, project, initiative, issue, or child (a sub-page).
        ro("location", Text),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("updated_by", Text),
        // Which of their agents created it, and last changed it (agent_identity.rs).
        ro("agent_id", Text),
        ro("updated_by_agent_id", Text),
        // Live co-editing (doc_collab.rs): the body's revision, and two commands never stored:
        // the revision a body write was based on, and a revision to roll the body back to.
        ro("revision", Int),
        w("base_revision", Int),
        w("restore_revision", Int),
    ],
};

/// A page shared with one person, who may edit it or only read it.
pub static DOCUMENT_SHARES: Entity = Entity {
    name: "document_shares",
    fields: &[schema::req("document_id", Text), schema::req("user_id", Text), w("access", Text), ro("creator_id", Text), ro("created_at", Text)],
};

/// Following a page: alerts on comments and big edits.
pub static DOCUMENT_SUBSCRIPTIONS: Entity = Entity {
    name: "document_subscriptions",
    fields: &[schema::req("document_id", Text), w("user_id", Text), ro("created_at", Text)],
};

pub static DOCUMENT_DEPS: [(&Entity, &str, OnDelete); 7] = [
    (&schema::REMINDERS, "document_id", OnDelete::Cascade),
    (&crate::team_home::HOME_RESOURCES, "document_id", OnDelete::Cascade),
    (&DOCUMENTS, "parent_id", OnDelete::Cascade),
    (&DOCUMENT_SHARES, "document_id", OnDelete::Cascade),
    (&DOCUMENT_SUBSCRIPTIONS, "document_id", OnDelete::Cascade),
    (&schema::COMMENTS, "document_id", OnDelete::Cascade),
    (&schema::NOTIFICATIONS, "document_id", OnDelete::Cascade),
];

/// The app link that opens a page.
pub fn link(id: &str) -> String {
    format!("tangent://document/{id}")
}

/// How many levels pages nest: a top page and four levels of sub-pages.
pub const MAX_DEPTH: usize = 5;
/// An edit that changes at least this many characters tells the page's followers.
pub const BIG_EDIT: usize = 200;
pub const ACCESS: &[&str] = &["edit", "view"];
const PLACES: &[&str] = &["team_id", "project_id", "initiative_id", "issue_id"];

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS documents (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  icon TEXT,
  color TEXT,
  body TEXT NOT NULL DEFAULT '',
  parent_id TEXT REFERENCES documents(id) ON DELETE CASCADE,
  workspace INTEGER NOT NULL DEFAULT 0,
  team_id TEXT REFERENCES teams(id) ON DELETE SET NULL,
  project_id TEXT REFERENCES projects(id) ON DELETE SET NULL,
  initiative_id TEXT REFERENCES initiatives(id) ON DELETE SET NULL,
  issue_id TEXT REFERENCES issues(id) ON DELETE SET NULL,
  location TEXT GENERATED ALWAYS AS (CASE
    WHEN parent_id IS NOT NULL THEN 'child'
    WHEN team_id IS NOT NULL THEN 'team'
    WHEN project_id IS NOT NULL THEN 'project'
    WHEN initiative_id IS NOT NULL THEN 'initiative'
    WHEN issue_id IS NOT NULL THEN 'issue'
    WHEN workspace = 1 THEN 'workspace'
    ELSE 'personal' END) VIRTUAL,
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  updated_by TEXT
);
CREATE TABLE IF NOT EXISTS document_trash (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  deleted_at TEXT NOT NULL,
  page_count INTEGER NOT NULL,
  pages TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS document_trash_by_team ON document_trash(team_id, deleted_at);
CREATE TABLE IF NOT EXISTS document_shares (
  id TEXT PRIMARY KEY,
  document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  access TEXT NOT NULL DEFAULT 'edit',
  creator_id TEXT,
  created_at TEXT NOT NULL,
  UNIQUE (document_id, user_id)
);
CREATE TABLE IF NOT EXISTS document_subscriptions (
  id TEXT PRIMARY KEY,
  document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (document_id, user_id)
);
CREATE INDEX IF NOT EXISTS documents_parent ON documents(parent_id);
CREATE INDEX IF NOT EXISTS document_shares_document ON document_shares(document_id);
CREATE INDEX IF NOT EXISTS document_subscriptions_document ON document_subscriptions(document_id);
"#;

/// Columns other tables gain for documents (comments on a page, alerts about one).
const ADDED: &[(&str, &str, &str)] = &[
    ("comments", "document_id", "TEXT REFERENCES documents(id) ON DELETE CASCADE"),
    ("notifications", "document_id", "TEXT REFERENCES documents(id) ON DELETE CASCADE"),
];

/// Tables, added columns, and the `project_links` rebuild (a link may name an initiative instead
/// of a project). Runs after `initiatives::migrate`; cheap once done.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    for (table, column, decl) in ADDED {
        let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS comments_document ON comments(document_id);")?;
    let has_initiative: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('project_links') WHERE name = 'initiative_id'", [], |r| r.get(0))?;
    if has_initiative == 0 {
        // Nothing points at project_links, so a plain rebuild keeps every row.
        conn.execute_batch(
            "CREATE TABLE project_links_new (
               id TEXT PRIMARY KEY,
               project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
               initiative_id TEXT REFERENCES initiatives(id) ON DELETE CASCADE,
               label TEXT NOT NULL,
               url TEXT NOT NULL,
               sort_order REAL NOT NULL DEFAULT 0,
               created_at TEXT NOT NULL
             );
             INSERT INTO project_links_new (id, project_id, label, url, sort_order, created_at)
               SELECT id, project_id, label, url, sort_order, created_at FROM project_links;
             DROP TABLE project_links;
             ALTER TABLE project_links_new RENAME TO project_links;
             CREATE INDEX IF NOT EXISTS project_links_project ON project_links(project_id);
             CREATE INDEX IF NOT EXISTS project_links_initiative ON project_links(initiative_id);",
        )?;
    }
    Ok(())
}

// ---- where a page lives, and who sees it ---------------------------------------------------

/// The place of a top page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Personal,
    Workspace,
    Team(String),
    Project(String),
    Initiative(String),
    Issue(String),
}

impl Place {
    pub fn of(row: &Json) -> Place {
        let s = |k: &str| row.get(k).and_then(Json::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        if let Some(t) = s("team_id") {
            Place::Team(t)
        } else if let Some(p) = s("project_id") {
            Place::Project(p)
        } else if let Some(i) = s("initiative_id") {
            Place::Initiative(i)
        } else if let Some(i) = s("issue_id") {
            Place::Issue(i)
        } else if row.get("workspace").is_some_and(|v| v.as_bool() == Some(true) || v.as_i64() == Some(1)) {
            Place::Workspace
        } else {
            Place::Personal
        }
    }

    /// The columns that put a top page here (the others cleared).
    fn columns(&self) -> Map<String, Json> {
        let mut m = Map::new();
        m.insert("workspace".into(), json!(*self == Place::Workspace));
        for c in PLACES {
            m.insert((*c).into(), Json::Null);
        }
        match self {
            Place::Team(id) => m.insert("team_id".into(), json!(id)),
            Place::Project(id) => m.insert("project_id".into(), json!(id)),
            Place::Initiative(id) => m.insert("initiative_id".into(), json!(id)),
            Place::Issue(id) => m.insert("issue_id".into(), json!(id)),
            _ => None,
        };
        m
    }
}

/// A page and its ancestors: the top page, and who sees the page whatever its place (the
/// creators along the chain and the people it is shared with), with their share access.
pub struct Chain {
    pub top: Json,
    pub ids: Vec<String>,
    pub creators: Vec<String>,
    /// (person, access, how many levels up the share sits: 0 is the page itself).
    pub shares: Vec<(String, String, usize)>,
}

impl Chain {
    /// The creators and shared people: the page's own audience whatever its place.
    pub fn people(&self) -> Vec<String> {
        let mut out = self.creators.clone();
        for (u, _, _) in &self.shares {
            if !out.contains(u) {
                out.push(u.clone());
            }
        }
        out
    }

    /// The nearest share with `user` (the page's own before an ancestor's).
    pub fn share_of(&self, user: &str) -> Option<&str> {
        self.shares.iter().filter(|(u, _, _)| u == user).min_by_key(|(_, _, d)| *d).map(|(_, a, _)| a.as_str())
    }
}

/// Walks from `row` up to its top page. A missing parent ends the walk.
pub fn chain(conn: &Connection, row: &Json) -> rusqlite::Result<Chain> {
    let mut c = Chain { top: row.clone(), ids: vec![], creators: vec![], shares: vec![] };
    let mut cur = row.clone();
    let mut depth = 0;
    loop {
        if let Some(id) = cur["id"].as_str() {
            c.ids.push(id.to_string());
            let mut stmt = conn.prepare_cached("SELECT user_id, access FROM document_shares WHERE document_id = ?1")?;
            let rows: Vec<(String, String)> = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            c.shares.extend(rows.into_iter().map(|(u, a)| (u, a, depth)));
        }
        if let Some(u) = cur["creator_id"].as_str()
            && !c.creators.iter().any(|x| x == u)
        {
            c.creators.push(u.to_string());
        }
        c.top = cur.clone();
        let Some(parent) = cur["parent_id"].as_str().map(str::to_string) else { break };
        // A loop never gets written (checked on every move); the bound is a backstop.
        if depth > MAX_DEPTH * 2 || c.ids.contains(&parent) {
            break;
        }
        match read_row(conn, &DOCUMENTS, &parent)? {
            Some(p) => cur = p,
            None => break,
        }
        depth += 1;
    }
    Ok(c)
}

/// Who sees rows of a place: `None` for a personal page (only its own people).
pub(crate) fn place_scope(r: &mut Resolver<'_>, place: &Place) -> rusqlite::Result<Option<Scope>> {
    Ok(match place {
        Place::Personal => None,
        Place::Workspace => Some(Scope::NonGuest),
        // An initiative's pages follow the initiative: everyone but guests, or only its lead
        // team's members when a private team leads it (INIT-17).
        Place::Initiative(i) => Some(crate::initiative_tree::scope_of(r.conn(), Some(i))?),
        Place::Team(t) => Some(Scope::Teams(vec![t.clone()])),
        Place::Project(p) => Some(r.project(Some(p))?),
        Place::Issue(i) => Some(r.of_issue(Some(i))?),
    })
}

/// The scope of a page row: its top page's place, plus its own people (`Scope::Users`).
pub(crate) fn row_scope(r: &mut Resolver<'_>, conn: &Connection, row: &Json) -> rusqlite::Result<Scope> {
    let c = chain(conn, row)?;
    let base = place_scope(r, &Place::of(&c.top))?;
    Ok(Scope::Users { base: base.map(Box::new), users: c.people() })
}

/// Whether `entity` rows may be private to a set of people (so a caller who sees every team
/// still has them filtered): pages and the rows hanging off them.
pub fn may_be_private(entity: &str, row: &Json) -> bool {
    match entity {
        "documents" | "document_shares" | "document_subscriptions" => true,
        "comments" | "notifications" => row.get("document_id").is_some_and(|v| v.is_string()),
        "reactions" => row.get("comment_id").is_some_and(|v| v.is_string()),
        _ => false,
    }
}

/// The scope of page `id` (a page that is gone is seen by nobody but the server).
pub(crate) fn scope_of(conn: &Connection, id: &str) -> rusqlite::Result<Scope> {
    match read_row(conn, &DOCUMENTS, id)? {
        Some(row) => row_scope(&mut Resolver::new(conn), conn, &row),
        None => Ok(Scope::Users { base: None, users: vec![] }),
    }
}

/// People (active persons) who see page `id`.
fn viewers(conn: &Connection, id: &str) -> rusqlite::Result<HashSet<String>> {
    let scope = scope_of(conn, id)?;
    let mut out = HashSet::new();
    for u in crate::access::people(conn)? {
        if Access::for_user(conn, &u)?.sees(&scope) {
            out.insert(u);
        }
    }
    Ok(out)
}

/// A page and its sub-pages, top first (parents before children).
pub fn subtree(conn: &Connection, id: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![id.to_string()];
    let mut i = 0;
    while i < out.len() && out.len() < 10_000 {
        let mut stmt = conn.prepare_cached("SELECT id FROM documents WHERE parent_id = ?1 ORDER BY sort_order, created_at")?;
        let kids: Vec<String> = stmt.query_map([&out[i]], |r| r.get(0))?.collect::<Result<_, _>>()?;
        out.extend(kids.into_iter().filter(|k| !out.contains(k)).collect::<Vec<_>>());
        i += 1;
    }
    Ok(out)
}

/// How many levels a page's sub-pages reach below it (0: none).
fn height(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    let h: i64 = conn.query_row(
        "WITH RECURSIVE sub(id, level) AS (SELECT id, 1 FROM documents WHERE parent_id = ?1 \
         UNION ALL SELECT d.id, sub.level + 1 FROM documents d JOIN sub ON d.parent_id = sub.id WHERE sub.level <= ?2) \
         SELECT COALESCE(MAX(level), 0) FROM sub",
        params![id, MAX_DEPTH as i64 * 2],
        |r| r.get(0),
    )?;
    Ok(h as usize)
}

/// What `user` may do with a page: (sees it, may edit it).
pub fn rights(conn: &Connection, user: &str, row: &Json) -> rusqlite::Result<(bool, bool)> {
    let c = chain(conn, row)?;
    if c.creators.iter().any(|u| u == user) {
        return Ok((true, true));
    }
    let share = c.share_of(user).map(str::to_string);
    if share.as_deref() == Some("edit") {
        return Ok((true, true));
    }
    let mut r = Resolver::new(conn);
    let in_place = match place_scope(&mut r, &Place::of(&c.top))? {
        Some(base) => Access::for_user(conn, user)?.sees(&base),
        None => false,
    };
    // A view share only narrows what a share gives; the place's people edit by default.
    Ok((in_place || share.is_some(), in_place))
}

// ---- writes ----------------------------------------------------------------------------------

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn is_guest(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(conn, user)?.is_none_or(|r| r == "guest"))
}

/// Who saw each page of a subtree before this write: compared after it (`after_write`).
#[derive(Default)]
pub struct Pending {
    before: Vec<(String, HashSet<String>)>,
}

fn snapshot(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, top: &str) -> rusqlite::Result<()> {
    for id in subtree(tx, top)? {
        if !ctx.docs.before.iter().any(|(d, _)| *d == id) {
            let v = viewers(tx, &id)?;
            ctx.docs.before.push((id, v));
        }
    }
    Ok(())
}

/// Snapshots the pages that live on a host (`column` = `id`: an issue, a project, a team or an
/// initiative) before a write that changes who sees that host: an issue moving team, a project's
/// `team_ids` changing, or the host being deleted (its pages become private). The pages and their
/// sub-pages are then settled like a move of the page itself ([`after_write`]).
pub(crate) fn snapshot_hosted(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, column: &str, id: &str) -> rusqlite::Result<()> {
    debug_assert!(PLACES.contains(&column));
    let tops: Vec<String> = tx.prepare(&format!("SELECT id FROM documents WHERE {column} = ?1 AND parent_id IS NULL"))?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for top in tops {
        snapshot(tx, ctx, &top)?;
    }
    Ok(())
}

/// Before an update of a page's host: snapshot its pages when the write changes the host's
/// audience (an issue's team, a project's teams).
pub(crate) fn before_host_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &Map<String, Json>) -> Result<(), MutationError> {
    let (column, field) = match entity.name {
        "issues" => ("issue_id", "team_id"),
        "projects" => ("project_id", "team_ids"),
        "initiatives" => ("initiative_id", "lead_team_id"),
        _ => return Ok(()),
    };
    if data.get(field).is_some_and(|v| *v != before[field]) {
        snapshot_hosted(tx, ctx, column, &m.id).map_err(db(m))?;
    }
    Ok(())
}

/// The page rows a write would leave (`before` merged with `data`).
fn merged(id: &str, before: Option<&Json>, data: &Map<String, Json>) -> Json {
    let mut row = before.cloned().unwrap_or_else(|| json!({}));
    if let Some(o) = row.as_object_mut() {
        o.insert("id".into(), json!(id));
        for (k, v) in data {
            o.insert(k.clone(), v.clone());
        }
    }
    row
}

/// Title, place and parent of a new or changed page. `before` is None on create.
fn check_page(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let actor = ctx.actor_id;
    if let Some(t) = data.get("title") {
        match t.as_str().map(str::trim) {
            Some(t) if !t.is_empty() && t.chars().count() <= 255 => {
                let t = t.to_string();
                data.insert("title".into(), json!(t));
            }
            _ => return fail(m, "a page needs a title (up to 255 characters)"),
        }
    }
    if data.get("body").is_some_and(Json::is_null) {
        data.insert("body".into(), json!(""));
    }
    if let Some(v) = data.get("workspace") {
        let on = v.as_bool() == Some(true) || v.as_i64() == Some(1);
        data.insert("workspace".into(), json!(on));
    }
    let guest = !actor.is_empty() && is_guest(tx, actor).map_err(db(m))?;
    let creator = before.and_then(|b| b["creator_id"].as_str()).map_or(true, |c| c == actor);
    let moves_place = PLACES.iter().chain(["workspace"].iter()).any(|k| data.contains_key(*k) && before.is_none_or(|b| b[*k] != data[*k]));
    let moves_parent = data.contains_key("parent_id") && before.is_none_or(|b| b["parent_id"] != data["parent_id"]);
    if before.is_some() && guest && !creator && (moves_place || moves_parent) {
        return fail(m, "guests can only change where their own pages live, and who they are shared with");
    }
    let parent = match data.get("parent_id") {
        Some(v) => v.as_str().map(str::to_string),
        None => before.and_then(|b| b["parent_id"].as_str()).map(str::to_string),
    };
    if let Some(parent) = &parent {
        if data.iter().any(|(k, v)| (PLACES.contains(&k.as_str()) && !v.is_null()) || (k == "workspace" && v.as_bool() == Some(true))) {
            return fail(m, "a sub-page lives where its parent page lives; move the parent page instead");
        }
        if moves_parent {
            if *parent == m.id {
                return fail(m, "a page cannot be its own parent");
            }
            let Some(p) = read_row(tx, &DOCUMENTS, parent).map_err(db(m))? else { return fail(m, "that parent page does not exist") };
            let c = chain(tx, &p).map_err(db(m))?;
            if c.ids.iter().any(|i| *i == m.id) {
                return fail(m, "that would put the page inside itself");
            }
            if !actor.is_empty() {
                let (sees, edits) = rights(tx, actor, &p).map_err(db(m))?;
                if !sees {
                    return fail(m, "that parent page does not exist");
                }
                if !edits {
                    return fail(m, "you have view access to that page, so you cannot add pages under it");
                }
            }
            let below = if before.is_some() { height(tx, &m.id).map_err(db(m))? } else { 0 };
            if c.ids.len() + 1 + below > MAX_DEPTH {
                return fail(m, format!("pages nest at most five levels deep ({MAX_DEPTH} levels)"));
            }
            // A sub-page has no place of its own.
            for (k, v) in Place::Personal.columns() {
                data.insert(k, v);
            }
        }
        return Ok(());
    }
    // A top page. Detaching keeps the old top page's place, so nobody gains or loses it.
    if moves_parent && let Some(b) = before {
        let top = chain(tx, b).map_err(db(m))?.top;
        if !moves_place {
            for (k, v) in Place::of(&top).columns() {
                data.insert(k, v);
            }
        }
    }
    let row = merged(&m.id, before, data);
    let set = PLACES.iter().filter(|k| row[**k].as_str().is_some_and(|v| !v.is_empty())).count()
        + usize::from(row["workspace"].as_bool() == Some(true) || row["workspace"].as_i64() == Some(1));
    if set > 1 {
        return fail(m, "a page lives in one place at a time: the workspace, a team, a project, an initiative or an issue");
    }
    let place = Place::of(&row);
    let exists = |table: &str, id: &str, live: &str| -> Result<bool, MutationError> {
        let n: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE id = ?1 {live}"), [id], |r| r.get(0)).map_err(db(m))?;
        Ok(n > 0)
    };
    let ok = match &place {
        Place::Team(t) => exists("teams", t, "AND deleted_at IS NULL")?,
        Place::Project(p) => exists("projects", p, "AND deleted_at IS NULL")?,
        Place::Initiative(i) => exists("initiatives", i, "")?,
        Place::Issue(i) => exists("issues", i, "")?,
        Place::Personal | Place::Workspace => true,
    };
    if !ok {
        return fail(m, "that place does not exist");
    }
    if (moves_place || moves_parent || before.is_none()) && !actor.is_empty() {
        let mut r = Resolver::new(tx);
        if let Some(base) = place_scope(&mut r, &place).map_err(db(m))?
            && !Access::for_user(tx, actor).map_err(db(m))?.sees(&base)
        {
            return fail(
                m,
                if guest && place == Place::Workspace { "guests can't see workspace pages, so they can't put one there" } else { "you can't see that place, so you can't put a page there" },
            );
        }
    }
    Ok(())
}

/// Shares: a person, edit or view; only editors share, guests only their own pages.
fn check_share(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, doc: &str, target_user: Option<&str>, leaving: bool) -> Result<(), MutationError> {
    let actor = ctx.actor_id;
    if actor.is_empty() || leaving {
        return Ok(());
    }
    let Some(page) = read_row(tx, &DOCUMENTS, doc).map_err(db(m))? else { return fail(m, "that page does not exist") };
    let (sees, edits) = rights(tx, actor, &page).map_err(db(m))?;
    if !sees {
        return fail(m, "that page does not exist");
    }
    let c = chain(tx, &page).map_err(db(m))?;
    if is_guest(tx, actor).map_err(db(m))? && !c.creators.iter().any(|u| u == actor) {
        return fail(m, "guests can only change sharing on their own pages");
    }
    if !edits {
        return fail(m, "you need edit access to share this page");
    }
    if let Some(u) = target_user {
        let person: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [u], |r| r.get(0)).map_err(db(m))?;
        if person == 0 {
            return fail(m, "pages can only be shared with people in the workspace");
        }
    }
    Ok(())
}

fn check_access(m: &Mutation, data: &mut Map<String, Json>, create: bool) -> Result<(), MutationError> {
    match data.get("access") {
        None if create => {
            data.insert("access".into(), json!("edit"));
            Ok(())
        }
        None => Ok(()),
        Some(v) if v.as_str().is_some_and(|a| ACCESS.contains(&a)) => Ok(()),
        Some(_) => fail(m, "access must be edit or view"),
    }
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "documents" => {
            if data.contains_key("base_revision") || data.contains_key("restore_revision") {
                return fail(m, "a new page has no revisions yet");
            }
            check_page(tx, ctx, m, data, None)?;
            crate::team_home::check_page_cycle(tx, m, data, None)?;
            if data.get("body").is_none_or(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            if data.get("sort_order").is_none_or(Json::is_null) {
                let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM documents", [], |r| r.get(0)).map_err(db(m))?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("updated_by".into(), json!(ctx.actor_id));
            data.insert("updated_by_agent_id".into(), json!(ctx.agent_id()));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "document_shares" => {
            let doc = s(data, "document_id").unwrap_or_default().to_string();
            let user = s(data, "user_id").unwrap_or_default().to_string();
            check_access(m, data, true)?;
            check_share(tx, ctx, m, &doc, Some(&user), false)?;
            let dup: i64 = tx.query_row("SELECT COUNT(*) FROM document_shares WHERE document_id = ?1 AND user_id = ?2", params![doc, user], |r| r.get(0)).map_err(db(m))?;
            if dup > 0 {
                return fail(m, "this page is already shared with that person; change their access instead");
            }
            snapshot(tx, ctx, &doc).map_err(db(m))?;
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts);
        }
        "document_subscriptions" => {
            if data.get("user_id").is_none_or(Json::is_null) {
                data.insert("user_id".into(), json!(ctx.actor_id));
            }
            let user = s(data, "user_id").unwrap_or_default().to_string();
            let doc = s(data, "document_id").unwrap_or_default().to_string();
            let person: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", [&user], |r| r.get(0)).map_err(db(m))?;
            if person == 0 {
                return fail(m, "only workspace members can follow pages");
            }
            if !crate::targets::user_sees(tx, &user, &Target::Document(doc.clone())).map_err(db(m))? {
                return fail(m, "that person cannot see this page, so they cannot follow it");
            }
            let dup: i64 = tx.query_row("SELECT COUNT(*) FROM document_subscriptions WHERE document_id = ?1 AND user_id = ?2", params![doc, user], |r| r.get(0)).map_err(db(m))?;
            if dup > 0 {
                return fail(m, "they already follow this page");
            }
            data.insert("created_at".into(), ts);
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "documents" => {
            if !ctx.actor_id.is_empty() {
                let (sees, edits) = rights(tx, ctx.actor_id, before).map_err(db(m))?;
                if !sees {
                    return fail(m, format!("documents '{}' does not exist", m.id));
                }
                if !edits {
                    return fail(m, "you have view access to this page, so you cannot edit it");
                }
            }
            crate::doc_collab::before_update(tx, ctx, m, before, data)?;
            let moves = data.keys().any(|k| PLACES.contains(&k.as_str()) || k == "workspace" || k == "parent_id");
            check_page(tx, ctx, m, data, Some(before))?;
            crate::team_home::check_page_cycle(tx, m, data, Some(before))?;
            // Drop no-op fields, so an unchanged write records nothing.
            data.retain(|k, v| before.get(k) != Some(v));
            if moves && !data.is_empty() {
                snapshot(tx, ctx, &m.id).map_err(db(m))?;
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
                data.insert("updated_by".into(), json!(ctx.actor_id));
                data.insert("updated_by_agent_id".into(), json!(ctx.agent_id()));
            }
            Ok(())
        }
        "document_shares" => {
            if data.contains_key("document_id") && data["document_id"] != before["document_id"] || data.contains_key("user_id") && data["user_id"] != before["user_id"] {
                return fail(m, "a share cannot move; remove it and share again");
            }
            check_access(m, data, false)?;
            check_share(tx, ctx, m, before["document_id"].as_str().unwrap_or_default(), None, false)
        }
        "document_subscriptions" => fail(m, "a follow cannot be changed; remove it and follow again"),
        _ => Ok(()),
    }
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    let actor = ctx.actor_id;
    match entity.name {
        "documents" if !actor.is_empty() => {
            let (_, edits) = rights(tx, actor, before).map_err(db(m))?;
            if !edits {
                return fail(m, "you need edit access to delete this page");
            }
            keep_deleted_pages(tx, ctx, before).map_err(db(m))
        }
        "document_shares" => {
            let doc = before["document_id"].as_str().unwrap_or_default().to_string();
            let leaving = before["user_id"].as_str() == Some(actor);
            check_share(tx, ctx, m, &doc, None, leaving)?;
            snapshot(tx, ctx, &doc).map_err(db(m))
        }
        // Deleting a page's host makes its pages private (`ON DELETE SET NULL`): settle them.
        "issues" => snapshot_hosted(tx, ctx, "issue_id", &m.id).map_err(db(m)),
        "projects" => snapshot_hosted(tx, ctx, "project_id", &m.id).map_err(db(m)),
        "initiatives" => snapshot_hosted(tx, ctx, "initiative_id", &m.id).map_err(db(m)),
        "teams" => {
            snapshot_hosted(tx, ctx, "team_id", &m.id).map_err(db(m))?;
            let issues: Vec<String> = tx
                .prepare("SELECT DISTINCT d.issue_id FROM documents d JOIN issues i ON i.id = d.issue_id WHERE i.team_id = ?1")
                .and_then(|mut st| st.query_map([&m.id], |r| r.get(0))?.collect())
                .map_err(db(m))?;
            for issue in issues {
                snapshot_hosted(tx, ctx, "issue_id", &issue).map_err(db(m))?;
            }
            Ok(())
        }
        "document_subscriptions" if !actor.is_empty() && before["user_id"].as_str() != Some(actor) => {
            // Anyone who may edit the page may remove a follower, like issue followers.
            let doc = read_row(tx, &DOCUMENTS, before["document_id"].as_str().unwrap_or_default()).map_err(db(m))?;
            match doc {
                Some(d) if rights(tx, actor, &d).map_err(db(m))?.1 => Ok(()),
                _ => fail(m, "only the follower or someone who may edit the page can remove a follower"),
            }
        }
        _ => Ok(()),
    }
}

/// `project_links` name exactly one of a project or an initiative, and never move.
pub(crate) fn check_link_target(m: &Mutation, data: &Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    match before {
        None => {
            let n = ["project_id", "initiative_id"].iter().filter(|k| s(data, k).is_some_and(|v| !v.is_empty())).count();
            if n != 1 {
                return fail(m, "a link needs exactly one of project_id, initiative_id");
            }
        }
        Some(b) => {
            for k in ["project_id", "initiative_id"] {
                if data.contains_key(k) && data[k] != b[k] {
                    return fail(m, "links cannot move between projects or initiatives");
                }
            }
        }
    }
    Ok(())
}

// ---- after a write: audience, followers, alerts ------------------------------------------------

/// How many characters an edit changed: what lies between the common start and the common end.
pub fn changed_chars(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let p = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let rest = a.len().min(b.len()) - p;
    let s = a.iter().rev().zip(b.iter().rev()).take(rest).take_while(|(x, y)| x == y).count();
    a.len().max(b.len()) - p - s
}

fn followers(tx: &Transaction<'_>, doc: &str) -> rusqlite::Result<Vec<String>> {
    tx.prepare_cached("SELECT user_id FROM document_subscriptions WHERE document_id = ?1 ORDER BY created_at")?.query_map([doc], |r| r.get(0))?.collect()
}

fn follow(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, doc: &str, user: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM document_subscriptions WHERE document_id = ?1 AND user_id = ?2", params![doc, user], |r| r.get(0))?;
    if n > 0 || user.is_empty() {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    tx.execute("INSERT INTO document_subscriptions (id, document_id, user_id, created_at) VALUES (?1, ?2, ?3, ?4)", params![id, doc, user, ctx.ts])?;
    record(tx, ctx, &DOCUMENT_SUBSCRIPTIONS, &id, mid)
}

/// The rows hanging off page `doc`, parents first: shares, follows, comments, reactions on them.
fn page_rows(tx: &Transaction<'_>, doc: &str) -> rusqlite::Result<Vec<(&'static Entity, String)>> {
    let mut out = vec![];
    for (e, sql) in [
        (&DOCUMENT_SHARES, "SELECT id FROM document_shares WHERE document_id = ?1"),
        (&DOCUMENT_SUBSCRIPTIONS, "SELECT id FROM document_subscriptions WHERE document_id = ?1"),
        (&schema::COMMENTS, "SELECT id FROM comments WHERE document_id = ?1 ORDER BY parent_id IS NOT NULL, created_at"),
        (&schema::REACTIONS, "SELECT r.id FROM reactions r JOIN comments c ON c.id = r.comment_id WHERE c.document_id = ?1"),
    ] {
        let ids: Vec<String> = tx.prepare_cached(sql)?.query_map([doc], |r| r.get(0))?.collect::<Result<_, _>>()?;
        out.extend(ids.into_iter().map(|id| (e, id)));
    }
    Ok(out)
}

/// Compares who sees each snapshotted page now with before: new viewers get the page and its rows
/// (recorded again, in the new scope), people who lost it get per-person deletes and stop following.
fn settle_audience(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>) -> rusqlite::Result<()> {
    let pending = std::mem::take(&mut ctx.docs.before);
    let mut lost_rows: Vec<(String, Vec<(&'static Entity, String)>)> = vec![];
    for (doc, before) in &pending {
        if read_row(tx, &DOCUMENTS, doc)?.is_none() {
            continue; // deleted: its delete ops went out in its old scope
        }
        let now = viewers(tx, doc)?;
        if now == *before {
            continue;
        }
        let gained = now.iter().any(|u| !before.contains(u));
        let lost: Vec<String> = before.iter().filter(|u| !now.contains(*u)).cloned().collect();
        // Their alerts about the page go too: removed here and by a per-person delete below, so
        // they neither linger in the replica nor fail to clear (the row's scope is the page's).
        let mut lost_alerts: Vec<(String, Vec<String>)> = vec![];
        for user in &lost {
            let subs: Vec<String> =
                tx.prepare_cached("SELECT id FROM document_subscriptions WHERE document_id = ?1 AND user_id = ?2")?.query_map(params![doc, user], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for id in subs {
                crate::store::delete_cascading(tx, ctx, &DOCUMENT_SUBSCRIPTIONS, &id, mid)?;
            }
            let alerts: Vec<String> =
                tx.prepare_cached("SELECT id FROM notifications WHERE document_id = ?1 AND user_id = ?2")?.query_map(params![doc, user], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for id in &alerts {
                tx.execute("DELETE FROM notifications WHERE id = ?1", [id])?;
            }
            lost_alerts.push((user.clone(), alerts));
        }
        let rows = page_rows(tx, doc)?;
        if gained {
            // Rows this write already recorded went out in the new scope.
            let fresh = |ctx: &Ctx<'_>, e: &Entity, id: &str| ctx.ops.iter().any(|o| o.entity == e.name && o.id == id && o.data.is_some());
            if !fresh(ctx, &DOCUMENTS, doc) {
                record(tx, ctx, &DOCUMENTS, doc, mid)?;
            }
            for (e, id) in &rows {
                if !fresh(ctx, e, id) {
                    record(tx, ctx, e, id, mid)?;
                }
            }
        }
        for (user, alerts) in lost_alerts {
            let mut all = vec![(&DOCUMENTS, doc.clone())];
            all.extend(rows.iter().cloned());
            all.extend(alerts.into_iter().map(|id| (&schema::NOTIFICATIONS, id)));
            lost_rows.push((user, all));
        }
    }
    // Children first: sub-pages' rows and sub-pages before their parents.
    for (user, rows) in lost_rows.into_iter().rev() {
        for (e, id) in rows.iter().rev() {
            crate::store::push_access_op(tx, ctx, e, id, None, &user)?;
        }
    }
    Ok(())
}

pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    if !ctx.docs.before.is_empty() {
        settle_audience(tx, ctx, mid)?;
    }
    if entity.name == "documents" && m.kind != "delete" {
        crate::team_home::after_document_write(tx, ctx, m, before)?;
    }
    if entity.name == "documents" && before.is_none() && m.kind == "create" {
        crate::doc_collab::after_create(tx, ctx, &m.id)?;
    }
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    match entity.name {
        "documents" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let target = [Target::Document(m.id.clone())];
            if before.is_none() {
                let me = ctx.actor_id;
                follow(tx, ctx, &m.id, me, mid)?;
            }
            let old_body = before.and_then(|b| b["body"].as_str()).unwrap_or_default();
            let new_body = after["body"].as_str().unwrap_or_default();
            let old = mentioned_users(tx, old_body)?;
            let fresh: Vec<String> = mentioned_users(tx, new_body)?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "document_mention", &target, None, json!({}), mid)?;
            }
            if before.is_some() && changed_chars(old_body, new_body) >= BIG_EDIT {
                for user in followers(tx, &m.id)? {
                    // One unread alert per editor and page.
                    let open: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM notifications WHERE user_id = ?1 AND document_id = ?2 AND kind = 'document_edit' AND actor_id = ?3 AND read_at IS NULL AND deleted_at IS NULL",
                        params![user, m.id, ctx.actor_id],
                        |r| r.get(0),
                    )?;
                    if open == 0 && !fresh.contains(&user) {
                        notify_about(tx, ctx, &user, "document_edit", &target, None, json!({}), mid)?;
                    }
                }
            }
        }
        "document_shares" if before.is_none() => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let (doc, user) = (after["document_id"].as_str().unwrap_or_default().to_string(), after["user_id"].as_str().unwrap_or_default().to_string());
            notify_about(tx, ctx, &user, "document_share", &[Target::Document(doc)], None, json!({ "access": after["access"] }), mid)?;
        }
        "comments" => {
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let Some(doc) = after["document_id"].as_str().map(str::to_string) else { return Ok(()) };
            let target = [Target::Document(doc.clone())];
            let root = after["parent_id"].as_str().map(str::to_string);
            let data = root.as_ref().map_or_else(|| json!({}), |r| json!({ "thread_id": r }));
            let old = mentioned_users(tx, before.and_then(|b| b["body"].as_str()).unwrap_or_default())?;
            let fresh: Vec<String> = mentioned_users(tx, after["body"].as_str().unwrap_or_default())?.into_iter().filter(|u| !old.contains(u)).collect();
            for user in &fresh {
                notify_about(tx, ctx, user, "document_mention", &target, Some(&m.id), data.clone(), mid)?;
            }
            if before.is_none() {
                let mut people = followers(tx, &doc)?;
                let thread = root.clone().unwrap_or_else(|| m.id.clone());
                let in_thread: Vec<String> = tx
                    .prepare_cached("SELECT DISTINCT user_id FROM comments WHERE (id = ?1 OR parent_id = ?1) AND user_id IS NOT NULL")?
                    .query_map([&thread], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                for u in in_thread {
                    if !people.contains(&u) {
                        people.push(u);
                    }
                }
                for user in people {
                    if !fresh.contains(&user) {
                        notify_about(tx, ctx, &user, "document_comment", &target, Some(&m.id), data.clone(), mid)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

// A deletion gets its own random ticket. Never put deleted bodies in the replica or
// revive old shares, comments or subscriptions. A restore uses normal page creates.
fn keep_deleted_pages(tx: &Transaction<'_>, ctx: &Ctx<'_>, before: &Json) -> rusqlite::Result<()> {
    let Place::Team(team) = Place::of(&chain(tx, before)?.top) else { return Ok(()) };
    let mut pages = Vec::new();
    let mut stmt = tx.prepare(
        "WITH RECURSIVE tree(id, depth) AS (
           SELECT ?1, 0 UNION ALL SELECT d.id, tree.depth + 1 FROM documents d JOIN tree ON d.parent_id = tree.id
         ) SELECT id FROM tree ORDER BY depth, id",
    )?;
    for id in stmt.query_map([before["id"].as_str().unwrap_or_default()], |r| r.get::<_, String>(0))? {
        if let Some(row) = read_row(tx, &DOCUMENTS, &id?)? {
            pages.push(row);
        }
    }
    tx.execute(
        "INSERT INTO document_trash(id, team_id, title, deleted_at, page_count, pages) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![uuid::Uuid::new_v4().to_string(), team, before["title"].as_str(), ctx.ts, pages.len() as i64, json!(pages).to_string()],
    )?;
    Ok(())
}

fn trash_cutoff(store: &crate::Store) -> String {
    crate::time::format_ts(store.now_ms() - crate::store::lifecycle::TRASH_PURGE_DAYS * crate::time::DAY_MS)
}

pub fn deleted_pages(store: &crate::Store, actor: &str, team: &str) -> rusqlite::Result<Vec<Json>> {
    let cutoff = trash_cutoff(store);
    store.with_conn(|conn| {
        if !Access::for_user(conn, actor)?.sees_team(team) {
            return Ok(vec![]);
        }
        conn.prepare("SELECT id, title, deleted_at, page_count FROM document_trash WHERE team_id = ?1 AND deleted_at > ?2 ORDER BY deleted_at DESC, id")?
            .query_map(params![team, cutoff], |r| {
                Ok(json!({"id": r.get::<_, String>(0)?, "title": r.get::<_, String>(1)?, "deleted_at": r.get::<_, String>(2)?, "page_count": r.get::<_, i64>(3)?}))
            })?
            .collect()
    })
}

/// Read, consume and recreate the entire tree in one transaction. A concurrent restore,
/// expired ticket or lost team access returns no rows. A failed create rolls everything back.
pub fn restore_pages(store: &crate::Store, actor: &str, team: &str, ticket: &str) -> Result<Option<String>, MutationError> {
    use rusqlite::OptionalExtension;
    let cutoff = trash_cutoff(store);
    let mut root = None;
    store.mutate_computed(actor, None, |conn| {
        if !Access::for_user(conn, actor)?.sees_team(team) {
            return Ok(vec![]);
        }
        let saved: Option<String> = conn
            .query_row("DELETE FROM document_trash WHERE id = ?1 AND team_id = ?2 AND deleted_at > ?3 RETURNING pages", params![ticket, team, cutoff], |r| r.get(0))
            .optional()?;
        let Some(saved) = saved else { return Ok(vec![]) };
        let pages: Vec<Json> = serde_json::from_str(&saved).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut creates = Vec::new();
        for page in pages {
            let id = page["id"].as_str().ok_or(rusqlite::Error::InvalidQuery)?.to_owned();
            let mut data = Map::new();
            for key in ["title", "body", "icon", "color", "sort_order", "parent_id", "team_id", "cycle_id"] {
                if !page[key].is_null() {
                    data.insert(key.into(), page[key].clone());
                }
            }
            if creates.is_empty() {
                root = Some(id.clone());
                // A former parent may have moved to another audience or disappeared.
                if let Some(parent) = page["parent_id"].as_str() {
                    let same_team = match read_row(conn, &DOCUMENTS, parent)? {
                        Some(p) => chain(conn, &p)?.top["team_id"] == team,
                        None => false,
                    };
                    if !same_team {
                        data.remove("parent_id");
                        data.insert("team_id".into(), json!(team));
                    }
                }
                if let Some(cycle) = page["cycle_id"].as_str()
                    && !conn.query_row("SELECT EXISTS(SELECT 1 FROM cycles WHERE team_id = ?1 AND id = ?2)", params![team, cycle], |r| r.get::<_, bool>(0))?
                {
                    data.remove("cycle_id");
                }
            }
            creates.push(Mutation { mutation_id: None, entity: "documents".into(), id, kind: "create".into(), data });
        }
        Ok(creates)
    })?;
    Ok(root)
}
