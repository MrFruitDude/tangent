//! Project templates and page templates (project_templates.rs): applying a template makes the
//! project, its milestones, initiative links, issues and sub-issues in one batch; scope rules;
//! the team default; and who sees templates.

use serde_json::{Value, json};
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

struct W {
    store: Store,
    owner: String,
    mia: String,
    gus: String,
    tng: String,
    tng_states: Vec<(String, String)>,
    oth: String,
    sec: String,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#222").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let gus = store.create_user("Gus Guest", Some("gus@example.com"), "#333").unwrap();
    auth::set_role(&store, &gus, "guest").unwrap();
    let (tng, tng_states) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &owner, "OTH", "Other", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus)] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    W { store, owner, mia, gus, tng, tng_states, oth, sec }
}

fn rows(store: &Store, entity: &str) -> Vec<Value> {
    store.bootstrap().unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn rows_for(store: &Store, user: &str, entity: &str) -> Vec<Value> {
    store.bootstrap_for(user).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
}

fn state(w: &W, name: &str) -> String {
    w.tng_states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap()
}

/// An issue template with placeholder text, presets and a sub-issue, as Settings › Templates
/// makes one (ISS-44), for template issues to reuse (PROJ-36).
fn bug_template(w: &W) -> String {
    let id = uid();
    w.store
        .mutate(&w.owner, None, &[m("templates", &id, "create", json!({
            "name": "Bug report", "team_id": w.tng, "title": "Bug: {{what broke}}", "body": "## What happened\n{{Describe it}}\n\n## Expected",
            "fields": {"state_id": state(w, "Todo"), "priority": 2}, "children": [{"title": "Write a regression test"}]
        }))])
        .unwrap();
    id
}

fn initiative(w: &W) -> String {
    w.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let id = uid();
    w.store.mutate(&w.owner, None, &[m("initiatives", &id, "create", json!({"name": "Grow the user base"}))]).unwrap();
    id
}

#[test]
fn applying_a_project_template_makes_every_row_in_one_batch() {
    let w = world();
    let bug = bug_template(&w);
    let init = initiative(&w);
    let tpl = uid();
    w.store
        .mutate(&w.owner, None, &[m("project_templates", &tpl, "create", json!({
            "name": "Feature launch", "team_id": w.tng,
            "project": {"description": "## Goal", "status": "planned", "priority": 2, "lead_id": w.mia, "member_ids": [w.mia, w.owner],
                        "team_ids": [w.tng, w.oth], "initiative_ids": [init]},
            "milestones": [{"name": "Plan"}, {"name": "Ship", "description": "Out to everyone"}],
            "issues": [
                {"title": "Write the launch plan", "milestone": "Plan", "fields": {"priority": 1, "assignee_id": w.mia},
                 "children": [{"title": "List the channels"}, {"title": "Draft the announcement", "fields": {"priority": 3}}]},
                {"template_id": bug, "milestone": "ship"},
            ]
        }))])
        .unwrap();
    // Nothing exists yet but the template.
    assert!(rows(&w.store, "projects").is_empty());

    let pid = uid();
    let ops = w.store.mutate(&w.owner, None, &[m("projects", &pid, "create", json!({"name": "Launch: dark mode", "template_id": tpl}))]).unwrap();

    // One batch: every op carries the one mutation, and the op log holds them all.
    let by_entity = |e: &str| ops.iter().filter(|o| o.entity == e && o.data.is_some()).count();
    assert_eq!(by_entity("projects"), 1);
    assert_eq!(by_entity("milestones"), 2);
    assert_eq!(by_entity("initiative_projects"), 1);
    assert!(ops.iter().filter(|o| o.entity == "issues").count() >= 5);

    let project = rows(&w.store, "projects").into_iter().find(|p| p["id"] == pid).unwrap();
    assert_eq!(project["name"], "Launch: dark mode", "the mutation's own name wins");
    assert_eq!(project["description"], "## Goal");
    assert_eq!(project["status"], "planned");
    assert_eq!(project["priority"], 2);
    assert_eq!(project["lead_id"], w.mia);
    assert_eq!(project["member_ids"], json!([w.mia, w.owner]));
    assert_eq!(project["team_ids"], json!([w.tng, w.oth]));
    assert_eq!(project["template_id"], tpl);

    let milestones: Vec<Value> = rows(&w.store, "milestones").into_iter().filter(|ms| ms["project_id"] == pid).collect();
    let ms_id = |n: &str| milestones.iter().find(|x| x["name"] == n).unwrap()["id"].clone();
    assert_eq!(milestones.len(), 2);
    assert_eq!(milestones.iter().find(|x| x["name"] == "Ship").unwrap()["description"], "Out to everyone");
    let links = rows(&w.store, "initiative_projects");
    assert!(links.iter().any(|l| l["initiative_id"] == init && l["project_id"] == pid));

    let issues: Vec<Value> = rows(&w.store, "issues").into_iter().filter(|i| i["project_id"] == pid).collect();
    let by_title = |t: &str| issues.iter().find(|i| i["title"] == t).unwrap_or_else(|| panic!("no issue {t}: {issues:#?}")).clone();
    assert_eq!(issues.len(), 5, "{issues:#?}");
    let plan = by_title("Write the launch plan");
    assert_eq!(plan["team_id"], w.tng);
    assert_eq!(plan["milestone_id"], ms_id("Plan"));
    assert_eq!(plan["priority"], 1);
    assert_eq!(plan["assignee_id"], w.mia);
    for sub in ["List the channels", "Draft the announcement"] {
        let s = by_title(sub);
        assert_eq!(s["parent_id"], plan["id"], "{sub} is a sub-issue");
        assert_eq!(s["milestone_id"], ms_id("Plan"));
    }
    assert_eq!(by_title("Draft the announcement")["priority"], 3);
    // The reused issue template: its title and starter text (prompts removed), presets,
    // provenance and its own sub-issue.
    let bug_issue = by_title("Bug:");
    assert_eq!(bug_issue["description"], "## What happened\n\n\n## Expected");
    assert_eq!(bug_issue["state_id"], state(&w, "Todo"));
    assert_eq!(bug_issue["priority"], 2);
    assert_eq!(bug_issue["template_id"], bug);
    assert_eq!(bug_issue["milestone_id"], ms_id("Ship"));
    let test = by_title("Write a regression test");
    assert_eq!(test["parent_id"], bug_issue["id"]);
    assert_eq!(test["template_id"], bug);
}

#[test]
fn a_failing_template_issue_leaves_nothing_behind() {
    let w = world();
    let tpl = uid();
    // A workspace template whose issue names no team, for a project with no team: the issue
    // has nowhere to go, which refuses the whole create.
    w.store
        .mutate(&w.owner, None, &[m("project_templates", &tpl, "create", json!({
            "name": "Teamless", "milestones": [{"name": "One"}],
            "issues": [{"title": "Nowhere"}]
        }))])
        .unwrap();
    let before = rows(&w.store, "issues").len();
    let err = w.store.mutate(&w.owner, None, &[m("projects", &uid(), "create", json!({"name": "Try", "template_id": tpl}))]).unwrap_err();
    assert!(err.message.contains("needs a team"), "{}", err.message);
    assert!(rows(&w.store, "projects").is_empty());
    assert!(rows(&w.store, "milestones").is_empty());
    assert_eq!(rows(&w.store, "issues").len(), before);
}

#[test]
fn template_scope_rules() {
    let w = world();
    // A workspace template cannot preset a team's status on an issue that names no team...
    let err = w
        .store
        .mutate(&w.owner, None, &[m("project_templates", &uid(), "create", json!({"name": "W", "issues": [{"title": "x", "fields": {"state_id": state(&w, "Todo")}}]}))])
        .unwrap_err();
    assert!(err.message.contains("workspace template"), "{}", err.message);
    // ...but may when the issue is filed in that team.
    w.store
        .mutate(&w.owner, None, &[m("project_templates", &uid(), "create", json!({"name": "W2", "issues": [{"title": "x", "team_id": w.tng, "fields": {"state_id": state(&w, "Todo")}}]}))])
        .unwrap();
    // Issues name template milestones only; project and milestone presets are refused.
    let err = w
        .store
        .mutate(&w.owner, None, &[m("project_templates", &uid(), "create", json!({"name": "W3", "issues": [{"title": "x", "milestone": "Nope"}]}))])
        .unwrap_err();
    assert!(err.message.contains("milestone"), "{}", err.message);
    let err = w
        .store
        .mutate(&w.owner, None, &[m("project_templates", &uid(), "create", json!({"name": "W4", "project": {"status": "someday"}}))])
        .unwrap_err();
    assert!(err.message.contains("status"), "{}", err.message);

    // A team template is for that team's projects.
    let team_tpl = uid();
    w.store.mutate(&w.owner, None, &[m("project_templates", &team_tpl, "create", json!({"name": "TNG only", "team_id": w.tng, "project": {"status": "started"}}))]).unwrap();
    let err = w.store.mutate(&w.owner, None, &[m("projects", &uid(), "create", json!({"name": "P", "team_ids": [w.oth], "template_id": team_tpl}))]).unwrap_err();
    assert!(err.message.contains("another team"), "{}", err.message);
    // Without teams of its own, the project joins the template's team.
    let pid = uid();
    w.store.mutate(&w.owner, None, &[m("projects", &pid, "create", json!({"name": "P", "template_id": team_tpl}))]).unwrap();
    let p = rows(&w.store, "projects").into_iter().find(|p| p["id"] == pid).unwrap();
    assert_eq!(p["team_ids"], json!([w.tng]));
    assert_eq!(p["status"], "started");
    // The template that made a project is fixed.
    let err = w.store.mutate(&w.owner, None, &[m("projects", &pid, "update", json!({"template_id": null}))]).unwrap_err();
    assert!(err.message.contains("cannot change"), "{}", err.message);
}

#[test]
fn team_default_project_template() {
    let w = world();
    let mine = uid();
    let other = uid();
    let ws_tpl = uid();
    w.store
        .mutate(&w.owner, None, &[
            m("project_templates", &mine, "create", json!({"name": "Mine", "team_id": w.tng})),
            m("project_templates", &other, "create", json!({"name": "Theirs", "team_id": w.oth})),
            m("project_templates", &ws_tpl, "create", json!({"name": "Everyone"})),
        ])
        .unwrap();
    let err = w.store.mutate(&w.owner, None, &[m("teams", &w.tng, "update", json!({"default_project_template_id": other}))]).unwrap_err();
    assert!(err.message.contains("default project template"), "{}", err.message);
    w.store.mutate(&w.owner, None, &[m("teams", &w.tng, "update", json!({"default_project_template_id": ws_tpl}))]).unwrap();
    w.store.mutate(&w.owner, None, &[m("teams", &w.tng, "update", json!({"default_project_template_id": mine}))]).unwrap();
    let team = |id: &str| rows(&w.store, "teams").into_iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(team(&w.tng)["default_project_template_id"], mine);
    // Moving it to another team while it is TNG's default is refused; deleting it clears it.
    let err = w.store.mutate(&w.owner, None, &[m("project_templates", &mine, "update", json!({"team_id": w.oth}))]).unwrap_err();
    assert!(err.message.contains("default"), "{}", err.message);
    let ops = w.store.mutate(&w.owner, None, &[m("project_templates", &mine, "delete", json!({}))]).unwrap();
    assert!(ops.iter().any(|o| o.entity == "teams" && o.id == w.tng));
    assert!(team(&w.tng)["default_project_template_id"].is_null());
}

#[test]
fn templates_follow_their_team_and_page_templates_are_checked() {
    let w = world();
    let sec_tpl = uid();
    let ws_doc = uid();
    let tng_doc = uid();
    w.store
        .mutate(&w.owner, None, &[
            m("project_templates", &sec_tpl, "create", json!({"name": "Secret plan", "team_id": w.sec})),
            m("document_templates", &ws_doc, "create", json!({"name": "Meeting notes", "title": "Meeting notes", "icon": "📝", "body": "## Agenda"})),
            m("document_templates", &tng_doc, "create", json!({"name": "Spec", "team_id": w.tng, "body": null})),
        ])
        .unwrap();
    let ids = |user: &str, entity: &str| rows_for(&w.store, user, entity).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(!ids(&w.mia, "project_templates").contains(&sec_tpl), "Mia is not in SEC");
    assert!(ids(&w.owner, "project_templates").contains(&sec_tpl));
    assert!(ids(&w.mia, "document_templates").contains(&ws_doc));
    assert!(ids(&w.gus, "document_templates").contains(&tng_doc), "a guest of TNG sees its templates");
    assert!(!ids(&w.gus, "document_templates").contains(&ws_doc), "workspace templates are kept from guests");
    // Mia cannot apply a template she cannot see.
    let err = w.store.mutate(&w.mia, None, &[m("projects", &uid(), "create", json!({"name": "P", "team_ids": [w.tng], "template_id": sec_tpl}))]).unwrap_err();
    assert!(err.message.contains("does not exist"), "{}", err.message);
    let doc = rows(&w.store, "document_templates").into_iter().find(|d| d["id"] == tng_doc).unwrap();
    assert_eq!(doc["body"], "");
    let err = w.store.mutate(&w.owner, None, &[m("document_templates", &uid(), "create", json!({"name": "  "}))]).unwrap_err();
    assert!(err.message.contains("name"), "{}", err.message);
    // Renaming, as Settings does.
    w.store.mutate(&w.mia, None, &[m("document_templates", &ws_doc, "update", json!({"name": "Weekly sync"}))]).unwrap();
    assert_eq!(rows(&w.store, "document_templates").into_iter().find(|d| d["id"] == ws_doc).unwrap()["name"], "Weekly sync");
}

#[test]
fn an_older_database_gains_the_template_columns() {
    let dir = std::env::temp_dir().join(format!("tangent-ptpl-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(tangent_server::schema::MIGRATIONS).unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let cols: Vec<String> = store.with_conn(|c| {
        c.prepare("SELECT name FROM pragma_table_info('teams') UNION ALL SELECT name FROM pragma_table_info('projects')").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    });
    assert!(cols.iter().any(|c| c == "default_project_template_id"));
    assert!(cols.iter().any(|c| c == "template_id"));
    let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM project_templates", [], |r| r.get(0)).unwrap());
    assert_eq!(n, 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_demo_has_project_and_page_templates() {
    let store = Store::open_memory().unwrap();
    let admin = store.create_user("Admin", Some("admin@example.com"), "#111").unwrap();
    seed::demo(&store, &admin).unwrap();
    let names = |e: &str| rows(&store, e).iter().map(|r| r["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(names("project_templates").contains(&"Feature launch".to_string()));
    assert!(names("document_templates").contains(&"Meeting notes".to_string()));
}

/// A template names only teams and issue templates its writer can see: anything else reads
/// "does not exist", exactly like a missing one (no existence oracle).
#[test]
fn templates_name_only_what_their_writer_can_see() {
    let w = world();
    // Olga owns a SEC-only issue template; Mia isn't in SEC.
    let secret_tpl = uid();
    w.store.mutate(&w.owner, None, &[m("templates", &secret_tpl, "create", json!({"name": "Pen test", "team_id": w.sec, "title": "Pen test"}))]).unwrap();
    let missing = uid();
    let try_as = |user: &str, body: Value| w.store.mutate(user, None, &[m("project_templates", &uid(), "create", body)]).map(|_| ()).map_err(|e| e.message);
    for (what, hidden, nothing) in [
        ("issue template", json!({"name": "A", "issues": [{"template_id": secret_tpl, "team_id": w.tng}]}), json!({"name": "A", "issues": [{"template_id": missing, "team_id": w.tng}]})),
        ("issue team", json!({"name": "B", "issues": [{"title": "x", "team_id": w.sec}]}), json!({"name": "B", "issues": [{"title": "x", "team_id": missing}]})),
        ("preset team", json!({"name": "C", "project": {"team_ids": [w.sec]}}), json!({"name": "C", "project": {"team_ids": [missing]}})),
    ] {
        let (a, b) = (try_as(&w.mia, hidden).unwrap_err(), try_as(&w.mia, nothing).unwrap_err());
        assert_eq!(a.replace(&w.sec, "ID").replace(&missing, "ID"), b.replace(&w.sec, "ID").replace(&missing, "ID"), "{what}");
        assert!(a.contains("does not exist"), "{what}: {a}");
    }
    // Olga, who sees SEC, may name it.
    try_as(&w.owner, json!({"name": "E", "issues": [{"template_id": secret_tpl, "team_id": w.sec}]})).unwrap();
    // Mia can still edit a template that names SEC because Olga put it there.
    let shared = uid();
    w.store.mutate(&w.owner, None, &[m("project_templates", &shared, "create", json!({"name": "Shared", "project": {"team_ids": [w.sec, w.tng]}, "issues": [{"title": "Audit", "team_id": w.sec}]}))]).unwrap();
    w.store.mutate(&w.mia, None, &[m("project_templates", &shared, "update", json!({"name": "Shared plan", "issues": [{"title": "Audit", "team_id": w.sec}, {"title": "Kickoff"}]}))]).unwrap();
}

/// A project Mia makes from a template whose presets name a private team she can't see gets
/// only her teams, and its issues are filed there: never in the dropped private team.
#[test]
fn template_issues_are_filed_only_in_teams_the_writer_can_see() {
    let w = world();
    let tpl = uid();
    w.store
        .mutate(&w.owner, None, &[m("project_templates", &tpl, "create", json!({
            "name": "Launch", "project": {"team_ids": [w.sec, w.tng]},
            "issues": [{"title": "Threat model"}, {"title": "Security review", "team_id": w.sec}]
        }))])
        .unwrap();
    let pid = uid();
    w.store.mutate(&w.mia, None, &[m("projects", &pid, "create", json!({"name": "Mia's launch", "template_id": tpl}))]).unwrap();
    let p = rows(&w.store, "projects").into_iter().find(|p| p["id"] == pid).unwrap();
    assert_eq!(p["team_ids"], json!([w.tng]), "the private preset team is dropped");
    // "Threat model" follows the template's first team, which Mia can't see: it goes to the
    // project's team. "Security review" names SEC itself: it is left out.
    let issues: Vec<(Value, Value)> = rows(&w.store, "issues").into_iter().filter(|i| i["project_id"] == pid).map(|i| (i["title"].clone(), i["team_id"].clone())).collect();
    assert_eq!(issues, vec![(json!("Threat model"), json!(w.tng))]);
    // Olga, who sees SEC, gets the template as written.
    let pid2 = uid();
    w.store.mutate(&w.owner, None, &[m("projects", &pid2, "create", json!({"name": "Olga's launch", "template_id": tpl}))]).unwrap();
    let teams: Vec<Value> = rows(&w.store, "issues").into_iter().filter(|i| i["project_id"] == pid2).map(|i| i["team_id"].clone()).collect();
    assert_eq!(teams, vec![json!(w.sec), json!(w.sec)]);
}
