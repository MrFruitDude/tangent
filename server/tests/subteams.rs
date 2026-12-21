//! Sub-teams (`subteams.rs`): nesting up to five levels without loops, owner-only re-parenting,
//! member, cycle, estimate and workflow inheritance, the nest flow's status and label fix-ups,
//! un-nesting, parent labels and templates in sub-teams, and restricted vs private sub-teams
//! under a private parent (TEAM-18 to TEAM-23, MEM-09).

use serde_json::{Value, json};
use tangent_server::auth;
use tangent_server::store::Mutation;
use tangent_server::{Store, seed};

const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Ada is an admin. Olly owns ENG (the parent) and Oscar owns WEB; Mel is a member of WEB only;
/// Nina is a member of no team; Gail is a guest.
struct W {
    store: Store,
    ada: String,
    olly: String,
    oscar: String,
    mel: String,
    nina: String,
    eng: String,
    web: String,
}

fn w() -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let ada = person("Ada", "admin");
    let olly = person("Olly", "member");
    let oscar = person("Oscar", "member");
    let mel = person("Mel", "member");
    let nina = person("Nina", "member");
    let (eng, _) = seed::create_team(&store, &olly, "ENG", "Engineering", "#111").unwrap();
    let (web, _) = seed::create_team(&store, &oscar, "WEB", "Web", "#222").unwrap();
    store.mutate(&oscar, None, &[m("team_members", &uid(), "create", json!({"team_id": web, "user_id": mel}))]).unwrap();
    W { store, ada, olly, oscar, mel, nina, eng, web }
}

impl W {
    fn rows(&self, entity: &str) -> Vec<Value> {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
    }
    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }
    fn team(&self, actor: &str, team: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m("teams", team, "update", data)]).map(|_| ()).map_err(|e| e.message)
    }
    fn new_team(&self, actor: &str, key: &str, data: Value) -> Result<String, String> {
        let id = uid();
        let mut d = json!({"key": key, "name": key});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.store.mutate(actor, None, &[m("teams", &id, "create", d)]).map_err(|e| e.message)?;
        Ok(id)
    }
    fn member(&self, team: &str, user: &str) -> bool {
        self.rows("team_members").iter().any(|r| r["team_id"] == team && r["user_id"] == user)
    }
    fn join(&self, actor: &str, team: &str, user: &str) -> Result<(), String> {
        self.store.mutate(actor, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).map(|_| ()).map_err(|e| e.message)
    }
    fn states(&self, team: &str) -> Vec<Value> {
        let mut v: Vec<Value> = self.rows("workflow_states").into_iter().filter(|s| s["team_id"] == team).collect();
        v.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
        v
    }
    fn state(&self, team: &str, name: &str) -> String {
        self.states(team).into_iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("{name} in {team}"))["id"].as_str().unwrap().to_string()
    }
    fn issue(&self, actor: &str, team: &str, data: Value) -> Result<String, String> {
        let id = uid();
        let mut d = json!({"team_id": team, "title": "x"});
        for (k, v) in data.as_object().unwrap() {
            d[k] = v.clone();
        }
        self.store.mutate(actor, None, &[m("issues", &id, "create", d)]).map_err(|e| e.message)?;
        Ok(id)
    }
    fn label(&self, actor: &str, team: Option<&str>, name: &str) -> Result<String, String> {
        let id = uid();
        self.store.mutate(actor, None, &[m("labels", &id, "create", json!({"team_id": team, "name": name}))]).map_err(|e| e.message)?;
        Ok(id)
    }
    fn ids(&self, user: &str, entity: &str) -> Vec<String> {
        self.store.bootstrap_for(user).unwrap()["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
    }
}

#[test]
fn teams_nest_up_to_five_levels_deep_and_never_loop() {
    let w = w();
    // Chosen at creation, or later in settings.
    let l2 = w.new_team(&w.ada, "L2", json!({"parent_team_id": w.eng})).unwrap();
    assert_eq!(w.row("teams", &l2)["parent_team_id"], json!(w.eng));
    let l3 = w.new_team(&w.ada, "L3", json!({"parent_team_id": l2})).unwrap();
    let l4 = w.new_team(&w.ada, "L4", json!({"parent_team_id": l3})).unwrap();
    let l5 = w.new_team(&w.ada, "L5", json!({"parent_team_id": l4})).unwrap();
    // ENG > L2 > L3 > L4 > L5 is five levels: a sixth is refused, at creation and by moving.
    let err = w.new_team(&w.ada, "L6", json!({"parent_team_id": l5})).unwrap_err();
    assert!(err.contains("at most 5 levels"), "{err}");
    let err = w.team(&w.ada, &w.web, json!({"parent_team_id": l5})).unwrap_err();
    assert!(err.contains("at most 5 levels"), "{err}");
    // A team with sub-teams counts its own depth: L3 (three levels with L4 and L5) fits under
    // ENG > WEB, L2 (four levels) does not.
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let err = w.team(&w.ada, &l2, json!({"parent_team_id": w.web})).unwrap_err();
    assert!(err.contains("at most 5 levels"), "{err}");
    w.team(&w.ada, &l3, json!({"parent_team_id": w.web})).unwrap();
    w.team(&w.ada, &l3, json!({"parent_team_id": l2})).unwrap();
    // Loops: itself, or one of its own sub-teams.
    let err = w.team(&w.ada, &w.eng, json!({"parent_team_id": w.eng})).unwrap_err();
    assert!(err.contains("own parent"), "{err}");
    let err = w.team(&w.ada, &w.eng, json!({"parent_team_id": l3})).unwrap_err();
    assert!(err.contains("cannot loop"), "{err}");
    // A parent with sub-teams is not deleted or retired from under them.
    let err = w.team(&w.ada, &l4, json!({"deleted_at": "2027-01-01T00:00:00Z"})).unwrap_err();
    assert!(err.contains("sub-team"), "{err}");
    let err = w.store.mutate(&w.ada, None, &[m("teams", &l5, "delete", json!({}))]);
    assert!(err.is_ok(), "a leaf team without issues may be deleted");
    // The server's preview says the same before anything moves.
    let p = w.store.with_conn(|c| tangent_server::subteams::preview(c, &w.eng, &l4, false)).unwrap();
    assert_eq!(p["allowed"], json!(false));
    assert!(p["problem"].as_str().unwrap().contains("cannot loop"));
    // Un-nest.
    w.team(&w.ada, &l4, json!({"parent_team_id": null})).unwrap();
    assert!(w.row("teams", &l4)["parent_team_id"].is_null());
}

