//! Issue labels (`store/labels.rs`): reserved names, scopes, groups, archiving, deleting,
//! merging and moving between the workspace and a team, usage counts, access control on every
//! read surface, and the upgrade of an older database.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::viewfilter::{Snapshot, ViewFilter};
use tangent_server::{Store, router_full, schema, seed};
use tower::ServiceExt;

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn label(store: &Store, actor: &str, id: &str, data: Value) -> Result<Vec<Op>, String> {
    one(store, actor, "labels", id, "create", data)
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
}

fn labels_of(store: &Store, issue: &str) -> Vec<String> {
    row(store, "issues", issue)["label_ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

/// Two public teams, ENG and APP, and an admin.
fn setup() -> (Store, String, String, String) {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (eng, _) = seed::create_team(&store, &admin, "ENG", "Engineering", "#123").unwrap();
    let (app, _) = seed::create_team(&store, &admin, "APP", "Apps", "#456").unwrap();
    (store, admin, eng, app)
}

fn issue(store: &Store, actor: &str, team: &str, id: &str, labels: &[&str]) {
    one(store, actor, "issues", id, "create", json!({"team_id": team, "title": id, "label_ids": labels})).unwrap();
}

fn set_labels(store: &Store, actor: &str, id: &str, labels: &[&str]) -> Result<Vec<Op>, String> {
    one(store, actor, "issues", id, "update", json!({"label_ids": labels}))
}

// MARK: PROP-17 reserved names

#[test]
fn reserved_and_malformed_label_names_are_refused() {
    let (store, admin, eng, _) = setup();
    for name in ["Status", "priority", "ESTIMATE", "Assignee", "Due date", "cycle", "Project", "  labels  "] {
        let err = label(&store, &admin, "x", json!({"name": name})).unwrap_err();
        assert!(err.contains("built-in property"), "{name}: {err}");
        let err = label(&store, &admin, "x", json!({"name": name, "team_id": eng})).unwrap_err();
        assert!(err.contains("built-in property"), "team {name}: {err}");
    }
    assert!(label(&store, &admin, "x", json!({"name": "a/b"})).unwrap_err().contains("\"/\""));
    assert!(label(&store, &admin, "x", json!({"name": "   "})).unwrap_err().contains("needs a name"));
    assert!(label(&store, &admin, "x", json!({"name": "x".repeat(61)})).unwrap_err().contains("at most 60"));
    // Near misses are fine, and whitespace is tidied.
    label(&store, &admin, "ok", json!({"name": "  Status   page "})).unwrap();
    assert_eq!(row(&store, "labels", "ok")["name"], "Status page");
    // Renaming into a reserved name is refused too.
    assert!(one(&store, &admin, "labels", "ok", "update", json!({"name": "Priority"})).unwrap_err().contains("built-in property"));
}

#[tokio::test]
async fn reserved_names_are_refused_through_graphql_and_mcp_too() {
    let a = app();
    let key = format!("Bearer {}", a.tok(&a.owner));
    let body = a.gql(&key, &format!("mutation {{ issueLabelCreate(input: {{ name: \"Estimate\", teamId: \"{}\" }}) {{ success }} }}", a.tng)).await;
    assert!(body.to_string().contains("built-in property"), "{body}");
    // MCP applies labels by name: a reserved name can never be one.
    let (_, r) = a.mcp(&a.tok(&a.owner), "create_issue", json!({"team": "TNG", "title": "x", "labels": ["Priority"]})).await;
    assert_eq!(r["result"]["isError"], true, "{r}");
}

// MARK: PROP-08 team labels, PROP-16 same names across teams

#[test]
fn names_are_unique_within_a_scope_and_teams_may_share_one() {
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "bug", json!({"name": "Bug"})).unwrap();
    // A workspace label's name is taken in every team.
    assert!(label(&store, &admin, "x", json!({"name": "bug", "team_id": eng})).unwrap_err().contains("workspace label"));
    assert!(label(&store, &admin, "x", json!({"name": "BUG"})).unwrap_err().contains("workspace label"));
    // Each team may have its own label of the same name, once.
    label(&store, &admin, "infra-eng", json!({"name": "Infra", "team_id": eng})).unwrap();
    label(&store, &admin, "infra-app", json!({"name": "Infra", "team_id": app})).unwrap();
    assert!(label(&store, &admin, "x", json!({"name": "infra", "team_id": eng})).unwrap_err().contains("this team already has"));
    // A workspace label cannot take a name a team already uses alongside it? It can: teams keep theirs.
    assert!(label(&store, &admin, "x", json!({"name": "Infra"})).is_ok());
}

#[test]
fn team_labels_apply_only_to_their_teams_issues() {
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "ws", json!({"name": "Bug"})).unwrap();
    label(&store, &admin, "eng-only", json!({"name": "Backend", "team_id": eng})).unwrap();
    issue(&store, &admin, &eng, "e1", &["ws", "eng-only"]);
    issue(&store, &admin, &app, "a1", &["ws"]);
    let err = set_labels(&store, &admin, "a1", &["ws", "eng-only"]).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    let err = one(&store, &admin, "issues", "a2", "create", json!({"team_id": app, "title": "x", "label_ids": ["eng-only"]})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    // Unknown ids (a label deleted while a client was offline) are dropped, not refused.
    set_labels(&store, &admin, "a1", &["ws", "gone"]).unwrap();
    assert_eq!(labels_of(&store, "a1"), vec!["ws"]);
}

// MARK: PROP-09 groups

#[test]
fn groups_nest_one_level_and_hold_at_most_250_labels() {
    let (store, admin, eng, _) = setup();
    label(&store, &admin, "area", json!({"name": "Area", "is_group": true})).unwrap();
    label(&store, &admin, "ios", json!({"name": "iOS", "parent_id": "area"})).unwrap();
    // One level only: no groups in groups, no labels under a plain label.
    assert!(label(&store, &admin, "g2", json!({"name": "Sub", "is_group": true, "parent_id": "area"})).unwrap_err().contains("cannot be nested"));
    assert!(label(&store, &admin, "x", json!({"name": "Deep", "parent_id": "ios"})).unwrap_err().contains("not a group"));
    assert!(label(&store, &admin, "x", json!({"name": "Ghost", "parent_id": "nope"})).unwrap_err().contains("does not exist"));
    // Same scope as the group.
    assert!(label(&store, &admin, "x", json!({"name": "Eng thing", "team_id": eng, "parent_id": "area"})).unwrap_err().contains("same scope"));
    // Single-pick is a group setting.
    assert!(label(&store, &admin, "x", json!({"name": "Solo", "exclusive": true})).unwrap_err().contains("only a label group"));
    // A group and a label may share a name (a label converted into a group keeps its name).
    label(&store, &admin, "area-label", json!({"name": "Area"})).unwrap();

    // 250 per group.
    label(&store, &admin, "big", json!({"name": "Big", "is_group": true})).unwrap();
    let muts: Vec<Mutation> = (0..250).map(|i| mutation("labels", &format!("b{i}"), "create", json!({"name": format!("B{i}"), "parent_id": "big"}))).collect();
    store.mutate(&admin, None, &muts).unwrap();
    assert!(label(&store, &admin, "b250", json!({"name": "B250", "parent_id": "big"})).unwrap_err().contains("at most 250"));
    // Moving an existing label in counts too.
    assert!(one(&store, &admin, "labels", "area-label", "update", json!({"parent_id": "big"})).unwrap_err().contains("at most 250"));

    // Deleting a group leaves its labels, ungrouped.
    one(&store, &admin, "labels", "area", "delete", json!({})).unwrap();
    assert!(row(&store, "labels", "ios")["parent_id"].is_null());
}

#[test]
fn exclusive_groups_allow_one_label_and_groups_are_never_applied() {
    let (store, admin, eng, _) = setup();
    label(&store, &admin, "size", json!({"name": "Size", "is_group": true, "exclusive": true})).unwrap();
    label(&store, &admin, "s", json!({"name": "S", "parent_id": "size"})).unwrap();
    label(&store, &admin, "l", json!({"name": "L", "parent_id": "size"})).unwrap();
    label(&store, &admin, "area", json!({"name": "Area", "is_group": true})).unwrap();
    label(&store, &admin, "ios", json!({"name": "iOS", "parent_id": "area"})).unwrap();
    label(&store, &admin, "mac", json!({"name": "macOS", "parent_id": "area"})).unwrap();
    issue(&store, &admin, &eng, "i1", &["s", "ios", "mac"]);
    // Two of a single-pick group are refused; replacing one with the other is fine.
    assert!(set_labels(&store, &admin, "i1", &["s", "l"]).unwrap_err().contains("only one label of \"Size\""));
    set_labels(&store, &admin, "i1", &["l", "ios", "mac"]).unwrap();
    assert_eq!(labels_of(&store, "i1"), vec!["l", "ios", "mac"]);
    // A group itself is not a label you apply.
    assert!(set_labels(&store, &admin, "i1", &["l", "area"]).unwrap_err().contains("is a label group"));

    // A multi-pick group with an issue carrying two labels cannot turn single-pick.
    let err = one(&store, &admin, "labels", "area", "update", json!({"exclusive": true})).unwrap_err();
    assert!(err.contains("more than one label of this group"), "{err}");
    // Nor can a label join a single-pick group where an issue already has a sibling.
    label(&store, &admin, "m", json!({"name": "M"})).unwrap();
    set_labels(&store, &admin, "i1", &["l", "m"]).unwrap();
    assert!(one(&store, &admin, "labels", "m", "update", json!({"parent_id": "size"})).unwrap_err().contains("allows one"));
    // A group with labels cannot turn back into a plain label.
    assert!(one(&store, &admin, "labels", "size", "update", json!({"is_group": false, "exclusive": false})).unwrap_err().contains("empty the group"));
}

#[test]
fn converting_a_label_into_a_group_moves_its_issues_inside() {
    let (store, admin, eng, _) = setup();
    label(&store, &admin, "platform", json!({"name": "Platform", "color": "#00AAFF", "description": "Where it runs"})).unwrap();
    label(&store, &admin, "web", json!({"name": "Web"})).unwrap();
    issue(&store, &admin, &eng, "i1", &["platform"]);
    issue(&store, &admin, &eng, "i2", &["platform", "web"]);
    one(&store, &admin, "labels", "platform", "update", json!({"is_group": true})).unwrap();
    // The group keeps the id; a new label of the same name in it carries the issues.
    let boot = store.bootstrap().unwrap();
    let labels = boot["entities"]["labels"].as_array().unwrap();
    let kid = labels.iter().find(|l| l["parent_id"] == "platform").unwrap();
    assert_eq!(kid["name"], "Platform");
    assert_eq!(kid["color"], "#00AAFF");
    assert_eq!(kid["description"], "Where it runs");
    let kid = kid["id"].as_str().unwrap();
    assert_eq!(labels_of(&store, "i1"), vec![kid]);
    assert_eq!(labels_of(&store, "i2"), vec![kid, "web"]);
    // Existing labels can be grouped under it.
    one(&store, &admin, "labels", "web", "update", json!({"parent_id": "platform"})).unwrap();
    assert_eq!(row(&store, "labels", "web")["parent_id"], "platform");
}

// MARK: PROP-13 descriptions

#[test]
fn descriptions_are_trimmed_and_cleared_when_blank() {
    let (store, admin, _, _) = setup();
    label(&store, &admin, "bug", json!({"name": "Bug", "description": "  Something is broken  "})).unwrap();
    assert_eq!(row(&store, "labels", "bug")["description"], "Something is broken");
    one(&store, &admin, "labels", "bug", "update", json!({"description": "   "})).unwrap();
    assert!(row(&store, "labels", "bug")["description"].is_null());
    one(&store, &admin, "labels", "bug", "update", json!({"description": "x".repeat(600)})).unwrap();
    assert_eq!(row(&store, "labels", "bug")["description"].as_str().unwrap().len(), 500);
}

// MARK: PROP-14 archive

#[test]
fn archived_labels_stay_on_issues_and_in_views_but_cannot_be_applied() {
    let (store, admin, eng, _) = setup();
    label(&store, &admin, "old", json!({"name": "Legacy"})).unwrap();
    label(&store, &admin, "area", json!({"name": "Area", "is_group": true})).unwrap();
    label(&store, &admin, "ios", json!({"name": "iOS", "parent_id": "area"})).unwrap();
    issue(&store, &admin, &eng, "i1", &["old"]);
    issue(&store, &admin, &eng, "i2", &[]);
    one(&store, &admin, "labels", "old", "update", json!({"archived_at": "2026-12-01"})).unwrap();
    assert_eq!(row(&store, "labels", "old")["archived_at"], "2026-12-01T00:00:00.000Z");
    // Still on the issue, and other edits to that issue keep it.
    one(&store, &admin, "issues", "i1", "update", json!({"title": "renamed"})).unwrap();
    set_labels(&store, &admin, "i1", &["old"]).unwrap();
    assert_eq!(labels_of(&store, "i1"), vec!["old"]);
    // Cannot be newly applied, on update or create.
    assert!(set_labels(&store, &admin, "i2", &["old"]).unwrap_err().contains("archived"));
    assert!(one(&store, &admin, "issues", "i3", "create", json!({"team_id": eng, "title": "x", "label_ids": ["old"]})).unwrap_err().contains("archived"));
    // Archiving a group retires its labels too.
    one(&store, &admin, "labels", "area", "update", json!({"archived_at": "2026-12-01"})).unwrap();
    assert!(set_labels(&store, &admin, "i2", &["ios"]).unwrap_err().contains("archived"));
    // A view filtering on the archived label still finds its issues.
    let filter = ViewFilter::parse(&json!({"match": "all", "conditions": [{"field": "label", "op": "in", "values": ["old"]}]})).unwrap();
    let snap = Snapshot::from_entities(&store.bootstrap().unwrap()["entities"], None);
    assert_eq!(snap.matching(&filter, store.now_ms(), &jiff::tz::TimeZone::UTC), vec!["i1".to_string()]);
    // Removing it works, and unarchiving makes it usable again.
    set_labels(&store, &admin, "i1", &[]).unwrap();
    one(&store, &admin, "labels", "old", "update", json!({"archived_at": null})).unwrap();
    set_labels(&store, &admin, "i2", &["old"]).unwrap();
    assert!(label(&store, &admin, "x", json!({"name": "New", "archived_at": "2026-12-01"})).unwrap_err().contains("cannot start archived"));
}

// MARK: PROP-15 delete

#[test]
fn deleting_a_label_strips_it_from_issues_favorites_and_usage() {
    let (store, admin, eng, _) = setup();
    label(&store, &admin, "bug", json!({"name": "Bug"})).unwrap();
    label(&store, &admin, "ux", json!({"name": "UX"})).unwrap();
    issue(&store, &admin, &eng, "i1", &["bug", "ux"]);
    issue(&store, &admin, &eng, "i2", &["bug"]);
    one(&store, &admin, "favorites", "f1", "create", json!({"kind": "label", "target_id": "bug"})).unwrap();
    let usage = |id: &str| store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM label_usage WHERE label_id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap());
    assert_eq!(usage("bug"), 1);
    let ops = one(&store, &admin, "labels", "bug", "delete", json!({})).unwrap();
    assert_eq!(labels_of(&store, "i1"), vec!["ux"]);
    assert!(labels_of(&store, "i2").is_empty());
    assert!(row(&store, "labels", "bug").is_null());
    assert!(row(&store, "favorites", "f1").is_null());
    assert_eq!(usage("bug"), 0);
    // Every change is an op, so replicas follow: two issues, the favorite, the label.
    assert_eq!(ops.iter().filter(|o| o.entity == "issues").count(), 2);
    assert!(ops.iter().any(|o| o.entity == "favorites" && o.kind == "delete"));
    assert!(ops.iter().any(|o| o.entity == "labels" && o.id == "bug" && o.kind == "delete"));
}

