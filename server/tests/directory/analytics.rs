//! Engineering analytics, reporting and planning clients (wave 15). Each test plays one
//! product the way its public listing describes its tracker integration: a read-only OAuth app
//! (or a personal API key, a webhook, or the cycle calendar feed) that pulls issues, their
//! change history, cycles, projects, relations and estimates with filters and cursor
//! pagination, then follows changes through signed webhooks. Each test computes the report the
//! product shows (a cycle report, a hill chart, a critical path, a standup digest, R&D
//! evidence, …) from what it read and checks it against the timeline the desk was built with.
//!
//! The desk is built on a fixed clock over the last 20 days, so histories and cycle progress
//! have real days in them: two-week cycles in TNG (Cycle 1 closed with one issue rolled over,
//! Cycle 2 running today), APP with one-week cycles and a week of cooldown, an OPS business
//! team, a cross-team project with blocking relations, sub-issues, a PR link, comments, a
//! project update and an initiative.

use crate::agents_kit::{Delivery, Hub, RefAgent, hub};
use crate::kit::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use tangent_server::store::Mutation;

const DAY: i64 = 86_400_000;
const H: i64 = 3_600_000;

/// The issue fields a sync client stores per issue.
const SYNC_FIELDS: &str = "id identifier title number priority estimate createdAt updatedAt startedAt completedAt canceledAt archivedAt \
    addedToCycleAt branchName url state { id name type } assignee { id name email } delegate { id name } creator { id } \
    team { id key } cycle { id number } project { id name } parent { id identifier } labels { nodes { name } }";

const HISTORY_FIELDS: &str = "id createdAt actor { id name } fromState { name type } toState { name type } fromEstimate toEstimate \
    fromCycleId toCycleId fromAssigneeId toAssigneeId fromDelegate { id } toDelegate { id name } addedLabelIds removedLabelIds";

struct Desk {
    h: Hub,
    t0: i64,
    tng: String,
    app: String,
    ops: String,
    c1: String,
    c2: String,
    project: String,
    initiative: String,
    coder: Option<RefAgent>,
    /// Issue ids by letter.
    ids: HashMap<&'static str, String>,
    states: HashMap<(String, String), String>,
}

fn mm(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    m(entity, id, kind, data)
}

impl Desk {
    async fn new() -> Desk {
        Desk::build(false).await
    }

    async fn with_agent() -> Desk {
        Desk::build(true).await
    }

    async fn build(agent: bool) -> Desk {
        let h = hub().await;
        let coder = if agent { Some(h.install("Coder", "read,write,app:assignable", Delivery::Poll).await) } else { None };
        let s = &h.s;
        let on = s.http.put(format!("{}/api/workspace/initiatives", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(json!({"enabled": true}).to_string()).send().await.unwrap();
        assert!(on.status().is_success(), "initiatives switched on");
        let now = tangent_server::compat::db::now_ms();
        let t0 = now - now.rem_euclid(DAY) - 20 * DAY;
        let date = |ms: i64| tangent_server::time::format_ts(ms)[..10].to_string();
        let weekday = ((t0 / DAY) + 4).rem_euclid(7); // 1970-01-01 was a Thursday; 0 = Sunday
        s.store.set_now(Some(t0));
        let (app, _) = tangent_server::seed::create_team(&s.store, &s.admin, "APP", "Apps", "#111111").unwrap();
        let (ops, _) = tangent_server::seed::create_team(&s.store, &s.admin, "OPS", "Operations", "#222222").unwrap();
        let tng = s.team.clone();
        s.native(&[
            mm("labels", "chore", "create", json!({"team_id": tng, "name": "Chore"})),
            mm("labels", "slice", "create", json!({"team_id": tng, "name": "Slice"})),
            mm("labels", "app-slice", "create", json!({"team_id": app, "name": "Slice"})),
            mm("team_members", "sam-app", "create", json!({"team_id": app, "user_id": s.sam})),
            mm("teams", &tng, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"})),
            mm("teams", &app, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"})),
        ]);
        s.native(&[
            mm("teams", &tng, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 2, "cycle_cooldown_weeks": 0, "cycle_start_day": weekday, "cycle_first_start": date(t0), "upcoming_cycle_count": 2})),
            mm("teams", &app, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1, "cycle_cooldown_weeks": 1, "cycle_start_day": weekday, "cycle_first_start": date(t0), "upcoming_cycle_count": 2})),
        ]);
        let cycles: Vec<(String, i64)> = s.store.with_conn(|c| {
            let mut st = c.prepare("SELECT id, number FROM cycles WHERE team_id = ?1 ORDER BY number").unwrap();
            st.query_map([&tng], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
        });
        assert!(cycles.len() >= 2, "TNG has its cycles: {cycles:?}");
        let (c1, c2) = (cycles[0].0.clone(), cycles[1].0.clone());
        s.native(&[mm("cycles", &c1, "update", json!({"name": "Sprint 11"})), mm("cycles", &c2, "update", json!({"name": "Sprint 12"}))]);
        let states: HashMap<(String, String), String> = s.store.with_conn(|c| {
            let mut st = c.prepare("SELECT team_id, name, id FROM workflow_states").unwrap();
            st.query_map([], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), r.get::<_, String>(2)?))).unwrap().map(Result::unwrap).collect()
        });
        let mut d = Desk { t0, tng, app, ops, c1, c2, project: "proj-search".into(), initiative: "init-search".into(), coder, ids: HashMap::new(), states, h };
        for (k, v) in [("A", "iss-a"), ("B", "iss-b"), ("C", "iss-c"), ("D", "iss-d"), ("E", "iss-e"), ("F", "iss-f"), ("G", "iss-g"), ("F1", "iss-f1"), ("F2", "iss-f2"), ("H", "iss-h"), ("I", "iss-i"), ("J", "iss-j"), ("K", "iss-k"), ("L", "iss-l")] {
            d.ids.insert(k, v.to_string());
        }
        d.timeline();
        d.h.s.store.set_now(None);
        d
    }

    fn st(&self, team: &str, name: &str) -> String {
        self.states[&(team.to_string(), name.to_string())].clone()
    }

    fn at(&self, offset: i64, actor: &str, muts: &[Mutation]) {
        self.h.s.store.set_now(Some(self.t0 + offset));
        self.h.s.store.mutate(actor, None, muts).unwrap();
        // The server's periodic tick records the day's cycle progress (`cycle_snapshots`).
        self.h.s.store.tick().unwrap();
    }

    fn move_to(&self, offset: i64, actor: &str, issue: &str, state: &str) {
        let team = if ["H", "I"].contains(&issue) { self.app.clone() } else if ["K", "L"].contains(&issue) { self.ops.clone() } else { self.tng.clone() };
        self.at(offset, actor, &[mm("issues", &self.ids[issue], "update", json!({"state_id": self.st(&team, state)}))]);
    }

    /// The last 20 days, in order. Day `n` is `t0 + n days`.
    fn timeline(&self) {
        let (ada, sam) = (self.h.s.admin.clone(), self.h.s.sam.clone());
        let (tng, app, ops) = (&self.tng, &self.app, &self.ops);
        let todo = self.st(tng, "Todo");
        let issue = |id: &str, team: &str, state: &str, title: &str, extra: Value| {
            let mut data = json!({"team_id": team, "title": title, "state_id": state});
            for (k, v) in extra.as_object().unwrap() {
                data[k] = v.clone();
            }
            mm("issues", &self.ids[id], "create", data)
        };
        // Cycle 1 (days 0–13): four issues planned.
        self.at(
            H,
            &ada,
            &[
                issue("A", tng, &todo, "Login redirect loop", json!({"estimate": 3, "assignee_id": ada, "label_ids": ["bug"], "cycle_id": self.c1, "priority": 1})),
                issue("B", tng, &todo, "Billing export to CSV", json!({"estimate": 5, "assignee_id": sam, "label_ids": ["feature"], "cycle_id": self.c1, "priority": 2})),
                issue("C", tng, &todo, "Onboarding email series", json!({"estimate": 2, "assignee_id": sam, "label_ids": ["feature"], "cycle_id": self.c1, "priority": 3})),
                issue("D", tng, &todo, "Flaky CI job", json!({"estimate": 1, "assignee_id": ada, "label_ids": ["chore"], "cycle_id": self.c1})),
            ],
        );
        self.move_to(DAY + 2 * H, &ada, "A", "In Progress");
        self.move_to(DAY + 2 * H, &sam, "B", "In Progress");
        self.move_to(3 * DAY + 2 * H, &ada, "A", "In Review");
        // Added after the cycle started (scope creep).
        self.at(4 * DAY + 2 * H, &ada, &[issue("E", tng, &todo, "Rate limit headers missing", json!({"estimate": 3, "assignee_id": ada, "label_ids": ["bug"], "cycle_id": self.c1, "priority": 2}))]);
        self.move_to(5 * DAY + 2 * H, &ada, "A", "Done");
        self.move_to(5 * DAY + 2 * H, &ada, "D", "Canceled");
        self.at(
            6 * DAY + 2 * H,
            &sam,
            &[
                issue("J", tng, &self.st(tng, "Duplicate"), "Login loops again after deploy", json!({"assignee_id": sam, "label_ids": ["bug"]})),
                mm("issue_relations", "rel-dup", "create", json!({"issue_id": self.ids["J"], "related_issue_id": self.ids["A"], "type": "duplicate"})),
                mm("comments", "cmt-a", "create", json!({"issue_id": self.ids["A"], "body": "Verified the fix on staging."})),
            ],
        );
        self.move_to(8 * DAY + 2 * H, &sam, "C", "In Progress");
        self.move_to(8 * DAY + 2 * H, &ada, "E", "In Progress");
        self.move_to(10 * DAY + 2 * H, &sam, "B", "Done");
        self.move_to(12 * DAY + 2 * H, &ada, "E", "Done");
        // Cycle 1 closes at the start of day 14; C (started) rolls over into Cycle 2.
        self.h.s.store.set_now(Some(self.t0 + 14 * DAY + H));
        self.h.s.store.tick().unwrap();
        // Cycle 2 (days 14–27): a cross-team project.
        let date = |ms: i64| tangent_server::time::format_ts(ms)[..10].to_string();
        self.at(
            14 * DAY + 3 * H,
            &ada,
            &[
                mm(
                    "projects",
                    &self.project,
                    "create",
                    json!({"name": "Search v2", "description": "Rebuild search on a batched indexer.", "team_ids": [tng, app], "lead_id": ada, "status": "started", "start_date": date(self.t0 + 14 * DAY), "target_date": date(self.t0 + 35 * DAY), "priority": 2}),
                ),
                mm("initiatives", &self.initiative, "create", json!({"name": "Faster search", "status": "active", "owner_id": ada})),
                mm("initiative_projects", "ip-1", "create", json!({"initiative_id": self.initiative, "project_id": self.project})),
                issue("F", tng, &todo, "Reindex search in batches", json!({"estimate": 8, "assignee_id": ada, "label_ids": ["feature", "slice"], "cycle_id": self.c2, "project_id": self.project, "priority": 1})),
                issue("G", tng, &todo, "Audit log export", json!({"estimate": 3, "assignee_id": sam, "label_ids": ["feature", "slice"], "cycle_id": self.c2, "project_id": self.project, "priority": 2})),
                issue("F1", tng, &todo, "Batch writer", json!({"estimate": 1, "assignee_id": ada, "parent_id": self.ids["F"], "project_id": self.project})),
                issue("F2", tng, &todo, "Backfill job", json!({"estimate": 1, "assignee_id": ada, "parent_id": self.ids["F"], "project_id": self.project})),
                issue("H", app, &self.st(app, "Todo"), "Search results UI", json!({"estimate": 3, "assignee_id": sam, "label_ids": ["app-slice"], "project_id": self.project})),
                issue("I", app, &self.st(app, "Todo"), "Search help page", json!({"estimate": 1, "assignee_id": ada, "project_id": self.project})),
                issue("K", ops, &self.st(ops, "Todo"), "Renew office lease", json!({"assignee_id": ada})),
                issue("L", ops, &self.st(ops, "Todo"), "Prototype R&D credit tooling", json!({"assignee_id": ada, "description": "Experimental R&D: can we classify engineering work automatically?"})),
                mm("issue_relations", "rel-fh", "create", json!({"issue_id": self.ids["F"], "related_issue_id": self.ids["H"], "type": "blocks"})),
                mm("issue_relations", "rel-hi", "create", json!({"issue_id": self.ids["H"], "related_issue_id": self.ids["I"], "type": "blocks"})),
                mm("issue_relations", "rel-gf", "create", json!({"issue_id": self.ids["G"], "related_issue_id": self.ids["F"], "type": "related"})),
            ],
        );
        self.move_to(15 * DAY + 2 * H, &sam, "C", "Done");
        self.move_to(15 * DAY + 2 * H, &ada, "F", "In Progress");
        self.move_to(15 * DAY + 2 * H, &ada, "F1", "Done");
        self.move_to(15 * DAY + 2 * H, &ada, "K", "In Progress");
        self.move_to(15 * DAY + 2 * H, &ada, "L", "In Progress");
        self.at(16 * DAY + 2 * H, &ada, &[mm("project_updates", "upd-1", "create", json!({"project_id": self.project, "health": "on_track", "body": "Indexing pipeline landed; UI next."}))]);
        self.move_to(17 * DAY + 2 * H, &sam, "G", "In Progress");
        self.move_to(17 * DAY + 2 * H, &ada, "L", "Done");
        self.at(
            17 * DAY + 3 * H,
            &ada,
            &[
                mm("attachments", "att-pr", "create", json!({"issue_id": self.ids["F"], "kind": "link", "title": "Reindex search in batches #42", "url": "https://github.com/acme/app/pull/42"})),
                mm("attachments", "att-pr2", "create", json!({"issue_id": self.ids["F1"], "kind": "link", "title": "Reindex search in batches #42", "url": "https://github.com/acme/app/pull/42"})),
            ],
        );
        if let Some(coder) = &self.coder {
            self.at(18 * DAY + 2 * H, &ada, &[mm("issues", &self.ids["G"], "update", json!({"delegate_id": coder.user_id}))]);
        }
        self.move_to(18 * DAY + 2 * H, &sam, "H", "In Progress");
        self.at(19 * DAY + 2 * H, &ada, &[mm("issues", &self.ids["F"], "update", json!({"estimate": 5}))]);
        self.at(19 * DAY + 3 * H, &sam, &[mm("comments", "cmt-f", "create", json!({"issue_id": self.ids["F"], "body": "Batch size tuned to 500."}))]);
        self.move_to(19 * DAY + 4 * H, &sam, "G", "In Review");
        self.move_to(19 * DAY + 5 * H, &ada, "F2", "In Progress");
    }

    fn s(&self) -> &Server {
        &self.h.s
    }

    /// Ada writes now (real clock), through the native path the apps use.
    fn native(&self, muts: &[Mutation]) {
        self.h.s.native(muts);
    }

    fn sam_writes(&self, muts: &[Mutation]) {
        self.h.s.store.mutate(&self.h.s.sam, None, muts).unwrap();
    }

    fn ident(&self, letter: &str) -> String {
        let r = self.h.s.issue(&self.ids[letter]);
        let key: String = self.h.s.store.with_conn(|c| c.query_row("SELECT key FROM teams WHERE id = ?1", [r["team_id"].as_str().unwrap()], |x| x.get(0))).unwrap();
        format!("{key}-{}", r["number"])
    }
}

