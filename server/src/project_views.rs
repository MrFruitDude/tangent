//! Project and initiative views (VIEW-02, VIEW-03), their display options (VIEW-52..54, the
//! timeline's VIEW-29..31) and following a project view (INBOX-27).
//!
//! **Kinds.** A saved view (`views.kind`) lists issues (the default), projects or initiatives.
//! The kind is fixed at create (project_page.rs). An initiative view lives at workspace level
//! (no team, project, initiative scope or pin) and, like initiatives, is never seen by or made
//! by guests. A project view has no initiative scope either (only issue views do, VIEW-09): it
//! narrows to an initiative with an `initiative` filter condition.
//!
//! **Filters.** Project and initiative views keep `{"match": "all"|"any", "conditions": [...]}`
//! with conditions on their own fields (docs/sync-protocol.md): projects `projectStatus`,
//! `priority`, `lead`, `member`, `team`, `label`, `health`, `startDate`, `targetDate`, `name`,
//! `initiative` (the project's initiatives and their parents), `dependency` (`any`, `blocking`,
//! `blockedBy`, `violated`: project_taxonomy.rs), `customer` (customers with a request on the
//! project or one of its issues, CUST-17); initiatives `initiativeStatus`, `priority`, `owner`,
//! `team` (lead team), `health`, `targetDate`, `name`, `customer` (those of its projects).
//! Both kinds group by `customer` too. Ops: `in`, `notIn`,
//! `empty`, `notEmpty`, `before`, `after`, `contains`. `RowFilter` is the server's evaluator; the
//! clients' `ProjectFilter` (TangentKit/ProjectViews.swift) applies the same rules.
//!
//! **Display.** `views.display` of these kinds: `layout` (list, board, timeline; initiatives
//! list or timeline), `grouping`, `ordering` (manual, status, priority, updated, created) with
//! `reverse`, `completed` (all, pastWeek, pastMonth, pastYear, none: which finished projects an
//! active view still lists), `properties` (what rows and cards show) and `showEmptyGroups`
//! (columns and groups without projects), and the timeline's `timelineZoom` (week, month, quarter, year),
//! `timelineProperties` and `cycleTeamId` (the team whose cycles show behind the bars). Unknown
//! keys are kept for newer clients.
//!
//! **Following.** `view_subscriptions` may name a project view. After every project change the
//! server evaluates each followed project view on the project before and after it: a project
//! that now matches and did not is `project_view_entered`; one that matched before and whose
//! status, priority, lead, members, teams, labels, dates, name, health or initiatives changed is
//! `project_view_changed` (also when the change takes it out). The notification names the view
//! and the changed fields. The person who made the change, and anyone who cannot see the view
//! or the project, hears nothing (inbox.rs).
//!
//! A `dependency` condition counts only the dependencies the follower sees (both projects).
//! Dependencies move projects in and out of views without the project itself changing: when a
//! project's dates change, the projects it blocks or is blocked by are evaluated too (one may
//! now be violated), and adding or removing a dependency evaluates both of its projects. Those
//! can only enter a view (their own fields did not change).

use crate::schema;
use crate::store::{Ctx, Mutation, MutationError, fail, read_row};
use crate::targets::Target;
use rusqlite::{Connection, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub const ENTERED: &str = "project_view_entered";
pub const CHANGED: &str = "project_view_changed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Issues,
    Projects,
    Initiatives,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "issues" => Some(Kind::Issues),
            "projects" => Some(Kind::Projects),
            "initiatives" => Some(Kind::Initiatives),
            _ => None,
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Kind::Issues => &[],
            Kind::Projects => &["projectStatus", "priority", "lead", "member", "team", "label", "health", "startDate", "targetDate", "name", "initiative", "dependency", "customer"],
            Kind::Initiatives => &["initiativeStatus", "priority", "owner", "team", "health", "targetDate", "name", "customer"],
        }
    }

    fn groupings(self) -> &'static [&'static str] {
        match self {
            Kind::Issues => &[],
            // `label`: one group per project label; `labelGroup`: by the labels of one group, named
            // by the display's `groupLabelGroupId` (project_taxonomy.rs).
            Kind::Projects => &["none", "status", "priority", "lead", "member", "health", "start", "target", "initiative", "team", "label", "labelGroup", "customer"],
            Kind::Initiatives => &["none", "status", "priority", "lead", "health", "target", "initiative", "customer"],
        }
    }

    fn layouts(self) -> &'static [&'static str] {
        match self {
            Kind::Initiatives => &["list", "timeline"],
            _ => &["list", "board", "timeline"],
        }
    }
}