#[test]
fn only_owners_and_admins_re_parent_a_team() {
    let w = w();
    // Mel is a member of WEB, not an owner: she cannot move it.
    let err = w.team(&w.mel, &w.web, json!({"parent_team_id": w.eng})).unwrap_err();
    assert!(err.contains("only admins and team owners can change the team's parent team"), "{err}");
    // Oscar owns WEB but not ENG: he may not nest it under a team he does not run.
    let err = w.team(&w.oscar, &w.web, json!({"parent_team_id": w.eng})).unwrap_err();
    assert!(err.contains("owners of the parent team"), "{err}");
    // Olly owns ENG but not WEB: he may not pull WEB in either.
    let err = w.team(&w.olly, &w.web, json!({"parent_team_id": w.eng})).unwrap_err();
    assert!(err.contains("only admins and team owners"), "{err}");
    // Once Oscar owns both, he may; an admin always may (and un-nests).
    w.store.mutate(&w.olly, None, &[m("team_members", &uid(), "create", json!({"team_id": w.eng, "user_id": w.oscar, "role": "owner"}))]).unwrap();
    w.team(&w.oscar, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let err = w.team(&w.mel, &w.web, json!({"parent_team_id": null})).unwrap_err();
    assert!(err.contains("parent team"), "{err}");
    w.team(&w.ada, &w.web, json!({"parent_team_id": null})).unwrap();
    // Creating a sub-team needs the parent's owners or an admin too.
    let err = w.new_team(&w.nina, "SUB", json!({"parent_team_id": w.eng})).unwrap_err();
    assert!(err.contains("owners of the parent team"), "{err}");
    w.new_team(&w.olly, "SUB", json!({"parent_team_id": w.eng})).unwrap();
}

#[test]
fn sub_team_members_belong_to_the_parent() {
    let w = w();
    assert!(!w.member(&w.eng, &w.mel));
    // Nesting brings WEB's members (Oscar, Mel) into ENG.
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    assert!(w.member(&w.eng, &w.oscar) && w.member(&w.eng, &w.mel));
    // A grandchild: adding Nina to it adds her to WEB and ENG.
    let ui = w.new_team(&w.ada, "UI", json!({"parent_team_id": w.web})).unwrap();
    assert!(w.member(&w.web, &w.ada) && w.member(&w.eng, &w.ada), "the creator joins the chain");
    w.join(&w.ada, &ui, &w.nina).unwrap();
    assert!(w.member(&ui, &w.nina) && w.member(&w.web, &w.nina) && w.member(&w.eng, &w.nina));
    // Leaving the parent means leaving its sub-teams.
    let id = w.rows("team_members").into_iter().find(|r| r["team_id"] == w.eng && r["user_id"] == w.nina).unwrap()["id"].as_str().unwrap().to_string();
    w.store.mutate(&w.nina, None, &[m("team_members", &id, "delete", json!({}))]).unwrap();
    assert!(!w.member(&w.eng, &w.nina) && !w.member(&w.web, &w.nina) && !w.member(&ui, &w.nina));
    // Nobody in a sub-team is outside its parent.
    for r in w.rows("team_members") {
        let team = r["team_id"].as_str().unwrap();
        if let Some(p) = w.row("teams", team)["parent_team_id"].as_str() {
            assert!(w.member(p, r["user_id"].as_str().unwrap()), "{r}");
        }
    }
}

#[test]
fn sub_teams_follow_the_parent_cycle_schedule_and_optionally_its_estimates() {
    let w = w();
    w.team(&w.olly, &w.eng, json!({"cycles_enabled": true, "cycle_duration_weeks": 3, "cycle_start_day": 3, "timezone": "Europe/Zurich", "estimates_enabled": true, "estimate_scale": "tshirt"})).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let web = w.row("teams", &w.web);
    assert_eq!((web["cycles_enabled"].clone(), web["cycle_duration_weeks"].clone(), web["cycle_start_day"].clone(), web["timezone"].clone()), (json!(true), json!(3), json!(3), json!("Europe/Zurich")));
    // WEB keeps its own estimates until it opts in.
    assert_eq!(web["estimates_enabled"], json!(false));
    let cycles = w.rows("cycles").into_iter().filter(|c| c["team_id"] == w.web).count();
    assert!(cycles > 0, "the sub-team gets cycles on the parent's schedule");
    // The sub-team cannot change the schedule; the parent's change reaches it.
    let err = w.team(&w.oscar, &w.web, json!({"cycle_duration_weeks": 1})).unwrap_err();
    assert!(err.contains("cycle schedule of Engineering"), "{err}");
    w.team(&w.olly, &w.eng, json!({"cycle_duration_weeks": 2})).unwrap();
    assert_eq!(w.row("teams", &w.web)["cycle_duration_weeks"], json!(2));
    // Estimates, shared when chosen.
    w.team(&w.oscar, &w.web, json!({"inherit_estimates": true})).unwrap();
    let web = w.row("teams", &w.web);
    assert_eq!((web["estimates_enabled"].clone(), web["estimate_scale"].clone()), (json!(true), json!("tshirt")));
    let err = w.team(&w.oscar, &w.web, json!({"estimate_scale": "linear"})).unwrap_err();
    assert!(err.contains("estimates of Engineering"), "{err}");
    w.team(&w.olly, &w.eng, json!({"estimate_scale": "fibonacci", "estimate_extended": true})).unwrap();
    let web = w.row("teams", &w.web);
    assert_eq!((web["estimate_scale"].clone(), web["estimate_extended"].clone()), (json!("fibonacci"), json!(true)));
    // Off again: WEB keeps the values and may change them.
    w.team(&w.oscar, &w.web, json!({"inherit_estimates": false})).unwrap();
    w.team(&w.oscar, &w.web, json!({"estimate_scale": "linear"})).unwrap();
    assert_eq!(w.row("teams", &w.eng)["estimate_scale"], json!("fibonacci"));
}

#[test]
fn nesting_maps_statuses_and_resolves_label_clashes_as_chosen() {
    let w = w();
    // WEB has its own "QA" status and "In Review"; ENG has "Review" instead of "In Review".
    let eng_review = w.state(&w.eng, "In Review");
    w.store.mutate(&w.olly, None, &[m("workflow_states", &eng_review, "update", json!({"name": "Review"}))]).unwrap();
    let qa = uid();
    w.store.mutate(&w.oscar, None, &[m("workflow_states", &qa, "create", json!({"team_id": w.web, "name": "QA", "type": "started", "position": 4.5}))]).unwrap();
    let web_review = w.state(&w.web, "In Review");
    let web_todo = w.state(&w.web, "Todo");
    let a = w.issue(&w.oscar, &w.web, json!({"state_id": qa})).unwrap();
    let b = w.issue(&w.oscar, &w.web, json!({"state_id": web_review})).unwrap();
    let c = w.issue(&w.oscar, &w.web, json!({"state_id": web_todo})).unwrap();
    // Labels: both have "Bug" (merge) and "Infra" (renamed, by choice).
    let eng_bug = w.label(&w.olly, Some(&w.eng), "Bug").unwrap();
    let web_bug = w.label(&w.oscar, Some(&w.web), "bug").unwrap();
    let _eng_infra = w.label(&w.olly, Some(&w.eng), "Infra").unwrap();
    let web_infra = w.label(&w.oscar, Some(&w.web), "Infra").unwrap();
    w.store.mutate(&w.oscar, None, &[m("issues", &a, "update", json!({"label_ids": [web_bug, web_infra]}))]).unwrap();

    // The preview reports the clashes and the default fix for each.
    let p = w.store.with_conn(|cn| tangent_server::subteams::preview(cn, &w.web, &w.eng, true)).unwrap();
    assert_eq!(p["allowed"], json!(true));
    let clash = |id: &str| p["statuses"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone();
    assert_eq!(clash(&qa)["to"], json!(w.state(&w.eng, "In Progress")), "QA falls back to the first started status");
    assert_eq!(clash(&qa)["clash"], json!(true));
    assert_eq!(clash(&web_todo)["clash"], json!(false));
    assert_eq!(clash(&web_todo)["to"], json!(w.state(&w.eng, "Todo")));
    let labels = p["labels"].as_array().unwrap();
    assert_eq!(labels.len(), 2);
    assert!(labels.iter().all(|l| l["fix"] == "merge"));
    assert_eq!(p["members_joining_parent"].as_array().unwrap().len(), 2);

    // Nest with a plan: QA → Review, In Review → Review, Infra renamed.
    w.team(
        &w.ada,
        &w.web,
        json!({"parent_team_id": w.eng, "inherit_workflow": true, "nest_plan": {"statuses": {qa.clone(): eng_review, web_review.clone(): eng_review}, "labels": {web_infra.clone(): {"rename": "Web infra"}}}}),
    )
    .unwrap();
    // WEB's statuses are now ENG's, one to one, each pointing at its source.
    let eng_states = w.states(&w.eng);
    let web_states = w.states(&w.web);
    assert_eq!(web_states.len(), eng_states.len());
    for s in &web_states {
        let src = eng_states.iter().find(|e| e["id"] == s["inherited_from"]).unwrap_or_else(|| panic!("{s}"));
        assert_eq!((s["name"].clone(), s["type"].clone()), (src["name"].clone(), src["type"].clone()));
    }
    let review = w.state(&w.web, "Review");
    let issue = |id: &str| w.row("issues", id);
    assert_eq!(issue(&a)["state_id"], json!(review), "QA's issue went to Review");
    assert_eq!(issue(&b)["state_id"], json!(review));
    assert_eq!(issue(&c)["state_id"], json!(w.state(&w.web, "Todo")));
    assert!(w.row("workflow_states", &qa).is_null(), "QA is gone");
    // Bug merged into ENG's Bug; Infra renamed.
    assert_eq!(issue(&a)["label_ids"], json!([eng_bug, web_infra]));
    assert!(w.row("labels", &web_bug).is_null());
    assert_eq!(w.row("labels", &web_infra)["name"], json!("Web infra"));
    // The parent's workflow keeps reaching the sub-team; the sub-team cannot edit it.
    let blocked = uid();
    w.store.mutate(&w.olly, None, &[m("workflow_states", &blocked, "create", json!({"team_id": w.eng, "name": "Blocked", "type": "started", "position": 3.5}))]).unwrap();
    assert!(w.states(&w.web).iter().any(|s| s["name"] == "Blocked" && s["inherited_from"] == blocked));
    w.store.mutate(&w.olly, None, &[m("workflow_states", &blocked, "update", json!({"color": "#FF0000"}))]).unwrap();
    assert!(w.states(&w.web).iter().any(|s| s["name"] == "Blocked" && s["color"] == "#FF0000"));
    let err = w.store.mutate(&w.oscar, None, &[m("workflow_states", &review, "update", json!({"name": "Mine"}))]).unwrap_err().message;
    assert!(err.contains("uses the workflow of Engineering"), "{err}");
    // Deleting a parent status moves the sub-team's issues to the next of its category.
    let web_blocked = w.states(&w.web).into_iter().find(|s| s["name"] == "Blocked").unwrap()["id"].as_str().unwrap().to_string();
    w.store.mutate(&w.oscar, None, &[m("issues", &c, "update", json!({"state_id": web_blocked}))]).unwrap();
    w.store.mutate(&w.olly, None, &[m("workflow_states", &blocked, "delete", json!({}))]).unwrap();
    assert!(w.row("workflow_states", &web_blocked).is_null());
    assert_eq!(w.store.with_conn(|cn| cn.query_row("SELECT s.type FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1", [&c], |r| r.get::<_, String>(0))).unwrap(), "started");
    // A team label may not take a name used above or below in the hierarchy.
    let err = w.label(&w.oscar, Some(&w.web), "Bug").unwrap_err();
    assert!(err.contains("parent team already has a label named"), "{err}");
    let err = w.label(&w.olly, Some(&w.eng), "web INFRA").unwrap_err();
    assert!(err.contains("sub-team already has a label named"), "{err}");
}

#[test]
fn un_nesting_copies_used_inherited_statuses_and_labels_and_drops_the_rest() {
    let w = w();
    let eng_bug = w.label(&w.olly, Some(&w.eng), "Bug").unwrap();
    let _eng_docs = w.label(&w.olly, Some(&w.eng), "Docs").unwrap();
    let tpl = uid();
    w.store.mutate(&w.olly, None, &[m("templates", &tpl, "create", json!({"team_id": w.eng, "name": "Bug report"}))]).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng, "inherit_workflow": true})).unwrap();
    w.team(&w.oscar, &w.web, json!({"default_template_id": tpl})).unwrap();
    let in_review = w.state(&w.web, "In Review");
    let a = w.issue(&w.oscar, &w.web, json!({"state_id": in_review, "label_ids": [eng_bug]})).unwrap();
    let before = w.states(&w.web).len();
    w.team(&w.ada, &w.web, json!({"parent_team_id": null})).unwrap();
    let after = w.states(&w.web);
    // Used (In Review), the default and one per category stay as WEB's own; In Progress (unused,
    // and In Review covers "started") goes.
    assert!(after.len() < before, "unused inherited statuses are dropped: {before} → {}", after.len());
    assert!(after.iter().all(|s| s["inherited_from"].is_null()));
    assert!(!after.iter().any(|s| s["name"] == "In Progress"), "In Progress was not used");
    assert!(after.iter().any(|s| s["id"] == in_review));
    for ty in ["backlog", "unstarted", "started", "completed", "canceled"] {
        assert!(after.iter().any(|s| s["type"] == ty), "{ty} kept");
    }
    assert!(after.iter().any(|s| s["name"] == "Duplicate" && s["locked"] == json!(true)));
    // The Bug label it used is now WEB's own copy; Docs (unused) is not copied.
    let labels: Vec<Value> = w.rows("labels").into_iter().filter(|l| l["team_id"] == w.web).collect();
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[0]["name"], json!("Bug"));
    assert_eq!(w.row("issues", &a)["label_ids"], json!([labels[0]["id"]]));
    assert!(!w.row("labels", &eng_bug).is_null(), "the parent keeps its label");
    // The parent's template is no longer WEB's default, and WEB's issues can't use it.
    assert!(w.row("teams", &w.web)["default_template_id"].is_null());
    let err = w.issue(&w.oscar, &w.web, json!({"template_id": tpl})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    // WEB edits its own statuses again.
    w.store.mutate(&w.oscar, None, &[m("workflow_states", &in_review, "update", json!({"name": "Checking"}))]).unwrap();
}