// ---- client helpers -----------------------------------------------------------------------

/// Every node of a connection, page by page (`first: size`, `after: endCursor`). The query
/// takes `$after: String` and returns the connection at `data[root]`.
async fn all_pages(api: &ApiKeyClient, query: &str, root: &str, vars: Value) -> (Vec<Value>, usize) {
    let mut out = vec![];
    let mut after = Value::Null;
    let mut pages = 0;
    loop {
        let mut v = vars.clone();
        v["after"] = after.clone();
        let d = api.ok(query, v).await;
        let conn = &d[root];
        out.extend(conn["nodes"].as_array().cloned().unwrap_or_default());
        pages += 1;
        if conn["pageInfo"]["hasNextPage"] != true {
            return (out, pages);
        }
        after = conn["pageInfo"]["endCursor"].clone();
        assert!(after.is_string(), "a next page has a cursor");
        assert!(pages < 100, "pagination ends");
    }
}

/// Every issue matching `filter`, `size` per page, archived ones too.
async fn sync_issues(api: &ApiKeyClient, filter: Value, size: i64) -> (Vec<Value>, usize) {
    let q = format!("query($after: String, $f: IssueFilter, $n: Int) {{ issues(first: $n, after: $after, filter: $f, includeArchived: true, orderBy: updatedAt) {{ nodes {{ {SYNC_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }}");
    all_pages(api, &q, "issues", json!({"f": filter, "n": size})).await
}

