//! Tangent's own view filter (`views.filters`, docs/sync-protocol.md) evaluated on the server.
//!
//! The clients evaluate the same JSON in `apple/TangentKit` (`ViewFilter.matches`). Both run
//! the shared cases in `server/tests/fixtures/viewfilter.json`, so a rule (triage, SLA, a view
//! or project-view subscription) picks the same issues the app lists.
//!
//! The filter is a tree: `match` (`all` or `any`) over `conditions` and nested `groups`.
//! Calendar-day values (`today`, `yesterday`, `P0D`, `-P1W`, `2026-12-31`) resolve in the
//! outermost filter's `timeZone` (the view creator's), else in the caller's fallback zone.
//! (`compat/filter.rs` evaluates the GraphQL filter format; this is a different format.)

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::{BTreeSet, HashMap};

/// Team value that stands for every team the viewer belongs to.
pub const MY_TEAMS: &str = "@myTeams";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Match {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Field {
    Status,
    StatusType,
    Priority,
    Estimate,
    Assignee,
    Creator,
    /// The agent the issue is delegated to: installed (`issues.delegate_id`, agent_apps/) or a
    /// person's own (`issues.delegate_agent_id`, agent_delegate.rs).
    Delegate,
    Label,
    Team,
    Project,
    Cycle,
    Parent,
    DueDate,
    CreatedAt,
    UpdatedAt,
    StartedAt,
    CompletedAt,
    CanceledAt,
    Title,
    Milestone,
    Subscriber,
    Relation,
    Link,
    /// The products the issue's external links point into (`attachments.source`, e.g.
    /// "zendesk"); no value when it has none.
    Source,
    /// Whether the issue was planned into its cycle ("planned") or added after the cycle
    /// started ("added"); no value without a cycle.
    CycleAdded,
    /// The template an issue was made from (`issues.template_id`).
    Template,
    /// How the issue came in (`issues.source`: app, link, form, api, mcp, inbound, email, github).
    /// Named `origin` because `source` is the products its links point into.
    Origin,
    /// The project labels of the issue's project (project_taxonomy.rs); no value without a
    /// project or when the project has none.
    ProjectLabel,
    /// Customers with a request on the issue (customers.rs); no value without one.
    Customer,
    /// How many customers asked for the issue, and how many marked it important (numbers, as
    /// text; "0" without requests). Compared with `gt` and `lt`.
    CustomerCount,
    CustomerImportantCount,
    /// The tiers, statuses, revenues and sizes of those customers (one value each).
    CustomerTier,
    CustomerStatus,
    CustomerRevenue,
    CustomerSize,
    /// The releases the issue is in (`issue_releases`, releases.rs), their pipelines and their
    /// current stages; no value when it is in none.
    Release,
    ReleasePipeline,
    ReleaseStage,
    /// The properties of the Salesforce cases linked to the issue (`metadata.case` on links with
    /// source `salesforce`, support/salesforce.rs): one value per linked case; none without one.
    SalesforceCaseStatus,
    SalesforceCasePriority,
    SalesforceCaseOrigin,
    SalesforceCaseType,
    SalesforceCaseReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    In,
    NotIn,
    IncludesAll,
    Empty,
    NotEmpty,
    Before,
    After,
    On,
    Contains,
    /// Numbers: some value is greater / less than values[0] (customer counts, revenue, size).
    Gt,
    Gte,
    Lt,
    Lte,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub field: Field,
    pub op: Op,
    #[serde(default)]
    pub values: Vec<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewFilter {
    #[serde(rename = "match", default)]
    pub match_: Match,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ViewFilter>,
    #[serde(rename = "timeZone", default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
}

impl ViewFilter {
    /// Parses stored `views.filters` JSON. Unknown fields, operators or keys (on a group or a
    /// condition) are an error, never ignored: a dropped key would let a rule act on the wrong issues.
    pub fn parse(v: &Json) -> Result<Self, String> {
        serde_json::from_value(v.clone()).map_err(|e| format!("invalid view filter: {e}"))
    }

    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty() && self.groups.iter().all(ViewFilter::is_empty)
    }

    /// True when `issue` (an `issues` row) passes. `now_ms` is epoch milliseconds;
    /// `fallback` is the zone used when the filter carries none (or an unknown one).
    pub fn matches(&self, issue: &Json, snap: &Snapshot, now_ms: i64, fallback: &TimeZone) -> bool {
        let tz = self.time_zone.as_deref().and_then(|n| TimeZone::get(n).ok()).unwrap_or_else(|| fallback.clone());
        let cx = Cx { snap, now: Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH), tz };
        self.eval(issue, &cx)
    }

    /// Nested groups use the outermost time zone; empty groups are ignored.
    fn eval(&self, issue: &Json, cx: &Cx) -> bool {
        let live: Vec<&ViewFilter> = self.groups.iter().filter(|g| !g.is_empty()).collect();
        if self.conditions.is_empty() && live.is_empty() {
            return true;
        }
        match self.match_ {
            Match::All => self.conditions.iter().all(|c| c.matches(issue, cx)) && live.iter().all(|g| g.eval(issue, cx)),
            Match::Any => self.conditions.iter().any(|c| c.matches(issue, cx)) || live.iter().any(|g| g.eval(issue, cx)),
        }
    }
}