// MARK: PROP-12 merge and moving between scopes

#[test]
fn merging_moves_issues_and_views_to_the_target_and_deletes_the_source() {
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "bug", json!({"name": "Bug"})).unwrap();
    label(&store, &admin, "defect", json!({"name": "Defect"})).unwrap();
    label(&store, &admin, "ux", json!({"name": "UX"})).unwrap();
    issue(&store, &admin, &eng, "i1", &["defect"]);
    issue(&store, &admin, &eng, "i2", &["bug", "defect", "ux"]);
    issue(&store, &admin, &app, "i3", &["defect"]);
    one(&store, &admin, "views", "v1", "create", json!({"name": "Defects", "shared": true, "filters": {"match": "all", "conditions": [], "groups": [
        {"match": "any", "conditions": [{"field": "label", "op": "in", "values": ["defect", "ux"]}]}
    ]}})).unwrap();
    one(&store, &admin, "views", "v2", "create", json!({"name": "Both", "shared": true, "filters": {"match": "all", "conditions": [{"field": "label", "op": "includesAll", "values": ["bug", "defect"]}]}})).unwrap();

    assert!(one(&store, &admin, "labels", "defect", "update", json!({"merge_into": "defect"})).unwrap_err().contains("itself"));
    assert!(one(&store, &admin, "labels", "defect", "update", json!({"merge_into": "bug", "name": "x"})).unwrap_err().contains("on its own"));
    assert!(one(&store, &admin, "labels", "defect", "update", json!({"merge_into": "nope"})).unwrap_err().contains("does not exist"));
    assert!(label(&store, &admin, "x", json!({"name": "X", "merge_into": "bug"})).unwrap_err().contains("cannot be used on create"));

    let ops = one(&store, &admin, "labels", "defect", "update", json!({"merge_into": "bug"})).unwrap();
    assert_eq!(labels_of(&store, "i1"), vec!["bug"]);
    assert_eq!(labels_of(&store, "i2"), vec!["bug", "ux"], "deduplicated, order kept");
    assert_eq!(labels_of(&store, "i3"), vec!["bug"]);
    assert!(row(&store, "labels", "defect").is_null());
    assert!(ops.iter().any(|o| o.entity == "labels" && o.id == "defect" && o.kind == "delete"));
    // No column called merge_into exists, and the target row is untouched.
    assert!(row(&store, "labels", "bug").get("merge_into").is_none());
    // Views follow, nested groups included; a list holding both keeps one.
    assert_eq!(row(&store, "views", "v1")["filters"]["groups"][0]["conditions"][0]["values"], json!(["bug", "ux"]));
    assert_eq!(row(&store, "views", "v2")["filters"]["conditions"][0]["values"], json!(["bug"]));

    // Into a team label: only when no other team's issues carry the source.
    label(&store, &admin, "eng-bug", json!({"name": "Eng bug", "team_id": eng})).unwrap();
    let err = one(&store, &admin, "labels", "bug", "update", json!({"merge_into": "eng-bug"})).unwrap_err();
    assert!(err.contains("other teams"), "{err}");
    // Groups are not merged.
    label(&store, &admin, "g", json!({"name": "G", "is_group": true})).unwrap();
    assert!(one(&store, &admin, "labels", "ux", "update", json!({"merge_into": "g"})).unwrap_err().contains("groups cannot be merged"));
}