/// An issue's whole history, oldest first, paged.
async fn history(api: &ApiKeyClient, issue: &str) -> Vec<Value> {
    let q = format!("query($id: String!, $after: String) {{ issue(id: $id) {{ history(first: 2, after: $after) {{ nodes {{ {HISTORY_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }} }}");
    let mut out = vec![];
    let mut after = Value::Null;
    loop {
        let d = api.ok(&q, json!({"id": issue, "after": after})).await;
        let conn = &d["issue"]["history"];
        out.extend(conn["nodes"].as_array().cloned().unwrap_or_default());
        if conn["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = conn["pageInfo"]["endCursor"].clone();
    }
    out.reverse();
    out
}

fn ms(v: &Value) -> i64 {
    v.as_str().and_then(tangent_server::time::parse_ts).unwrap_or_else(|| panic!("a timestamp: {v}"))
}

/// Status transitions: `(at, from name, to name, to type, actor id)`, oldest first.
fn transitions(hist: &[Value]) -> Vec<(i64, String, String, String, String)> {
    hist.iter()
        .filter(|n| n["toState"].is_object())
        .map(|n| {
            (
                ms(&n["createdAt"]),
                n["fromState"]["name"].as_str().unwrap_or_default().to_string(),
                n["toState"]["name"].as_str().unwrap().to_string(),
                n["toState"]["type"].as_str().unwrap().to_string(),
                n["actor"]["id"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// Cycle time in days: first move into a started state until the move into a completed one.
fn cycle_time_days(hist: &[Value]) -> Option<f64> {
    let t = transitions(hist);
    let start = t.iter().find(|x| x.3 == "started")?.0;
    let done = t.iter().rev().find(|x| x.3 == "completed")?.0;
    Some((done - start) as f64 / DAY as f64)
}

/// Time spent in each status (days), from the issue's creation to `until`.
fn dwell(created: i64, initial: &str, hist: &[Value], until: i64) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let (mut at, mut state) = (created, initial.to_string());
    for (t, _, to, _, _) in transitions(hist) {
        *out.entry(state.clone()).or_insert(0.0) += (t - at) as f64 / DAY as f64;
        at = t;
        state = to;
    }
    *out.entry(state).or_insert(0.0) += (until - at).max(0) as f64 / DAY as f64;
    out
}

fn names(nodes: &Value) -> Vec<String> {
    nodes.as_array().into_iter().flatten().filter_map(|n| n["name"].as_str().map(str::to_string)).collect()
}

fn idents(nodes: &[Value]) -> Vec<String> {
    sorted(nodes.iter().filter_map(|n| n["identifier"].as_str().map(str::to_string)).collect())
}

/// Identifiers in team, then number order (`TNG-9` before `TNG-10`).
fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort_by_key(|i| {
        let (k, n) = i.split_once('-').unwrap_or((i.as_str(), "0"));
        (k.to_string(), n.parse::<i64>().unwrap_or(0))
    });
    v
}

fn f(v: &Value) -> Vec<f64> {
    v.as_array().unwrap_or_else(|| panic!("an array: {v}")).iter().map(|x| x.as_f64().unwrap()).collect()
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// A read-only token must not write.
async fn assert_read_only(api: &ApiKeyClient, team: &str) {
    let body = api.gql("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": team, "title": "should not exist"}})).await;
    assert!(body["errors"].is_array(), "a read-only grant cannot create issues: {body}");
}

const CYCLE_REPORT: &str = "query($id: String!) { cycle(id: $id) { id number name startsAt endsAt completedAt progress isActive isPast \
    scopeHistory completedScopeHistory inProgressScopeHistory issueCountHistory completedIssueCountHistory \
    uncompletedIssuesUponClose { nodes { identifier title estimate state { name type } } } \
    issues(first: 100, includeArchived: true) { nodes { identifier title estimate addedToCycleAt completedAt canceledAt createdAt state { name type } assignee { name } labels { nodes { name } } } } } }";

/// Cycle 1, the way the desk built it (see `timeline`).
const C1_SCOPE: [f64; 14] = [11.0, 11.0, 11.0, 11.0, 14.0, 13.0, 13.0, 13.0, 13.0, 13.0, 13.0, 13.0, 13.0, 13.0];
const C1_DONE: [f64; 14] = [0.0, 0.0, 0.0, 0.0, 0.0, 3.0, 3.0, 3.0, 3.0, 3.0, 8.0, 8.0, 11.0, 11.0];
const C1_STARTED: [f64; 14] = [0.0, 8.0, 8.0, 8.0, 8.0, 5.0, 5.0, 5.0, 10.0, 10.0, 5.0, 5.0, 2.0, 2.0];
const C1_COUNT: [f64; 14] = [4.0, 4.0, 4.0, 4.0, 5.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0];
const C1_DONE_COUNT: [f64; 14] = [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0];

// ---- cycle reports --------------------------------------------------------------------------

/// Linage: read-only OAuth (issues, cycles, teams, users; no admin needed) syncs completed
/// cycles and each issue's state history, computes cycle time and the bottleneck stage server
/// side, and writes a narrative. It never writes to the tracker.
#[tokio::test]
async fn dir_093_linage_cycle_narrative() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Linage").await.authorize_pkce("read").await;
    assert_read_only(&api, &d.tng).await;
    let teams = api.ok("{ teams { nodes { id key name } } users { nodes { id name } } }", json!({})).await;
    assert!(names(&teams["teams"]["nodes"]).contains(&"Tangent".to_string()));
    // Completed cycles of the picked team.
    let cycles = api
        .ok("query($t: ID) { cycles(filter: { team: { id: { eq: $t } }, isPast: { eq: true } }) { nodes { id number name completedAt } } }", json!({"t": d.tng}))
        .await;
    let done: Vec<&Value> = cycles["cycles"]["nodes"].as_array().unwrap().iter().filter(|c| c["completedAt"].is_string()).collect();
    assert_eq!(done.len(), 1, "only Sprint 11 has completed: {cycles}");
    assert_eq!(done[0]["name"], "Sprint 11");
    let report = api.ok(CYCLE_REPORT, json!({"id": d.c1})).await["cycle"].clone();
    let issues = report["issues"]["nodes"].as_array().unwrap().clone();
    // Cycle time and stage dwell from each completed issue's state history.
    let mut times = BTreeMap::new();
    let mut stages: BTreeMap<String, f64> = BTreeMap::new();
    for i in issues.iter().filter(|i| i["state"]["type"] == "completed") {
        let hist = history(&api, i["identifier"].as_str().unwrap()).await;
        times.insert(i["title"].as_str().unwrap().to_string(), cycle_time_days(&hist).unwrap());
        for (stage, days) in dwell(ms(&i["createdAt"]), "Todo", &hist, ms(&i["completedAt"])) {
            *stages.entry(stage).or_default() += days;
        }
    }
    assert_eq!(times.get("Login redirect loop"), Some(&4.0));
    assert_eq!(times.get("Billing export to CSV"), Some(&9.0));
    assert_eq!(times.get("Rate limit headers missing"), Some(&4.0));
    assert_eq!(times.len(), 3, "C rolled over and is done in the next cycle; D was canceled");
    let average = times.values().sum::<f64>() / times.len() as f64;
    let bottleneck = stages.iter().filter(|(k, _)| k.as_str() != "Done" && k.as_str() != "Todo").max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
    assert_eq!(bottleneck.0, "In Progress");
    assert_eq!(round1(*bottleneck.1), 15.0, "A 2d + B 9d + E 4d");
    assert_eq!(round1(stages["In Review"]), 2.0);
    let scope = f(&report["scopeHistory"]);
    let completed = f(&report["completedScopeHistory"]);
    let narrative = format!(
        "{}: {} of {} points done ({}%), average cycle time {:.1} days; most time was spent in {}.",
        report["name"].as_str().unwrap(),
        completed.last().unwrap(),
        scope.last().unwrap(),
        (completed.last().unwrap() / scope.last().unwrap() * 100.0).round(),
        average,
        bottleneck.0
    );
    assert_eq!(narrative, "Sprint 11: 11 of 13 points done (85%), average cycle time 5.7 days; most time was spent in In Progress.");
}

/// Cycle Report: OAuth, pulls a cycle's numbers into a client-facing report (planned vs
/// added scope, completed and carried-over work, the burndown) and keeps a draft current
/// through webhooks; the client signs off in Cycle Report (SMS), not in the tracker.
#[tokio::test]
async fn dir_098_cycle_report_client_sign_off() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Cycle Report").await.authorize_confidential("read").await;
    let c = api.ok(CYCLE_REPORT, json!({"id": d.c1})).await["cycle"].clone();
    assert_eq!(c["isPast"], true);
    assert!(c["completedAt"].is_string());
    assert_eq!(f(&c["scopeHistory"]), C1_SCOPE.to_vec(), "one value per day of the two-week cycle");
    assert_eq!(f(&c["completedScopeHistory"]), C1_DONE.to_vec());
    assert_eq!(f(&c["inProgressScopeHistory"]), C1_STARTED.to_vec());
    assert_eq!(f(&c["issueCountHistory"]), C1_COUNT.to_vec());
    assert_eq!(f(&c["completedIssueCountHistory"]), C1_DONE_COUNT.to_vec());
    // Carried over: what was unfinished when the cycle closed (C has since moved on).
    let carried = c["uncompletedIssuesUponClose"]["nodes"].as_array().unwrap();
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0]["title"], "Onboarding email series");
    // Planned vs added after the start.
    let start = ms(&c["startsAt"]);
    let issues = c["issues"]["nodes"].as_array().unwrap();
    let added: Vec<&str> = issues.iter().filter(|i| i["addedToCycleAt"].as_str().is_some_and(|a| ms(&json!(a)) > start + DAY)).map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(added, vec!["Rate limit headers missing"], "added on day 4");
    let shipped: Vec<&str> = {
        let mut v: Vec<&str> = issues.iter().filter(|i| i["state"]["type"] == "completed").map(|i| i["title"].as_str().unwrap()).collect();
        v.sort();
        v
    };
    assert_eq!(shipped, vec!["Billing export to CSV", "Login redirect loop", "Rate limit headers missing"]);
    // The running cycle's draft follows changes by webhook.
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue", "Cycle"]).await;
    d.native(&[mm("issues", &d.ids["G"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    let got = rx.verified(&secret, 1).await;
    let ev = got.iter().find(|p| p["type"] == "Issue").unwrap();
    assert_eq!(ev["data"]["cycleId"], json!(d.c2));
    assert_eq!(ev["data"]["state"]["type"], "completed");
    let c2 = api.ok(CYCLE_REPORT, json!({"id": d.c2})).await["cycle"].clone();
    assert_eq!(c2["isActive"], true);
    assert_eq!(*f(&c2["completedScopeHistory"]).last().unwrap(), 6.0, "C 2 + F1 1 (sub-issues follow their parent into the cycle) + G 3, today");
}

/// Screenful: custom charts (a cycle burndown, cumulative flow per status) and recurring
/// reports over the workspace's data, refreshed incrementally by `updatedAt`.
#[tokio::test]
async fn dir_102_screenful_charts_and_scheduled_reports() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Screenful").await.authorize_confidential("read").await;
    let c2 = api.ok(CYCLE_REPORT, json!({"id": d.c2})).await["cycle"].clone();
    let scope = f(&c2["scopeHistory"]);
    let done = f(&c2["completedScopeHistory"]);
    // C (carried over) 2, F 8, G 3, and F's sub-issues F1 and F2 (1 each), which follow it into
    // the cycle; F re-estimated to 5 on day 5.
    assert_eq!(scope, vec![15.0, 15.0, 15.0, 15.0, 15.0, 12.0, 12.0], "re-estimate on day 5 (F 8 → 5)");
    assert_eq!(done, vec![0.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0], "C and F1 done on day 1");
    let burndown: Vec<f64> = scope.iter().zip(&done).map(|(s, d)| s - d).collect();
    assert_eq!(burndown, vec![15.0, 12.0, 12.0, 12.0, 12.0, 9.0, 9.0]);
    // The same numbers as the apps' own cycle graph (`cycle_snapshots`, one row per day the
    // server recorded progress).
    s.store.tick().unwrap();
    let graph: Vec<(String, f64, f64)> = s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT day, scope, completed FROM cycle_snapshots WHERE cycle_id = ?1 ORDER BY day").unwrap();
        st.query_map([&d.c2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
    });
    assert!(graph.len() >= 6, "{graph:?}");
    for (day, gs, gc) in &graph {
        let i = ((ms(&json!(format!("{day}T00:00:00.000Z"))) - (d.t0 + 14 * DAY)) / DAY) as usize;
        assert_eq!((scope[i], done[i]), (*gs, *gc), "day {day}");
    }
    assert_eq!(graph.last().map(|g| (g.1, g.2)), Some((12.0, 3.0)));
    // Cumulative flow for the project: issues per status at the end of each day, from history.
    let (issues, _) = sync_issues(&api, json!({"project": {"id": {"eq": d.project}}}), 3).await;
    assert_eq!(issues.len(), 6);
    let mut end_state: BTreeMap<String, usize> = BTreeMap::new();
    for i in &issues {
        let hist = history(&api, i["id"].as_str().unwrap()).await;
        let cut = d.t0 + 16 * DAY; // end of day 15
        let state = transitions(&hist).iter().filter(|t| t.0 < cut).last().map(|t| t.2.clone()).unwrap_or_else(|| "Todo".into());
        *end_state.entry(state).or_default() += 1;
    }
    assert_eq!(end_state, BTreeMap::from([("Done".into(), 1), ("In Progress".into(), 1), ("Todo".into(), 4)]), "day 15: F1 done, F started");
    // Scheduled refresh: only what changed since the last run.
    let since = tangent_server::time::format_ts(tangent_server::compat::db::now_ms());
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    d.native(&[mm("issues", &d.ids["I"], "update", json!({"estimate": 2}))]);
    let (changed, _) = sync_issues(&api, json!({"updatedAt": {"gt": since}}), 50).await;
    assert_eq!(idents(&changed), vec!["APP-2"]);
}

// ---- hill charts ----------------------------------------------------------------------------

/// Hill Charts by Curious Lab: pick issues, sub-issues, projects or initiatives, narrowed by
/// team and project; "Sync with Linear" re-reads them (no automatic polling); Pro posts the
/// chart back as a project update.
#[tokio::test]
async fn dir_110_curious_lab_hill_charts() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Hill Charts").await.authorize_confidential("read,write").await;
    // Object type: issues of a project in a team.
    let picked = api
        .ok(
            "query($p: ID, $t: ID) { issues(filter: { project: { id: { eq: $p } }, team: { id: { eq: $t } }, parent: { null: true } }) { nodes { id identifier title state { type name } children { nodes { identifier state { type } } } } } }",
            json!({"p": d.project, "t": d.tng}),
        )
        .await["issues"]["nodes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(idents(&picked), vec![d.ident("F"), d.ident("G")]);
    // Object type: sub-issues of one issue.
    let subs = api.ok("query($id: String!) { issue(id: $id) { children { nodes { identifier title state { type } } } } }", json!({"id": d.ids["F"]})).await;
    assert_eq!(idents(subs["issue"]["children"]["nodes"].as_array().unwrap()), vec![d.ident("F1"), d.ident("F2")]);
    // Object type: projects and initiatives, with progress.
    let p = api.ok("{ projects { nodes { id name progress } } initiatives { nodes { name projects { nodes { name progress } } } } }", json!({})).await;
    let project = p["projects"]["nodes"].as_array().unwrap().iter().find(|x| x["name"] == "Search v2").unwrap().clone();
    assert_eq!(round1(project["progress"].as_f64().unwrap() * 6.0), 1.0, "1 of 6 issues done (F1)");
    assert_eq!(p["initiatives"]["nodes"][0]["projects"]["nodes"][0]["name"], "Search v2");
    // The chart's starting positions (0 = start of the uphill, 50 = top, 100 = done).
    let position = |state: &str, done: usize, total: usize| match state {
        "completed" => 100.0,
        "started" if total > 0 => 50.0 + 50.0 * done as f64 / total as f64,
        "started" => 25.0,
        _ => 0.0,
    };
    let dots: Vec<(String, f64)> = picked
        .iter()
        .map(|i| {
            let kids = i["children"]["nodes"].as_array().unwrap();
            let done = kids.iter().filter(|k| k["state"]["type"] == "completed").count();
            (i["title"].as_str().unwrap().to_string(), position(i["state"]["type"].as_str().unwrap(), done, kids.len()))
        })
        .collect();
    assert!(dots.contains(&("Reindex search in batches".into(), 75.0)), "{dots:?}");
    assert!(dots.contains(&("Audit log export".into(), 25.0)), "{dots:?}");
    // Manual sync after a change picks it up.
    d.native(&[mm("issues", &d.ids["F2"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    let again = api.ok("query($id: String!) { issue(id: $id) { children { nodes { state { type } } } } }", json!({"id": d.ids["F"]})).await;
    assert!(again["issue"]["children"]["nodes"].as_array().unwrap().iter().all(|k| k["state"]["type"] == "completed"));
    // Pro: post the chart back as a project update.
    let body = "Hill chart: Reindex search in batches 100 (over the hill), Audit log export 25 (figuring it out).";
    let up = api
        .ok("mutation($i: ProjectUpdateCreateInput!) { projectUpdateCreate(input: $i) { success projectUpdate { id body health user { name } } } }", json!({"i": {"projectId": d.project, "body": body, "health": "onTrack"}}))
        .await;
    assert_eq!(up["projectUpdateCreate"]["projectUpdate"]["body"], body);
    let rows: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM project_updates WHERE project_id = ?1 AND body LIKE 'Hill chart:%'", [&d.project], |r| r.get(0))).unwrap();
    assert_eq!(rows, 1);
    // Input fields Tangent doesn't translate (`isDiffHidden`: Tangent always keeps the
    // diff) are accepted and ignored, as the reporting apps send them.
    let up = api
        .ok("mutation($i: ProjectUpdateCreateInput!) { projectUpdateCreate(input: $i) { success projectUpdate { body } } }", json!({"i": {"projectId": d.project, "body": "Hill chart: week 2", "health": "atRisk", "isDiffHidden": true}}))
        .await;
    assert_eq!(up["projectUpdateCreate"]["projectUpdate"]["body"], "Hill chart: week 2");
}

/// Hill Charts by Routific (Shape Up): a pitch is a project and a slice is an issue with a
/// label; OAuth, pick the project and the label; slices in progress appear on the hill, with
/// their assignee and sub-issue progress.
#[tokio::test]
async fn dir_114_routific_shape_up_hill_chart() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Routific Hill Charts").await.authorize_pkce("read").await;
    let projects = api.ok("{ projects { nodes { id name } } issueLabels { nodes { id name team { key } } } }", json!({})).await;
    assert!(names(&projects["projects"]["nodes"]).contains(&"Search v2".to_string()));
    assert!(names(&projects["issueLabels"]["nodes"]).contains(&"Slice".to_string()));
    let slices = api
        .ok(
            "query($p: ID) { issues(filter: { project: { id: { eq: $p } }, labels: { some: { name: { eq: \"Slice\" } } } }) { nodes { identifier title state { type name } assignee { name } children { nodes { state { type } } } } } }",
            json!({"p": d.project}),
        )
        .await["issues"]["nodes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(idents(&slices), sorted(vec![d.ident("H"), d.ident("F"), d.ident("G")]), "slices in both teams");
    let on_hill: BTreeMap<String, (String, String)> = slices
        .iter()
        .filter(|i| i["state"]["type"] == "started")
        .map(|i| {
            let kids = i["children"]["nodes"].as_array().unwrap();
            let done = kids.iter().filter(|k| k["state"]["type"] == "completed").count();
            (i["title"].as_str().unwrap().to_string(), (i["assignee"]["name"].as_str().unwrap().to_string(), format!("{done}/{}", kids.len())))
        })
        .collect();
    assert_eq!(on_hill.len(), 3, "F, G (In Review) and H are in progress: {on_hill:?}");
    assert_eq!(on_hill["Reindex search in batches"], ("Ada Admin".to_string(), "1/2".to_string()));
    assert_eq!(on_hill["Search results UI"].0, "Sam Lee");
}

// ---- planning --------------------------------------------------------------------------------

/// Plandeck: a personal API key; import a project with teams as lanes, cycles on the sprint
/// grid and points as days; compute the cross-team critical path from blocking relations.
/// Read-only: status changes arrive by webhook (signed with the secret Plandeck shows) and
/// become proposals in its review queue.
#[tokio::test]
async fn dir_279_plandeck_critical_path() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.api_key();
    let q = "query($p: String!) { project(id: $p) { name teams { nodes { key } } issues(first: 100) { nodes { id identifier title estimate state { type } team { key } cycle { startsAt endsAt } \
             relations { nodes { type relatedIssue { id } } } } } } }";
    let p = api.ok(q, json!({"p": d.project})).await["project"].clone();
    let mut lanes: Vec<String> = p["teams"]["nodes"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap().to_string()).collect();
    lanes.sort();
    assert_eq!(lanes, vec!["APP", "TNG"]);
    let issues = p["issues"]["nodes"].as_array().unwrap().clone();
    let on_grid = issues.iter().filter(|i| i["cycle"].is_object()).count();
    assert_eq!(on_grid, 4, "F, G and F's two sub-issues are in Sprint 12");
    // Longest chain of open work through `blocks`, 0.5 days per point.
    let critical = |issues: &[Value]| -> (Vec<String>, f64) {
        let open: HashMap<String, &Value> = issues.iter().filter(|i| !matches!(i["state"]["type"].as_str(), Some("completed" | "canceled"))).map(|i| (i["id"].as_str().unwrap().to_string(), i)).collect();
        let next: HashMap<String, Vec<String>> = open
            .iter()
            .map(|(id, i)| {
                let to = i["relations"]["nodes"].as_array().unwrap().iter().filter(|r| r["type"] == "blocks").filter_map(|r| r["relatedIssue"]["id"].as_str().map(str::to_string)).filter(|t| open.contains_key(t)).collect();
                (id.clone(), to)
            })
            .collect();
        fn longest(id: &str, open: &HashMap<String, &Value>, next: &HashMap<String, Vec<String>>) -> (Vec<String>, f64) {
            let me = open[id]["estimate"].as_f64().unwrap_or(0.0) * 0.5;
            let best = next[id].iter().map(|n| longest(n, open, next)).max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap_or_default();
            let mut path = vec![open[id]["identifier"].as_str().unwrap().to_string()];
            path.extend(best.0);
            (path, me + best.1)
        }
        open.keys().map(|id| longest(id, &open, &next)).max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).unwrap()
    };
    let (path, days) = critical(&issues);
    assert_eq!(path, vec![d.ident("F"), d.ident("H"), d.ident("I")], "TNG's indexer, then APP's UI, then APP's help page");
    assert_eq!(days, 4.5, "5 + 3 + 1 points");
    let waits: Vec<(String, String)> = path.windows(2).filter(|w| w[0][..3] != w[1][..3]).map(|w| (w[0].clone(), w[1].clone())).collect();
    assert_eq!(waits, vec![(d.ident("F"), d.ident("H"))], "where APP waits on TNG");
    // Webhook with Plandeck's own signing secret; a status change becomes a proposal.
    let rx = WebhookReceiver::start().await;
    let secret = "plandeck-signing-secret-7f3a";
    let made = api
        .ok("mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { success webhook { id } } }", json!({"i": {"url": rx.url, "resourceTypes": ["Issue"], "allPublicTeams": true, "secret": secret, "label": "Plandeck"}}))
        .await;
    assert_eq!(made["webhookCreate"]["success"], true);
    d.native(&[mm("issues", &d.ids["F"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    let got = rx.verified(secret, 1).await;
    let proposal = got.iter().find(|p| p["data"]["id"] == json!(d.ids["F"])).unwrap();
    assert_eq!(proposal["updatedFrom"]["stateId"], json!(d.st(&d.tng, "In Progress")));
    // Recomputed after the proposal is accepted: F is done, so its block no longer counts.
    let p = api.ok(q, json!({"p": d.project})).await["project"].clone();
    let (path, days) = critical(p["issues"]["nodes"].as_array().unwrap());
    assert_eq!(path, vec![d.ident("H"), d.ident("I")]);
    assert_eq!(days, 2.0);
}

/// Float: subscribes to a team's cycle calendar (the address the cycle settings show) and
/// shows each cycle's start and end and the cooldowns between them at the top of its schedule;
/// it re-syncs weekly or on demand. Capacity itself is Float's.
#[tokio::test]
async fn dir_278_float_cycle_capacity() {
    let d = Desk::new().await;
    let s = d.s();
    let res = s.http.get(format!("{}/api/teams/{}/calendar", s.base, d.app)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let feed = body_json(res).await;
    let url = feed["url"].as_str().unwrap().to_string();
    let fetch = || async { s.http.get(&url).send().await.unwrap().text().await.unwrap() };
    let ics = fetch().await;
    let events: Vec<(String, String, String)> = ics
        .split("BEGIN:VEVENT")
        .skip(1)
        .map(|e| {
            let get = |k: &str| e.lines().find_map(|l| l.strip_prefix(k)).unwrap_or_default().trim().to_string();
            (get("SUMMARY:"), get("DTSTART;VALUE=DATE:"), get("DTEND;VALUE=DATE:"))
        })
        .collect();
    let compact = |ms: i64| tangent_server::time::format_ts(ms)[..10].replace('-', "");
    assert_eq!(events[0], ("APP Cycle 1".into(), compact(d.t0), compact(d.t0 + 7 * DAY)));
    assert_eq!(events[1], ("APP Cooldown".into(), compact(d.t0 + 7 * DAY), compact(d.t0 + 14 * DAY)), "a week of cooldown");
    assert_eq!(events[2], ("APP Cycle 2".into(), compact(d.t0 + 14 * DAY), compact(d.t0 + 21 * DAY)));
    assert!(ics.contains("CATEGORIES:Cooldown"));
    // TNG runs back to back: no cooldown in its feed.
    let tng = body_json(s.http.get(format!("{}/api/teams/{}/calendar", s.base, d.tng)).bearer_auth(&s.token).send().await.unwrap()).await;
    let tng_ics = s.http.get(tng["url"].as_str().unwrap()).send().await.unwrap().text().await.unwrap();
    assert!(!tng_ics.contains("Cooldown"));
    // Manual re-sync after the team renames its running cycle.
    let running: String = s.store.with_conn(|c| c.query_row("SELECT id FROM cycles WHERE team_id = ?1 AND number = 2", [&d.app], |r| r.get(0))).unwrap();
    d.native(&[mm("cycles", &running, "update", json!({"name": "Search push"}))]);
    assert!(fetch().await.contains("SUMMARY:APP Search push"));
}

/// Korl: authenticate, pick projects or issues, map tracker fields (priority, status) onto
/// roadmap attributes, export a presentation; the sync runs both ways.
#[tokio::test]
async fn dir_270_korl_product_presentation() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Korl").await.authorize_confidential("read,write").await;
    let p = api
        .ok("query($p: String!) { project(id: $p) { id name description priority priorityLabel status { name type } targetDate progress lead { name } issues { nodes { title state { name } } } } }", json!({"p": d.project}))
        .await["project"]
        .clone();
    let stage = match p["status"]["type"].as_str().unwrap() {
        "started" => "Building",
        "completed" => "Launched",
        _ => "Planned",
    };
    let slide = format!("{} · {} · {} · lead {} · {} of {} done", p["name"].as_str().unwrap(), p["priorityLabel"].as_str().unwrap(), stage, p["lead"]["name"].as_str().unwrap(), 1, p["issues"]["nodes"].as_array().unwrap().len());
    assert_eq!(slide, "Search v2 · High · Building · lead Ada Admin · 1 of 6 done");
    // Korl writes a priority change back…
    let up = api.ok("mutation($id: String!) { projectUpdate(id: $id, input: { priority: 1 }) { success project { priority priorityLabel } } }", json!({"id": d.project})).await;
    assert_eq!(up["projectUpdate"]["project"]["priorityLabel"], "Urgent");
    let row: i64 = s.store.with_conn(|c| c.query_row("SELECT priority FROM projects WHERE id = ?1", [&d.project], |r| r.get(0))).unwrap();
    assert_eq!(row, 1);
    // …and reads the tracker's changes on its next sync.
    let since = tangent_server::time::format_ts(tangent_server::compat::db::now_ms());
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    d.native(&[mm("projects", &d.project, "update", json!({"status": "completed"}))]);
    let changed = api.ok("query($t: DateTimeOrDuration) { projects(filter: { updatedAt: { gt: $t } }) { nodes { name status { type } } } }", json!({"t": since})).await;
    assert_eq!(changed["projects"]["nodes"][0]["status"]["type"], "completed");
}

// ---- standups and check-ins -------------------------------------------------------------------

/// What a person did in a window: status moves they made (from history) and comments they
/// wrote, on issues updated in that window.
async fn activity(api: &ApiKeyClient, user: &str, from: i64, to: i64) -> Vec<String> {
    let since = tangent_server::time::format_ts(from);
    let (issues, _) = sync_issues(api, json!({"updatedAt": {"gte": since}}), 4).await;
    let mut out = vec![];
    for i in &issues {
        for n in history(api, i["id"].as_str().unwrap()).await {
            let at = ms(&n["createdAt"]);
            if n["actor"]["id"] != json!(user) || at < from || at >= to {
                continue;
            }
            if n["toState"].is_object() {
                out.push(format!("{} {} → {}", i["identifier"].as_str().unwrap(), n["fromState"]["name"].as_str().unwrap_or("?"), n["toState"]["name"].as_str().unwrap()));
            }
            if n["toEstimate"].is_number() {
                out.push(format!("{} estimate {} → {}", i["identifier"].as_str().unwrap(), n["fromEstimate"], n["toEstimate"]));
            }
        }
    }
    let comments = api
        .ok("query($u: ID, $t: DateTimeOrDuration) { comments(filter: { user: { id: { eq: $u } }, createdAt: { gte: $t } }) { nodes { body createdAt issue { identifier } } } }", json!({"u": user, "t": since}))
        .await;
    for c in comments["comments"]["nodes"].as_array().unwrap() {
        let at = ms(&c["createdAt"]);
        if at < to {
            out.push(format!("{} commented: {}", c["issue"]["identifier"].as_str().unwrap(), c["body"].as_str().unwrap()));
        }
    }
    out.sort();
    out
}

/// DailyBot: async standups; OAuth; each answer's issue references (`TNG-7`) become issue
/// cards, and "yesterday" is pre-filled from the person's tracker activity.
#[tokio::test]
async fn dir_262_dailybot_standup_references() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("DailyBot").await.authorize_pkce("read").await;
    let users = api.ok("{ users { nodes { id name email } } }", json!({})).await;
    let sam = users["users"]["nodes"].as_array().unwrap().iter().find(|u| u["email"] == "sam@example.com").unwrap()["id"].as_str().unwrap().to_string();
    let yesterday = activity(&api, &sam, d.t0 + 19 * DAY, d.t0 + 20 * DAY).await;
    assert_eq!(yesterday, vec![format!("{} commented: Batch size tuned to 500.", d.ident("F")), format!("{} In Progress → In Review", d.ident("G"))]);
    // References in the answer become cards.
    let answer = format!("Today: wrap up {} and help on {}.", d.ident("G"), d.ident("H"));
    let mut cards = vec![];
    for word in answer.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if word.contains('-') && word.split('-').nth(1).is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty()) {
            let i = api.ok("query($id: String!) { issue(id: $id) { identifier title url state { name } assignee { name } } }", json!({"id": word})).await["issue"].clone();
            cards.push(format!("{} {} [{}] {}", i["identifier"].as_str().unwrap(), i["title"].as_str().unwrap(), i["state"]["name"].as_str().unwrap(), i["assignee"]["name"].as_str().unwrap()));
            assert!(i["url"].as_str().unwrap().ends_with(word));
        }
    }
    assert_eq!(cards, vec![format!("{} Audit log export [In Review] Sam Lee", d.ident("G")), format!("{} Search results UI [In Progress] Sam Lee", d.ident("H"))]);
}

/// Steady: a webhook (set up in the tracker's API settings with Steady's URL) feeds every
/// teammate's issue updates into their async check-in and activity stream.
#[tokio::test]
async fn dir_151_steady_checkin_activity() {
    let d = Desk::new().await;
    let s = d.s();
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue", "Comment"]).await;
    d.sam_writes(&[mm("issues", &d.ids["G"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    d.native(&[mm("comments", "cmt-new", "create", json!({"issue_id": d.ids["F"], "body": "Shipping the indexer today."}))]);
    let got = rx.verified(&secret, 2).await;
    let mut lines: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in &got {
        let who = p["actor"]["name"].as_str().unwrap().to_string();
        let line = match p["type"].as_str().unwrap() {
            "Issue" if p["updatedFrom"]["stateId"].is_string() => format!("moved {} {} to {}", p["data"]["identifier"].as_str().unwrap(), p["data"]["title"].as_str().unwrap(), p["data"]["state"]["name"].as_str().unwrap()),
            "Comment" => format!("commented on {}: {}", p["data"]["issue"]["identifier"].as_str().unwrap(), p["data"]["body"].as_str().unwrap()),
            _ => continue,
        };
        lines.entry(who).or_default().push(line);
    }
    assert_eq!(lines["Sam Lee"], vec![format!("moved {} Audit log export to Done", d.ident("G"))]);
    assert_eq!(lines["Ada Admin"], vec![format!("commented on {}: Shipping the indexer today.", d.ident("F"))]);
}

/// Range: OAuth; a check-in includes the person's issues (in progress, recently done); an
/// issue attached to a check-in is marked done there when it closes (webhook).
#[tokio::test]
async fn dir_225_range_checkin_issues() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Range").await.authorize_pkce("read").await;
    let since = tangent_server::time::format_ts(d.t0 + 13 * DAY);
    let mine = api
        .ok(
            "query($t: DateTimeOrDuration) { viewer { assignedIssues(filter: { or: [ { state: { type: { eq: \"started\" } } }, { completedAt: { gte: $t } } ] }) { nodes { id identifier title state { type } completedAt } } } }",
            json!({"t": since}),
        )
        .await;
    let nodes = mine["viewer"]["assignedIssues"]["nodes"].as_array().unwrap().clone();
    let mut suggested: Vec<String> = nodes.iter().map(|n| format!("{} {}", n["title"].as_str().unwrap(), if n["state"]["type"] == "completed" { "✓" } else { "…" })).collect();
    suggested.sort();
    assert_eq!(suggested, vec!["Backfill job …", "Batch writer ✓", "Prototype R&D credit tooling ✓", "Reindex search in batches …", "Renew office lease …"]);
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue"]).await;
    d.native(&[mm("issues", &d.ids["F2"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    let got = rx.verified(&secret, 1).await;
    let done = got.iter().find(|p| p["data"]["id"] == json!(d.ids["F2"])).unwrap();
    assert!(done["data"]["completedAt"].is_string(), "the attached item is checked off");
}

/// One Horizon: OAuth; pulls tracker activity into daily recaps per person, team insights
/// (work finished this cycle by person) and the standup.
#[tokio::test]
async fn dir_107_one_horizon_daily_recap() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("One Horizon").await.authorize_confidential("read").await;
    let ada = activity(&api, &s.admin, d.t0 + 19 * DAY, d.t0 + 20 * DAY).await;
    assert_eq!(ada, vec![format!("{} Todo → In Progress", d.ident("F2")), format!("{} estimate 8 → 5", d.ident("F"))].into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>());
    let team = api
        .ok("query($c: ID) { issues(filter: { cycle: { id: { eq: $c } }, state: { type: { eq: \"completed\" } } }) { nodes { identifier assignee { name } estimate } } }", json!({"c": d.c1}))
        .await;
    let mut per: BTreeMap<String, f64> = BTreeMap::new();
    for i in team["issues"]["nodes"].as_array().unwrap() {
        *per.entry(i["assignee"]["name"].as_str().unwrap().to_string()).or_default() += i["estimate"].as_f64().unwrap();
    }
    assert_eq!(per, BTreeMap::from([("Ada Admin".to_string(), 6.0), ("Sam Lee".to_string(), 5.0)]));
}

/// Eodly: read-only OAuth; backfills about ten days of issues, matches teammates to tracker
/// users, and checks each daily claim against status changes; follows updates by webhook.
#[tokio::test]
async fn dir_328_eodly_checks_daily_updates() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Eodly").await.authorize_pkce("read").await;
    assert_read_only(&api, &d.tng).await;
    // Eodly backfills "the last ten days". Anchor the cut-off to the desk's own clock (Billing
    // export was last touched at t0 + 10 days + 2 h), not to the wall clock, which made this
    // fail in the first two hours after UTC midnight.
    let ten_days = tangent_server::time::format_ts(d.t0 + 10 * DAY + 3 * H);
    let (backfill, pages) = sync_issues(&api, json!({"updatedAt": {"gte": ten_days}}), 3).await;
    assert!(pages >= 3, "paged three at a time");
    let got: HashSet<String> = backfill.iter().map(|i| i["title"].as_str().unwrap().to_string()).collect();
    assert!(got.contains("Reindex search in batches") && got.contains("Onboarding email series"));
    assert!(!got.contains("Billing export to CSV"), "last touched 10 days ago");
    let users = api.ok("{ users { nodes { id email } } }", json!({})).await;
    let by_email: HashMap<String, String> = users["users"]["nodes"].as_array().unwrap().iter().map(|u| (u["email"].as_str().unwrap().to_string(), u["id"].as_str().unwrap().to_string())).collect();
    // Check-ins: Sam says G is done (it is in review: fine); Ada has said F is "nearly done"
    // for three days running (no status change since day 15: flagged).
    let claims = [("sam@example.com", d.ident("G"), "done", 19), ("ada@example.com", d.ident("F"), "nearly done", 17), ("ada@example.com", d.ident("F"), "nearly done", 18), ("ada@example.com", d.ident("F"), "nearly done", 19)];
    let mut flags = BTreeMap::new();
    for (email, ident, claim, day) in claims {
        let i = api.ok("query($id: String!) { issue(id: $id) { id assignee { id } state { name type } } }", json!({"id": ident})).await["issue"].clone();
        assert_eq!(i["assignee"]["id"], json!(by_email[email]));
        let hist = history(&api, i["id"].as_str().unwrap()).await;
        let last_move = transitions(&hist).last().map(|t| t.0).unwrap();
        let fine = match claim {
            "done" => i["state"]["type"] == "completed" || i["state"]["name"] == "In Review",
            _ => d.t0 + day * DAY - last_move < 2 * DAY,
        };
        if !fine {
            *flags.entry(ident.clone()).or_insert(0) += 1;
        }
    }
    assert_eq!(flags, BTreeMap::from([(d.ident("F"), 2)]), "days 18 and 19: still In Progress since day 15");
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue"]).await;
    d.native(&[mm("issues", &d.ids["F"], "update", json!({"state_id": d.st(&d.tng, "In Review")}))]);
    let ev = rx.verified(&secret, 1).await;
    assert_eq!(ev[0]["data"]["state"]["name"], "In Review", "tonight's report sees the move");
}

// ---- R&D evidence ----------------------------------------------------------------------------

/// Rand: read-only OAuth (teams picked or all); imports the claim year a month at a time, then
/// a daily sync and webhooks. Reads title, description, state, labels, estimate, project,
/// assignee and dates, plus comments, sub-issues, related issues and attachment links. Skips
/// unstarted, canceled and duplicate work and business-team issues unless they mention R&D;
/// started→completed dates become days of work; issues behind one PR count once.
#[tokio::test]
async fn dir_373_rand_rd_evidence() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Rand").await.authorize_confidential("read").await;
    assert_read_only(&api, &d.tng).await;
    let fields = "id identifier title description estimate startedAt completedAt createdAt state { type name } team { key name } labels { nodes { name } } project { name } assignee { name } \
                  comments { nodes { body } } children { nodes { identifier } } relations { nodes { type relatedIssue { identifier } } } inverseRelations { nodes { type issue { identifier } } } attachments { nodes { url } }";
    let q = format!("query($after: String, $f: IssueFilter) {{ issues(first: 4, after: $after, filter: $f, includeArchived: true) {{ nodes {{ {fields} }} pageInfo {{ hasNextPage endCursor }} }} }}");
    // A month at a time over the claim period.
    let mut all = vec![];
    let mut month_start = d.t0 - 31 * DAY;
    let end = tangent_server::compat::db::now_ms() + DAY;
    while month_start < end {
        let (from, to) = (tangent_server::time::format_ts(month_start), tangent_server::time::format_ts(month_start + 30 * DAY));
        let (got, _) = all_pages(&api, &q, "issues", json!({"f": {"createdAt": {"gte": from, "lt": to}}})).await;
        all.extend(got);
        month_start += 30 * DAY;
    }
    assert_eq!(all.len(), 14, "every issue once across the months");
    let business = ["OPS"];
    let kept: Vec<&Value> = all
        .iter()
        .filter(|i| !matches!(i["state"]["type"].as_str(), Some("triage" | "backlog" | "unstarted" | "canceled")))
        .filter(|i| !business.contains(&i["team"]["key"].as_str().unwrap()) || format!("{} {}", i["title"], i["description"]).contains("R&D"))
        .collect();
    let mut titles: Vec<&str> = kept.iter().map(|i| i["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(
        titles,
        vec!["Audit log export", "Batch writer", "Billing export to CSV", "Login redirect loop", "Onboarding email series", "Prototype R&D credit tooling", "Rate limit headers missing", "Reindex search in batches", "Search results UI", "Backfill job"]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>(),
        "no Todo, canceled (Flaky CI job), duplicate (Login loops again) or plain business work (lease)"
    );
    let login = kept.iter().find(|i| i["title"] == "Login redirect loop").unwrap();
    assert_eq!(login["comments"]["nodes"][0]["body"], "Verified the fix on staging.");
    assert_eq!(login["inverseRelations"]["nodes"][0]["type"], "duplicate", "the duplicate points at it");
    let reindex = kept.iter().find(|i| i["title"] == "Reindex search in batches").unwrap();
    assert_eq!(reindex["children"]["nodes"].as_array().unwrap().len(), 2);
    // Days of work, with issues behind one PR counted once.
    let now = tangent_server::compat::db::now_ms();
    let mut by_work: BTreeMap<String, f64> = BTreeMap::new();
    for i in &kept {
        let Some(start) = i["startedAt"].as_str() else { continue };
        let stop = i["completedAt"].as_str().map(|c| ms(&json!(c))).unwrap_or(now);
        let days = ((stop - ms(&json!(start))) as f64 / DAY as f64).ceil();
        let key = i["attachments"]["nodes"].as_array().unwrap().iter().find_map(|a| a["url"].as_str().filter(|u| u.contains("/pull/")).map(str::to_string)).unwrap_or_else(|| i["identifier"].as_str().unwrap().to_string());
        let e = by_work.entry(key).or_default();
        *e = e.max(days);
    }
    assert!(by_work.contains_key("https://github.com/acme/app/pull/42"));
    assert_eq!(by_work.len(), 9, "A, B, C, E, G, F2, H, L and PR 42 (F; F1 went straight to Done and shares the PR)");
    assert_eq!(by_work[&d.ident("A")], 4.0);
    // Daily sync + webhook.
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue"]).await;
    d.native(&[mm("issues", &d.ids["I"], "update", json!({"state_id": d.st(&d.app, "In Progress")}))]);
    let ev = rx.verified(&secret, 1).await;
    assert!(ev[0]["data"]["startedAt"].is_string(), "the help page now counts from today");
}

// ---- engineering analytics -------------------------------------------------------------------

/// A full sync the way warehouse-style analytics tools do it: every team, user, label, state,
/// cycle and project, and every issue (archived too) paged, each with its history.
struct Synced {
    issues: Vec<Value>,
    histories: HashMap<String, Vec<Value>>,
    pages: usize,
}

async fn full_sync(api: &ApiKeyClient) -> Synced {
    let meta = api
        .ok("{ teams { nodes { id key } } users { nodes { id } } issueLabels { nodes { id name } } workflowStates { nodes { id name type } } cycles { nodes { id number team { key } } } projects { nodes { id name } } }", json!({}))
        .await;
    for k in ["teams", "users", "issueLabels", "workflowStates", "cycles", "projects"] {
        assert!(!meta[k]["nodes"].as_array().unwrap().is_empty(), "{k} synced");
    }
    let (issues, pages) = sync_issues(api, json!({}), 5).await;
    let mut histories = HashMap::new();
    for i in &issues {
        histories.insert(i["identifier"].as_str().unwrap().to_string(), history(api, i["id"].as_str().unwrap()).await);
    }
    Synced { issues, histories, pages }
}

/// Span: engineering impact from tracker work: a full sync, then where effort went (completed
/// points per project and per work type) and how long work took.
#[tokio::test]
async fn dir_090_span_engineering_impact() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Span").await.authorize_confidential("read").await;
    let sync = full_sync(&api).await;
    assert_eq!(sync.issues.len(), 14);
    assert!(sync.pages >= 3);
    let mut by_type: BTreeMap<String, f64> = BTreeMap::new();
    for i in sync.issues.iter().filter(|i| i["state"]["type"] == "completed") {
        let kind = names(&i["labels"]["nodes"]).into_iter().find(|n| n != "Slice").unwrap_or_else(|| "Other".into());
        *by_type.entry(kind).or_default() += i["estimate"].as_f64().unwrap_or(0.0);
    }
    assert_eq!(by_type, BTreeMap::from([("Bug".into(), 6.0), ("Feature".into(), 7.0), ("Other".into(), 1.0)]), "A+E bugs, B+C features, F1 sub-issue");
    let times: Vec<f64> = sync.histories.values().filter_map(|h| cycle_time_days(h)).collect();
    assert_eq!(times.len(), 5, "A, B, C, E, L (F1 never started)");
    // Incremental sync from the newest `updatedAt` seen.
    let newest = sync.issues.iter().map(|i| i["updatedAt"].as_str().unwrap().to_string()).max().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    d.native(&[mm("issues", &d.ids["H"], "update", json!({"priority": 1}))]);
    let (delta, _) = sync_issues(&api, json!({"updatedAt": {"gt": newest}}), 5).await;
    assert_eq!(idents(&delta), vec![d.ident("H")]);
}

/// Jellyfish: a management dashboard with productivity (work finished per person) and AI
/// signals (work delegated to coding agents, and how it moves).
#[tokio::test]
async fn dir_091_jellyfish_productivity_and_ai() {
    let d = Desk::with_agent().await;
    let s = d.s();
    let api = s.oauth_app("Jellyfish").await.authorize_confidential("read").await;
    let sync = full_sync(&api).await;
    let mut finished: BTreeMap<String, usize> = BTreeMap::new();
    for i in sync.issues.iter().filter(|i| i["state"]["type"] == "completed") {
        *finished.entry(i["assignee"]["name"].as_str().unwrap().to_string()).or_default() += 1;
    }
    assert_eq!(finished, BTreeMap::from([("Ada Admin".into(), 4), ("Sam Lee".into(), 2)]));
    let agent = d.coder.as_ref().unwrap();
    let delegated: Vec<&Value> = sync.issues.iter().filter(|i| i["delegate"]["id"] == json!(agent.user_id)).collect();
    assert_eq!(delegated.len(), 1);
    assert_eq!(delegated[0]["delegate"]["name"], "Coder");
    let open = sync.issues.iter().filter(|i| i["state"]["type"] == "started").count();
    assert_eq!(format!("{}/{} in-progress issues delegated to an agent", delegated.len(), open), "1/5 in-progress issues delegated to an agent");
    let hist = &sync.histories[&d.ident("G")];
    let handed = hist.iter().find(|n| n["toDelegate"]["id"] == json!(agent.user_id)).unwrap();
    assert_eq!(ms(&handed["createdAt"]), d.t0 + 18 * DAY + 2 * H, "when it was handed to the agent");
    let moved = transitions(hist).into_iter().find(|t| t.2 == "In Review").unwrap();
    assert_eq!((moved.0 - ms(&handed["createdAt"])) as f64 / H as f64, 26.0, "delegated to review in 26 hours");
}

/// minware: AI-assisted development efficiency from tracker and code data: time from start to
/// the first linked PR and to done, split by whether an agent worked the issue.
#[tokio::test]
async fn dir_092_minware_ai_efficiency() {
    let d = Desk::with_agent().await;
    let s = d.s();
    let api = s.oauth_app("minware").await.authorize_confidential("read").await;
    let q = format!("query($after: String) {{ issues(first: 5, after: $after) {{ nodes {{ {SYNC_FIELDS} attachments {{ nodes {{ url createdAt }} }} }} pageInfo {{ hasNextPage endCursor }} }} }}");
    let (issues, _) = all_pages(&api, &q, "issues", json!({})).await;
    let f_issue = issues.iter().find(|i| i["title"] == "Reindex search in batches").unwrap();
    let pr = &f_issue["attachments"]["nodes"][0];
    assert_eq!(pr["url"], "https://github.com/acme/app/pull/42");
    let to_pr = (ms(&pr["createdAt"]) - ms(&f_issue["startedAt"])) as f64 / DAY as f64;
    assert_eq!(round1(to_pr), 2.0, "started day 15, PR linked day 17");
    let agent = &d.coder.as_ref().unwrap().user_id;
    let (ai, human): (Vec<&Value>, Vec<&Value>) = issues.iter().filter(|i| i["startedAt"].is_string()).partition(|i| i["delegate"]["id"] == json!(agent));
    assert_eq!(ai.len(), 1);
    assert_eq!(human.len(), 9, "F1 went from Todo straight to Done, so it never started");
    let g_hist = history(&api, ai[0]["id"].as_str().unwrap()).await;
    assert!(g_hist.iter().any(|n| n["toDelegate"]["name"] == "Coder"));
}

/// Basedash: syncs the tracker's tables, then answers questions and draws charts over them
/// ("bugs finished per cycle", "points done per cycle").
#[tokio::test]
async fn dir_094_basedash_questions_and_charts() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Basedash").await.authorize_confidential("read").await;
    let sync = full_sync(&api).await;
    let mut bugs_per_cycle: BTreeMap<i64, usize> = BTreeMap::new();
    let mut points_per_cycle: BTreeMap<i64, f64> = BTreeMap::new();
    for i in sync.issues.iter().filter(|i| i["state"]["type"] == "completed" && i["team"]["key"] == "TNG") {
        let Some(n) = i["cycle"]["number"].as_f64() else { continue };
        if names(&i["labels"]["nodes"]).contains(&"Bug".to_string()) {
            *bugs_per_cycle.entry(n as i64).or_default() += 1;
        }
        *points_per_cycle.entry(n as i64).or_default() += i["estimate"].as_f64().unwrap_or(0.0);
    }
    assert_eq!(bugs_per_cycle, BTreeMap::from([(1, 2)]));
    assert_eq!(points_per_cycle, BTreeMap::from([(1, 11.0), (2, 3.0)]), "C finished in Cycle 2 after rolling over; F1 too");
    // The same answer straight from a filter.
    let direct = api
        .ok("query($c: ID) { issues(filter: { cycle: { id: { eq: $c } }, labels: { name: { eq: \"Bug\" } }, completedAt: { null: false } }) { nodes { identifier } } }", json!({"c": d.c1}))
        .await;
    assert_eq!(direct["issues"]["nodes"].as_array().unwrap().len(), 2);
}

/// Teamplify: collaboration and productivity: who comments on whose work, who reviews, and
/// how much each person finished.
#[tokio::test]
async fn dir_097_teamplify_collaboration() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Teamplify").await.authorize_pkce("read").await;
    let (comments, _) = all_pages(&api, "query($after: String) { comments(first: 1, after: $after) { nodes { user { name } issue { assignee { name } identifier } } pageInfo { hasNextPage endCursor } } }", "comments", json!({})).await;
    let mut edges: BTreeMap<(String, String), usize> = BTreeMap::new();
    for c in &comments {
        let (from, to) = (c["user"]["name"].as_str().unwrap().to_string(), c["issue"]["assignee"]["name"].as_str().unwrap().to_string());
        if from != to {
            *edges.entry((from, to)).or_default() += 1;
        }
    }
    assert_eq!(edges, BTreeMap::from([(("Sam Lee".into(), "Ada Admin".into()), 2)]), "Sam commented on A and F");
    let sync = full_sync(&api).await;
    let reviews: Vec<String> = sync.histories.iter().filter(|(_, h)| transitions(h).iter().any(|t| t.2 == "In Review")).map(|(k, _)| k.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    assert_eq!(reviews, vec![d.ident("A"), d.ident("G")]);
}

/// Weave: ties issues to code output: the PR links on each issue (and the issue a PR names),
/// plus estimate and who worked it; review quality and AI cost come from the code host and AI
/// tools it also connects.
#[tokio::test]
async fn dir_101_weave_issues_to_code() {
    let d = Desk::with_agent().await;
    let s = d.s();
    let api = s.oauth_app("Weave").await.authorize_confidential("read").await;
    let found = api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { identifier estimate assignee { name } delegate { name } branchName } } } }", json!({"u": "https://github.com/acme/app/pull/42"})).await;
    let linked = found["attachmentsForURL"]["nodes"].as_array().unwrap();
    let mut issues: Vec<String> = linked.iter().map(|n| n["issue"]["identifier"].as_str().unwrap().to_string()).collect();
    issues.sort();
    assert_eq!(issues, vec![d.ident("F"), d.ident("F1")], "one PR, two issues");
    let f_issue = linked.iter().find(|n| n["issue"]["identifier"] == json!(d.ident("F"))).unwrap();
    assert_eq!(f_issue["issue"]["estimate"], 5.0);
    assert!(f_issue["issue"]["branchName"].as_str().unwrap().starts_with(&d.ident("F").to_lowercase()), "a PR from that branch names the issue");
    let by_branch = api.ok("query($b: String!) { issueVcsBranchSearch(branchName: $b) { identifier delegate { name } } }", json!({"b": format!("coder/{}-audit-log", d.ident("G").to_lowercase())})).await;
    assert_eq!(by_branch["issueVcsBranchSearch"]["delegate"]["name"], "Coder", "an agent's PR maps to agent-worked issue");
}

/// Multitudes: the mix of work types each team finished in a period (bugs, features, chores).
#[tokio::test]
async fn dir_104_multitudes_work_types() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Multitudes").await.authorize_pkce("read").await;
    let (from, to) = (tangent_server::time::format_ts(d.t0), tangent_server::time::format_ts(d.t0 + 14 * DAY));
    let (done, _) = sync_issues(&api, json!({"completedAt": {"gte": from, "lt": to}}), 2).await;
    let mut mix: BTreeMap<(String, String), usize> = BTreeMap::new();
    for i in &done {
        for l in names(&i["labels"]["nodes"]) {
            *mix.entry((i["team"]["key"].as_str().unwrap().to_string(), l)).or_default() += 1;
        }
    }
    assert_eq!(mix, BTreeMap::from([(("TNG".into(), "Bug".into()), 2), (("TNG".into(), "Feature".into()), 1)]));
    let canceled = api.ok("query($f: DateTimeOrDuration) { issues(filter: { canceledAt: { gte: $f } }) { nodes { title labels { nodes { name } } } } }", json!({"f": from})).await;
    assert_eq!(canceled["issues"]["nodes"].as_array().unwrap().len(), 2, "the chore and the duplicate were not finished");
}

/// DoubleLoop: a strategy map tying work to impact: initiatives, their projects, progress and
/// health, kept current by Project and ProjectUpdate webhooks.
#[tokio::test]
async fn dir_106_doubleloop_strategy_map() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("DoubleLoop").await.authorize_confidential("read").await;
    let map = api.ok("{ initiatives { nodes { name status projects(first: 10) { nodes { id name progress health targetDate lastUpdate { body health } } } } } }", json!({})).await;
    let init = &map["initiatives"]["nodes"][0];
    assert_eq!(init["name"], "Faster search");
    let p = &init["projects"]["nodes"][0];
    assert_eq!(p["health"], "onTrack");
    assert_eq!(p["lastUpdate"]["body"], "Indexing pipeline landed; UI next.");
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Project", "ProjectUpdate"]).await;
    d.native(&[mm("project_updates", "upd-2", "create", json!({"project_id": d.project, "health": "at_risk", "body": "UI slipping a week."}))]);
    let got = rx.verified(&secret, 1).await;
    let up = got.iter().find(|p| p["type"] == "ProjectUpdate").unwrap();
    assert_eq!(up["data"]["body"], "UI slipping a week.");
    let again = api.ok("query($p: String!) { project(id: $p) { health } }", json!({"p": d.project})).await;
    assert_eq!(again["project"]["health"], "atRisk", "the map's node turns amber");
}

/// Swarmia: developer productivity from tracker and GitHub data: issue cycle time from status
/// history, and PRs matched to issues by the identifier in the branch or the PR link.
#[tokio::test]
async fn dir_113_swarmia_tracker_and_github() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Swarmia").await.authorize_confidential("read").await;
    let sync = full_sync(&api).await;
    let a = &sync.histories[&d.ident("A")];
    assert_eq!(cycle_time_days(a), Some(4.0));
    // `startedAt` is the first move into a started status, not the later one into In Review.
    let a_issue = sync.issues.iter().find(|i| i["identifier"] == json!(d.ident("A"))).unwrap();
    assert_eq!(ms(&a_issue["startedAt"]), d.t0 + DAY + 2 * H);
    let in_review = dwell(d.t0 + H, "Todo", a, d.t0 + 5 * DAY + 2 * H);
    assert_eq!(round1(in_review["In Review"]), 2.0);
    // A PR from branch `ada/tng-6-reindex` names F.
    let pr_branch = format!("ada/{}-reindex", d.ident("F").to_lowercase());
    let matched = api.ok("query($b: String!) { issueVcsBranchSearch(branchName: $b) { identifier attachments { nodes { url } } } }", json!({"b": pr_branch})).await;
    assert_eq!(matched["issueVcsBranchSearch"]["identifier"], json!(d.ident("F")));
    assert_eq!(matched["issueVcsBranchSearch"]["attachments"]["nodes"][0]["url"], "https://github.com/acme/app/pull/42");
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue"]).await;
    d.native(&[mm("issues", &d.ids["H"], "update", json!({"state_id": d.st(&d.app, "Done")}))]);
    let ev = rx.verified(&secret, 1).await;
    assert!(ev[0]["data"]["completedAt"].is_string());
}

/// Polymer: one import of issue data into ready-made dashboards (by status, priority,
/// assignee, team, label).
#[tokio::test]
async fn dir_116_polymer_dashboards() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Polymer").await.authorize_pkce("read").await;
    let (issues, _) = sync_issues(&api, json!({}), 10).await;
    let rows: Vec<BTreeMap<&str, String>> = issues
        .iter()
        .map(|i| {
            BTreeMap::from([
                ("status", i["state"]["name"].as_str().unwrap().to_string()),
                ("team", i["team"]["key"].as_str().unwrap().to_string()),
                ("assignee", i["assignee"]["name"].as_str().unwrap_or("Unassigned").to_string()),
                ("priority", i["priority"].to_string()),
            ])
        })
        .collect();
    let count = |k: &str, v: &str| rows.iter().filter(|r| r[k] == v).count();
    assert_eq!(rows.len(), 14);
    assert_eq!(count("status", "Done"), 6);
    assert_eq!(count("status", "In Progress"), 4);
    assert_eq!(count("team", "APP"), 2);
    assert_eq!(count("assignee", "Sam Lee"), 5);
    let mut urgent: Vec<&str> = issues.iter().filter(|i| i["priority"] == 1.0).map(|i| i["title"].as_str().unwrap()).collect();
    urgent.sort();
    assert_eq!(urgent, vec!["Backfill job", "Batch writer", "Login redirect loop", "Reindex search in batches"], "F's sub-issues took its priority");
}

/// Larridin: productivity analytics across shipped work, code quality and AI spend: shipped
/// issues per week, the share of bug work, and agent-worked issues to attribute AI spend to
/// (the spend itself comes from the AI vendors it connects).
#[tokio::test]
async fn dir_031_larridin_productivity() {
    let d = Desk::with_agent().await;
    let s = d.s();
    let api = s.oauth_app("Larridin").await.authorize_confidential("read").await;
    let sync = full_sync(&api).await;
    let mut per_week: BTreeMap<i64, usize> = BTreeMap::new();
    for i in sync.issues.iter().filter(|i| i["completedAt"].is_string()) {
        *per_week.entry((ms(&i["completedAt"]) - d.t0) / (7 * DAY)).or_default() += 1;
    }
    assert_eq!(per_week, BTreeMap::from([(0, 1), (1, 2), (2, 3)]));
    let shipped = sync.issues.iter().filter(|i| i["completedAt"].is_string()).count();
    let bugs = sync.issues.iter().filter(|i| i["completedAt"].is_string() && names(&i["labels"]["nodes"]).contains(&"Bug".to_string())).count();
    assert_eq!((bugs, shipped), (2, 6));
    let agent_work: Vec<&str> = sync.issues.iter().filter(|i| i["delegate"]["name"] == "Coder").map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(agent_work, vec!["Audit log export"]);
}

/// Alkemi: AI insights on progress: projects against their target date, cycle progress and
/// stalled work (no status change for days).
#[tokio::test]
async fn dir_074_alkemi_progress_insights() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Alkemi").await.authorize_confidential("read").await;
    let p = api.ok("query($p: String!) { project(id: $p) { name progress startDate targetDate health } }", json!({"p": d.project})).await["project"].clone();
    let c = api.ok(CYCLE_REPORT, json!({"id": d.c2})).await["cycle"].clone();
    let elapsed = f(&c["scopeHistory"]).len() as f64 / 14.0;
    let done = f(&c["completedScopeHistory"]).last().copied().unwrap() / f(&c["scopeHistory"]).last().copied().unwrap();
    assert_eq!((elapsed, done), (0.5, 0.25), "half the cycle gone, a quarter of the points done");
    assert!(p["progress"].as_f64().unwrap() < 0.2 && p["health"] == "onTrack");
    let (open, _) = sync_issues(&api, json!({"state": {"type": {"eq": "started"}}}), 10).await;
    let now = tangent_server::compat::db::now_ms();
    let mut stalled = vec![];
    for i in &open {
        let hist = history(&api, i["id"].as_str().unwrap()).await;
        let last = transitions(&hist).last().map(|t| t.0).unwrap_or(ms(&i["createdAt"]));
        if now - last > 4 * DAY {
            stalled.push(i["title"].as_str().unwrap().to_string());
        }
    }
    stalled.sort();
    assert_eq!(stalled, vec!["Reindex search in batches", "Renew office lease"]);
}