/// What conditions look up beyond the issue row: states, followers, relations, attachment
/// kinds and the viewer's teams. Built from bootstrap-shaped `entities` (table → rows), the
/// same JSON `Store::bootstrap_for` returns.
#[derive(Debug, Default)]
pub struct Snapshot {
    issues: HashMap<String, Json>,
    /// state id → (name, type)
    states: HashMap<String, (String, String)>,
    followers: HashMap<String, Vec<String>>,
    relation_tags: HashMap<String, BTreeSet<String>>,
    link_kinds: HashMap<String, BTreeSet<String>>,
    link_sources: HashMap<String, BTreeSet<String>>,
    my_teams: Vec<String>,
    /// label id → "group/name" in lower case: same-named team labels match as one.
    label_keys: HashMap<String, String>,
    /// cycle id → starts_at
    cycle_starts: HashMap<String, String>,
    /// project id → its project label ids
    project_labels: HashMap<String, Vec<String>>,
    /// ungrouped project label id → its name in lower case: same-named team labels match as one.
    project_label_keys: HashMap<String, String>,
    /// issue id → (customer id, important) per request (customers.rs)
    customer_requests: HashMap<String, Vec<(String, bool)>>,
    /// customer id → (tier, status, revenue, size)
    customers: HashMap<String, CustomerAttrs>,
    /// issue id → (release, pipeline, stage) of each release it is in.
    issue_releases: HashMap<String, Vec<(String, String, String)>>,
    /// issue id → the properties of each linked Salesforce case.
    salesforce_cases: HashMap<String, Vec<Json>>,
}

type CustomerAttrs = (Option<String>, Option<String>, Option<i64>, Option<i64>);

fn rows<'a>(entities: &'a Json, table: &str) -> impl Iterator<Item = &'a Json> {
    entities.get(table).and_then(Json::as_array).into_iter().flatten()
}

fn str_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