#[test]
fn sub_teams_use_labels_and_templates_of_every_team_above() {
    let w = w();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let ui = w.new_team(&w.ada, "UI", json!({"parent_team_id": w.web})).unwrap();
    let ops = w.new_team(&w.ada, "OPS", json!({})).unwrap();
    let eng_bug = w.label(&w.olly, Some(&w.eng), "Bug").unwrap();
    let ops_label = w.label(&w.ada, Some(&ops), "Pager").unwrap();
    // A grandchild's issue carries the top team's label; another team's label is refused.
    w.issue(&w.ada, &ui, json!({"label_ids": [eng_bug]})).unwrap();
    let err = w.issue(&w.ada, &ui, json!({"label_ids": [ops_label]})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    // The parent cannot use the sub-team's labels.
    let ui_label = w.label(&w.ada, Some(&ui), "Pixel").unwrap();
    let err = w.issue(&w.ada, &w.eng, json!({"label_ids": [ui_label]})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    // Templates: ENG's template files issues in UI and can be UI's default; OPS's cannot.
    let tpl = uid();
    w.store.mutate(&w.olly, None, &[m("templates", &tpl, "create", json!({"team_id": w.eng, "name": "Bug report", "fields": {"label_ids": [eng_bug]}}))]).unwrap();
    w.issue(&w.ada, &ui, json!({"template_id": tpl})).unwrap();
    w.team(&w.ada, &ui, json!({"default_template_id": tpl})).unwrap();
    let ops_tpl = uid();
    w.store.mutate(&w.ada, None, &[m("templates", &ops_tpl, "create", json!({"team_id": ops, "name": "Page"}))]).unwrap();
    let err = w.issue(&w.ada, &ui, json!({"template_id": ops_tpl})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    // A sub-team's own template may preset the parent's label.
    w.store.mutate(&w.ada, None, &[m("templates", &uid(), "create", json!({"team_id": ui, "name": "UI bug", "fields": {"label_ids": [eng_bug]}}))]).unwrap();
}

#[test]
fn restricted_and_private_sub_teams_under_a_private_parent() {
    let w = w();
    // ENG turns private; Nina joins it. WEB (Oscar, Mel) nests under it and becomes private.
    w.team(&w.olly, &w.eng, json!({"private": true})).unwrap();
    w.join(&w.olly, &w.eng, &w.nina).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    assert_eq!(w.row("teams", &w.web)["private"], json!(true));
    assert_eq!(w.row("teams", &w.web)["subteam_access"], json!("restricted"));
    let err = w.team(&w.oscar, &w.web, json!({"private": false})).unwrap_err();
    assert!(err.contains("stays private"), "{err}");
    let secret = w.issue(&w.oscar, &w.web, json!({})).unwrap();
    // Restricted: Nina (a parent member) finds WEB (its row, in full), not its issues, and joins.
    assert!(w.ids(&w.nina, "teams").contains(&w.web));
    let row = w.store.bootstrap_for(&w.nina).unwrap()["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == w.web).unwrap().clone();
    assert!(row.get("shared_only").is_none() || row["shared_only"] == json!(false), "{row}");
    assert_eq!(row["parent_team_id"], json!(w.eng));
    assert!(!w.ids(&w.nina, "issues").contains(&secret));
    // Someone outside the parent finds neither.
    let outsider = w.store.create_user("Otto", Some("otto@example.com"), "#123").unwrap();
    auth::set_role(&w.store, &outsider, "member").unwrap();
    assert!(!w.ids(&outsider, "teams").contains(&w.web));
    assert!(!w.ids(&outsider, "teams").contains(&w.eng));
    let seq = w.store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
    w.join(&w.nina, &w.web, &w.nina).unwrap();
    assert!(w.ids(&w.nina, "issues").contains(&secret));
    let ops = w.store.ops_for(seq, 10_000, &w.nina).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == secret), "her replica receives the issue");
    let id = w.rows("team_members").into_iter().find(|r| r["team_id"] == w.web && r["user_id"] == w.nina).unwrap()["id"].as_str().unwrap().to_string();
    w.store.mutate(&w.nina, None, &[m("team_members", &id, "delete", json!({}))]).unwrap();
    // Private: hidden from parent members (their replica drops it) and invite-only.
    let seq = w.store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
    w.team(&w.oscar, &w.web, json!({"subteam_access": "private"})).unwrap();
    assert!(!w.ids(&w.nina, "teams").contains(&w.web));
    let ops = w.store.ops_for(seq, 10_000, &w.nina).unwrap();
    assert!(ops.iter().any(|o| o.entity == "teams" && o.id == w.web && o.data.is_none()), "her replica drops the team");
    let err = w.join(&w.nina, &w.web, &w.nina).unwrap_err();
    assert!(err.contains("access"), "{err}");
    // An owner still adds her; and only owners choose restricted or private.
    let err = w.team(&w.mel, &w.web, json!({"subteam_access": "restricted"})).unwrap_err();
    assert!(err.contains("who finds this sub-team"), "{err}");
    w.join(&w.oscar, &w.web, &w.nina).unwrap();
    assert!(w.ids(&w.nina, "issues").contains(&secret));
    // Back to restricted: a newcomer to the parent finds WEB (ops sent when she joins ENG).
    w.team(&w.oscar, &w.web, json!({"subteam_access": "restricted"})).unwrap();
    let seq = w.store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
    w.join(&w.olly, &w.eng, &outsider).unwrap();
    let ops = w.store.ops_for(seq, 10_000, &outsider).unwrap();
    assert!(ops.iter().any(|o| o.entity == "teams" && o.id == w.web && o.data.is_some()), "the newcomer's replica gets WEB");
    // A parent turning private takes its public sub-teams with it.
    let pub_parent = w.new_team(&w.ada, "PUB", json!({})).unwrap();
    let kid = w.new_team(&w.ada, "KID", json!({"parent_team_id": pub_parent})).unwrap();
    assert_eq!(w.row("teams", &kid)["private"], json!(false));
    w.team(&w.ada, &pub_parent, json!({"private": true})).unwrap();
    assert_eq!(w.row("teams", &kid)["private"], json!(true));
}

// ---- wave 18 fixes -----------------------------------------------------------------------------

/// A sub-team's members belong to its parent, and the parent's own membership rules decide who
/// joins it: adding someone to a sub-team of a private, invite-only parent needs someone who may
/// add people to the parent.
#[test]
fn adding_to_a_sub_team_follows_the_parents_membership_rules() {
    let w = w();
    // ENG (Olly) is private and invite-only; WEB (Oscar, Mel) nests under it.
    w.team(&w.olly, &w.eng, json!({"private": true, "join_policy": "invite"})).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    // Refused: Oscar owns WEB but may not add people to ENG; Mel may add people to WEB only.
    let err = w.join(&w.oscar, &w.web, &w.nina).unwrap_err();
    assert!(err.contains("Nina isn't a member of Engineering") && err.contains("Ask an owner of Engineering"), "{err}");
    assert!(!w.member(&w.web, &w.nina) && !w.member(&w.eng, &w.nina), "nobody joined anything");
    w.team(&w.oscar, &w.web, json!({"members_manage": true})).unwrap();
    let err = w.join(&w.mel, &w.web, &w.nina).unwrap_err();
    assert!(err.contains("isn't a member of Engineering"), "{err}");
    assert!(!w.member(&w.eng, &w.nina));
    // Allowed: whoever may add people to ENG pulls her into both. ENG lets members add people,
    // so Oscar (an ENG member through WEB) may now.
    w.team(&w.olly, &w.eng, json!({"members_manage": true})).unwrap();
    w.join(&w.oscar, &w.web, &w.nina).unwrap();
    assert!(w.member(&w.web, &w.nina) && w.member(&w.eng, &w.nina));
    // And an owner of the parent always may.
    let otto = w.store.create_user("Otto", Some("otto@example.com"), "#123").unwrap();
    auth::set_role(&w.store, &otto, "member").unwrap();
    w.team(&w.olly, &w.eng, json!({"members_manage": false})).unwrap();
    assert!(w.join(&w.oscar, &w.web, &otto).is_err());
    let id = w.rows("team_members").into_iter().find(|r| r["team_id"] == w.eng && r["user_id"] == w.oscar).unwrap()["id"].as_str().unwrap().to_string();
    w.store.mutate(&w.olly, None, &[m("team_members", &id, "update", json!({"role": "owner"}))]).unwrap();
    w.join(&w.oscar, &w.web, &otto).unwrap();
    assert!(w.member(&w.eng, &otto));
    // Nobody in a sub-team is outside its parent.
    for r in w.rows("team_members") {
        if let Some(p) = w.row("teams", r["team_id"].as_str().unwrap())["parent_team_id"].as_str() {
            assert!(w.member(p, r["user_id"].as_str().unwrap()), "{r}");
        }
    }
}

/// A public sub-team of an invite-only parent can't be a way in either: joining it yourself
/// follows the parent's invite-only rule.
#[test]
fn joining_a_sub_team_yourself_follows_an_invite_only_parent() {
    let w = w();
    w.team(&w.olly, &w.eng, json!({"join_policy": "invite"})).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let err = w.join(&w.nina, &w.web, &w.nina).unwrap_err();
    assert!(err.contains("Engineering is invite-only"), "{err}");
    assert!(!w.member(&w.eng, &w.nina) && !w.member(&w.web, &w.nina));
    // An open, public parent takes her as before.
    w.team(&w.olly, &w.eng, json!({"join_policy": "open"})).unwrap();
    w.join(&w.nina, &w.web, &w.nina).unwrap();
    assert!(w.member(&w.eng, &w.nina) && w.member(&w.web, &w.nina));
}

/// Un-nesting clears "use the parent's workflow" and "…estimates", so a later nest starts
/// unticked and adopts nothing without the nest card.
#[test]
fn un_nesting_clears_the_inherit_flags() {
    let w = w();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng, "inherit_workflow": true, "inherit_estimates": true})).unwrap();
    assert!(w.states(&w.web).iter().all(|s| s["inherited_from"].is_string()));
    w.team(&w.ada, &w.web, json!({"parent_team_id": null})).unwrap();
    let row = w.row("teams", &w.web);
    assert_eq!((row["inherit_workflow"].clone(), row["inherit_estimates"].clone()), (json!(false), json!(false)), "{row}");
    // Nesting again without asking keeps WEB's own workflow.
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    assert!(w.states(&w.web).iter().all(|s| s["inherited_from"].is_null()), "no workflow adopted on a plain re-nest");
    assert_eq!(w.row("teams", &w.web)["inherit_workflow"], json!(false));
}

