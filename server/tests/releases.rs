//! Release pipelines, stages, releases, issues in releases, release notes and the changelog
//! (`releases.rs`, RLS-01 to RLS-03, RLS-06 to RLS-09, RLS-12, RLS-14), automations on release
//! events (AUTO-12) and the release filters (RLS-09).

use serde_json::{Value, json};
use tangent_server::auth;
use tangent_server::releases;
use tangent_server::store::{Mutation, Op};
use tangent_server::viewfilter::{Snapshot, ViewFilter};
use tangent_server::{Store, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn row(store: &Store, entity: &str, id: &str) -> Value {
    rows(store, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
}

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

struct W {
    store: Store,
    ada: String,
    mo: String,
    eng: String,
}

fn setup() -> W {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#111").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let mo = store.create_user("Mo Member", Some("mo@example.com"), "#222").unwrap();
    auth::set_role(&store, &mo, "member").unwrap();
    let (eng, _) = seed::create_team(&store, &ada, "ENG", "Engineering", "#123").unwrap();
    one(&store, &ada, "team_members", &id(), "create", json!({"team_id": eng, "user_id": mo})).unwrap();
    W { store, ada, mo, eng }
}

fn pipeline(w: &W, name: &str, kind: &str) -> String {
    let p = id();
    one(&w.store, &w.ada, "release_pipelines", &p, "create", json!({"name": name, "type": kind})).unwrap();
    p
}

fn stage(w: &W, pipeline: &str, name: &str) -> String {
    rows(&w.store, "release_stages")
        .into_iter()
        .find(|s| s["pipeline_id"] == pipeline && s["name"] == name)
        .unwrap_or_else(|| panic!("no stage {name}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn issue(w: &W, title: &str) -> String {
    let i = id();
    one(&w.store, &w.mo, "issues", &i, "create", json!({"team_id": w.eng, "title": title})).unwrap();
    i
}

fn releases_of(w: &W, issue: &str) -> Vec<String> {
    rows(&w.store, "issue_releases").into_iter().filter(|r| r["issue_id"] == issue).map(|r| r["release_id"].as_str().unwrap().to_string()).collect()
}

fn sync(w: &W, pipeline: &str, version: Option<&str>, sha: Option<&str>, issues: &[&str]) -> Result<String, String> {
    let ids: Vec<String> = issues.iter().map(|s| s.to_string()).collect();
    releases::sync_as(&w.store, &w.mo, pipeline, version, sha, &ids).unwrap()
}

// MARK: pipelines and stages (RLS-01, RLS-02, RLS-03)

#[test]
fn pipelines_are_continuous_or_scheduled_and_get_stages() {
    let w = setup();
    let web = pipeline(&w, "Web app", "continuous");
    let ios = pipeline(&w, "iOS", "scheduled");
    let p = row(&w.store, "release_pipelines", &web);
    assert_eq!(p["type"], "continuous");
    assert_eq!(p["is_production"], true, "pipelines target production unless told otherwise");
    assert_eq!(p["slug_id"], "web-app");
    assert_eq!(p["creator_id"], w.ada.as_str(), "admins manage pipelines (RLS-04)");
    assert!(one(&w.store, &w.ada, "release_pipelines", &id(), "create", json!({"name": "Bad", "type": "nightly"})).unwrap_err().contains("continuous or scheduled"));
    // A second pipeline with the same name gets its own slug.
    let again = pipeline(&w, "Web app", "continuous");
    assert_eq!(row(&w.store, "release_pipelines", &again)["slug_id"], "web-app-2");
    // Both kinds start with planned, started, completed and canceled stages, in that order.
    for pl in [&web, &ios] {
        let mut st: Vec<Value> = rows(&w.store, "release_stages").into_iter().filter(|s| s["pipeline_id"] == pl.as_str()).collect();
        st.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
        let types: Vec<&str> = st.iter().map(|s| s["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["planned", "started", "completed", "canceled"]);
    }
    // The type is fixed once made.
    assert!(one(&w.store, &w.ada, "release_pipelines", &web, "update", json!({"type": "scheduled"})).unwrap_err().contains("cannot change"));
    // Scheduled pipelines add started stages; continuous ones keep theirs.
    let qa = id();
    one(&w.store, &w.ada, "release_stages", &qa, "create", json!({"pipeline_id": ios, "name": "Code freeze", "type": "started", "color": "#F2994A"})).unwrap();
    let pos = |s: &str| row(&w.store, "release_stages", s)["position"].as_f64().unwrap();
    assert!(pos(&qa) > pos(&stage(&w, &ios, "In progress")) && pos(&qa) < pos(&stage(&w, &ios, "Released")), "new started stages sit after the others");
    assert!(one(&w.store, &w.ada, "release_stages", &id(), "create", json!({"pipeline_id": web, "name": "QA", "type": "started"})).unwrap_err().contains("scheduled"));
    assert!(one(&w.store, &w.ada, "release_stages", &id(), "create", json!({"pipeline_id": ios, "name": "Done 2", "type": "completed"})).unwrap_err().contains("started"));
    // Only started stages are edited.
    let released = stage(&w, &ios, "Released");
    assert!(one(&w.store, &w.ada, "release_stages", &released, "update", json!({"name": "Shipped"})).unwrap_err().contains("started"));
    one(&w.store, &w.ada, "release_stages", &qa, "update", json!({"name": "Freeze"})).unwrap();
}

#[test]
fn only_started_stages_freeze_and_one_stays_open() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    let progress = stage(&w, &ios, "In progress");
    let planned = stage(&w, &ios, "Planned");
    assert!(one(&w.store, &w.ada, "release_stages", &planned, "update", json!({"frozen": true})).unwrap_err().contains("started"));
    assert!(one(&w.store, &w.ada, "release_stages", &progress, "update", json!({"frozen": true})).unwrap_err().contains("unfrozen"), "the last open started stage can't freeze");
    let freeze = id();
    one(&w.store, &w.ada, "release_stages", &freeze, "create", json!({"pipeline_id": ios, "name": "Code freeze", "type": "started", "frozen": true})).unwrap();
    assert_eq!(row(&w.store, "release_stages", &freeze)["frozen"], true);
    // A stage with releases, or the last started one, can't go.
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.2", "stage_id": freeze})).unwrap();
    assert!(one(&w.store, &w.ada, "release_stages", &freeze, "delete", json!({})).unwrap_err().contains("releases"));
    assert!(one(&w.store, &w.ada, "release_stages", &progress, "delete", json!({})).unwrap_err().contains("unfrozen"));
    assert!(one(&w.store, &w.ada, "release_stages", &planned, "delete", json!({})).unwrap_err().contains("started"));
}

#[test]
fn a_frozen_stage_rejects_automatic_adds_but_not_explicit_ones() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    let freeze = id();
    one(&w.store, &w.ada, "release_stages", &freeze, "create", json!({"pipeline_id": ios, "name": "Code freeze", "type": "started"})).unwrap();
    let r42 = id();
    one(&w.store, &w.mo, "releases", &r42, "create", json!({"pipeline_id": ios, "name": "4.2", "version": "4.2.0", "stage_id": stage(&w, &ios, "In progress")})).unwrap();
    let a = issue(&w, "Crash on launch");
    assert_eq!(sync(&w, &ios, None, Some("abc123"), &[&a]).unwrap(), r42, "an open started release collects new issues");
    assert_eq!(releases_of(&w, &a), [r42.clone()]);
    assert_eq!(rows(&w.store, "issue_releases").iter().find(|x| x["issue_id"] == a.as_str()).unwrap()["source"], "sync");
    // Freeze 4.2: the next automatic add skips it and starts a new release.
    one(&w.store, &w.mo, "releases", &r42, "update", json!({"stage_id": freeze})).unwrap();
    one(&w.store, &w.ada, "release_stages", &freeze, "update", json!({"frozen": true})).unwrap();
    let b = issue(&w, "Typo in settings");
    let next = sync(&w, &ios, None, Some("def456"), &[&b]).unwrap();
    assert_ne!(next, r42, "frozen 4.2 takes no automatic adds");
    assert!(!releases_of(&w, &b).contains(&r42));
    assert_eq!(row(&w.store, "releases", &next)["stage_id"], stage(&w, &ios, "In progress"));
    // Naming the version still reaches the frozen release, and people can add by hand.
    let c = issue(&w, "Hotfix");
    assert_eq!(sync(&w, &ios, Some("4.2.0"), None, &[&c]).unwrap(), r42);
    let d = issue(&w, "Manual pick");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": d, "release_id": r42})).unwrap();
    assert!(releases_of(&w, &d).contains(&r42));
    // The same issue twice is refused.
    assert!(one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": d, "release_id": r42})).unwrap_err().contains("already"));
}

#[test]
fn continuous_syncs_make_completed_releases_and_reuse_the_same_version() {
    let w = setup();
    let web = pipeline(&w, "Web app", "continuous");
    let a = issue(&w, "One");
    let r = sync(&w, &web, None, Some("0123456789abcdef"), &[&a]).unwrap();
    let rel = row(&w.store, "releases", &r);
    assert_eq!(rel["status"], "completed");
    assert_eq!(rel["name"], "0123456");
    assert_eq!(rel["commit_sha"], "0123456789abcdef");
    assert!(rel["completed_at"].is_string());
    let b = issue(&w, "Two");
    assert_eq!(sync(&w, &web, None, Some("0123456789abcdef"), &[&b]).unwrap(), r, "a repeated sync reuses the release");
    assert_ne!(sync(&w, &web, Some("v2"), Some("feedface"), &[&b]).unwrap(), r);
}

// MARK: releases (RLS-08)

#[test]
fn releases_follow_their_stage_and_keep_versions_unique() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.3", "version": "4.3.0", "commit_sha": "cafe", "target_date": "2027-01-15", "stage_id": stage(&w, &ios, "Planned")})).unwrap();
    let rel = row(&w.store, "releases", &r);
    assert_eq!(rel["status"], "planned");
    assert!(rel["started_at"].is_null());
    assert!(one(&w.store, &w.mo, "releases", &id(), "create", json!({"pipeline_id": ios, "name": "Dup", "version": "4.3.0"})).unwrap_err().contains("version"));
    assert!(one(&w.store, &w.mo, "releases", &id(), "create", json!({"pipeline_id": ios, "name": "Bad date", "target_date": "soon"})).unwrap_err().contains("YYYY-MM-DD"));
    let web = pipeline(&w, "Web", "continuous");
    assert!(one(&w.store, &w.mo, "releases", &r, "update", json!({"stage_id": stage(&w, &web, "Released")})).unwrap_err().contains("pipeline"));
    w.store.set_now(Some(1_800_000_000_000));
    one(&w.store, &w.mo, "releases", &r, "update", json!({"stage_id": stage(&w, &ios, "In progress")})).unwrap();
    let rel = row(&w.store, "releases", &r);
    assert_eq!(rel["status"], "started");
    assert!(rel["started_at"].is_string());
    assert_eq!(rel["start_date"], "2027-01-15", "start date set to today on first start");
    one(&w.store, &w.mo, "releases", &r, "update", json!({"stage_id": stage(&w, &ios, "Released")})).unwrap();
    assert!(row(&w.store, "releases", &r)["completed_at"].is_string());
    one(&w.store, &w.mo, "releases", &r, "update", json!({"stage_id": stage(&w, &ios, "In progress")})).unwrap();
    assert!(row(&w.store, "releases", &r)["completed_at"].is_null(), "leaving completed clears it");
    // Deleting a release takes its issue links.
    let a = issue(&w, "A");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": a, "release_id": r})).unwrap();
    one(&w.store, &w.mo, "releases", &r, "delete", json!({})).unwrap();
    assert!(releases_of(&w, &a).is_empty());
    // A trashed issue purged later takes its links too.
    let r2 = id();
    one(&w.store, &w.mo, "releases", &r2, "create", json!({"pipeline_id": ios, "name": "4.4"})).unwrap();
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": a, "release_id": r2})).unwrap();
    one(&w.store, &w.ada, "issues", &a, "delete", json!({})).unwrap();
    assert!(rows(&w.store, "issue_releases").iter().all(|x| x["issue_id"] != a.as_str()));
}

// MARK: delete, restore, purge (RLS-06) and the limit (RLS-07)

#[test]
fn deleted_pipelines_restore_within_30_days_then_purge_with_their_releases() {
    let w = setup();
    let t0 = 1_800_000_000_000i64;
    w.store.set_now(Some(t0));
    let ios = pipeline(&w, "iOS", "scheduled");
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.2"})).unwrap();
    assert!(one(&w.store, &w.ada, "release_pipelines", &ios, "delete", json!({})).unwrap_err().contains("Recently deleted"));
    one(&w.store, &w.ada, "release_pipelines", &ios, "update", json!({"deleted_at": "2027-01-15T08:00:00.000Z"})).unwrap();
    assert!(row(&w.store, "release_pipelines", &ios)["deleted_at"].is_string());
    // While deleted nothing in it changes.
    assert!(one(&w.store, &w.mo, "releases", &id(), "create", json!({"pipeline_id": ios, "name": "4.3"})).unwrap_err().contains("deleted"));
    assert!(one(&w.store, &w.ada, "release_pipelines", &ios, "update", json!({"name": "x"})).unwrap_err().contains("deleted"));
    // Restore within 30 days.
    w.store.set_now(Some(t0 + 10 * 86_400_000));
    w.store.tick().unwrap();
    one(&w.store, &w.ada, "release_pipelines", &ios, "update", json!({"deleted_at": null})).unwrap();
    assert!(row(&w.store, "release_pipelines", &ios)["deleted_at"].is_null());
    assert!(!row(&w.store, "releases", &r).is_null());
    // Delete again; 29 days later it is still there, after 30 it is gone with its releases.
    one(&w.store, &w.ada, "release_pipelines", &ios, "update", json!({"deleted_at": "now"})).unwrap();
    w.store.set_now(Some(t0 + 39 * 86_400_000));
    w.store.tick().unwrap();
    assert!(!row(&w.store, "release_pipelines", &ios).is_null());
    w.store.set_now(Some(t0 + 41 * 86_400_000));
    let ops = w.store.tick().unwrap();
    assert!(row(&w.store, "release_pipelines", &ios).is_null());
    assert!(row(&w.store, "releases", &r).is_null());
    assert!(rows(&w.store, "release_stages").iter().all(|s| s["pipeline_id"] != ios.as_str()));
    assert!(ops.iter().any(|o| o.entity == "releases" && o.kind == "delete"), "replicas hear about the purge");
}

#[test]
fn an_admin_set_limit_caps_active_pipelines() {
    let w = setup();
    assert_eq!(releases::pipeline_limit(&w.store).unwrap(), None, "no limit unless an admin sets one");
    releases::set_pipeline_limit(&w.store, Some(2)).unwrap();
    let a = pipeline(&w, "A", "continuous");
    pipeline(&w, "B", "continuous");
    assert!(one(&w.store, &w.ada, "release_pipelines", &id(), "create", json!({"name": "C"})).unwrap_err().contains("limit of 2"));
    // A deleted pipeline frees its place; restoring it needs one.
    one(&w.store, &w.ada, "release_pipelines", &a, "update", json!({"deleted_at": "now"})).unwrap();
    let c = pipeline(&w, "C", "continuous");
    assert!(one(&w.store, &w.ada, "release_pipelines", &a, "update", json!({"deleted_at": null})).unwrap_err().contains("limit of 2"));
    releases::set_pipeline_limit(&w.store, None).unwrap();
    one(&w.store, &w.ada, "release_pipelines", &a, "update", json!({"deleted_at": null})).unwrap();
    assert!(!row(&w.store, "release_pipelines", &c).is_null());
}

// MARK: notes and the changelog (RLS-12, RLS-14)

#[test]
fn release_notes_cover_releases_of_their_pipeline() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    let web = pipeline(&w, "Web", "continuous");
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.2"})).unwrap();
    let n = id();
    one(&w.store, &w.mo, "release_notes", &n, "create", json!({"pipeline_id": ios, "title": "Spring update", "content": "Faster sync.", "release_ids": [r]})).unwrap();
    let note = row(&w.store, "release_notes", &n);
    assert_eq!(note["generated"], false);
    assert_eq!(note["creator_id"], w.mo.as_str());
    assert!(one(&w.store, &w.mo, "release_notes", &id(), "create", json!({"pipeline_id": web, "content": "x", "release_ids": [r]})).unwrap_err().contains("pipeline"));
    assert!(one(&w.store, &w.mo, "release_notes", &id(), "create", json!({"pipeline_id": ios, "content": "x", "release_ids": []})).unwrap_err().contains("at least one"));
    // Deleting the release drops it from the note.
    one(&w.store, &w.mo, "releases", &r, "delete", json!({})).unwrap();
    assert_eq!(row(&w.store, "release_notes", &n)["release_ids"], json!([]));
}

#[test]
fn production_releases_fill_the_changelog_automatically() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    // Carry-over (RLS-05, on by default) would move these open issues on to the next release.
    one(&w.store, &w.ada, "release_pipelines", &ios, "update", json!({"auto_changelog": true, "carry_over": false})).unwrap();
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.2", "description": "Spring cleaning."})).unwrap();
    let a = issue(&w, "Crash on launch");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": a, "release_id": r})).unwrap();
    assert!(rows(&w.store, "release_notes").is_empty(), "nothing until it ships");
    one(&w.store, &w.mo, "releases", &r, "update", json!({"stage_id": stage(&w, &ios, "Released")})).unwrap();
    let notes = rows(&w.store, "release_notes");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["generated"], true);
    assert_eq!(notes[0]["release_ids"], json!([r]));
    assert_eq!(notes[0]["title"], "4.2");
    // The description is the text; the issues are listed by reference (each reader gets those of
    // the teams they see: tests/wave12_fixes.rs).
    assert_eq!(notes[0]["content"], "Spring cleaning.");
    let listed = |n: &Value| n["issues"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(listed(&notes[0]), vec![a.clone()]);
    assert_eq!(notes[0]["issues"][0]["team_id"], w.eng.as_str());
    // A later issue refreshes the generated note; a person's edit stops that.
    let b = issue(&w, "Late fix");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": b, "release_id": r})).unwrap();
    assert_eq!(listed(&rows(&w.store, "release_notes")[0]), vec![a.clone(), b.clone()]);
    let nid = notes[0]["id"].as_str().unwrap().to_string();
    one(&w.store, &w.mo, "release_notes", &nid, "update", json!({"content": "Hand written."})).unwrap();
    assert_eq!(row(&w.store, "release_notes", &nid)["generated"], false);
    let c = issue(&w, "Even later");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": c, "release_id": r})).unwrap();
    assert_eq!(row(&w.store, "release_notes", &nid)["content"], "Hand written.");
    assert_eq!(listed(&row(&w.store, "release_notes", &nid)), vec![a.clone(), b.clone()], "an edited note stops refreshing");
    // A pipeline that is not production never fills in by itself.
    let staging = pipeline(&w, "Staging", "continuous");
    one(&w.store, &w.ada, "release_pipelines", &staging, "update", json!({"auto_changelog": true, "is_production": false})).unwrap();
    sync(&w, &staging, None, Some("aaaa"), &[&a]).unwrap();
    assert_eq!(rows(&w.store, "release_notes").len(), 1);
    // A production continuous pipeline fills in on each sync.
    let web = pipeline(&w, "Web", "continuous");
    one(&w.store, &w.ada, "release_pipelines", &web, "update", json!({"auto_changelog": true})).unwrap();
    sync(&w, &web, None, Some("bbbbbbbbbb"), &[&a, &b]).unwrap();
    let web_note = rows(&w.store, "release_notes").into_iter().find(|n| n["pipeline_id"] == web.as_str()).unwrap();
    assert_eq!(listed(&web_note), vec![a, b]);
}

// MARK: filters (RLS-09)

#[test]
fn issue_filters_narrow_by_release_pipeline_and_stage() {
    let w = setup();
    let ios = pipeline(&w, "iOS", "scheduled");
    let r = id();
    one(&w.store, &w.mo, "releases", &r, "create", json!({"pipeline_id": ios, "name": "4.2"})).unwrap();
    let a = issue(&w, "In release");
    let b = issue(&w, "Not in release");
    one(&w.store, &w.mo, "issue_releases", &id(), "create", json!({"issue_id": a, "release_id": r})).unwrap();
    let ents = w.store.bootstrap().unwrap()["entities"].clone();
    let snap = Snapshot::from_entities(&ents, None);
    let tz = jiff::tz::TimeZone::UTC;
    let f = |v: Value| snap.matching(&ViewFilter::parse(&v).unwrap(), 0, &tz);
    assert_eq!(f(json!({"conditions": [{"field": "release", "op": "in", "values": [r]}]})), [a.clone()]);
    assert_eq!(f(json!({"conditions": [{"field": "releasePipeline", "op": "in", "values": [ios]}]})), [a.clone()]);
    assert_eq!(f(json!({"conditions": [{"field": "releaseStage", "op": "in", "values": [stage(&w, &ios, "In progress")]}]})), [a.clone()]);
    assert_eq!(f(json!({"conditions": [{"field": "release", "op": "empty"}]})), [b.clone()]);
    // A saved view keeps such a filter.
    one(&w.store, &w.mo, "views", &id(), "create", json!({"name": "In 4.2", "filters": {"conditions": [{"field": "release", "op": "in", "values": [r]}]}, "shared": true})).unwrap();
}