impl Snapshot {
    /// `entities`: `{"issues": [...], "workflow_states": [...], ...}`. `viewer` resolves `@myTeams`.
    pub fn from_entities(entities: &Json, viewer: Option<&str>) -> Self {
        let states: HashMap<String, (String, String)> = rows(entities, "workflow_states")
            .filter_map(|s| Some((str_of(s, "id")?.to_string(), (str_of(s, "name")?.to_string(), str_of(s, "type")?.to_string()))))
            .collect();
        let issues: HashMap<String, Json> =
            rows(entities, "issues").filter_map(|i| Some((str_of(i, "id")?.to_string(), i.clone()))).collect();
        let mut followers: HashMap<String, Vec<String>> = HashMap::new();
        for s in rows(entities, "issue_subscriptions") {
            if let (Some(i), Some(u)) = (str_of(s, "issue_id"), str_of(s, "user_id")) {
                followers.entry(i.to_string()).or_default().push(u.to_string());
            }
        }
        // An issue is open when its state is known and not completed or canceled.
        let open = |id: &str| {
            issues.get(id).and_then(|i| str_of(i, "state_id")).and_then(|s| states.get(s)).is_some_and(|(_, t)| t != "completed" && t != "canceled")
        };
        let mut relation_tags: HashMap<String, BTreeSet<String>> = HashMap::new();
        for r in rows(entities, "issue_relations") {
            let (Some(a), Some(b), Some(kind)) = (str_of(r, "issue_id"), str_of(r, "related_issue_id"), str_of(r, "type")) else { continue };
            let mut tag = |id: &str, t: &str| {
                relation_tags.entry(id.to_string()).or_default().insert(t.to_string());
            };
            match kind {
                "blocks" if open(a) && open(b) => {
                    tag(b, "blocked");
                    tag(a, "blocking");
                }
                "related" => {
                    tag(a, "related");
                    tag(b, "related");
                }
                "duplicate" => tag(a, "duplicate"),
                _ => {}
            }
        }
        let mut link_kinds: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut link_sources: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut salesforce_cases: HashMap<String, Vec<Json>> = HashMap::new();
        for a in rows(entities, "attachments") {
            // A suggested or dismissed pull request (codehost.rs) is not linked to the issue.
            let unlinked = a.get("metadata").and_then(|m| m.get("link")).and_then(Json::as_str).is_some_and(|l| matches!(l, "suggested" | "dismissed"));
            if let (Some(i), Some(k @ ("link" | "pull_request" | "file")), false) = (str_of(a, "issue_id"), str_of(a, "kind"), unlinked) {
                link_kinds.entry(i.to_string()).or_default().insert(k.to_string());
            }
            if let (Some(i), Some(s)) = (str_of(a, "issue_id"), str_of(a, "source").filter(|s| !s.is_empty())) {
                link_sources.entry(i.to_string()).or_default().insert(s.to_string());
            }
            if let (Some(i), Some("salesforce"), Some(case)) = (str_of(a, "issue_id"), str_of(a, "source"), a.get("metadata").and_then(|m| m.get("case")).filter(|c| c.is_object())) {
                salesforce_cases.entry(i.to_string()).or_default().push(case.clone());
            }
        }
        // Before a server sent memberships (or with no viewer), every team counts as mine.
        let all_teams: Vec<String> = rows(entities, "teams").filter_map(|t| str_of(t, "id").map(str::to_string)).collect();
        let members: Vec<&Json> = rows(entities, "team_members").collect();
        let mut my_teams: Vec<String> = match viewer {
            Some(v) if !members.is_empty() => {
                members.iter().filter(|m| str_of(m, "user_id") == Some(v)).filter_map(|m| str_of(m, "team_id").map(str::to_string)).collect()
            }
            _ => all_teams,
        };
        my_teams.sort();
        my_teams.dedup();
        let label_rows: Vec<&Json> = rows(entities, "labels").collect();
        let label_name = |id: &str| label_rows.iter().find(|l| str_of(l, "id") == Some(id)).and_then(|l| str_of(l, "name")).map(str::to_string);
        let label_keys = label_rows
            .iter()
            .filter(|l| l.get("is_group").and_then(Json::as_bool) != Some(true))
            .filter_map(|l| {
                let name = str_of(l, "name")?;
                let path = match str_of(l, "parent_id").and_then(label_name) {
                    Some(g) => format!("{g}/{name}"),
                    None => name.to_string(),
                };
                Some((str_of(l, "id")?.to_string(), path.to_lowercase()))
            })
            .collect();
        let cycle_starts = rows(entities, "cycles").filter_map(|c| Some((str_of(c, "id")?.to_string(), str_of(c, "starts_at")?.to_string()))).collect();
        let project_labels = rows(entities, "projects")
            .filter_map(|p| {
                let ids = p.get("label_ids").and_then(Json::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
                Some((str_of(p, "id")?.to_string(), ids))
            })
            .collect();
        let project_label_keys = rows(entities, "project_labels")
            .filter(|l| l.get("is_group").and_then(Json::as_bool) != Some(true) && str_of(l, "parent_id").is_none())
            .filter_map(|l| Some((str_of(l, "id")?.to_string(), str_of(l, "name")?.to_lowercase())))
            .collect();
        let mut customer_requests: HashMap<String, Vec<(String, bool)>> = HashMap::new();
        for r in rows(entities, "customer_requests") {
            if let (Some(i), Some(c)) = (str_of(r, "issue_id"), str_of(r, "customer_id")) {
                customer_requests.entry(i.to_string()).or_default().push((c.to_string(), r.get("important").and_then(Json::as_bool).unwrap_or(false)));
            }
        }
        let customers = rows(entities, "customers")
            .filter_map(|c| {
                let attrs = (str_of(c, "tier_id").map(str::to_string), str_of(c, "status_id").map(str::to_string), c.get("revenue").and_then(Json::as_i64), c.get("size").and_then(Json::as_i64));
                Some((str_of(c, "id")?.to_string(), attrs))
            })
            .collect();
        let releases: HashMap<&str, (&str, &str)> =
            rows(entities, "releases").filter_map(|r| Some((str_of(r, "id")?, (str_of(r, "pipeline_id")?, str_of(r, "stage_id").unwrap_or_default())))).collect();
        let mut issue_releases: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
        for l in rows(entities, "issue_releases") {
            if let (Some(i), Some(r)) = (str_of(l, "issue_id"), str_of(l, "release_id"))
                && let Some((p, st)) = releases.get(r)
            {
                issue_releases.entry(i.to_string()).or_default().push((r.to_string(), p.to_string(), st.to_string()));
            }
        }
        Self { issues, states, followers, relation_tags, link_kinds, link_sources, my_teams, label_keys, cycle_starts, project_labels, project_label_keys, customer_requests, customers, issue_releases, salesforce_cases }
    }

    pub fn issue(&self, id: &str) -> Option<&Json> {
        self.issues.get(id)
    }

    /// Issue ids (sorted) that pass `filter`.
    pub fn matching(&self, filter: &ViewFilter, now_ms: i64, fallback: &TimeZone) -> Vec<String> {
        let mut out: Vec<String> =
            self.issues.iter().filter(|(_, row)| filter.matches(row, self, now_ms, fallback)).map(|(id, _)| id.clone()).collect();
        out.sort();
        out
    }
}

struct Cx<'s> {
    snap: &'s Snapshot,
    now: Timestamp,
    tz: TimeZone,
}