#[test]
fn labels_move_between_the_workspace_and_a_team() {
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "infra", json!({"name": "Infra"})).unwrap();
    issue(&store, &admin, &eng, "e1", &["infra"]);
    // Workspace → team: fine while only that team uses it.
    one(&store, &admin, "labels", "infra", "update", json!({"team_id": eng})).unwrap();
    assert_eq!(row(&store, "labels", "infra")["team_id"], eng.as_str());
    // Team → workspace.
    one(&store, &admin, "labels", "infra", "update", json!({"team_id": null})).unwrap();
    issue(&store, &admin, &app, "a1", &["infra"]);
    // Now APP uses it too, so it cannot move into ENG alone (and the error names no team).
    let err = one(&store, &admin, "labels", "infra", "update", json!({"team_id": eng})).unwrap_err();
    assert!(err.contains("other teams") && !err.contains("APP") && !err.contains("Apps"), "{err}");

    // A group moves with its labels; a label inside a group moves only with it.
    label(&store, &admin, "area", json!({"name": "Area", "is_group": true})).unwrap();
    label(&store, &admin, "ios", json!({"name": "iOS", "parent_id": "area"})).unwrap();
    issue(&store, &admin, &app, "a2", &["ios"]);
    assert!(one(&store, &admin, "labels", "ios", "update", json!({"team_id": app})).unwrap_err().contains("whole group"));
    one(&store, &admin, "labels", "area", "update", json!({"team_id": app})).unwrap();
    assert_eq!(row(&store, "labels", "ios")["team_id"], app.as_str());
    // Taking it out of the group in the same write lets a label move on its own.
    one(&store, &admin, "labels", "ios", "update", json!({"team_id": null, "parent_id": null})).unwrap();
    assert!(row(&store, "labels", "ios")["team_id"].is_null());
}

