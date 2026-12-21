//! Pulse: the feed of project and initiative updates, and scheduled update digests
//! (INBOX-22..26).
//!
//! - **Workspace switch** (`GET`/`PUT /api/workspace/pulse`, admins write): `{"enabled": bool,
//!   "schedule": "weekly" | "daily" | "never"}` in `workspace_settings.pulse`. Off by default;
//!   the default digest schedule is weekly (Mondays). Guests never use Pulse: it is a
//!   workspace-level feature.
//! - **My choices** (one private, synced `user_preferences` row, key `pulse`):
//!
//!   ```json
//!   { "schedule": null | "daily" | "weekly" | "never",   // null: the workspace default
//!     "timezone": "Europe/Zurich",                         // the apps write the device's zone
//!     "initiatives": ["<id>"],  "teams": ["<id>"],         // Pulse subscriptions
//!     "feeds": [{"id": "f1", "name": "Risky", "filter": {...}}],
//!     "sidebar": "always" | "badged" | "never",  "seen_at": "<ts>" }
//!   ```
//!
//!   The row syncs only to its owner (`store::audience_of`), so custom feeds are private: nobody
//!   else sees, shares or subscribes to them. A feed's `filter` narrows the feed by `kinds`
//!   ("project", "initiative"), `projects`, `initiatives`, `teams`, `health` and `authors`; an
//!   empty or missing list matches everything.
//! - **Feed** (`GET /api/pulse?tab=for_me|popular|recent&feed=<id>`): the updates the caller can
//!   see, newest first; initiative updates only while initiatives are switched on. *For me* keeps the updates the caller follows (below). *Popular* ranks
//!   the last 30 days by reactions and comments, decayed by age. *Recent* is everything.
//! - **Following** (who an update reaches, for *For me* and the digest). A project update: the
//!   project's members and lead, owners of an initiative the project rolls up to (through
//!   sub-initiatives too), the project's followers (`project_subscriptions`), people subscribed
//!   in Pulse to such an initiative's projects, and people subscribed to one of the project's
//!   teams. An initiative update: its owner, members and leads of its projects, and people
//!   subscribed to it in Pulse.
//! - **Digests** (`Store::tick`): each person's effective schedule is their own, else the
//!   workspace's. Daily means every weekday (Monday to Friday), weekly means Mondays, both from
//!   06:00 in the person's time zone (their `pulse.timezone`, else their notification schedule's
//!   zone, else UTC). One digest per slot (`pulse_digest_runs`): an inbox notification of kind
//!   `pulse_digest` listing what they follow and see that others posted since their last digest
//!   (at most since the slot before), with the health tally. Nothing new, no notification.
//!   The apps read the digest aloud on request (INBOX-26). Email and push call it an "update
//!   summary" (`notify_delivery::describe`); "Pulse" stays an internal name.
//! - The rules are shared with TangentKit's `Pulse.swift` through `tests/fixtures/pulse_feed.json`,
//!   which both test suites run.

use crate::store::Ctx;
use crate::targets::Target;
use crate::time::{format_ts, parse_ts};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use jiff::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The `workspace_settings` key of the switch.
pub const SETTING: &str = "pulse";
/// The `user_preferences` key of a person's Pulse choices.
pub const PREF_KEY: &str = "pulse";
/// Digest schedules, as admins and people choose them.
pub const SCHEDULES: &[&str] = &["daily", "weekly", "never"];
/// The notification kind of a digest.
pub const DIGEST_KIND: &str = "pulse_digest";
/// Local time a digest goes out from (hour).
pub const DIGEST_HOUR: i8 = 6;
/// How far back *Popular* looks.
const POPULAR_DAYS: i64 = 30;
const FEED_LIMIT: usize = 200;
const EXCERPT: usize = 280;

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS pulse_digest_runs (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  last_slot TEXT NOT NULL,
  last_sent_ms INTEGER NOT NULL
);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)
}

// ---- workspace switch --------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub schedule: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, schedule: "weekly".into() }
    }
}

impl Settings {
    pub fn to_json(&self) -> Json {
        json!({ "enabled": self.enabled, "schedule": self.schedule })
    }
}

pub fn settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let v = crate::audit::setting(conn, SETTING)?.and_then(|s| serde_json::from_str::<Json>(&s).ok()).unwrap_or(Json::Null);
    let d = Settings::default();
    Ok(Settings {
        enabled: v["enabled"].as_bool().unwrap_or(d.enabled),
        schedule: v["schedule"].as_str().filter(|s| SCHEDULES.contains(s)).map(str::to_string).unwrap_or(d.schedule),
    })
}

