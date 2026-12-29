//! Issue templates, drafts, provenance and new-issue links (templates.rs, drafts.rs, links.rs):
//! template scope rules, who sees templates and drafts on every read surface, draft expiry on
//! the store clock, issue provenance, team default templates, the https link redirects and the
//! upgrade of an older database.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, schema, seed};
use tower::ServiceExt;

const T0: i64 = 1_800_000_000_000;
const DAY_MS: i64 = 86_400_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga the owner, Mia a member of TNG, Gus a guest of TNG, Pia a member of the private SEC,
/// and Otto, a member of the workspace in no team (an outsider of SEC).
struct App {
    router: Router,
    store: Arc<Store>,
    owner: String,
    mia: String,
    gus: String,
    pia: String,
    otto: String,
    tng: String,
    tng_states: Vec<(String, String)>,
    oth: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mut people = vec![];
    for (name, email, role) in [("Mia Member", "mia@example.com", "member"), ("Gus Guest", "gus@example.com", "guest"), ("Pia Private", "pia@example.com", "member"), ("Otto Outside", "otto@example.com", "member")] {
        let id = store.create_user(name, Some(email), "#333").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        people.push(id);
    }
    let (mia, gus, pia, otto) = (people[0].clone(), people[1].clone(), people[2].clone(), people[3].clone());
    let (tng, tng_states) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (oth, _) = seed::create_team(&store, &owner, "OTH", "Other", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &gus), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &mia, &gus, &pia, &otto] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let config = AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = router_full(store.clone(), Config::new("http://tangent.test"), config);
    App { router, store, owner, mia, gus, pia, otto, tng, tng_states, oth, sec, tok }
}

