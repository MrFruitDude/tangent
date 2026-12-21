//! The shared ViewFilter cases (tests/fixtures/viewfilter.json), which TangentKit's
//! `ViewFilterFixtureTests` runs too, plus the evaluator over a real store's bootstrap and
//! the server's outline check for nested filters.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use tangent_server::store::Mutation;
use tangent_server::viewfilter::{Snapshot, ViewFilter};
use tangent_server::{Store, seed};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/viewfilter.json")).unwrap()
}

fn ms(ts: &str) -> i64 {
    ts.parse::<Timestamp>().unwrap().as_millisecond()
}

#[test]
fn shared_fixture_cases() {
    let fx = fixture();
    let snap = Snapshot::from_entities(&fx["entities"], fx["viewer"].as_str());
    let cases = fx["cases"].as_array().unwrap();
    assert!(cases.len() >= 50, "fixture has {} cases", cases.len());
    let mut failures = vec![];
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let filter = ViewFilter::parse(&case["filter"]).unwrap_or_else(|e| panic!("{name}: {e}"));
        let now = ms(case.get("now").unwrap_or(&fx["now"]).as_str().unwrap());
        let tz = TimeZone::get(case.get("timeZone").unwrap_or(&fx["timeZone"]).as_str().unwrap()).unwrap();
        let got = snap.matching(&filter, now, &tz);
        let want: Vec<String> = case["expect"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn filters_encode_back_to_the_same_json() {
    // Every fixture filter survives a parse and re-encode unchanged (v1 filters stay v1).
    for case in fixture()["cases"].as_array().unwrap() {
        let f = ViewFilter::parse(&case["filter"]).unwrap();
        assert_eq!(serde_json::to_value(&f).unwrap(), case["filter"], "{}", case["name"]);
    }
}

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

#[test]
fn evaluates_a_real_bootstrap() {
    // Rows as the store really sends them: state names, label arrays, relations,
    // subscriptions, memberships and timestamps.
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let (eng, _) = seed::create_team(&store, &admin, "eng", "Engineering", "#123").unwrap();
    let other = store.create_user("Other", None, "#111").unwrap();
    let (ops, _) = seed::create_team(&store, &other, "ops", "Operations", "#456").unwrap();
    let m = |e: &str, id: &str, data: Value| store.mutate(&admin, None, &[mutation(e, id, "create", data)]).map_err(|e| e.message).unwrap();
    m("labels", "bug", json!({"name": "Bug", "color": "#f00"}));
    m("issues", "a", json!({"team_id": eng, "title": "Crash on start", "priority": 1, "label_ids": ["bug"]}));
    m("issues", "b", json!({"team_id": eng, "title": "Polish", "priority": 4}));
    m("issues", "c", json!({"team_id": ops, "title": "Rota"}));
    m("issue_relations", "r", json!({"issue_id": "a", "related_issue_id": "b", "type": "blocks"}));

    let boot = store.bootstrap_for(&admin).unwrap();
    let snap = Snapshot::from_entities(&boot["entities"], Some(&admin));
    let now = tangent_server::time::system_ms();
    let utc = TimeZone::UTC;
    let run = |f: Value| snap.matching(&ViewFilter::parse(&f).unwrap(), now, &utc);

    let my_teams = run(json!({"match": "all", "conditions": [{"field": "team", "op": "in", "values": ["@myTeams"]}]}));
    let admin_teams: Vec<&str> = boot["entities"]["team_members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["user_id"] == admin.as_str())
        .map(|m| m["team_id"].as_str().unwrap())
        .collect();
    let mut expect: Vec<String> = ["a", "b", "c"]
        .iter()
        .filter(|id| admin_teams.contains(&snap.issue(id).unwrap()["team_id"].as_str().unwrap()))
        .map(|s| s.to_string())
        .collect();
    expect.sort();
    assert_eq!(my_teams, expect);
    assert_eq!(
        run(json!({"match": "any", "conditions": [], "groups": [
            {"match": "all", "conditions": [{"field": "label", "op": "includesAll", "values": ["bug"]}, {"field": "relation", "op": "in", "values": ["blocking"]}]},
            {"match": "all", "conditions": [{"field": "priority", "op": "in", "values": ["4"]}, {"field": "relation", "op": "in", "values": ["blocked"]}]}
        ]})),
        ["a", "b"]
    );
    // The default states: new issues sit in a state whose type the filter can name.
    let types = run(json!({"conditions": [{"field": "statusType", "op": "notIn", "values": ["completed", "canceled"]}, {"field": "createdAt", "op": "on", "values": ["today"]}]}));
    assert_eq!(types, ["a", "b", "c"]);
}

#[test]
fn views_store_nested_filters_and_reject_broken_ones() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", None, "#000").unwrap();
    let nested = json!({"match": "all", "timeZone": "Europe/Zurich", "conditions": [{"field": "label", "op": "includesAll", "values": ["x"]}],
        "groups": [{"match": "any", "conditions": [{"field": "startedAt", "op": "on", "values": ["today"]}], "groups": [{"match": "all", "conditions": []}]}]});
    let save = |id: &str, filters: Value| {
        store.mutate(&admin, None, &[mutation("views", id, "create", json!({"name": id, "filters": filters, "display": {"reverse": true, "groupOrder": ["a"]}}))]).map_err(|e| e.message)
    };
    save("ok", nested.clone()).unwrap();
    let stored = store.bootstrap_for(&admin).unwrap()["entities"]["views"].as_array().unwrap().iter().find(|v| v["id"] == "ok").cloned().unwrap();
    assert_eq!(stored["filters"], nested);
    assert!(ViewFilter::parse(&stored["filters"]).is_ok());
    let bad_group = json!({"match": "all", "conditions": [], "groups": [{"match": "sometimes"}]});
    assert!(save("bad1", bad_group).unwrap_err().contains("match"));
    assert!(save("bad2", json!({"conditions": [], "groups": {"match": "all"}})).unwrap_err().contains("groups"));
    assert!(save("bad3", json!({"conditions": [], "timeZone": 5})).unwrap_err().contains("timeZone"));
    assert!(save("bad4", json!({"conditions": [], "groups": [{"conditions": [{"field": 1, "op": "in"}]}]})).unwrap_err().contains("field"));
    // Groups nest 8 deep below the top level (ViewFilter.maxGroupDepth in the app), not 9.
    let nest = |levels: usize| (0..levels).fold(json!({"match": "all", "conditions": []}), |inner, _| json!({"match": "any", "conditions": [], "groups": [inner]}));
    save("deep8", nest(8)).unwrap();
    assert!(save("deep9", nest(9)).unwrap_err().contains("too deeply"));
}

/// A suggested or dismissed pull request (GIT-18) is not a linked one: the "has a pull request"
/// filter leaves those issues out.
#[test]
fn suggested_and_dismissed_pull_requests_do_not_count_as_linked() {
    let issue = |id: &str| json!({"id": id, "team_id": "t1", "number": 1, "title": id, "state_id": "s1", "priority": 0, "sort_order": 1, "label_ids": [], "created_at": "2026-11-01T10:00:00.000Z"});
    let pr = |id: &str, issue: &str, link: Option<&str>| {
        let mut meta = json!({"provider": "github", "state": "open"});
        if let Some(l) = link {
            meta["link"] = json!(l);
        }
        json!({"id": id, "issue_id": issue, "kind": "pull_request", "url": format!("https://github.com/o/r/pull/{id}"), "metadata": meta})
    };
    let entities = json!({
        "teams": [{"id": "t1", "key": "T", "name": "T"}],
        "workflow_states": [{"id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted"}],
        "issues": [issue("linked"), issue("old"), issue("suggested"), issue("dismissed")],
        "attachments": [pr("1", "linked", Some("closes")), pr("2", "old", None), pr("3", "suggested", Some("suggested")), pr("4", "dismissed", Some("dismissed"))],
    });
    let snap = Snapshot::from_entities(&entities, None);
    let filter = ViewFilter::parse(&json!({"match": "all", "conditions": [{"field": "link", "op": "includesAll", "values": ["pull_request"]}]})).unwrap();
    let mut got = snap.matching(&filter, ms("2026-12-08T00:00:00Z"), &TimeZone::UTC);
    got.sort();
    assert_eq!(got, vec!["linked".to_string(), "old".to_string()]);
}