pub fn set_settings(conn: &Connection, s: &Settings) -> rusqlite::Result<()> {
    crate::audit::set_setting(conn, SETTING, Some(&s.to_json().to_string()))
}

// ---- personal choices --------------------------------------------------------------------------

/// A person's `pulse` preference row (empty object when they have none).
pub fn prefs(conn: &Connection, user: &str) -> rusqlite::Result<Json> {
    let raw: Option<Option<String>> =
        conn.query_row("SELECT value FROM user_preferences WHERE user_id = ?1 AND key = ?2", [user, PREF_KEY], |r| r.get(0)).optional()?;
    Ok(raw.flatten().and_then(|s| serde_json::from_str::<Json>(&s).ok()).filter(Json::is_object).unwrap_or_else(|| json!({})))
}

fn ids(v: &Json) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(Json::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// The schedule that applies to someone: their own choice, else the workspace default.
pub fn effective_schedule(workspace: &Settings, prefs: &Json) -> String {
    prefs["schedule"].as_str().filter(|s| SCHEDULES.contains(s)).map(str::to_string).unwrap_or_else(|| workspace.schedule.clone())
}

/// Someone's time zone: their Pulse choice, else their notification schedule's, else UTC.
pub fn time_zone(conn: &Connection, user: &str, prefs: &Json) -> rusqlite::Result<TimeZone> {
    if let Some(tz) = prefs["timezone"].as_str().and_then(|n| TimeZone::get(n).ok()) {
        return Ok(tz);
    }
    let channels = crate::notify_channels::Prefs::load(conn, user)?;
    Ok(channels.schedule().and_then(|s| TimeZone::get(&s.timezone).ok()).unwrap_or(TimeZone::UTC))
}

// ---- digest slots ------------------------------------------------------------------------------

/// The digest slot `now_ms` falls in for `schedule` in `tz`: the local date and the slot's start
/// (06:00 local), with the previous slot's start. `None` before 06:00, on days the schedule
/// skips, and for `never`.
pub fn slot(schedule: &str, tz: &TimeZone, now_ms: i64) -> Option<(String, i64, i64)> {
    let z = jiff::Timestamp::from_millisecond(now_ms).ok()?.to_zoned(tz.clone());
    let day = z.weekday().to_monday_one_offset(); // 1 Monday … 7 Sunday
    let delivers = match schedule {
        "daily" => day <= 5,
        "weekly" => day == 1,
        _ => false,
    };
    if !delivers || z.hour() < DIGEST_HOUR {
        return None;
    }
    let date = z.date();
    let start = |d: jiff::civil::Date| d.at(DIGEST_HOUR, 0, 0, 0).to_zoned(tz.clone()).ok().map(|z| z.timestamp().as_millisecond());
    // The slot before: the previous weekday (Monday's is Friday) or the Monday before.
    let back: i64 = match (schedule, day) {
        ("daily", 1) => 3,
        ("daily", _) => 1,
        _ => 7,
    };
    let prev = date.checked_sub(jiff::Span::new().days(back)).ok()?;
    Some((date.to_string(), start(date)?, start(prev)?))
}

// ---- who follows what --------------------------------------------------------------------------

/// One update in the feed.
#[derive(Clone, Debug)]
pub struct FeedUpdate {
    pub kind: &'static str, // "project" | "initiative"
    pub id: String,
    pub target_id: String,
    pub target_name: String,
    pub user_id: Option<String>,
    pub health: String,
    pub body: String,
    pub created_ms: i64,
    pub reactions: i64,
    pub comments: i64,
}

impl FeedUpdate {
    fn to_json(&self) -> Json {
        json!({
            "kind": self.kind,
            "id": self.id,
            "target_id": self.target_id,
            "target_name": self.target_name,
            "user_id": self.user_id,
            "health": self.health,
            "body": self.body,
            "created_at": format_ts(self.created_ms),
            "reactions": self.reactions,
            "comments": self.comments,
        })
    }

    fn target(&self) -> Target {
        if self.kind == "project" { Target::ProjectUpdate(self.id.clone()) } else { Target::InitiativeUpdate(self.id.clone()) }
    }
}

/// Every update of a live project or initiative (newest first), with engagement counts. While
/// initiatives are switched off (`initiatives::settings`), their updates stay out.
fn all_updates(conn: &Connection, since_ms: Option<i64>) -> rusqlite::Result<Vec<FeedUpdate>> {
    let initiatives = crate::initiatives::settings(conn)?.enabled;
    let since = since_ms.map(format_ts).unwrap_or_default();
    let mut out = vec![];
    let mut stmt = conn.prepare(
        "SELECT u.id, u.project_id, p.name, u.user_id, u.health, u.body, u.created_at, \
           (SELECT COUNT(*) FROM reactions r WHERE r.project_update_id = u.id), \
           (SELECT COUNT(*) FROM comments c WHERE c.project_update_id = u.id) \
         FROM project_updates u JOIN projects p ON p.id = u.project_id \
         WHERE p.deleted_at IS NULL AND u.created_at >= ?1",
    )?;
    let rows = stmt.query_map([&since], |r| {
        Ok(FeedUpdate {
            kind: "project",
            id: r.get(0)?,
            target_id: r.get(1)?,
            target_name: r.get(2)?,
            user_id: r.get(3)?,
            health: r.get(4)?,
            body: r.get(5)?,
            created_ms: parse_ts(&r.get::<_, String>(6)?).unwrap_or(0),
            reactions: r.get(7)?,
            comments: r.get(8)?,
        })
    })?;
    for u in rows {
        out.push(u?);
    }
    if !initiatives {
        out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| b.id.cmp(&a.id)));
        return Ok(out);
    }
    let mut stmt = conn.prepare(
        "SELECT u.id, u.initiative_id, i.name, u.user_id, u.health, u.body, u.created_at, \
           (SELECT COUNT(*) FROM reactions r WHERE r.initiative_update_id = u.id), \
           (SELECT COUNT(*) FROM comments c WHERE c.initiative_update_id = u.id) \
         FROM initiative_updates u JOIN initiatives i ON i.id = u.initiative_id WHERE u.created_at >= ?1",
    )?;
    let rows = stmt.query_map([&since], |r| {
        Ok(FeedUpdate {
            kind: "initiative",
            id: r.get(0)?,
            target_id: r.get(1)?,
            target_name: r.get(2)?,
            user_id: r.get(3)?,
            health: r.get(4)?,
            body: r.get(5)?,
            created_ms: parse_ts(&r.get::<_, String>(6)?).unwrap_or(0),
            reactions: r.get(7)?,
            comments: r.get(8)?,
        })
    })?;
    for u in rows {
        out.push(u?);
    }
    out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| b.id.cmp(&a.id)));
    Ok(out)
}