impl App {
    async fn raw(&self, method: &str, path: &str, auth: Option<&str>, body: Option<Value>) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (s, _, text) = self.raw(method, path, Some(&format!("Bearer {}", self.tok[user])), body).await;
        (s, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn bootstrap(&self, user: &str) -> Value {
        let (s, b) = self.send(user, "GET", "/api/bootstrap", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    async fn ops(&self, user: &str) -> Vec<Value> {
        let (s, b) = self.send(user, "GET", "/api/ops?since=0&limit=5000", None).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["ops"].as_array().unwrap().clone()
    }

    fn state(&self, name: &str) -> String {
        self.tng_states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap()
    }

    fn write(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn create(&self, actor: &str, entity: &str, data: Value) -> Result<String, String> {
        let id = uid();
        self.write(actor, entity, &id, "create", data).map(|_| id)
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }

    fn label(&self, name: &str, team: Option<&str>) -> String {
        self.create(&self.owner, "labels", json!({"name": name, "team_id": team})).unwrap()
    }
}

fn ids(boot: &Value, entity: &str) -> Vec<String> {
    boot["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
}

// MARK: scope rules (ISS-45, ISS-47)

#[test]
fn workspace_templates_refuse_team_only_presets() {
    let a = app();
    a.store.mutate(&a.owner, None, &[m("teams", &a.tng, "update", json!({"estimates_enabled": true, "cycles_enabled": true}))]).unwrap();
    let bug = a.label("Bug", None);
    let infra = a.label("Infra", Some(&a.tng));
    let cycle: String = a.store.with_conn(|c| c.query_row("SELECT id FROM cycles WHERE team_id = ?1 LIMIT 1", [&a.tng], |r| r.get(0)).unwrap());
    let ws = |fields: Value| a.create(&a.mia, "templates", json!({"name": "Any team", "fields": fields}));
    for (fields, needle) in [
        (json!({"state_id": a.state("Todo")}), "cannot preset a status"),
        (json!({"cycle_id": cycle}), "cannot preset a cycle"),
        (json!({"estimate": 3}), "cannot preset an estimate"),
        (json!({"label_ids": [infra]}), "only preset workspace labels"),
        (json!({"colour": "red"}), "not supported"),
    ] {
        let err = ws(fields.clone()).unwrap_err();
        assert!(err.contains(needle), "{fields}: {err}");
    }
    // What works in every team is fine: workspace labels, priority, assignee, project.
    let project = a.create(&a.owner, "projects", json!({"name": "Launch", "team_ids": [a.tng]})).unwrap();
    let t = ws(json!({"label_ids": [bug], "priority": 2, "assignee_id": a.mia, "project_id": project})).unwrap();
    assert_eq!(a.row("templates", &t)["kind"], "standard");
    assert_eq!(a.row("templates", &t)["creator_id"], a.mia.as_str());

    // A team template may use its own team's status, labels, cycle and estimate.
    let team = a
        .create(&a.mia, "templates", json!({"name": "Bug", "team_id": a.tng, "fields": {"state_id": a.state("Todo"), "label_ids": [bug, infra], "cycle_id": cycle, "estimate": 3}}))
        .unwrap();
    // ... but not another team's.
    let other_label = a.label("Ops", Some(&a.oth));
    let err = a.create(&a.mia, "templates", json!({"name": "X", "team_id": a.tng, "fields": {"label_ids": [other_label]}})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    let (_, oth_states) = (0, a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 LIMIT 1", [&a.oth], |r| r.get::<_, String>(0)).unwrap()));
    let err = a.create(&a.mia, "templates", json!({"name": "X", "team_id": a.tng, "fields": {"state_id": oth_states}})).unwrap_err();
    assert!(err.contains("status of the template's team"), "{err}");
    let err = a.create(&a.mia, "templates", json!({"name": "X", "team_id": a.tng, "fields": {"estimate": 4}})).unwrap_err();
    assert!(err.contains("estimate must be one of"), "{err}");
    // Moving the team template to the workspace re-checks its presets.
    let err = a.write(&a.mia, "templates", &team, "update", json!({"team_id": null})).unwrap_err();
    assert!(err.contains("workspace template"), "{err}");
}

#[test]
fn child_issues_and_form_inputs_are_checked() {
    let a = app();
    let bug = a.label("Bug", None);
    a.create(&a.mia, "templates", json!({"name": "Epic", "team_id": a.tng, "children": [{"title": "Design"}, {"title": "Build", "description": "Ship it", "fields": {"priority": 1, "state_id": a.state("Backlog")}}]})).unwrap();
    for (children, needle) in [
        (json!([{"title": " "}]), "needs a title"),
        (json!([{"title": "A", "owner": "x"}]), "not supported"),
        (json!({"title": "A"}), "list of sub-issues"),
    ] {
        let err = a.create(&a.mia, "templates", json!({"name": "E", "team_id": a.tng, "children": children})).unwrap_err();
        assert!(err.contains(needle), "{err}");
    }
    let err = a.create(&a.mia, "templates", json!({"name": "E", "children": [{"title": "A", "fields": {"state_id": a.state("Todo")}}]})).unwrap_err();
    assert!(err.contains("workspace template"), "a workspace template's children follow the same rules: {err}");

    let good = json!([
        {"id": "intro", "label": "Read this first", "type": "instructions"},
        {"id": "summary", "label": "Summary", "type": "text", "required": true, "maps_to": "title"},
        {"id": "sev", "label": "Severity", "type": "dropdown", "options": ["Urgent", "Low"], "required": true, "maps_to": "priority"},
        {"id": "area", "label": "Area", "type": "checkboxes", "options": ["Bug"], "maps_to": "label_ids"},
        {"id": "when", "label": "Needed by", "type": "date", "maps_to": "due_date"}
    ]);
    let form = a.create(&a.mia, "templates", json!({"name": "Intake", "kind": "form", "form": good})).unwrap();
    assert_eq!(a.row("templates", &form)["form"].as_array().unwrap().len(), 5);
    let _ = bug;
    for (input, needle) in [
        (json!({"id": "a", "label": "A", "type": "slider"}), "type must be one of"),
        (json!({"id": "a", "label": "A", "type": "dropdown"}), "needs options"),
        (json!({"id": "a", "label": "A", "type": "instructions", "required": true}), "never required or mapped"),
        (json!({"id": "a", "label": "A", "type": "date", "maps_to": "title"}), "cannot fill title"),
        (json!({"id": "a", "label": "A", "type": "dropdown", "options": ["Soon"], "maps_to": "priority"}), "cannot fill priority"),
        (json!({"id": "a", "label": "A", "type": "checkboxes", "options": ["Nope"], "maps_to": "label_ids"}), "no label named"),
        (json!({"id": "a", "label": "", "type": "text"}), "needs a label"),
    ] {
        let err = a.create(&a.mia, "templates", json!({"name": "F", "kind": "form", "form": [input.clone()]})).unwrap_err();
        assert!(err.contains(needle), "{input}: {err}");
    }
    let dup = json!([{"id": "a", "label": "A", "type": "text"}, {"id": "a", "label": "B", "type": "text"}]);
    assert!(a.create(&a.mia, "templates", json!({"name": "F", "kind": "form", "form": dup})).unwrap_err().contains("unique id"));
    let only_text = json!([{"id": "a", "label": "Hello", "type": "instructions"}]);
    assert!(a.create(&a.mia, "templates", json!({"name": "F", "kind": "form", "form": only_text})).unwrap_err().contains("at least one input"));
    let err = a.create(&a.mia, "templates", json!({"name": "S", "form": [{"id": "a", "label": "A", "type": "text"}]})).unwrap_err();
    assert!(err.contains("only a form template"), "{err}");
}

/// An installed agent app's user, straight in the database (the OAuth install is covered in
/// agent_apps.rs). `teams`: its reach (None: every team); `scopes` e.g. "app:assignable".
fn install_agent(a: &App, name: &str, teams: Option<Vec<&str>>, scopes: &str) -> String {
    let user = a.store.create_user(name, None, "#777").unwrap();
    let client = format!("client-{}", name.to_lowercase());
    let reach = teams.as_ref().map(|t| json!(t).to_string());
    a.store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("UPDATE users SET kind = 'system' WHERE id = ?1", [&user])?;
            c.execute(
                "INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, actor_user_id) VALUES (?1, 'x', ?2, '[]', ?3, '2026-12-01', ?4)",
                rusqlite::params![client, name, a.owner, user],
            )?;
            c.execute(
                "INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at, team_reach) VALUES (?1, ?2, ?3, ?4, '[]', '2026-12-01', '2026-12-01', ?5)",
                rusqlite::params![client, user, a.owner, format!("read write {scopes}"), reach],
            )?;
            Ok(())
        })
        .unwrap();
    user
}

#[test]
fn templates_preset_an_agent_to_delegate_to() {
    // ISS-47: a template may preset the agent an issue is delegated to, as it presets the
    // assignee. Only an installed agent that can be delegated issues and works in the team.
    let a = app();
    let coder = install_agent(&a, "Coder", Some(vec![&a.tng]), "app:assignable app:mentionable");
    let helper = install_agent(&a, "Helper", None, "app:assignable");
    let chatty = install_agent(&a, "Chatty", None, "app:mentionable");
    let tpl = a
        .create(&a.mia, "templates", json!({"name": "Fix it", "team_id": a.tng, "fields": {"delegate_id": coder, "assignee_id": a.mia}, "children": [{"title": "Test", "fields": {"delegate_id": coder}}]}))
        .unwrap();
    assert_eq!(a.row("templates", &tpl)["fields"]["delegate_id"], coder.as_str());
    for (team, who, needle) in [
        (Some(&a.oth), &coder, "can't work in the template's team"),
        (Some(&a.tng), &chatty, "installed to be mentioned only"),
        (Some(&a.tng), &a.mia, "must be an installed agent"),
        // A workspace template works in every team, so its agent must too.
        (None, &coder, "agent that works in every team"),
    ] {
        let err = a.create(&a.mia, "templates", json!({"name": "X", "team_id": team, "fields": {"delegate_id": who}})).unwrap_err();
        assert!(err.contains(needle), "{team:?} {who}: {err}");
    }
    let err = a.create(&a.mia, "templates", json!({"name": "X", "team_id": a.oth, "children": [{"title": "T", "fields": {"delegate_id": coder}}]})).unwrap_err();
    assert!(err.contains("can't work in the template's team"), "children follow the same rule: {err}");
    a.create(&a.owner, "templates", json!({"name": "Anywhere", "fields": {"delegate_id": helper}})).unwrap();
    // Moving the template to a team its agent cannot reach re-checks the preset.
    let err = a.write(&a.mia, "templates", &tpl, "update", json!({"team_id": a.oth})).unwrap_err();
    assert!(err.contains("can't work in the template's team"), "{err}");
    // The issue the composer sends from it is delegated, and a person stays the assignee.
    let issue = a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "Crash", "template_id": tpl, "delegate_id": coder, "assignee_id": a.mia})).unwrap();
    let row = a.row("issues", &issue);
    assert_eq!(row["delegate_id"], coder.as_str());
    assert_eq!(row["assignee_id"], a.mia.as_str());
    assert_eq!(row["template_id"], tpl.as_str());
}

/// Uninstall agent `name` (installed by `install_agent`) as an admin does: its sessions end,
/// its delegations clear, and its install and actor go.
fn uninstall_agent(a: &App, name: &str) {
    let client = format!("client-{}", name.to_lowercase());
    let app = tangent_server::compat::apps::app(&a.store, &client).unwrap();
    tangent_server::compat::apps::uninstall_app(&a.store, &app, &a.owner).unwrap();
}

/// Set agent `user`'s team reach (None: every team).
fn set_reach(a: &App, user: &str, teams: Option<Vec<&str>>) {
    let reach = teams.map(|t| json!(t).to_string());
    a.store.with_conn(|c| c.execute("UPDATE app_installs SET team_reach = ?1 WHERE actor_user_id = ?2", rusqlite::params![reach, user])).unwrap();
}

#[test]
fn a_template_whose_agent_is_gone_still_saves_without_it() {
    // Wave 27 verifier: once a template's agent was uninstalled, every preset change was refused
    // ("agent must be an installed agent") until someone picked "No agent". A stale agent
    // already on the template is now cleared on save; a newly picked one is still checked.
    let a = app();
    let coder = install_agent(&a, "Coder", Some(vec![&a.tng]), "app:assignable");
    let helper = install_agent(&a, "Helper", None, "app:assignable");
    let fields = |priority: i64| json!({"fields": {"delegate_id": coder, "priority": priority}, "children": [{"title": "Test", "fields": {"delegate_id": coder}}]});
    let tpl = a.create(&a.mia, "templates", json!({"name": "Fix it", "team_id": a.tng, "fields": fields(2)["fields"], "children": fields(2)["children"]})).unwrap();
    uninstall_agent(&a, "Coder");
    a.write(&a.mia, "templates", &tpl, "update", fields(3)).unwrap();
    let row = a.row("templates", &tpl);
    assert_eq!(row["fields"]["priority"], 3, "the other preset change saved");
    assert!(row["fields"].get("delegate_id").is_none(), "the uninstalled agent went: {row}");
    assert!(row["children"][0]["fields"].get("delegate_id").is_none(), "from the sub-issue too: {row}");
    // Picking an agent that can't be delegated issues is still refused; a good one is kept.
    let chatty = install_agent(&a, "Chatty", None, "app:mentionable");
    let err = a.write(&a.mia, "templates", &tpl, "update", json!({"fields": {"delegate_id": chatty}})).unwrap_err();
    assert!(err.contains("mentioned only"), "{err}");
    a.write(&a.mia, "templates", &tpl, "update", json!({"fields": {"delegate_id": helper}})).unwrap();
    assert_eq!(a.row("templates", &tpl)["fields"]["delegate_id"], helper.as_str());
    // An agent that has lost the template's team since is cleared the same way.
    let narrow = install_agent(&a, "Narrow", Some(vec![&a.tng]), "app:assignable");
    let t2 = a.create(&a.mia, "templates", json!({"name": "Narrow", "team_id": a.tng, "fields": {"delegate_id": narrow}})).unwrap();
    set_reach(&a, &narrow, Some(vec![&a.oth]));
    a.write(&a.mia, "templates", &t2, "update", json!({"fields": {"delegate_id": narrow, "priority": 1}})).unwrap();
    assert!(a.row("templates", &t2)["fields"].get("delegate_id").is_none());
}

#[test]
fn template_appliers_leave_out_an_agent_that_cannot_take_the_issue() {
    // Wave 27 verifier (regression): the server-side appliers (email and inbound intake, Asks,
    // Gong) copied the template's agent unchecked, so once it was uninstalled or lost the team
    // every issue from that template failed. Now the agent is left out and the issue is filed.
    let a = app();
    let coder = install_agent(&a, "Coder", Some(vec![&a.tng]), "app:assignable");
    let tpl = a
        .create(&a.mia, "templates", json!({"name": "Fix it", "team_id": a.tng, "fields": {"delegate_id": coder, "priority": 2}, "children": [{"title": "Follow up", "fields": {"delegate_id": coder}}]}))
        .unwrap();
    let apply_as = |by: &str| {
        let mut data = json!({"team_id": a.tng, "title": "From the outside"}).as_object().cloned().unwrap();
        let applied = a.store.with_conn(|c| tangent_server::intake_addresses::apply_template(c, by, &tpl, &mut data)).unwrap();
        (data, applied)
    };
    let apply = || apply_as("");
    let file = |data: serde_json::Map<String, Value>| {
        let system = a.store.create_user("Intake", None, "#888").unwrap();
        a.store.with_conn(|c| c.execute("UPDATE users SET kind = 'system' WHERE id = ?1", [&system])).unwrap();
        a.store.mutate(&system, Some("inbound"), &[serde_json::from_value(json!({"entity": "issues", "id": uid(), "kind": "create", "data": data})).unwrap()]).map_err(|e| e.message)
    };
    // While the agent works in the team it is kept.
    let (data, applied) = apply();
    assert_eq!(data["delegate_id"], coder.as_str());
    assert_eq!(applied.subs[0]["delegate_id"], coder.as_str());
    assert!(applied.skipped_agent.is_none());
    // Only for the person who connected it, or paused: the issue is filed without it.
    let set = |sql: &str| a.store.with_conn(|c| c.execute(&format!("UPDATE app_installs SET {sql} WHERE actor_user_id = ?1"), [&coder])).unwrap();
    a.store.with_conn(|c| c.execute("UPDATE oauth_apps SET dynamic = 1 WHERE actor_user_id = ?1", [&coder])).unwrap();
    set("work_from = 'owner'");
    assert_eq!(apply_as(&a.owner).0["delegate_id"], coder.as_str());
    let (data, applied) = apply();
    assert!(data.get("delegate_id").is_none() && applied.subs[0].get("delegate_id").is_none());
    assert!(applied.skipped_agent.unwrap().contains("takes work only from"));
    file(data).expect("a private agent does not hold up the issue");
    set("work_from = NULL, paused = 1");
    assert!(apply_as(&a.owner).1.skipped_agent.unwrap().contains("is paused"));
    set("paused = 0");
    // Out of the team's reach: left out, on the issue and its sub-issue, with a note.
    set_reach(&a, &coder, Some(vec![&a.oth]));
    let (data, applied) = apply();
    assert!(data.get("delegate_id").is_none(), "{data:?}");
    assert!(applied.subs[0].get("delegate_id").is_none());
    assert_eq!(data["priority"], 2, "the other presets still apply");
    let note = applied.skipped_agent.unwrap();
    assert!(note.contains("Coder") && note.contains("can't work in this team"), "{note}");
    file(data).expect("the issue is filed without the agent");
    // Uninstalled: the same, and the note says so.
    set_reach(&a, &coder, None);
    uninstall_agent(&a, "Coder");
    let (data, applied) = apply();
    assert!(data.get("delegate_id").is_none());
    assert_eq!(applied.skipped_agent.as_deref(), Some("skipped the template's agent Coder: it is no longer installed"));
    file(data).expect("the issue is filed without the agent");
}

#[test]
fn sub_teams_take_templates_statuses_and_labels_from_teams_above() {
    // ISS-45: a team template may set its team's statuses and labels; sub-teams inherit it.
    let a = app();
    a.write(&a.owner, "teams", &a.oth, "update", json!({"parent_team_id": a.tng, "inherit_workflow": true})).unwrap();
    let bug = a.label("Bug", Some(&a.tng));
    let todo = a.state("Todo");
    let mirror: String = a.store.with_conn(|c| c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND inherited_from = ?2", [&a.oth, &todo], |r| r.get(0)).unwrap());
    let parent = a
        .create(&a.mia, "templates", json!({"name": "Bug report", "team_id": a.tng, "fields": {"state_id": todo, "label_ids": [bug]}, "children": [{"title": "Repro", "fields": {"label_ids": [bug]}}]}))
        .unwrap();
    // The sub-team files an issue (and its sub-issue) from the parent's template, in its own
    // mirror of the parent's status, with the parent's label.
    let issue = a.create(&a.owner, "issues", json!({"team_id": a.oth, "title": "Crash", "template_id": parent, "state_id": mirror, "label_ids": [bug]})).unwrap();
    a.create(&a.owner, "issues", json!({"team_id": a.oth, "title": "Repro", "template_id": parent, "parent_id": issue, "label_ids": [bug]})).unwrap();
    assert_eq!(a.row("issues", &issue)["template_id"], parent.as_str());
    a.write(&a.owner, "teams", &a.oth, "update", json!({"default_template_id": parent, "nonmember_template_id": parent})).unwrap();
    // The sub-team's own templates may preset the parent's labels, also as a form's options.
    a.create(&a.owner, "templates", json!({"name": "OTH bug", "team_id": a.oth, "fields": {"label_ids": [bug]}})).unwrap();
    let form = json!([{"id": "area", "label": "Area", "type": "checkboxes", "options": ["Bug"], "maps_to": "label_ids"}]);
    a.create(&a.owner, "templates", json!({"name": "OTH intake", "team_id": a.oth, "kind": "form", "form": form})).unwrap();
    // The parent cannot use the sub-team's, and a workspace form offers workspace labels only.
    let pixel = a.label("Pixel", Some(&a.oth));
    let err = a.create(&a.owner, "templates", json!({"name": "X", "team_id": a.tng, "fields": {"label_ids": [pixel]}})).unwrap_err();
    assert!(err.contains("another team"), "{err}");
    let pixel_form = json!([{"id": "area", "label": "Area", "type": "checkboxes", "options": ["Pixel"], "maps_to": "label_ids"}]);
    let err = a.create(&a.owner, "templates", json!({"name": "X", "team_id": a.tng, "kind": "form", "form": pixel_form.clone()})).unwrap_err();
    assert!(err.contains("no label named"), "{err}");
    let err = a.create(&a.owner, "templates", json!({"name": "X", "kind": "form", "form": form})).unwrap_err();
    assert!(err.contains("no label named"), "{err}");
}

// MARK: who sees templates

#[tokio::test]
async fn team_templates_follow_their_team_and_workspace_ones_skip_guests() {
    let a = app();
    let ws = a.create(&a.owner, "templates", json!({"name": "Workspace feature", "body": "wsbody"})).unwrap();
    let tng = a.create(&a.mia, "templates", json!({"name": "TNG bug", "team_id": a.tng})).unwrap();
    let sec = a.create(&a.pia, "templates", json!({"name": "Secret runbook", "team_id": a.sec, "body": "hush"})).unwrap();
    // The guest of TNG sees TNG's template only; the outsider of SEC sees the workspace and TNG.
    for (user, sees, hidden) in [(&a.gus, vec![&tng], vec![&ws, &sec]), (&a.otto, vec![&ws, &tng], vec![&sec]), (&a.pia, vec![&ws, &tng, &sec], vec![])] {
        let boot = a.bootstrap(user).await;
        let got = ids(&boot, "templates");
        for id in sees {
            assert!(got.contains(id), "{user} should see {id}");
        }
        for id in hidden {
            assert!(!got.contains(id), "{user} must not see {id}");
        }
        let ops = a.ops(user).await;
        for id in [&ws, &sec] {
            let visible = got.contains(id);
            assert_eq!(ops.iter().any(|o| o["entity"] == "templates" && o["id"] == id.as_str()), visible, "{user} ops for {id}");
        }
        if *user != a.pia {
            assert!(!ops.iter().any(|o| o.to_string().contains("hush")));
        }
    }
    // Nobody writes into a team they cannot see.
    assert!(a.write(&a.otto, "templates", &sec, "update", json!({"name": "Mine"})).is_err());
    assert!(a.create(&a.gus, "templates", json!({"name": "Guest workspace"})).is_err(), "guests cannot make workspace templates");
    assert!(a.create(&a.gus, "templates", json!({"name": "Guest TNG", "team_id": a.tng})).is_ok());
}

// MARK: provenance (ISS-50)

#[tokio::test]
async fn issues_remember_their_template_and_source() {
    let a = app();
    let ws = a.create(&a.owner, "templates", json!({"name": "Feature"})).unwrap();
    let tng = a.create(&a.mia, "templates", json!({"name": "Bug", "team_id": a.tng})).unwrap();
    let sec = a.create(&a.pia, "templates", json!({"name": "Runbook", "team_id": a.sec})).unwrap();
    let issue = a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "Crash", "template_id": tng, "source": "link"})).unwrap();
    let row = a.row("issues", &issue);
    assert_eq!((row["template_id"].as_str(), row["source"].as_str()), (Some(tng.as_str()), Some("link")));
    let plain = a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "Plain"})).unwrap();
    assert_eq!(a.row("issues", &plain)["source"], "app", "a person's client defaults to app");
    assert!(a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "x", "source": "github"})).unwrap_err().contains("source must be one of"));
    assert!(a.create(&a.mia, "issues", json!({"team_id": a.oth, "title": "x", "template_id": tng})).unwrap_err().contains("another team"));
    assert!(a.create(&a.mia, "issues", json!({"team_id": a.oth, "title": "x", "template_id": ws})).is_ok(), "workspace templates work anywhere");
    // The owner sees SEC, but a SEC template still only makes SEC issues.
    assert!(a.create(&a.owner, "issues", json!({"team_id": a.tng, "title": "x", "template_id": sec})).unwrap_err().contains("another team"));
    assert!(a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "x", "template_id": "nope"})).unwrap_err().contains("does not exist"));
    // Fixed once made.
    assert!(a.write(&a.mia, "issues", &issue, "update", json!({"template_id": ws})).unwrap_err().contains("cannot change"));
    assert!(a.write(&a.mia, "issues", &issue, "update", json!({"source": "app"})).unwrap_err().contains("cannot change"));
    // Deleting the template keeps the issue's provenance.
    a.write(&a.mia, "templates", &tng, "delete", json!({})).unwrap();
    assert_eq!(a.row("issues", &issue)["template_id"], tng.as_str());

    // The API, MCP and the integration actors are labelled by the server.
    let bearer = format!("Bearer {}", a.tok[&a.mia]);
    let q = format!("mutation {{ issueCreate(input: {{teamId: \"{}\", title: \"From the API\"}}) {{ issue {{ id }} }} }}", a.tng);
    let (_, _, text) = a.raw("POST", "/graphql", Some(&bearer), Some(json!({"query": q}))).await;
    let body: Value = serde_json::from_str(&text).unwrap();
    let api_id = body["data"]["issueCreate"]["issue"]["id"].as_str().unwrap_or_else(|| panic!("{body}")).to_string();
    assert_eq!(a.row("issues", &api_id)["source"], "api");
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "create_issue", "arguments": {"team": "TNG", "title": "From MCP"}}});
    let (s, _, text) = a.raw("POST", "/mcp", Some(&bearer), Some(call)).await;
    assert_eq!(s, StatusCode::OK, "{text}");
    let mcp_issue = a.store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().find(|i| i["title"] == "From MCP").cloned().unwrap();
    assert_eq!(mcp_issue["source"], "mcp");
    a.store.ensure_system_user(tangent_server::inbound::INBOUND_USER_ID, "Inbound", "#888").unwrap();
    let inbound = uid();
    a.store.mutate(tangent_server::inbound::INBOUND_USER_ID, Some("inbound"), &[m("issues", &inbound, "create", json!({"team_id": a.tng, "title": "Form reply"}))]).unwrap();
    assert_eq!(a.row("issues", &inbound)["source"], "inbound");
}