#[test]
fn same_named_team_labels_can_be_promoted_to_one_workspace_label() {
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "bug-eng", json!({"name": "Bug", "team_id": eng})).unwrap();
    label(&store, &admin, "bug-app", json!({"name": "Bug", "team_id": app})).unwrap();
    issue(&store, &admin, &eng, "e1", &["bug-eng"]);
    issue(&store, &admin, &app, "a1", &["bug-app"]);
    // Promote: one becomes the workspace label, the others merge into it, in one batch.
    store
        .mutate(&admin, None, &[mutation("labels", "bug-eng", "update", json!({"team_id": null})), mutation("labels", "bug-app", "update", json!({"merge_into": "bug-eng"}))])
        .unwrap();
    assert!(row(&store, "labels", "bug-eng")["team_id"].is_null());
    assert!(row(&store, "labels", "bug-app").is_null());
    assert_eq!(labels_of(&store, "e1"), vec!["bug-eng"]);
    assert_eq!(labels_of(&store, "a1"), vec!["bug-eng"]);
    // Now a workspace label, it is taken in every team.
    assert!(label(&store, &admin, "x", json!({"name": "bug", "team_id": app})).unwrap_err().contains("workspace label"));
}

#[test]
fn same_named_team_labels_match_as_one_in_view_filters() {
    // The server's evaluator (triage rules, view subscriptions) agrees with the app's lists.
    let (store, admin, eng, app) = setup();
    label(&store, &admin, "bug-eng", json!({"name": "Bug", "team_id": eng})).unwrap();
    label(&store, &admin, "bug-app", json!({"name": "bug", "team_id": app})).unwrap();
    label(&store, &admin, "area", json!({"name": "Area", "is_group": true, "team_id": app})).unwrap();
    label(&store, &admin, "crash-eng", json!({"name": "Crash", "team_id": eng})).unwrap();
    label(&store, &admin, "crash-in-area", json!({"name": "Crash", "team_id": app, "parent_id": "area"})).unwrap();
    issue(&store, &admin, &eng, "e1", &["bug-eng"]);
    issue(&store, &admin, &app, "a1", &["bug-app"]);
    issue(&store, &admin, &app, "a2", &["crash-in-area"]);
    issue(&store, &admin, &eng, "e2", &["crash-eng"]);
    let snap = Snapshot::from_entities(&store.bootstrap().unwrap()["entities"], None);
    let run = |f: Value| snap.matching(&ViewFilter::parse(&f).unwrap(), store.now_ms(), &jiff::tz::TimeZone::UTC);
    assert_eq!(run(json!({"conditions": [{"field": "label", "op": "in", "values": ["bug-eng"]}]})), vec!["a1", "e1"]);
    assert_eq!(run(json!({"conditions": [{"field": "label", "op": "notIn", "values": ["bug-app"]}]})), vec!["a2", "e2"]);
    // "Area/Crash" in one team is a different label from a plain "Crash" in another.
    assert_eq!(run(json!({"conditions": [{"field": "label", "op": "in", "values": ["crash-in-area"]}]})), vec!["a2"]);
}