/// People who find a restricted sub-team see how many people are in it (not who).
#[test]
fn a_restricted_sub_team_shows_its_member_count_to_people_who_find_it() {
    let w = w();
    w.team(&w.olly, &w.eng, json!({"private": true})).unwrap();
    w.join(&w.olly, &w.eng, &w.nina).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let web_for = |u: &str| w.store.bootstrap_for(u).unwrap()["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == w.web).cloned().unwrap();
    assert_eq!(web_for(&w.nina)["member_count"], json!(2), "Oscar and Mel");
    let members: Vec<Value> = w.store.bootstrap_for(&w.nina).unwrap()["entities"]["team_members"].as_array().unwrap().iter().filter(|r| r["team_id"] == w.web).cloned().collect();
    assert!(members.is_empty(), "the number, not who: {members:?}");
    // When someone joins, her replica gets the new count.
    let seq = w.store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
    w.join(&w.oscar, &w.web, &w.olly).unwrap();
    let ops = w.store.ops_for(seq, 10_000, &w.nina).unwrap();
    assert!(ops.iter().any(|o| o.entity == "teams" && o.id == w.web && o.data.as_ref().is_some_and(|d| d["member_count"] == json!(3))), "{ops:?}");
}

/// Who finds which restricted sub-teams is worked out for the people a write can change it for,
/// and every person whose view changed still gets the team rows (or deletes) a full recount says they should.
/// A write that fails leaves nothing behind.
#[test]
fn finding_restricted_sub_teams_is_resynced_for_the_people_it_changed_for() {
    let w = w();
    let people: Vec<String> = [&w.ada, &w.olly, &w.oscar, &w.mel, &w.nina].iter().map(|s| s.to_string()).collect();
    let found = |u: &str| -> std::collections::BTreeSet<String> { w.store.with_conn(|c| tangent_server::subteams::discoverable(c, u)).unwrap().into_iter().collect() };
    let snapshot = || -> Vec<std::collections::BTreeSet<String>> { people.iter().map(|u| found(u)).collect() };
    let check = |label: &str, f: &dyn Fn()| {
        let seq = w.store.ops_since(0, 1_000_000).unwrap().last().unwrap().seq;
        let before = snapshot();
        f();
        let after = snapshot();
        for (i, u) in people.iter().enumerate() {
            let resent: std::collections::BTreeSet<String> = w
                .store
                .ops_for(seq, 100_000, u)
                .unwrap()
                .into_iter()
                .filter(|o| o.entity == "teams" && o.client_id.as_deref() == Some("access"))
                .map(|o| o.id)
                .collect();
            let changed: std::collections::BTreeSet<String> = before[i].symmetric_difference(&after[i]).cloned().collect();
            assert!(changed.is_subset(&resent), "{label}: {u} should get {changed:?}, got {resent:?}");
        }
        assert_eq!(tangent_server::subteams::pending_found(), 0, "{label}: no snapshot left behind");
    };
    check("ENG turns private", &|| w.team(&w.olly, &w.eng, json!({"private": true})).unwrap());
    check("WEB nests under ENG", &|| w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap());
    check("Nina joins ENG", &|| w.join(&w.olly, &w.eng, &w.nina).unwrap());
    check("WEB turns private", &|| w.team(&w.oscar, &w.web, json!({"subteam_access": "private"})).unwrap());
    check("WEB back to restricted", &|| w.team(&w.oscar, &w.web, json!({"subteam_access": "restricted"})).unwrap());
    check("Nina joins WEB", &|| w.join(&w.nina, &w.web, &w.nina).unwrap());
    let nina_web = w.rows("team_members").into_iter().find(|r| r["team_id"] == w.web && r["user_id"] == w.nina).unwrap()["id"].as_str().unwrap().to_string();
    check("Nina leaves WEB", &|| w.store.mutate(&w.nina, None, &[m("team_members", &nina_web, "delete", json!({}))]).map(|_| ()).unwrap());
    let nina_eng = w.rows("team_members").into_iter().find(|r| r["team_id"] == w.eng && r["user_id"] == w.nina).unwrap()["id"].as_str().unwrap().to_string();
    check("Nina leaves ENG", &|| w.store.mutate(&w.nina, None, &[m("team_members", &nina_eng, "delete", json!({}))]).map(|_| ()).unwrap());
    check("WEB un-nests", &|| w.team(&w.ada, &w.web, json!({"parent_team_id": null})).unwrap());
    // A refused write (Nina may not see a private sub-team to join it) leaves no snapshot.
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    w.team(&w.oscar, &w.web, json!({"subteam_access": "private"})).unwrap();
    w.join(&w.olly, &w.eng, &w.nina).unwrap();
    assert!(w.join(&w.nina, &w.web, &w.nina).is_err());
    assert_eq!(tangent_server::subteams::pending_found(), 0, "the refused join left its snapshot behind");
}

/// PROP-08: a sub-team uses its parent's labels but edits them only at the parent. The parent's
/// own rule decides who edits them (here: ENG keeps its labels with owners); owning the sub-team
/// gives no say. The sub-team cannot hang its own labels in the parent's groups or pull the
/// parent's label down into itself.
#[test]
fn a_sub_team_uses_its_parents_labels_but_edits_them_only_at_the_parent() {
    let w = w();
    w.team(&w.olly, &w.eng, json!({"label_management": "owners"})).unwrap();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    assert!(w.member(&w.eng, &w.oscar), "nesting brings WEB's people into ENG");
    let bug = w.label(&w.olly, Some(&w.eng), "Bug").unwrap();
    let area = uid();
    w.store.mutate(&w.olly, None, &[m("labels", &area, "create", json!({"team_id": w.eng, "name": "Area", "is_group": true}))]).unwrap();
    // Oscar owns WEB: its issues carry ENG's label.
    let issue = w.issue(&w.oscar, &w.web, json!({"label_ids": [bug]})).unwrap();
    assert_eq!(w.row("issues", &issue)["label_ids"], json!([bug]));
    // But he cannot rename, describe, recolour, archive, delete or move it.
    for data in [json!({"name": "Defect"}), json!({"description": "Broken"}), json!({"color": "#4CB782"}), json!({"archived_at": "2026-12-10T00:00:00Z"}), json!({"team_id": w.web})] {
        let err = w.store.mutate(&w.oscar, None, &[m("labels", &bug, "update", data.clone())]).map(|_| ()).unwrap_err().message;
        assert!(err.contains("owner"), "{data}: {err}");
    }
    let err = w.store.mutate(&w.oscar, None, &[m("labels", &bug, "delete", json!({}))]).map(|_| ()).unwrap_err().message;
    assert!(err.contains("owner"), "{err}");
    assert_eq!(w.row("labels", &bug)["name"], json!("Bug"));
    // His own team's labels cannot join ENG's group: groups hold labels of their own scope.
    let pixel = w.label(&w.oscar, Some(&w.web), "Pixel").unwrap();
    let err = w.store.mutate(&w.oscar, None, &[m("labels", &pixel, "update", json!({"parent_id": area}))]).map(|_| ()).unwrap_err().message;
    assert!(err.contains("same scope"), "{err}");
    // At the parent, its owner edits the label, and WEB's issue keeps it.
    w.store.mutate(&w.olly, None, &[m("labels", &bug, "update", json!({"name": "Defect", "description": "Broken"}))]).unwrap();
    assert_eq!(w.row("labels", &bug)["name"], json!("Defect"));
    assert_eq!(w.row("issues", &issue)["label_ids"], json!([bug]));
}

/// PROP-12 (wave 26 fix): labels used only by a team's sub-teams move into that team, and merge
/// into its labels, because sub-teams use the labels of every team above. Issues of any other
/// team still block both.
#[test]
fn labels_used_only_by_sub_teams_move_and_merge_into_the_parent() {
    let w = w();
    w.team(&w.ada, &w.web, json!({"parent_team_id": w.eng})).unwrap();
    let (ops, _) = seed::create_team(&w.store, &w.ada, "OPS", "Ops", "#333").unwrap();
    // A workspace label only WEB (under ENG) uses moves into ENG; WEB's issue keeps it.
    let docs = w.label(&w.ada, None, "Docs").unwrap();
    let issue = w.issue(&w.oscar, &w.web, json!({"label_ids": [docs]})).unwrap();
    w.store.mutate(&w.ada, None, &[m("labels", &docs, "update", json!({"team_id": w.eng}))]).unwrap();
    assert_eq!(w.row("labels", &docs)["team_id"], json!(w.eng));
    assert_eq!(w.row("issues", &issue)["label_ids"], json!([docs]));
    // One OPS issue carrying it blocks the move, as before.
    let other = w.label(&w.ada, None, "Infra").unwrap();
    w.issue(&w.oscar, &w.web, json!({"label_ids": [other]})).unwrap();
    w.issue(&w.ada, &ops, json!({"label_ids": [other]})).unwrap();
    let err = w.store.mutate(&w.ada, None, &[m("labels", &other, "update", json!({"team_id": w.eng}))]).map(|_| ()).unwrap_err().message;
    assert!(err.contains("1 issue"), "{err}");
    // Moving into the sub-team is still refused while the parent's own issues use it.
    let shared = w.label(&w.ada, None, "Shared").unwrap();
    w.issue(&w.olly, &w.eng, json!({"label_ids": [shared]})).unwrap();
    w.issue(&w.oscar, &w.web, json!({"label_ids": [shared]})).unwrap();
    assert!(w.store.mutate(&w.ada, None, &[m("labels", &shared, "update", json!({"team_id": w.web}))]).is_err());
    // Merging a workspace label only WEB uses into an ENG label works too.
    let feature = w.label(&w.olly, Some(&w.eng), "Feature").unwrap();
    let ask = w.label(&w.ada, None, "Ask").unwrap();
    let asked = w.issue(&w.oscar, &w.web, json!({"label_ids": [ask]})).unwrap();
    w.store.mutate(&w.ada, None, &[m("labels", &ask, "update", json!({"merge_into": feature}))]).unwrap();
    assert_eq!(w.row("issues", &asked)["label_ids"], json!([feature]));
    // An OPS issue blocks the merge.
    let req = w.label(&w.ada, None, "Request").unwrap();
    w.issue(&w.ada, &ops, json!({"label_ids": [req]})).unwrap();
    let err = w.store.mutate(&w.ada, None, &[m("labels", &req, "update", json!({"merge_into": feature}))]).map(|_| ()).unwrap_err().message;
    assert!(err.contains("1 issue(s) in other teams"), "{err}");
}