impl Condition {
    fn matches(&self, issue: &Json, cx: &Cx) -> bool {
        let have = values_of(self.field, issue, cx.snap);
        let none = have.len() == 1 && have[0].is_none();
        match self.op {
            Op::Empty => none,
            Op::NotEmpty => !none,
            Op::In | Op::NotIn | Op::IncludesAll => {
                let want = expand(&self.values, cx.snap);
                if self.op == Op::IncludesAll {
                    return want.iter().all(|w| have.iter().any(|h| self.value_matches(h.as_deref(), w.as_deref(), cx.snap)));
                }
                let any = have.iter().any(|h| want.iter().any(|w| self.value_matches(h.as_deref(), w.as_deref(), cx.snap)));
                if self.op == Op::In { any } else { !any }
            }
            Op::Contains => {
                let Some(needle) = self.values.first().cloned().flatten().filter(|n| !n.is_empty()) else { return true };
                let needle = needle.to_lowercase();
                have.iter().flatten().any(|h| h.to_lowercase().contains(&needle))
            }
            Op::Gt | Op::Gte | Op::Lt | Op::Lte => {
                let Some(bound) = self.values.first().cloned().flatten().and_then(|v| v.trim().parse::<f64>().ok()) else { return false };
                have.iter().flatten().filter_map(|h| h.parse::<f64>().ok()).any(|n| match self.op {
                    Op::Gt => n > bound,
                    Op::Gte => n >= bound,
                    Op::Lte => n <= bound,
                    _ => n < bound,
                })
            }
            Op::Before | Op::After | Op::On => {
                let Some(raw) = self.values.first().cloned().flatten() else { return false };
                let Some(bound) = resolve(&raw, cx) else { return false };
                let Some(v) = have.first().cloned().flatten() else { return false };
                let Some(date) = instant(&v, &cx.tz) else { return false };
                match self.op {
                    Op::Before => date < bound,
                    Op::After => date >= bound,
                    _ => {
                        let Some((start, end)) = day_range(bound, &cx.tz) else { return false };
                        date >= start && date < end
                    }
                }
            }
        }
    }