/// Joyn: turns product progress into plain updates for customer-facing staff: what shipped
/// (customer-visible work, not chores), project news, and a note when something ships.
#[tokio::test]
async fn dir_148_joyn_customer_facing_progress() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("Joyn").await.authorize_pkce("read").await;
    let since = tangent_server::time::format_ts(d.t0);
    let (shipped, _) = sync_issues(&api, json!({"completedAt": {"gte": since}, "labels": {"name": {"in": ["Bug", "Feature"]}}}), 10).await;
    let mut lines: Vec<String> = shipped
        .iter()
        .map(|i| format!("{} {}", if names(&i["labels"]["nodes"]).contains(&"Bug".to_string()) { "Fixed:" } else { "New:" }, i["title"].as_str().unwrap()))
        .collect();
    lines.sort();
    assert_eq!(lines, vec!["Fixed: Login redirect loop", "Fixed: Rate limit headers missing", "New: Billing export to CSV", "New: Onboarding email series"]);
    let news = api.ok("{ projectUpdates { nodes { body project { name } } } }", json!({})).await;
    assert_eq!(news["projectUpdates"]["nodes"][0]["project"]["name"], "Search v2");
    let rx = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Issue"]).await;
    d.native(&[mm("issues", &d.ids["G"], "update", json!({"state_id": d.st(&d.tng, "Done")}))]);
    let ev = rx.verified(&secret, 1).await;
    let note = format!("Shipped: {}", ev[0]["data"]["title"].as_str().unwrap());
    assert_eq!(note, "Shipped: Audit log export");
}