const OPS: &[&str] = &["in", "notIn", "empty", "notEmpty", "before", "after", "contains"];
pub const ORDERINGS: &[&str] = &["manual", "status", "priority", "updated", "created"];
pub const COMPLETED: &[&str] = &["all", "pastWeek", "pastMonth", "pastYear", "none"];
pub const ZOOMS: &[&str] = &["week", "month", "quarter", "year"];
pub const TIMELINE_PROPERTIES: &[&str] = &["lead", "health", "status", "priority", "members", "milestones", "dependencies", "progress"];
/// What a list row or board card shows besides the project's name (`display.properties`).
pub const PROPERTIES: &[&str] = &["priority", "identifier", "lead", "targetDate", "status", "progress", "health"];

/// One condition of a project or initiative filter.
#[derive(Clone, Debug)]
struct Cond {
    field: String,
    op: String,
    /// `None`: "no value" (no lead, no health).
    values: Vec<Option<String>>,
}

/// A parsed project or initiative filter.
#[derive(Clone, Debug)]
pub struct RowFilter {
    kind: Kind,
    any: bool,
    conds: Vec<Cond>,
}

fn value_text(v: &Json) -> Option<String> {
    match v {
        Json::String(s) => Some(s.clone()),
        Json::Number(n) => Some(n.as_i64().map(|i| i.to_string()).unwrap_or_else(|| n.to_string())),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A list column as strings, whether stored as a JSON array or as its text.
fn list(v: &Json) -> Vec<String> {
    match v {
        Json::Array(a) => a.iter().filter_map(value_text).collect(),
        Json::String(s) => serde_json::from_str::<Vec<Json>>(s).map(|a| a.iter().filter_map(value_text).collect()).unwrap_or_default(),
        _ => vec![],
    }
}

fn or_none(v: Vec<String>) -> Vec<Option<String>> {
    if v.is_empty() { vec![None] } else { v.into_iter().map(Some).collect() }
}

impl RowFilter {
    /// Parses and checks a filter of `kind` (projects or initiatives).
    pub fn parse(kind: Kind, f: &Json) -> Result<RowFilter, String> {
        let Some(obj) = f.as_object() else { return Err("filters must be an object".into()) };
        if obj.get("groups").is_some_and(|g| g.as_array().is_some_and(|a| !a.is_empty())) {
            return Err("project and initiative filters have no nested groups".into());
        }
        let any = obj.get("match").and_then(Json::as_str) == Some("any");
        let mut conds = vec![];
        for c in obj.get("conditions").and_then(Json::as_array).into_iter().flatten() {
            let field = c["field"].as_str().unwrap_or_default().to_string();
            if !kind.fields().contains(&field.as_str()) {
                return Err(format!("{} filter cannot use field '{field}' (one of {})", with_article(kind), kind.fields().join(", ")));
            }
            let op = c["op"].as_str().unwrap_or_default().to_string();
            if !OPS.contains(&op.as_str()) {
                return Err(format!("filter op '{op}' is not one of {}", OPS.join(", ")));
            }
            let values = c["values"].as_array().map(|a| a.iter().map(value_text).collect()).unwrap_or_default();
            conds.push(Cond { field, op, values });
        }
        Ok(RowFilter { kind, any, conds })
    }

    /// The row's values for `field` (several for members, teams, labels and initiatives).
    fn values_of(&self, row: &Json, field: &str, initiatives: &[String]) -> Vec<Option<String>> {
        let one = |k: &str| vec![value_text(&row[k])];
        match (self.kind, field) {
            (Kind::Projects, "projectStatus") | (Kind::Initiatives, "initiativeStatus") => one("status"),
            (_, "priority") => one("priority"),
            (Kind::Projects, "lead") => one("lead_id"),
            (Kind::Initiatives, "owner") => one("owner_id"),
            (Kind::Projects, "member") => or_none(list(&row["member_ids"])),
            (Kind::Projects, "team") => or_none(list(&row["team_ids"])),
            (Kind::Initiatives, "team") => one("lead_team_id"),
            (Kind::Projects, "label") => or_none(list(&row["label_ids"])),
            (_, "health") => one("health"),
            (_, "startDate") => one("start_date"),
            (_, "targetDate") => one("target_date"),
            (_, "name") => one("name"),
            (Kind::Projects, "initiative") => or_none(initiatives.to_vec()),
            // Filled in by the caller for one viewer (`Snapshot::for_viewer`).
            (Kind::Projects, "dependency") => or_none(list(&row["_dependency"])),
            // CUST-17: the customers with a request on the project or one of its issues (an
            // initiative's: on its projects), as the viewer sees them; filled in by the caller.
            (_, "customer") => or_none(list(&row["_customers"])),
            _ => vec![None],
        }
    }

    /// Whether `row` matches; `initiatives` are a project's initiatives (with their parents).
    pub fn matches(&self, row: &Json, initiatives: &[String]) -> bool {
        if self.conds.is_empty() {
            return true;
        }
        let one = |c: &Cond| {
            let have = self.values_of(row, &c.field, initiatives);
            let present: Vec<&String> = have.iter().flatten().collect();
            let day = |s: &str| s.chars().take(10).collect::<String>();
            match c.op.as_str() {
                "in" => have.iter().any(|h| c.values.contains(h)),
                "notIn" => !have.iter().any(|h| c.values.contains(h)),
                "empty" => present.is_empty(),
                "notEmpty" => !present.is_empty(),
                "before" => match (c.values.first().cloned().flatten(), present.first()) {
                    (Some(b), Some(d)) => day(d) < day(&b),
                    _ => false,
                },
                "after" => match (c.values.first().cloned().flatten(), present.first()) {
                    (Some(b), Some(d)) => day(d) >= day(&b),
                    _ => false,
                },
                "contains" => match c.values.first().cloned().flatten() {
                    Some(q) if !q.is_empty() => present.iter().any(|p| p.to_lowercase().contains(&q.to_lowercase())),
                    _ => true,
                },
                _ => false,
            }
        };
        if self.any { self.conds.iter().any(one) } else { self.conds.iter().all(one) }
    }
}

/// "an issue", "a project", "an initiative".
fn with_article(k: Kind) -> &'static str {
    match k {
        Kind::Issues => "an issue",
        Kind::Projects => "a project",
        Kind::Initiatives => "an initiative",
    }
}

/// Checks a view create or update of a project or initiative view (`before`: the row before an
/// update): who may make it, where it lives, its filters and its display options.
pub(crate) fn check_view(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() };
    let kind_text = data.get("kind").and_then(Json::as_str).or_else(|| before.and_then(|b| b["kind"].as_str())).unwrap_or("issues");
    let Some(kind) = Kind::parse(kind_text) else { return Ok(()) }; // project_page.rs refuses it
    if kind == Kind::Issues {
        return Ok(());
    }
    let get = |k: &str| data.get(k).or_else(|| before.map(|b| &b[k])).filter(|v| !v.is_null());
    if kind == Kind::Initiatives {
        if before.is_none() && !ctx.actor_id.is_empty() {
            let role: Option<String> = tx.query_row("SELECT role FROM users WHERE id = ?1", [ctx.actor_id], |r| r.get(0)).map_err(db)?;
            if role.as_deref().is_none_or(|r| r == "guest") {
                return fail(m, "guests cannot make initiative views");
            }
        }
        if get("team_id").is_some() || get("initiative_id").is_some() {
            return fail(m, "an initiative view lives at workspace level: no team or initiative");
        }
    }
    // A project view with `initiative_id` is a tab on that initiative (INIT-14, project_page.rs):
    // it lists the initiative's projects, sub-initiatives' included, through its filter.
    if kind == Kind::Projects && get("initiative_id").is_some() && get("team_id").is_some() {
        return fail(m, "an initiative's view tab has no team");
    }
    if let Some(f) = data.get("filters").filter(|f| !f.is_null())
        && let Err(e) = RowFilter::parse(kind, f)
    {
        return fail(m, e);
    }
    if let Some(Json::Object(d)) = data.get("display") {
        check_display(tx, kind, d).map_err(db)?.map_or(Ok(()), |e| fail(m, e))?;
    }
    Ok(())
}