/// What one person follows, computed once per feed or digest.
pub struct Follows {
    projects: HashSet<String>,
    initiatives: HashSet<String>,
}

impl Follows {
    pub fn load(conn: &Connection, user: &str, prefs: &Json) -> rusqlite::Result<Follows> {
        let mut projects: HashSet<String> = HashSet::new();
        let mut initiatives: HashSet<String> = HashSet::new();
        // Projects I'm a member or the lead of, or follow.
        let mut stmt = conn.prepare(
            "SELECT id FROM projects WHERE deleted_at IS NULL AND (lead_id = ?1 OR EXISTS (SELECT 1 FROM json_each(projects.member_ids) WHERE value = ?1)) \
             UNION SELECT project_id FROM project_subscriptions WHERE user_id = ?1",
        )?;
        let mine: Vec<String> = stmt.query_map([user], |r| r.get(0))?.collect::<Result<_, _>>()?;
        projects.extend(mine.iter().cloned());
        // Initiatives whose projects I belong to (members and leads, not mere followers).
        let mut stmt = conn.prepare(
            "SELECT DISTINCT ip.initiative_id FROM initiative_projects ip JOIN projects p ON p.id = ip.project_id \
             WHERE p.deleted_at IS NULL AND (p.lead_id = ?1 OR EXISTS (SELECT 1 FROM json_each(p.member_ids) WHERE value = ?1))",
        )?;
        initiatives.extend(stmt.query_map([user], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?);
        // Initiatives I own, and those I subscribed to in Pulse: their updates, and the updates of
        // every project they roll up (sub-initiatives included).
        let mut stmt = conn.prepare("SELECT id FROM initiatives WHERE owner_id = ?1")?;
        let mut roots: Vec<String> = stmt.query_map([user], |r| r.get(0))?.collect::<Result<_, _>>()?;
        roots.extend(ids(&prefs["initiatives"]));
        for root in &roots {
            for i in descendants(conn, root)? {
                initiatives.insert(i.clone());
                let mut stmt = conn.prepare_cached("SELECT project_id FROM initiative_projects WHERE initiative_id = ?1")?;
                projects.extend(stmt.query_map([&i], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?);
            }
        }
        // Teams I subscribed to in Pulse: every project of theirs.
        for team in ids(&prefs["teams"]) {
            let mut stmt = conn.prepare_cached(
                "SELECT id FROM projects WHERE deleted_at IS NULL AND (lead_team_id = ?1 OR EXISTS (SELECT 1 FROM json_each(projects.team_ids) WHERE value = ?1))",
            )?;
            projects.extend(stmt.query_map([&team], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?);
        }
        Ok(Follows { projects, initiatives })
    }

    pub fn follows(&self, u: &FeedUpdate) -> bool {
        if u.kind == "project" { self.projects.contains(&u.target_id) } else { self.initiatives.contains(&u.target_id) }
    }
}

/// An initiative and every initiative below it (through any parent link), at most five levels.
fn descendants(conn: &Connection, root: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![root.to_string()];
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    let mut frontier = out.clone();
    for _ in 0..crate::initiatives::MAX_DEPTH {
        let mut next = vec![];
        for parent in &frontier {
            let mut stmt = conn.prepare_cached("SELECT initiative_id FROM initiative_parents WHERE parent_id = ?1 UNION SELECT id FROM initiatives WHERE parent_id = ?1")?;
            for c in stmt.query_map([parent], |r| r.get::<_, String>(0))? {
                let c = c?;
                if seen.insert(c.clone()) {
                    next.push(c);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        out.extend(next.iter().cloned());
        frontier = next;
    }
    Ok(out)
}

// ---- feed filters ------------------------------------------------------------------------------

/// A custom feed's filter; empty lists match everything.
fn matches_filter(conn: &Connection, filter: &Json, u: &FeedUpdate) -> rusqlite::Result<bool> {
    let list = |k: &str| ids(&filter[k]);
    let kinds = list("kinds");
    if !kinds.is_empty() && !kinds.iter().any(|k| k == u.kind) {
        return Ok(false);
    }
    let health = list("health");
    if !health.is_empty() && !health.contains(&u.health) {
        return Ok(false);
    }
    let authors = list("authors");
    if !authors.is_empty() && !u.user_id.as_ref().is_some_and(|a| authors.contains(a)) {
        return Ok(false);
    }
    let projects = list("projects");
    let initiatives = list("initiatives");
    if !projects.is_empty() || !initiatives.is_empty() {
        let hit = if u.kind == "project" { projects.contains(&u.target_id) } else { initiatives.contains(&u.target_id) };
        if !hit {
            return Ok(false);
        }
    }
    let teams = list("teams");
    if !teams.is_empty() {
        let of: Vec<String> = if u.kind == "project" {
            project_teams(conn, &u.target_id)?
        } else {
            let mut t: Vec<String> = conn
                .query_row("SELECT lead_team_id FROM initiatives WHERE id = ?1", [&u.target_id], |r| r.get::<_, Option<String>>(0))
                .optional()?
                .flatten()
                .into_iter()
                .collect();
            let mut stmt = conn.prepare_cached("SELECT project_id FROM initiative_projects WHERE initiative_id = ?1")?;
            let ps: Vec<String> = stmt.query_map([&u.target_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for p in ps {
                t.extend(project_teams(conn, &p)?);
            }
            t
        };
        if !of.iter().any(|t| teams.contains(t)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn project_teams(conn: &Connection, project: &str) -> rusqlite::Result<Vec<String>> {
    let row: Option<(Option<String>, Option<String>)> =
        conn.query_row("SELECT team_ids, lead_team_id FROM projects WHERE id = ?1", [project], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((team_ids, lead)) = row else { return Ok(vec![]) };
    let mut out = team_ids.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default();
    out.extend(lead);
    Ok(out)
}

// ---- the feed ----------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum FeedError {
    Guest,
    Off,
    BadTab,
    NoFeed,
}

/// `user`'s Pulse feed for a tab, optionally narrowed by one of their own custom feeds.
pub fn feed(conn: &Connection, user: &str, tab: &str, feed_id: Option<&str>, now_ms: i64) -> rusqlite::Result<Result<Vec<FeedUpdate>, FeedError>> {
    if crate::auth::role_of(conn, user)?.as_deref() == Some("guest") {
        return Ok(Err(FeedError::Guest));
    }
    if !settings(conn)?.enabled {
        return Ok(Err(FeedError::Off));
    }
    if !["for_me", "popular", "recent"].contains(&tab) {
        return Ok(Err(FeedError::BadTab));
    }
    let prefs = prefs(conn, user)?;
    let filter = match feed_id {
        None => None,
        Some(id) => match prefs["feeds"].as_array().and_then(|fs| fs.iter().find(|f| f["id"].as_str() == Some(id))) {
            Some(f) => Some(f["filter"].clone()),
            None => return Ok(Err(FeedError::NoFeed)), // only your own feeds exist for you
        },
    };
    let since = (tab == "popular").then(|| now_ms - POPULAR_DAYS * crate::time::DAY_MS);
    let follows = if tab == "for_me" { Some(Follows::load(conn, user, &prefs)?) } else { None };
    let mut out = vec![];
    for u in all_updates(conn, since)? {
        if follows.as_ref().is_some_and(|f| !f.follows(&u)) {
            continue;
        }
        if let Some(filter) = &filter
            && !matches_filter(conn, filter, &u)?
        {
            continue;
        }
        if !crate::targets::user_sees(conn, user, &u.target())? {
            continue;
        }
        out.push(u);
    }
    if tab == "popular" {
        let score = |u: &FeedUpdate| {
            let age_days = (now_ms - u.created_ms).max(0) as f64 / crate::time::DAY_MS as f64;
            (u.reactions as f64 + 2.0 * u.comments as f64) / (1.0 + age_days / 7.0)
        };
        out.sort_by(|a, b| score(b).partial_cmp(&score(a)).unwrap_or(std::cmp::Ordering::Equal).then_with(|| b.created_ms.cmp(&a.created_ms)));
    }
    out.truncate(FEED_LIMIT);
    Ok(Ok(out))
}

// ---- digests -----------------------------------------------------------------------------------

fn excerpt(body: &str) -> String {
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= EXCERPT {
        return flat;
    }
    let cut: String = flat.chars().take(EXCERPT).collect();
    format!("{}…", cut.trim_end())
}

/// Sends the digests that are due. Runs from `Store::tick`.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let workspace = settings(tx)?;
    if !workspace.enabled {
        return Ok(());
    }
    let people: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM users WHERE kind = 'person' AND active = 1 AND departed_at IS NULL AND COALESCE(role, 'member') != 'guest' ORDER BY id",
        )?;
        stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    let mut updates: Option<Vec<FeedUpdate>> = None;
    for user in people {
        let prefs = prefs(tx, &user)?;
        let schedule = effective_schedule(&workspace, &prefs);
        let tz = time_zone(tx, &user, &prefs)?;
        let Some((local_date, _slot_ms, prev_ms)) = slot(&schedule, &tz, ctx.now_ms) else { continue };
        let slot_key = format!("{schedule}:{local_date}");
        let last: Option<(String, i64)> =
            tx.query_row("SELECT last_slot, last_sent_ms FROM pulse_digest_runs WHERE user_id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if last.as_ref().is_some_and(|(s, _)| s.ends_with(&format!(":{local_date}"))) {
            continue; // one digest a day, even if the schedule changed since
        }
        let from = last.map(|(_, ms)| ms.max(prev_ms)).unwrap_or(prev_ms);
        let all = match &updates {
            Some(u) => u,
            None => updates.insert(all_updates(tx, Some(ctx.now_ms - 8 * crate::time::DAY_MS))?),
        };
        let follows = Follows::load(tx, &user, &prefs)?;
        let mut items = vec![];
        let mut tally: HashMap<String, i64> = HashMap::new();
        for u in all.iter().rev() {
            // oldest first
            if u.created_ms < from || u.created_ms > ctx.now_ms || u.user_id.as_deref() == Some(user.as_str()) || !follows.follows(u) {
                continue;
            }
            if !crate::targets::user_sees(tx, &user, &u.target())? {
                continue;
            }
            *tally.entry(u.health.clone()).or_default() += 1;
            items.push(json!({
                "kind": u.kind,
                "update_id": u.id,
                "target_id": u.target_id,
                "target_name": u.target_name,
                "user_id": u.user_id,
                "health": u.health,
                "excerpt": excerpt(&u.body),
                "created_at": format_ts(u.created_ms),
            }));
        }
        tx.execute(
            "INSERT INTO pulse_digest_runs (user_id, last_slot, last_sent_ms) VALUES (?1, ?2, ?3) \
             ON CONFLICT(user_id) DO UPDATE SET last_slot = excluded.last_slot, last_sent_ms = excluded.last_sent_ms",
            params![user, slot_key, ctx.now_ms],
        )?;
        if items.is_empty() {
            continue;
        }
        // Newest first in the digest, as in the feed.
        items.reverse();
        let data = json!({
            "schedule": schedule,
            "local_date": local_date,
            "timezone": tz.iana_name().unwrap_or("UTC"),
            "from": format_ts(from),
            "to": format_ts(ctx.now_ms),
            "count": items.len(),
            "health": tally,
            "items": items,
        });
        crate::inbox::notify_about(tx, ctx, &user, DIGEST_KIND, &[], None, data, None)?;
    }
    Ok(())
}

// ---- HTTP --------------------------------------------------------------------------------------

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new()
        .route("/api/workspace/pulse", get(get_settings).put(put_settings))
        .route("/api/pulse", get(get_feed))
        .with_state(store)
}

/// `GET /api/workspace/pulse` → `{"enabled", "schedule"}`.
async fn get_settings(State(store): State<Arc<crate::Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::signed_in(&store, &headers) {
        return r;
    }
    match store.with_conn(settings) {
        Ok(s) => crate::auth::reply(StatusCode::OK, s.to_json()),
        Err(e) => crate::auth::internal(e),
    }
}

/// `PUT /api/workspace/pulse` `{"enabled"?: bool, "schedule"?: "daily"|"weekly"|"never"}`: admins.
async fn put_settings(State(store): State<Arc<crate::Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send {\"enabled\": true|false, \"schedule\": \"daily\"|\"weekly\"|\"never\"}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    for (k, v) in &input {
        match k.as_str() {
            "enabled" if v.is_boolean() => {}
            "enabled" => return crate::auth::error(StatusCode::BAD_REQUEST, "enabled must be true or false"),
            "schedule" if v.as_str().is_some_and(|s| SCHEDULES.contains(&s)) => {}
            "schedule" => return crate::auth::error(StatusCode::BAD_REQUEST, "schedule must be daily, weekly or never"),
            _ => return crate::auth::error(StatusCode::BAD_REQUEST, format!("unknown setting '{k}'")),
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.write_internal(&user, |tx, ctx| {
        let before = settings(tx)?;
        let after = Settings {
            enabled: input.get("enabled").and_then(Json::as_bool).unwrap_or(before.enabled),
            schedule: input.get("schedule").and_then(Json::as_str).map(str::to_string).unwrap_or_else(|| before.schedule.clone()),
        };
        if after != before {
            set_settings(tx, &after)?;
            crate::audit::log(tx, &origin, ctx.now_ms, "workspace.pulse_changed", Some(&user), None, json!({ "from": before.to_json(), "to": after.to_json() }))?;
        }
        Ok(after.to_json())
    });
    match result {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

#[derive(serde::Deserialize)]
struct FeedQuery {
    tab: Option<String>,
    feed: Option<String>,
}

/// `GET /api/pulse?tab=for_me|popular|recent&feed=<my feed id>` → `{"tab", "updates": [...]}`.
async fn get_feed(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Query(q): Query<FeedQuery>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let tab = q.tab.unwrap_or_else(|| "for_me".into());
    let now = store.now_ms();
    match store.with_conn(|c| feed(c, &user, &tab, q.feed.as_deref(), now)) {
        Ok(Ok(list)) => crate::auth::reply(StatusCode::OK, json!({ "tab": tab, "updates": list.iter().map(FeedUpdate::to_json).collect::<Vec<_>>() })),
        Ok(Err(FeedError::Guest)) => crate::auth::error(StatusCode::FORBIDDEN, "guests don't get the update feed"),
        Ok(Err(FeedError::Off)) => crate::auth::error(StatusCode::CONFLICT, "The update feed is off in this workspace; an admin can turn it on in Settings › Update feed"),
        Ok(Err(FeedError::BadTab)) => crate::auth::error(StatusCode::BAD_REQUEST, "tab must be for_me, popular or recent"),
        Ok(Err(FeedError::NoFeed)) => crate::auth::error(StatusCode::NOT_FOUND, "no such feed"),
        Err(e) => crate::auth::internal(e),
    }
}