// MARK: default templates (ISS-49)

#[test]
fn team_defaults_must_be_usable_there_and_clear_when_deleted() {
    let a = app();
    let ws = a.create(&a.owner, "templates", json!({"name": "Feature"})).unwrap();
    let own = a.create(&a.mia, "templates", json!({"name": "Bug", "team_id": a.tng})).unwrap();
    let other = a.create(&a.owner, "templates", json!({"name": "Ops", "team_id": a.oth})).unwrap();
    a.write(&a.owner, "teams", &a.tng, "update", json!({"default_template_id": own, "nonmember_template_id": ws})).unwrap();
    let team = a.row("teams", &a.tng);
    assert_eq!((team["default_template_id"].as_str(), team["nonmember_template_id"].as_str()), (Some(own.as_str()), Some(ws.as_str())));
    assert!(a.write(&a.owner, "teams", &a.tng, "update", json!({"default_template_id": other})).unwrap_err().contains("workspace template or one of its own"));
    // A workspace default cannot move into another team while TNG uses it.
    assert!(a.write(&a.owner, "templates", &ws, "update", json!({"team_id": a.oth})).unwrap_err().contains("TNG uses this template"));
    // Deleting a default clears it on the team, with an op so replicas follow.
    let ops = a.store.mutate(&a.owner, None, &[m("templates", &own, "delete", json!({}))]).unwrap();
    assert!(a.row("teams", &a.tng)["default_template_id"].is_null());
    assert!(ops.iter().any(|o| o.entity == "teams" && o.id == a.tng && o.data.as_ref().is_some_and(|d| d["default_template_id"].is_null())));
    assert_eq!(a.row("teams", &a.tng)["nonmember_template_id"], ws.as_str());
    // Deleting a team deletes its templates.
    a.write(&a.owner, "teams", &a.oth, "delete", json!({})).unwrap();
    assert!(a.row("templates", &other).is_null());
}