// MARK: PROP-11 usage

#[tokio::test]
async fn usage_counts_visible_issues_and_remembers_when_a_label_was_last_applied() {
    let a = app();
    a.store.set_now(Some(T0));
    a.label("bug", json!({"name": "Bug"}));
    a.label("idle", json!({"name": "Idle"}));
    a.issue(&a.tng, "t1", &["bug"]);
    a.store.set_now(Some(T0 + 60_000));
    a.issue(&a.sec, "s1", &["bug"]);
    a.issue(&a.sec, "s2", &["bug"]);
    let usage = |body: &Value, id: &str| body["labels"].as_array().unwrap().iter().find(|l| l["id"] == id).cloned().unwrap_or(Value::Null);
    // The owner sees all three issues, last applied in SEC.
    let (s, body) = a.send(&a.owner, "GET", "/api/labels/usage").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(usage(&body, "bug")["issues"], 3);
    assert_eq!(usage(&body, "bug")["last_applied_at"], "2027-01-15T08:01:00.000Z");
    assert_eq!(usage(&body, "idle")["issues"], 0);
    assert!(usage(&body, "idle")["last_applied_at"].is_null());
    // Mia, outside the private team, counts only TNG's issue and TNG's date.
    let (_, body) = a.send(&a.mia, "GET", "/api/labels/usage").await;
    assert_eq!(usage(&body, "bug")["issues"], 1);
    assert_eq!(usage(&body, "bug")["last_applied_at"], "2027-01-15T08:00:00.000Z");
    // Re-saving an issue with the label already on it is not a new use.
    a.store.set_now(Some(T0 + 120_000));
    a.store.mutate(&a.owner, None, &[mutation("issues", "t1", "update", json!({"label_ids": ["bug"], "title": "again"}))]).unwrap();
    let (_, body) = a.send(&a.mia, "GET", "/api/labels/usage").await;
    assert_eq!(usage(&body, "bug")["last_applied_at"], "2027-01-15T08:00:00.000Z");
}