/// The first problem with a project or initiative view's display options, if any.
fn check_display(tx: &Transaction<'_>, kind: Kind, d: &Map<String, Json>) -> rusqlite::Result<Option<String>> {
    let one_of = |key: &str, allowed: &[&str]| -> Option<String> {
        match d.get(key) {
            None | Some(Json::Null) => None,
            Some(Json::String(s)) if allowed.contains(&s.as_str()) => None,
            Some(v) => Some(format!("display {key} {v} is not one of {}", allowed.join(", "))),
        }
    };
    let found = one_of("layout", kind.layouts())
        .or_else(|| one_of("grouping", kind.groupings()))
        .or_else(|| one_of("ordering", ORDERINGS))
        .or_else(|| one_of("completed", COMPLETED))
        .or_else(|| one_of("timelineZoom", ZOOMS))
        .or_else(|| d.get("reverse").filter(|v| !v.is_null() && !v.is_boolean()).map(|_| "display reverse must be true or false".to_string()))
        .or_else(|| match d.get("timelineProperties") {
            None | Some(Json::Null) => None,
            Some(Json::Array(a)) => a
                .iter()
                .find(|p| !p.as_str().is_some_and(|p| TIMELINE_PROPERTIES.contains(&p)))
                .map(|p| format!("timeline property {p} is not one of {}", TIMELINE_PROPERTIES.join(", "))),
            Some(_) => Some("display timelineProperties must be a list".into()),
        })
        .or_else(|| match d.get("properties") {
            None | Some(Json::Null) => None,
            Some(Json::Array(a)) => a.iter().find(|p| !p.as_str().is_some_and(|p| PROPERTIES.contains(&p))).map(|p| format!("display property {p} is not one of {}", PROPERTIES.join(", "))),
            Some(_) => Some("display properties must be a list".into()),
        })
        .or_else(|| d.get("showEmptyGroups").filter(|v| !v.is_null() && !v.is_boolean()).map(|_| "display showEmptyGroups must be true or false".to_string()));
    if found.is_some() {
        return Ok(found);
    }
    match d.get("cycleTeamId") {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(t)) => {
            let n: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [t], |r| r.get(0))?;
            Ok((n == 0).then(|| format!("display cycleTeamId: team '{t}' does not exist")))
        }
        Some(_) => Ok(Some("display cycleTeamId must be a team id".into())),
    }
}