// MARK: drafts (ISS-10)

#[tokio::test]
async fn drafts_are_private_to_their_owner_on_every_surface() {
    let a = app();
    let issue = a.create(&a.mia, "issues", json!({"team_id": a.tng, "title": "Shared work"})).unwrap();
    let mine = a.create(&a.mia, "drafts", json!({"kind": "issue", "team_id": a.tng, "title": "Half-written plan", "body": "zebra notes", "fields": {"priority": 2}})).unwrap();
    let reply = a.create(&a.mia, "drafts", json!({"kind": "comment", "issue_id": issue, "body": "unsent giraffe"})).unwrap();
    assert_eq!(a.row("drafts", &reply)["team_id"], a.tng.as_str(), "a comment draft takes its issue's team");
    assert_eq!(a.row("drafts", &mine)["user_id"], a.mia.as_str());
    // Mia gets both on bootstrap and in the log.
    let boot = a.bootstrap(&a.mia).await;
    assert_eq!(ids(&boot, "drafts").len(), 2);
    assert_eq!(a.ops(&a.mia).await.iter().filter(|o| o["entity"] == "drafts").count(), 2);
    // Nobody else does: not the owner (an admin), not a teammate, not the guest.
    for user in [&a.owner, &a.gus, &a.otto] {
        assert!(ids(&a.bootstrap(user).await, "drafts").is_empty(), "{user} bootstrap");
        let ops = a.ops(user).await;
        assert!(!ops.iter().any(|o| o["entity"] == "drafts" || o.to_string().contains("zebra") || o.to_string().contains("giraffe")), "{user} ops");
        let bearer = format!("Bearer {}", a.tok[user]);
        let (_, _, gql) = a.raw("POST", "/graphql", Some(&bearer), Some(json!({"query": "{ issues { nodes { title description } } comments { nodes { body } } }"}))).await;
        assert!(!gql.contains("zebra") && !gql.contains("giraffe") && !gql.contains("Half-written"), "{user} graphql: {gql}");
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "search_issues", "arguments": {"text": "Half-written"}}});
        let (_, _, mcp) = a.raw("POST", "/mcp", Some(&bearer), Some(call)).await;
        assert!(!mcp.contains("zebra") && !mcp.contains("Half-written plan\""), "{user} mcp: {mcp}");
    }
    // Only Mia edits or deletes them, and an outsider of SEC cannot draft into it.
    assert!(a.write(&a.owner, "drafts", &mine, "update", json!({"title": "Taken"})).unwrap_err().contains("does not exist"));
    assert!(a.write(&a.owner, "drafts", &mine, "delete", json!({})).unwrap_err().contains("does not exist"));
    assert!(a.create(&a.otto, "drafts", json!({"kind": "issue", "team_id": a.sec, "title": "Sneak"})).is_err());
    // A comment draft on an issue the writer cannot see is refused exactly as a comment there
    // is (`access::check_write`), for an outsider of the private team and a guest alike.
    let hidden = a.create(&a.pia, "issues", json!({"team_id": a.sec, "title": "Hidden work"})).unwrap();
    for user in [&a.otto, &a.gus, &a.mia] {
        let draft = a.create(user, "drafts", json!({"kind": "comment", "issue_id": hidden, "body": "peek"})).unwrap_err();
        let comment = a.create(user, "comments", json!({"issue_id": hidden, "body": "peek"})).unwrap_err();
        let tail = |e: &str| e.split_once(": ").map(|(_, t)| t.to_string()).unwrap_or_default();
        assert_eq!(tail(&draft), tail(&comment), "{user}");
    }
    a.create(&a.pia, "drafts", json!({"kind": "comment", "issue_id": hidden, "body": "my own note"})).unwrap();
    assert!(a.write(&a.mia, "drafts", &reply, "update", json!({"issue_id": mine})).unwrap_err().contains("cannot change"));
    a.write(&a.mia, "drafts", &mine, "update", json!({"title": "Plan v2"})).unwrap();
    assert_eq!(a.row("drafts", &mine)["title"], "Plan v2");
    // Deleting the issue drops comment drafts on it.
    a.write(&a.mia, "issues", &issue, "delete", json!({})).unwrap();
    assert!(a.row("drafts", &reply).is_null());
    a.write(&a.mia, "drafts", &mine, "delete", json!({})).unwrap();
    assert!(a.row("drafts", &mine).is_null());
}