// MARK: access

#[tokio::test]
async fn a_private_teams_labels_are_hidden_from_guests_and_outsiders_on_every_surface() {
    let a = app();
    a.label("sec-only", json!({"name": "Embargo", "team_id": a.sec, "description": "hush"}));
    a.label("ws", json!({"name": "Shared"}));
    for user in [&a.mia, &a.gus] {
        let boot = a.bootstrap(user).await;
        assert!(!boot.to_string().contains("Embargo"), "bootstrap for {user}");
        assert!(boot.to_string().contains("Shared"));
        let ops = a.ops(user).await;
        assert!(!ops.iter().any(|o| o.to_string().contains("Embargo")), "ops for {user}");
        let body = a.gql(&format!("Bearer {}", a.tok(user)), "{ issueLabels { nodes { name description } } }").await;
        assert!(!body.to_string().contains("Embargo") && body.to_string().contains("Shared"), "{body}");
        let body = a.gql(&format!("Bearer {}", a.tok(user)), "{ issueLabel(id: \"sec-only\") { name } }").await;
        assert!(!body.to_string().contains("Embargo"), "{body}");
        let (_, r) = a.mcp(&a.tok(user), "list_labels", json!({})).await;
        assert!(!r.to_string().contains("Embargo") && r.to_string().contains("Shared"), "{r}");
        let (_, body) = a.send(user, "GET", "/api/labels/usage").await;
        assert!(!body.to_string().contains("sec-only"), "{body}");
        // Nor can they write to it, merge into it or move a label into the private team.
        let err = a.store.mutate(user, None, &[mutation("labels", "sec-only", "update", json!({"name": "x"}))]).unwrap_err().message;
        assert!(err.contains("access") || err.contains("guests"), "{err}");
        let err = a.store.mutate(user, None, &[mutation("labels", "ws", "update", json!({"merge_into": "sec-only"}))]).unwrap_err().message;
        assert!(!err.contains("Embargo"), "{err}");
    }
    let boot = a.bootstrap(&a.pia).await;
    assert!(boot.to_string().contains("Embargo"));
}