    /// Status values match a state id or, across teams, a state name.
    fn value_matches(&self, have: Option<&str>, want: Option<&str>, snap: &Snapshot) -> bool {
        if have == want {
            return true;
        }
        if self.field == Field::Label
            && let (Some(h), Some(w)) = (have, want)
            && let (Some(a), Some(b)) = (snap.label_keys.get(h), snap.label_keys.get(w))
        {
            return a == b;
        }
        if self.field == Field::ProjectLabel
            && let (Some(h), Some(w)) = (have, want)
            && let (Some(a), Some(b)) = (snap.project_label_keys.get(h), snap.project_label_keys.get(w))
        {
            return a == b;
        }
        if self.field == Field::Status
            && let (Some(h), Some(w)) = (have, want)
            && let Some((name, _)) = snap.states.get(h)
        {
            return name.to_lowercase() == w.to_lowercase();
        }
        false
    }
}

fn expand(values: &[Option<String>], snap: &Snapshot) -> Vec<Option<String>> {
    values
        .iter()
        .flat_map(|v| if v.as_deref() == Some(MY_TEAMS) { snap.my_teams.iter().cloned().map(Some).collect() } else { vec![v.clone()] })
        .collect()
}

/// The issue's values for a field; `[None]` when it has none.
fn values_of(field: Field, issue: &Json, snap: &Snapshot) -> Vec<Option<String>> {
    let one = |k: &str| vec![str_of(issue, k).map(str::to_string)];
    let id = str_of(issue, "id").unwrap_or_default();
    let set = |m: &HashMap<String, BTreeSet<String>>| m.get(id).map(|s| s.iter().cloned().map(Some).collect()).unwrap_or_else(|| vec![None]);
    match field {
        Field::Status => one("state_id"),
        Field::StatusType => vec![str_of(issue, "state_id").and_then(|s| snap.states.get(s)).map(|(_, t)| t.clone())],
        Field::Priority => {
            let p = issue.get("priority").and_then(Json::as_i64).filter(|p| (0..=4).contains(p)).unwrap_or(0);
            vec![Some(p.to_string())]
        }
        Field::Estimate => vec![issue.get("estimate").and_then(Json::as_i64).map(|v| v.to_string())],
        Field::Assignee => one("assignee_id"),
        Field::Creator => one("creator_id"),
        Field::Delegate => vec![str_of(issue, "delegate_id").or_else(|| str_of(issue, crate::agent_delegate::FIELD)).map(str::to_string)],
        Field::Label => {
            let ids: Vec<Option<String>> =
                issue.get("label_ids").and_then(Json::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(|s| Some(s.to_string()))).collect();
            if ids.is_empty() { vec![None] } else { ids }
        }
        Field::Team => one("team_id"),
        Field::Project => one("project_id"),
        Field::Cycle => one("cycle_id"),
        Field::Parent => one("parent_id"),
        Field::Milestone => one("milestone_id"),
        Field::Template => one("template_id"),
        Field::Origin => one("source"),
        Field::ProjectLabel => {
            let ids: Vec<Option<String>> = str_of(issue, "project_id").and_then(|p| snap.project_labels.get(p)).into_iter().flatten().cloned().map(Some).collect();
            if ids.is_empty() { vec![None] } else { ids }
        }
        Field::Release | Field::ReleasePipeline | Field::ReleaseStage => {
            let mut ids: Vec<Option<String>> = snap
                .issue_releases
                .get(id)
                .into_iter()
                .flatten()
                .map(|(r, p, st)| Some(match field {
                    Field::Release => r.clone(),
                    Field::ReleasePipeline => p.clone(),
                    _ => st.clone(),
                }))
                .collect();
            ids.sort();
            ids.dedup();
            if ids.is_empty() { vec![None] } else { ids }
        }
        Field::DueDate => one("due_date"),
        Field::CreatedAt => one("created_at"),
        Field::UpdatedAt => vec![str_of(issue, "updated_at").or_else(|| str_of(issue, "created_at")).map(str::to_string)],
        Field::StartedAt => one("started_at"),
        Field::CompletedAt => one("completed_at"),
        Field::CanceledAt => one("canceled_at"),
        Field::Title => one("title"),
        Field::Subscriber => snap.followers.get(id).map(|f| f.iter().cloned().map(Some).collect()).unwrap_or_else(|| vec![None]),
        Field::Relation => set(&snap.relation_tags),
        Field::Link => set(&snap.link_kinds),
        Field::Source => set(&snap.link_sources),
        Field::Customer | Field::CustomerCount | Field::CustomerImportantCount | Field::CustomerTier | Field::CustomerStatus | Field::CustomerRevenue | Field::CustomerSize => {
            let reqs = snap.customer_requests.get(id).map(Vec::as_slice).unwrap_or_default();
            let mut ids: Vec<&str> = vec![];
            for (c, _) in reqs {
                if !ids.contains(&c.as_str()) {
                    ids.push(c);
                }
            }
            let or_none = |v: Vec<Option<String>>| if v.is_empty() { vec![None] } else { v };
            let attr = |f: fn(&CustomerAttrs) -> Option<String>| or_none(ids.iter().filter_map(|c| snap.customers.get(*c)).map(f).collect());
            match field {
                Field::Customer => or_none(ids.iter().map(|c| Some(c.to_string())).collect()),
                Field::CustomerCount => vec![Some(ids.len().to_string())],
                Field::CustomerImportantCount => {
                    let mut imp: Vec<&str> = reqs.iter().filter(|(_, i)| *i).map(|(c, _)| c.as_str()).collect();
                    imp.sort();
                    imp.dedup();
                    vec![Some(imp.len().to_string())]
                }
                Field::CustomerTier => attr(|a| a.0.clone()),
                Field::CustomerStatus => attr(|a| a.1.clone()),
                Field::CustomerRevenue => attr(|a| a.2.map(|n| n.to_string())),
                _ => attr(|a| a.3.map(|n| n.to_string())),
            }
        }
        Field::SalesforceCaseStatus | Field::SalesforceCasePriority | Field::SalesforceCaseOrigin | Field::SalesforceCaseType | Field::SalesforceCaseReason => {
            let key = match field {
                Field::SalesforceCaseStatus => "status",
                Field::SalesforceCasePriority => "priority",
                Field::SalesforceCaseOrigin => "origin",
                Field::SalesforceCaseType => "type",
                _ => "reason",
            };
            let mut vals: Vec<Option<String>> = snap.salesforce_cases.get(id).into_iter().flatten().filter_map(|c| str_of(c, key).filter(|v| !v.is_empty()).map(|v| Some(v.to_string()))).collect();
            vals.sort();
            vals.dedup();
            if vals.is_empty() { vec![None] } else { vals }
        }
        Field::CycleAdded => vec![str_of(issue, "cycle_id").map(|c| {
            let added = str_of(issue, "cycle_added_at").and_then(|a| a.parse::<Timestamp>().ok());
            let start = snap.cycle_starts.get(c).and_then(|s| s.parse::<Timestamp>().ok());
            match (added, start) {
                (Some(a), Some(s)) if a > s => "added".to_string(),
                _ => "planned".to_string(),
            }
        })],
    }
}