#[tokio::test]
async fn drafts_expire_six_months_after_their_last_edit() {
    let a = app();
    let old = a.create(&a.mia, "drafts", json!({"kind": "issue", "team_id": a.tng, "title": "Old idea"})).unwrap();
    a.store.set_now(Some(T0 + 100 * DAY_MS));
    let edited = a.create(&a.mia, "drafts", json!({"kind": "issue", "title": "Edited later"})).unwrap();
    // 182 days after the first: nothing has expired yet.
    a.store.set_now(Some(T0 + (schema::DRAFT_EXPIRY_DAYS - 1) * DAY_MS));
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "drafts"));
    a.store.set_now(Some(T0 + (schema::DRAFT_EXPIRY_DAYS + 1) * DAY_MS));
    let ops = a.store.tick().unwrap();
    let gone: Vec<_> = ops.iter().filter(|o| o.entity == "drafts").collect();
    assert_eq!(gone.len(), 1);
    assert_eq!((gone[0].id.as_str(), gone[0].kind.as_str(), gone[0].audience.as_deref()), (old.as_str(), "delete", Some(a.mia.as_str())));
    assert!(a.row("drafts", &old).is_null());
    assert!(!a.row("drafts", &edited).is_null());
    // The owner's devices get the delete; a second tick changes nothing.
    assert!(a.ops(&a.mia).await.iter().any(|o| o["id"] == old.as_str() && o["kind"] == "delete"));
    assert!(a.ops(&a.owner).await.iter().all(|o| o["entity"] != "drafts"));
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "drafts"));
    a.store.set_now(Some(T0 + (100 + schema::DRAFT_EXPIRY_DAYS + 1) * DAY_MS));
    a.store.tick().unwrap();
    assert!(a.row("drafts", &edited).is_null());
}