// MARK: following project views

/// The initiatives a project belongs to, with every parent of each (`skip_link`: leave that
/// `initiative_projects` row out, to see the project as it was before the link was made).
pub(crate) fn initiatives_of(tx: &Connection, project: &str, skip_link: Option<&str>) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached(
        "WITH RECURSIVE up(id) AS (SELECT initiative_id FROM initiative_projects WHERE project_id = ?1 AND id != ?2 \
         UNION SELECT ip.parent_id FROM initiative_parents ip JOIN up ON ip.initiative_id = up.id) \
         SELECT id FROM up ORDER BY id",
    )?;
    stmt.query_map(params![project, skip_link.unwrap_or("")], |r| r.get(0))?.collect()
}

/// `initiative` and every parent of it.
fn with_parents(tx: &Connection, initiative: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("WITH RECURSIVE up(id) AS (SELECT ?1 UNION SELECT ip.parent_id FROM initiative_parents ip JOIN up ON ip.initiative_id = up.id) SELECT id FROM up")?;
    stmt.query_map([initiative], |r| r.get(0))?.collect()
}

/// Project fields whose change is news to a view's followers, with the name the notification uses.
pub(crate) const WATCHED: &[&str] = &["name", "status", "priority", "lead_id", "member_ids", "team_ids", "label_ids", "start_date", "target_date", "health"];