/// ClosedLoop AI: shows the customer demand behind each project. The project and issue side
/// is reachable; customers and their requests are not in the GraphQL API yet (API-26), so the
/// demand itself cannot be read: partial.
#[tokio::test]
async fn dir_288_closedloop_customer_demand() {
    let d = Desk::new().await;
    let s = d.s();
    let api = s.oauth_app("ClosedLoop AI").await.authorize_confidential("read").await;
    let p = api.ok("query($p: String!) { project(id: $p) { name issues { nodes { title } } } }", json!({"p": d.project})).await;
    assert_eq!(p["project"]["issues"]["nodes"].as_array().unwrap().len(), 6);
    // An admin turns customer requests on; a CRM (write access) records who asked for what on two
    // of the project's issues.
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    let crm = s.oauth_app("Demand CRM").await.authorize_confidential("read,write").await;
    let first = p["project"]["issues"]["nodes"].as_array().unwrap().len();
    assert!(first > 0);
    let issues = api.ok("query($p: String!) { project(id: $p) { issues { nodes { id title } } } }", json!({"p": d.project})).await;
    let issue = issues["project"]["issues"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let other = issues["project"]["issues"]["nodes"][1]["id"].as_str().unwrap().to_string();
    let mut ids = Vec::new();
    for (name, revenue) in [("Globex", 120000), ("Initech", 40000)] {
        let c = crm.ok("mutation($i: CustomerCreateInput!) { customerCreate(input: $i) { success customer { id } } }", json!({"i": {"name": name, "revenue": revenue}})).await;
        ids.push(c["customerCreate"]["customer"]["id"].as_str().unwrap().to_string());
    }
    crm.ok("mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }", json!({"i": {"customerId": ids[0], "issueId": issue, "body": "Blocks our rollout", "priority": 1}})).await;
    crm.ok("mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }", json!({"i": {"customerId": ids[1], "issueId": other, "body": "Want this soon"}})).await;
    // ClosedLoop (read only) reads the demand behind the project: the requests on its issues, with
    // each customer's revenue, and the per-customer request count.
    let demand = api
        .ok(
            "query($p: String!) { project(id: $p) { issues { nodes { id needs { nodes { body priority customer { name revenue } } } } } } }",
            json!({"p": d.project}),
        )
        .await;
    let all: Vec<&Value> = demand["project"]["issues"]["nodes"].as_array().unwrap().iter().flat_map(|i| i["needs"]["nodes"].as_array().unwrap().iter()).collect();
    assert_eq!(all.len(), 2, "{demand}");
    assert!(all.iter().any(|n| n["customer"]["name"] == "Initech" && n["body"] == "Want this soon"), "{demand}");
    let on_issue: Vec<&Value> = demand["project"]["issues"]["nodes"].as_array().unwrap().iter().filter(|i| i["id"] == issue.as_str()).flat_map(|i| i["needs"]["nodes"].as_array().unwrap().iter()).collect();
    assert_eq!(on_issue.len(), 1, "{demand}");
    assert_eq!(on_issue[0]["customer"]["name"], "Globex");
    assert_eq!(on_issue[0]["customer"]["revenue"], 120000);
    assert_eq!(on_issue[0]["priority"].as_f64(), Some(1.0), "priority is a Float in the schema");
    let counts = api.ok("{ customers { nodes { name approximateNeedCount } } }", json!({})).await;
    let globex = counts["customers"]["nodes"].as_array().unwrap().iter().find(|c| c["name"] == "Globex").cloned().unwrap();
    assert_eq!(globex["approximateNeedCount"].as_f64(), Some(1.0));
    // A read-only app cannot record demand itself.
    let refused = api.gql("mutation($i: CustomerCreateInput!) { customerCreate(input: $i) { success } }", json!({"i": {"name": "Nope"}})).await;
    assert!(refused["errors"].is_array(), "{refused}");
}

/// The cycle history fields replay the op log for the issues that were ever in the cycle
/// (`compat/analytics.rs` `CYCLE_VERSIONS_SQL`, copied here). Finding those issues uses the
/// `ops_issue_cycle` index rather than reading every op's JSON.
#[test]
fn cycle_history_finds_its_issues_through_an_index() {
    let store = tangent_server::store::Store::open_memory().unwrap();
    let sql = "SELECT entity_id, created_at, data FROM ops WHERE entity = 'issues' AND audience IS NULL AND entity_id IN \
     (SELECT DISTINCT entity_id FROM ops WHERE entity = 'issues' AND audience IS NULL AND json_extract(data, '$.cycle_id') = ?1 \
      UNION SELECT id FROM issues WHERE cycle_id = ?1) ORDER BY seq";
    let plan: Vec<String> = store.with_conn(|c| {
        let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        st.query_map(["c1"], |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect()
    });
    assert!(plan.iter().any(|p| p.contains("ops_issue_cycle")), "{plan:#?}");
    assert!(!plan.iter().any(|p| p.trim() == "SCAN ops"), "no full scan of the op log: {plan:#?}");
}