/// Midnight starting `date` in `tz`.
fn midnight(date: Date, tz: &TimeZone) -> Option<Timestamp> {
    date.to_zoned(tz.clone()).ok().map(|z| z.timestamp())
}

/// A civil date `YYYY-MM-DD`.
fn civil(value: &str) -> Option<Date> {
    if value.len() != 10 {
        return None;
    }
    let mut parts = value.split('-');
    let (y, m, d) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    Date::new(y, m, d).ok()
}

/// Days from today for `today`, `yesterday` and `[-]P<n>D` / `[-]P<n>W`.
fn day_offset(value: &str) -> Option<i64> {
    match value {
        "today" => return Some(0),
        "yesterday" => return Some(-1),
        _ => {}
    }
    let (sign, rest) = match value.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, value),
    };
    let body = rest.strip_prefix('P')?;
    let (n, unit) = body.split_at(body.len().checked_sub(1)?);
    let n: i64 = n.parse().ok()?;
    match unit {
        "D" => Some(sign * n),
        "W" => Some(sign * n * 7),
        _ => None,
    }
}

/// The point a date condition compares against: midnight for day values, the instant for timestamps.
fn resolve(raw: &str, cx: &Cx) -> Option<Timestamp> {
    if let Some(days) = day_offset(raw) {
        let today = cx.now.to_zoned(cx.tz.clone()).date();
        return midnight(today.checked_add(jiff::Span::new().days(days)).ok()?, &cx.tz);
    }
    if raw.len() == 10 {
        return civil(raw).and_then(|d| midnight(d, &cx.tz));
    }
    raw.parse::<Timestamp>().ok()
}