/// Whether a project is listed by a project view: not deleted, in the view's team, inside its
/// completed window and matching its filter.
fn in_view(view: &Json, filter: &RowFilter, row: &Json, initiatives: &[String], now_ms: i64) -> bool {
    if row["deleted_at"].is_string() {
        return false;
    }
    if let Some(t) = view["team_id"].as_str()
        && !list(&row["team_ids"]).iter().any(|x| x == t)
    {
        return false;
    }
    // An initiative's tab lists its projects and those of its sub-initiatives (INIT-14).
    if let Some(i) = view["initiative_id"].as_str()
        && !initiatives.iter().any(|x| x == i)
    {
        return false;
    }
    let display = match &view["display"] {
        Json::String(s) => serde_json::from_str(s).unwrap_or(Json::Null),
        v => v.clone(),
    };
    if !completed_shown(display["completed"].as_str().unwrap_or("all"), row, now_ms) {
        return false;
    }
    filter.matches(row, initiatives)
}

/// Whether a project's completion falls inside a view's completed window (open projects always
/// do). A closed project with no completion or cancel time counts from its last update, as the
/// apps do (`Workspace.projects(_:completed:now:)`).
pub fn completed_shown(window: &str, row: &Json, now_ms: i64) -> bool {
    let closed = row["completed_at"].as_str().or(row["canceled_at"].as_str()).or(row["updated_at"].as_str());
    let closed_status = matches!(row["status"].as_str(), Some("completed" | "canceled"));
    if !closed_status {
        return true;
    }
    let days = match window {
        "none" => return false,
        "pastWeek" => 7,
        "pastMonth" => 30,
        "pastYear" => 365,
        _ => return true,
    };
    let Some(at) = closed.and_then(crate::time::parse_ts) else { return true };
    now_ms - at <= days * 86_400_000
}

/// A project as followers' views see it at one moment: its row, its dependencies and the
/// projects at their other ends, as they were or are.
struct Snapshot {
    row: Json,
    relations: Vec<Json>,
    others: std::collections::HashMap<String, Json>,
}

impl Snapshot {
    /// `row` with `relations`; the other projects as they are now, except those in `instead`.
    fn new(tx: &Connection, row: Json, relations: Vec<Json>, instead: &[&Json]) -> rusqlite::Result<Snapshot> {
        let id = row["id"].as_str().unwrap_or_default().to_string();
        let mut others = std::collections::HashMap::new();
        for r in &relations {
            for k in ["project_id", "related_project_id"] {
                let Some(o) = r[k].as_str().filter(|o| *o != id && !others.contains_key(*o)) else { continue };
                let found = match instead.iter().find(|x| x["id"].as_str() == Some(o)) {
                    Some(x) => Some((*x).clone()),
                    None => read_row(tx, &schema::PROJECTS, o)?,
                };
                if let Some(f) = found {
                    others.insert(o.to_string(), f);
                }
            }
        }
        Ok(Snapshot { row, relations, others })
    }