#[tokio::test]
async fn moving_a_label_into_a_private_team_drops_it_from_outsiders_replicas() {
    let a = app();
    a.label("grp", json!({"name": "Compliance", "is_group": true}));
    a.label("kid", json!({"name": "SOC2", "parent_id": "grp"}));
    let since = a.seq();
    // Mia and Gus (a guest of TNG) both hold the workspace group now.
    for user in [&a.mia, &a.gus] {
        assert!(a.bootstrap(user).await.to_string().contains("SOC2"));
    }
    a.store.mutate(&a.owner, None, &[mutation("labels", "grp", "update", json!({"team_id": a.sec}))]).unwrap();
    for user in [&a.mia, &a.gus] {
        let ops: Vec<Value> = a.ops(user).await.into_iter().filter(|o| o["seq"].as_i64().unwrap() > since).collect();
        let deletes: Vec<&str> = ops.iter().filter(|o| o["kind"] == "delete").map(|o| o["id"].as_str().unwrap()).collect();
        assert_eq!(deletes, vec!["kid", "grp"], "{user}: children first");
        assert!(!ops.iter().any(|o| o["kind"] == "upsert" && o["entity"] == "labels"), "{user} must not get the moved rows");
        assert!(!a.bootstrap(user).await.to_string().contains("SOC2"));
    }
    // Pia, in the private team, gets the moved rows.
    let ops: Vec<Value> = a.ops(&a.pia).await.into_iter().filter(|o| o["seq"].as_i64().unwrap() > since).collect();
    assert!(ops.iter().any(|o| o["id"] == "kid" && o["kind"] == "upsert" && o["data"]["team_id"] == a.sec.as_str()));
}

// MARK: upgrade