// MARK: links (ISS-07)

#[tokio::test]
async fn https_new_issue_links_redirect_to_the_app() {
    let a = app();
    let (s, h, body) = a.raw("GET", "/new?title=Crash%20on%20launch&priority=high&labels=Bug,Docs", None, None).await;
    assert_eq!(s, StatusCode::FOUND);
    assert_eq!(h["location"], "tangent://new?title=Crash%20on%20launch&priority=high&labels=Bug,Docs");
    assert!(body.contains("Open this new issue in Tangent") && body.contains("&amp;priority=high"), "{body}");
    assert_eq!(h["cache-control"], "no-store");
    // The team path comes first and wins over a team key in the query.
    let (s, h, _) = a.raw("GET", "/team/TNG/new?team=OTH&description=%23%20Steps%0A1.%20Open&assignee=me", None, None).await;
    assert_eq!(s, StatusCode::FOUND);
    assert_eq!(h["location"], "tangent://new?team=TNG&description=%23%20Steps%0A1.%20Open&assignee=me");
    let (_, h, _) = a.raw("GET", "/new", None, None).await;
    assert_eq!(h["location"], "tangent://new");
    // Anything that could break out of the header or the page is encoded.
    assert_eq!(tangent_server::links::app_link(Some("T\"G"), Some("title=a\"<b>")), "tangent://new?team=T%22G&title=a%22%3Cb%3E");
}