    /// The row with `_dependency` as `access` may know it: only dependencies whose relation and
    /// other project it sees.
    fn for_viewer(&self, tx: &Connection, access: &crate::access::Access) -> rusqlite::Result<Json> {
        let id = self.row["id"].as_str().unwrap_or_default();
        let mut edges = vec![];
        for r in &self.relations {
            let (blocker, blocked) = (r["project_id"].as_str().unwrap_or_default(), r["related_project_id"].as_str().unwrap_or_default());
            let other = if blocker == id { blocked } else { blocker };
            let Some(o) = self.others.get(other) else { continue };
            if access.sees_row(tx, "project_relations", r)? && access.sees_row(tx, "projects", o)? {
                edges.push((blocker.to_string(), blocked.to_string()));
            }
        }
        let dates = |p: &str| -> rusqlite::Result<crate::store::project_taxonomy::Dates> {
            let row = if p == id { Some(&self.row) } else { self.others.get(p) };
            Ok(row.map(|r| (r["start_date"].as_str().map(str::to_string), r["target_date"].as_str().map(str::to_string))).unwrap_or((None, None)))
        };
        let mut out = self.row.clone();
        out["_dependency"] = json!(crate::store::project_taxonomy::facts_from(id, &edges, &dates)?);
        out["_customers"] = json!(project_customers(tx, id, access)?);
        Ok(out)
    }
}