/// An issue's date value: due dates are civil dates (midnight in the zone), the rest instants.
fn instant(value: &str, tz: &TimeZone) -> Option<Timestamp> {
    if value.len() == 10 { civil(value).and_then(|d| midnight(d, tz)) } else { value.parse::<Timestamp>().ok() }
}

/// The calendar day containing `t` in `tz`.
fn day_range(t: Timestamp, tz: &TimeZone) -> Option<(Timestamp, Timestamp)> {
    let day = t.to_zoned(tz.clone()).date();
    Some((midnight(day, tz)?, midnight(day.tomorrow().ok()?, tz)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn v1_json_round_trips_and_unknown_ops_fail() {
        let v1 = json!({"match": "any", "conditions": [{"field": "priority", "op": "in", "values": ["1", null]}]});
        let f = ViewFilter::parse(&v1).unwrap();
        assert_eq!(serde_json::to_value(&f).unwrap(), v1);
        assert!(ViewFilter::parse(&json!({"conditions": [{"field": "priority", "op": "between", "values": []}]})).is_err());
        assert!(ViewFilter::parse(&json!({"conditions": [{"field": "mood", "op": "in", "values": []}]})).is_err());
    }

    #[test]
    fn unknown_keys_fail_instead_of_vanishing() {
        // A key a newer client adds (say a negated group) must not be dropped silently.
        assert!(ViewFilter::parse(&json!({"match": "all", "conditions": [], "not": true})).is_err());
        assert!(ViewFilter::parse(&json!({"conditions": [], "groups": [{"match": "any", "conditions": [], "negate": true}]})).is_err());
        assert!(ViewFilter::parse(&json!({"conditions": [{"field": "label", "op": "in", "values": [], "mode": "x"}]})).is_err());
        assert!(ViewFilter::parse(&json!({"match": "any", "conditions": [], "groups": [], "timeZone": "Europe/Zurich"})).is_ok());
    }

    #[test]
    fn day_offsets() {
        assert_eq!(day_offset("P0D"), Some(0));
        assert_eq!(day_offset("-P2W"), Some(-14));
        assert_eq!(day_offset("yesterday"), Some(-1));
        assert_eq!(day_offset("P"), None);
        assert_eq!(day_offset("2026-12-01"), None);
    }
}