#[test]
fn an_older_database_gains_label_columns_created_dates_and_usage() {
    let dir = std::env::temp_dir().join(format!("tangent-labels-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        // The v1 shapes, with a team, two labels and an issue carrying one, written before
        // labels had groups, descriptions or dates.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::MIGRATIONS).unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, name, created_at) VALUES ('u1', 'Old', '2025-01-01T00:00:00.000Z');
             INSERT INTO teams (id, key, name, issue_seq, created_at) VALUES ('t1', 'OLD', 'Old', 1, '2025-01-01T00:00:00.000Z');
             INSERT INTO workflow_states (id, team_id, name, type, position) VALUES ('s1', 't1', 'Todo', 'unstarted', 0);
             INSERT INTO labels (id, team_id, name, color) VALUES ('l1', NULL, 'Bug', '#f00'), ('l2', 't1', 'Infra', '#0f0');
             INSERT INTO ops (entity, entity_id, kind, data, created_at) VALUES ('labels', 'l1', 'upsert', '{}', '2025-02-01T00:00:00.000Z');
             INSERT INTO issues (id, team_id, number, title, state_id, label_ids, created_at, updated_at)
               VALUES ('i1', 't1', 1, 'Old issue', 's1', '[\"l1\"]', '2025-03-01T00:00:00.000Z', '2025-03-05T00:00:00.000Z');",
        )
        .unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let l1 = row(&store, "labels", "l1");
    assert_eq!(l1["is_group"], false);
    assert_eq!(l1["exclusive"], false);
    assert!(l1["parent_id"].is_null() && l1["description"].is_null() && l1["archived_at"].is_null());
    assert_eq!(l1["created_at"], "2025-02-01T00:00:00.000Z", "from its first op");
    assert!(row(&store, "labels", "l2")["created_at"].is_string(), "no op: the upgrade time");
    let last: String = store.with_conn(|c| c.query_row("SELECT last_applied_at FROM label_usage WHERE label_id = 'l1'", [], |r| r.get(0)).unwrap());
    assert_eq!(last, "2025-03-05T00:00:00.000Z", "from the issue's last update");
    // Old rows keep working with the new rules.
    store.mutate("u1", None, &[mutation("issues", "i1", "update", json!({"label_ids": ["l1", "l2"]}))]).unwrap();
    store.mutate("u1", None, &[mutation("labels", "l2", "update", json!({"description": "Servers"}))]).unwrap();
    drop(store);
    // Opening again changes nothing more.
    let store = Store::open(path.to_str().unwrap()).unwrap();
    assert_eq!(row(&store, "labels", "l1")["created_at"], "2025-02-01T00:00:00.000Z");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// MARK: test app

const T0: i64 = 1_800_000_000_000;

/// Olga the owner, Mia a member of TNG, Gus a guest of TNG, Pia a member of the private SEC.
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#444").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[mutation("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[mutation("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, mia, gus, pia, tng, sec, tok }
}

impl App {
    fn tok(&self, user: &str) -> String {
        self.tok[user].clone()
    }

    fn label(&self, id: &str, data: Value) {
        self.store.mutate(&self.owner, None, &[mutation("labels", id, "create", data)]).unwrap();
    }

    fn issue(&self, team: &str, id: &str, labels: &[&str]) {
        self.store.mutate(&self.owner, None, &[mutation("issues", id, "create", json!({"team_id": team, "title": id, "label_ids": labels}))]).unwrap();
    }

    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }

    async fn raw(&self, method: &str, path: &str, auth: &str, body: Option<Value>) -> (StatusCode, String) {
        let req = Request::builder().method(method).uri(path).header("content-type", "application/json").header("authorization", auth);
        let res = self.router.clone().oneshot(req.body(Body::from(body.map(|b| b.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, user: &str, method: &str, path: &str) -> (StatusCode, Value) {
        let (s, text) = self.raw(method, path, &format!("Bearer {}", self.tok(user)), None).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn gql(&self, auth: &str, query: &str) -> Value {
        let (_, text) = self.raw("POST", "/graphql", auth, Some(json!({"query": query}))).await;
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    async fn mcp(&self, token: &str, tool: &str, args: Value) -> (StatusCode, Value) {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let (s, text) = self.raw("POST", "/mcp", &format!("Bearer {token}"), Some(body)).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn bootstrap(&self, user: &str) -> Value {
        let (s, b) = self.send(user, "GET", "/api/bootstrap").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    async fn ops(&self, user: &str) -> Vec<Value> {
        let (s, b) = self.send(user, "GET", "/api/ops?since=0&limit=5000").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["ops"].as_array().unwrap().clone()
    }
}