// MARK: upgrade

#[test]
fn an_older_database_gains_templates_drafts_and_provenance() {
    let dir = std::env::temp_dir().join(format!("tangent-templates-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("old.db");
    {
        // A database from before templates: no templates or drafts tables, no provenance
        // columns, and two issues, one filed by the inbound integration.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(schema::MIGRATIONS).unwrap();
        conn.execute_batch(
            "DROP TABLE drafts; DROP TABLE templates;
             INSERT INTO users (id, name, created_at) VALUES ('u1', 'Old', '2025-01-01T00:00:00.000Z');
             INSERT INTO users (id, name, created_at) VALUES ('system-inbound', 'Inbound', '2025-01-01T00:00:00.000Z');
             INSERT INTO teams (id, key, name, issue_seq, created_at) VALUES ('t1', 'OLD', 'Old', 2, '2025-01-01T00:00:00.000Z');
             INSERT INTO workflow_states (id, team_id, name, type, position) VALUES ('s1', 't1', 'Todo', 'unstarted', 0);
             INSERT INTO issues (id, team_id, number, title, state_id, creator_id, created_at, updated_at)
               VALUES ('i1', 't1', 1, 'Typed in', 's1', 'u1', '2025-03-01T00:00:00.000Z', '2025-03-01T00:00:00.000Z'),
                      ('i2', 't1', 2, 'From a form', 's1', 'system-inbound', '2025-03-01T00:00:00.000Z', '2025-03-01T00:00:00.000Z');",
        )
        .unwrap();
    }
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let has = |table: &str, col: &str| store.with_conn(|c| c.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [col], |r| r.get::<_, i64>(0)).unwrap());
    for (t, c) in [("issues", "template_id"), ("issues", "source"), ("teams", "default_template_id"), ("teams", "nonmember_template_id"), ("templates", "form"), ("drafts", "body")] {
        assert_eq!(has(t, c), 1, "{t}.{c}");
    }
    let issue = |id: &str| store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().find(|i| i["id"] == id).cloned().unwrap();
    assert!(issue("i1")["source"].is_null(), "unknown for an issue typed before provenance");
    assert_eq!(issue("i2")["source"], "inbound", "derived from its creator");
    let backfilled = store.ops_since(0, 1000).unwrap().iter().filter(|o| o.entity == "issues" && o.id == "i2").count();
    assert_eq!(backfilled, 1, "the backfill is an op, so replicas see it");
    // Old rows keep working with the new rules.
    store.mutate("u1", None, &[m("templates", "tp", "create", json!({"name": "Old team bug", "team_id": "t1", "fields": {"state_id": "s1"}}))]).unwrap();
    store.mutate("u1", None, &[m("teams", "t1", "update", json!({"default_template_id": "tp"}))]).unwrap();
    store.mutate("u1", None, &[m("issues", "i3", "create", json!({"team_id": "t1", "title": "New", "template_id": "tp"}))]).unwrap();
    store.mutate("u1", None, &[m("drafts", "d1", "create", json!({"kind": "issue", "title": "Later"}))]).unwrap();
    drop(store);
    // Opening again changes nothing more.
    let store = Store::open(path.to_str().unwrap()).unwrap();
    let again = store.ops_since(0, 1000).unwrap().iter().filter(|o| o.entity == "issues" && o.id == "i2").count();
    assert_eq!(again, 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