/// The customers with a request on project `id` or one of its issues that `access` sees (never
/// for guests: customer data is kept from them, customers.rs).
pub(crate) fn project_customers(tx: &Connection, id: &str, access: &crate::access::Access) -> rusqlite::Result<Vec<String>> {
    if access.guest {
        return Ok(vec![]);
    }
    let requests = crate::compat::db::rows(
        tx,
        &crate::customers::CUSTOMER_REQUESTS,
        "WHERE project_id = ?1 OR issue_id IN (SELECT id FROM issues WHERE project_id = ?1 AND trashed_at IS NULL)",
        [id],
    )?;
    let mut out: Vec<String> = access.filter_rows(tx, "customer_requests", requests)?.iter().filter_map(|r| r["customer_id"].as_str().map(str::to_string)).collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// Whether project `row` (as it is now) is listed by project view `view` for `user`, with the
/// dependencies and customers that person sees: what a Slack route made by them evaluates
/// (chat/extras.rs, INBOX-27).
pub(crate) fn project_listed_for(conn: &Connection, view: &Json, row: &Json, user: &str, now_ms: i64) -> rusqlite::Result<bool> {
    let Ok(filter) = RowFilter::parse(Kind::Projects, view.get("filters").unwrap_or(&json!({}))) else { return Ok(false) };
    let id = row["id"].as_str().unwrap_or_default();
    let snap = Snapshot::new(conn, row.clone(), crate::store::project_taxonomy::relations_of(conn, id)?, &[])?;
    let access = crate::access::Access::for_user(conn, user)?;
    let initiatives = initiatives_of(conn, id, None)?;
    Ok(in_view(view, &filter, &snap.for_viewer(conn, &access)?, &initiatives, now_ms))
}

/// The watched properties of a project as one value, to tell later which of them changed.
pub(crate) fn watched_values(conn: &Connection, row: &Json) -> rusqlite::Result<Json> {
    let mut out = Map::new();
    for k in WATCHED {
        out.insert((*k).to_string(), row[*k].clone());
    }
    out.insert("initiative".into(), json!(initiatives_of(conn, row["id"].as_str().unwrap_or_default(), None)?));
    Ok(Json::Object(out))
}

/// The watched properties that differ between two `watched_values`, sorted.
pub(crate) fn watched_changes(before: &Json, after: &Json) -> Vec<String> {
    let mut keys: Vec<String> = WATCHED.iter().map(|k| k.to_string()).chain(["initiative".to_string()]).filter(|k| before[k] != after[k]).collect();
    keys.sort();
    keys
}

/// "lead and target date": how alerts name changed fields, as the apps do.
pub fn fields_sentence(fields: &[String]) -> String {
    let names: Vec<&str> = fields
        .iter()
        .map(|f| match f.as_str() {
            "lead_id" => "lead",
            "member_ids" => "members",
            "team_ids" => "teams",
            "label_ids" => "labels",
            "start_date" => "start date",
            "target_date" => "target date",
            "initiative" => "initiatives",
            other => other,
        })
        .collect();
    match names.as_slice() {
        [] => "details".into(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The project views people other than the actor follow, with the follower.
fn followed_views(tx: &Transaction<'_>, actor: &str) -> rusqlite::Result<Vec<(Json, String)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT v.*, vs.user_id AS follower FROM view_subscriptions vs JOIN views v ON v.id = vs.view_id \
         WHERE v.kind = 'projects' AND vs.user_id != ?1 ORDER BY vs.created_at",
    )?;
    let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let view_cols = &names[..names.len() - 1];
    stmt.query_map([actor], |r| Ok((crate::store::row_to_json(&schema::VIEWS, view_cols, r), r.get(names.len() - 1)?)))?
        .collect()
}

/// After a project changed (`before`: the row before, `None` when new; `before_initiatives`:
/// its initiatives before): tell the followers of each project view it entered or changed in.
/// A change of its dates (or its removal) can also put the projects at the other end of its
/// dependencies into a view; they are evaluated too.
pub(crate) fn after_project_change(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    project: &str,
    before: Option<&Json>,
    before_initiatives: &[String],
    mid: Option<&str>,
) -> rusqlite::Result<()> {
    if ctx.actor_id.is_empty() {
        return Ok(()); // server housekeeping notifies nobody
    }
    let followed = followed_views(tx, ctx.actor_id)?;
    if followed.is_empty() {
        return Ok(());
    }
    let Some(after) = read_row(tx, &schema::PROJECTS, project)? else { return Ok(()) };
    let relations = crate::store::project_taxonomy::relations_of(tx, project)?;
    let after_snap = Snapshot::new(tx, after.clone(), relations.clone(), &[])?;
    let before_snap = match before {
        Some(b) => Some(Snapshot::new(tx, b.clone(), relations.clone(), &[])?),
        None => None,
    };
    if after["deleted_at"].is_string() && before.is_some_and(|b| b["deleted_at"].is_string()) {
        return Ok(());
    }
    let after_initiatives = initiatives_of(tx, project, None)?;
    let mut fields: Vec<String> = match before {
        Some(b) => WATCHED.iter().filter(|k| b[**k] != after[**k]).map(|k| k.to_string()).collect(),
        None => vec![],
    };
    if before.is_some() && before_initiatives != after_initiatives.as_slice() {
        fields.push("initiative".into());
    }
    fields.sort();
    notify_followers(tx, ctx, &followed, project, before_snap.as_ref(), &after_snap, before_initiatives, &after_initiatives, &fields, mid)?;
    // The projects it blocks or is blocked by: a slipped date may violate (or mend) a dependency.
    if let Some(b) = before
        && ["start_date", "target_date", "deleted_at"].iter().any(|k| b[*k] != after[*k])
    {
        let mut seen = vec![project.to_string()];
        for r in &relations {
            for k in ["project_id", "related_project_id"] {
                let Some(other) = r[k].as_str().filter(|o| !seen.iter().any(|s| s == o)).map(str::to_string) else { continue };
                seen.push(other.clone());
                let Some(row) = read_row(tx, &schema::PROJECTS, &other)? else { continue };
                let rels = crate::store::project_taxonomy::relations_of(tx, &other)?;
                let was = Snapshot::new(tx, row.clone(), rels.clone(), &[b])?;
                let now = Snapshot::new(tx, row, rels, &[])?;
                let inits = initiatives_of(tx, &other, None)?;
                notify_followers(tx, ctx, &followed, &other, Some(&was), &now, &inits, &inits, &[], mid)?;
            }
        }
    }
    Ok(())
}

/// A dependency was added (`created`) or removed: both of its projects may now enter a view.
pub(crate) fn after_relation_change(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, relation: &Json, created: bool, mid: Option<&str>) -> rusqlite::Result<()> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    let followed = followed_views(tx, ctx.actor_id)?;
    if followed.is_empty() {
        return Ok(());
    }
    let rid = relation["id"].as_str().unwrap_or_default();
    for k in ["project_id", "related_project_id"] {
        let Some(project) = relation[k].as_str() else { continue };
        let Some(row) = read_row(tx, &schema::PROJECTS, project)? else { continue };
        let now_rels = crate::store::project_taxonomy::relations_of(tx, project)?;
        let mut before_rels: Vec<Json> = now_rels.iter().filter(|r| r["id"].as_str() != Some(rid)).cloned().collect();
        if !created {
            before_rels.push(relation.clone());
        }
        let was = Snapshot::new(tx, row.clone(), before_rels, &[])?;
        let now = Snapshot::new(tx, row, now_rels, &[])?;
        let inits = initiatives_of(tx, project, None)?;
        notify_followers(tx, ctx, &followed, project, Some(&was), &now, &inits, &inits, &[], mid)?;
    }
    Ok(())
}

/// Tell each follower whose view `project` entered, or changed in (`fields` non-empty).
#[allow(clippy::too_many_arguments)]
fn notify_followers(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    followed: &[(Json, String)],
    project: &str,
    before: Option<&Snapshot>,
    after: &Snapshot,
    before_initiatives: &[String],
    after_initiatives: &[String],
    fields: &[String],
    mid: Option<&str>,
) -> rusqlite::Result<()> {
    for (view, user) in followed {
        if !crate::saved_views::sees_view(tx, user, view)? {
            continue;
        }
        let Ok(filter) = RowFilter::parse(Kind::Projects, view.get("filters").unwrap_or(&json!({}))) else { continue };
        // Dependencies count only as far as this follower sees them.
        let access = crate::access::Access::for_user(tx, user)?;
        let now = in_view(view, &filter, &after.for_viewer(tx, &access)?, after_initiatives, ctx.now_ms);
        let was = match before {
            Some(b) => in_view(view, &filter, &b.for_viewer(tx, &access)?, before_initiatives, ctx.now_ms),
            None => false,
        };
        let kind = if !was && now {
            ENTERED
        } else if was && !fields.is_empty() {
            CHANGED
        } else {
            continue;
        };
        let data = json!({"view_id": view["id"], "view_name": view["name"], "fields": fields});
        crate::inbox::notify_about(tx, ctx, user, kind, &[Target::Project(project.to_string())], None, data, mid)?;
    }
    Ok(())
}

/// A project joined or left an initiative (`initiative_projects` created or deleted).
pub(crate) fn after_initiative_link(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, link: &Json, created: bool, mid: Option<&str>) -> rusqlite::Result<()> {
    let Some(project) = link["project_id"].as_str() else { return Ok(()) };
    let Some(row) = read_row(tx, &schema::PROJECTS, project)? else { return Ok(()) };
    let before = if created {
        initiatives_of(tx, project, link["id"].as_str())?
    } else {
        let mut ids = initiatives_of(tx, project, None)?;
        if let Some(i) = link["initiative_id"].as_str() {
            ids.extend(with_parents(tx, i)?);
        }
        ids.sort();
        ids.dedup();
        ids
    };
    after_project_change(tx, ctx, project, Some(&row), &before, mid)
}
