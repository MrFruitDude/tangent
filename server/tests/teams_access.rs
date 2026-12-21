//! Team owners, membership policy, owner-only configuration, bulk adds, admin oversight of
//! private teams, and retiring and deleting teams (`teams.rs`, `access.rs`).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

#[path = "directory/kit.rs"]
mod kit;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace, Adam is an admin, Tom creates TNG (and so owns it), Mia and Max are
/// members of TNG, Nia is a member of no team, Gus is a guest of TNG. SEC is private: only
/// Pia, who created it, is in it.
struct App {
    router: Router,
    store: Arc<Store>,
    olga: String,
    adam: String,
    tom: String,
    mia: String,
    max: String,
    nia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = person("Olga", "owner");
    let adam = person("Adam", "admin");
    let tom = person("Tom", "member");
    let mia = person("Mia", "member");
    let max = person("Max", "member");
    let nia = person("Nia", "member");
    let gus = person("Gus", "guest");
    let pia = person("Pia", "member");
    let (tng, _) = seed::create_team(&store, &tom, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &pia, "SEC", "Secret", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&tng, &max), (&tng, &gus)] {
        store.mutate(&olga, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &tom, &mia, &max, &nia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    App { router, store, olga, adam, tom, mia, max, nia, gus, pia, tng, sec, tok }
}

impl App {
    async fn send(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.tok[user]))
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn rows(&self, entity: &str) -> Vec<Value> {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().clone()
    }

    fn membership(&self, team: &str, user: &str) -> Option<Value> {
        self.rows("team_members").into_iter().find(|r| r["team_id"] == team && r["user_id"] == user)
    }

    fn join(&self, actor: &str, team: &str, user: &str) -> Result<(), String> {
        self.store.mutate(actor, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).map(|_| ()).map_err(|e| e.message)
    }

    fn remove(&self, actor: &str, team: &str, user: &str) -> Result<(), String> {
        let id = self.membership(team, user).unwrap()["id"].as_str().unwrap().to_string();
        self.store.mutate(actor, None, &[m("team_members", &id, "delete", json!({}))]).map(|_| ()).map_err(|e| e.message)
    }

    fn set_role(&self, actor: &str, team: &str, user: &str, role: &str) -> Result<(), String> {
        let id = self.membership(team, user).unwrap()["id"].as_str().unwrap().to_string();
        self.store.mutate(actor, None, &[m("team_members", &id, "update", json!({"role": role}))]).map(|_| ()).map_err(|e| e.message)
    }

    fn team(&self, actor: &str, team: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m("teams", team, "update", data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn issue(&self, actor: &str, team: &str, title: &str) -> Result<String, String> {
        let id = uid();
        self.store.mutate(actor, None, &[m("issues", &id, "create", json!({"team_id": team, "title": title}))]).map_err(|e| e.message)?;
        Ok(id)
    }

    fn ids(&self, user: &str, entity: &str) -> Vec<String> {
        self.store.bootstrap_for(user).unwrap()["entities"][entity].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
    }

    fn state(&self, team: &str, ty: &str) -> String {
        self.rows("workflow_states").into_iter().find(|s| s["team_id"] == team && s["type"] == ty).unwrap()["id"].as_str().unwrap().to_string()
    }

    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }
}

// ---- MEM-09: team owners -------------------------------------------------------------------

#[test]
fn creators_own_their_team_and_owners_promote_demote_and_run_access() {
    let a = app();
    assert_eq!(a.membership(&a.tng, &a.tom).unwrap()["role"], "owner", "the creator owns the team");
    assert_eq!(a.membership(&a.tng, &a.mia).unwrap()["role"], "member");

    // Members cannot make owners or change the team's access; the owner can.
    let err = a.set_role(&a.mia, &a.tng, &a.max, "owner").unwrap_err();
    assert!(err.contains("only admins and team owners"), "{err}");
    let err = a.team(&a.mia, &a.tng, json!({"private": true})).unwrap_err();
    assert!(err.contains("only admins and team owners"), "{err}");
    a.set_role(&a.tom, &a.tng, &a.mia, "owner").unwrap();
    assert_eq!(a.membership(&a.tng, &a.mia).unwrap()["role"], "owner");
    a.set_role(&a.mia, &a.tng, &a.mia, "member").unwrap();
    assert_eq!(a.membership(&a.tng, &a.mia).unwrap()["role"], "member", "an owner steps down");
    // Workspace admins outrank team owners.
    a.set_role(&a.adam, &a.tng, &a.max, "owner").unwrap();
    a.set_role(&a.adam, &a.tng, &a.max, "member").unwrap();
    // Guests are never owners, and only the role of a membership changes.
    let err = a.set_role(&a.tom, &a.tng, &a.gus, "owner").unwrap_err();
    assert!(err.contains("guests cannot be team owners"), "{err}");
    let id = a.membership(&a.tng, &a.max).unwrap()["id"].as_str().unwrap().to_string();
    let err = a.store.mutate(&a.tom, None, &[m("team_members", &id, "update", json!({"user_id": a.mia}))]).unwrap_err();
    assert!(err.message.contains("cannot be changed"), "{}", err.message);
    let err = a.set_role(&a.tom, &a.tng, &a.max, "boss").unwrap_err();
    assert!(err.contains("member or owner"), "{err}");

    // The owner, not an admin, makes the team private and public again.
    a.team(&a.tom, &a.tng, json!({"private": true})).unwrap();
    a.team(&a.tom, &a.tng, json!({"private": false})).unwrap();

    // Only owners and admins delete a team (here an empty one, removed at once).
    let (empty, _) = seed::create_team(&a.store, &a.tom, "EMP", "Empty", "#000").unwrap();
    a.join(&a.tom, &empty, &a.mia).unwrap();
    let err = a.store.mutate(&a.mia, None, &[m("teams", &empty, "delete", json!({}))]).unwrap_err();
    assert!(err.message.contains("only admins and team owners can delete"), "{}", err.message);
    a.store.mutate(&a.tom, None, &[m("teams", &empty, "delete", json!({}))]).unwrap();
    assert!(!a.rows("teams").iter().any(|t| t["id"] == empty));
}

// ---- MEM-10 and TEAM-13: who joins, adds and removes ---------------------------------------

#[test]
fn join_policy_and_member_management_follow_the_team_owners_choice() {
    let a = app();
    // Open team (the default): anyone who is not a guest joins and leaves on their own.
    a.join(&a.nia, &a.tng, &a.nia).unwrap();
    a.remove(&a.nia, &a.tng, &a.nia).unwrap();
    // Members cannot add or remove other people by default.
    assert!(a.join(&a.mia, &a.tng, &a.nia).unwrap_err().contains("only admins and team owners"));
    assert!(a.remove(&a.mia, &a.tng, &a.max).unwrap_err().contains("only admins can remove"));
    // Owners and admins add and remove anyone (TEAM-13), guests included.
    a.join(&a.tom, &a.tng, &a.nia).unwrap();
    a.remove(&a.tom, &a.tng, &a.nia).unwrap();
    a.join(&a.adam, &a.tng, &a.nia).unwrap();
    a.remove(&a.adam, &a.tng, &a.nia).unwrap();
    a.remove(&a.tom, &a.tng, &a.gus).unwrap();
    a.join(&a.tom, &a.tng, &a.gus).unwrap();

    // Only owners and admins change the policy.
    let err = a.team(&a.mia, &a.tng, json!({"join_policy": "invite"})).unwrap_err();
    assert!(err.contains("who can join"), "{err}");
    assert!(a.team(&a.tom, &a.tng, json!({"join_policy": "anyone"})).unwrap_err().contains("open or invite"));
    a.team(&a.tom, &a.tng, json!({"join_policy": "invite", "members_manage": true})).unwrap();

    // Invite-only: nobody joins on their own, except admins and owners.
    let err = a.join(&a.nia, &a.tng, &a.nia).unwrap_err();
    assert!(err.contains("invite-only"), "{err}");
    a.join(&a.adam, &a.tng, &a.adam).unwrap();
    // Members may now add and remove people, but not owners, guests or owner rights.
    a.join(&a.mia, &a.tng, &a.nia).unwrap();
    a.remove(&a.mia, &a.tng, &a.nia).unwrap();
    assert!(a.remove(&a.mia, &a.tng, &a.tom).unwrap_err().contains("only admins can remove"), "owners stay");
    a.remove(&a.tom, &a.tng, &a.gus).unwrap();
    assert!(a.join(&a.mia, &a.tng, &a.gus).unwrap_err().contains("guests are added"));
    let err = a.store.mutate(&a.mia, None, &[m("team_members", &uid(), "create", json!({"team_id": a.tng, "user_id": a.nia, "role": "owner"}))]).unwrap_err();
    assert!(err.message.contains("make someone a team owner"), "{}", err.message);
    // A member who is not in the team gains nothing from `members_manage`.
    assert!(a.join(&a.nia, &a.tng, &a.pia).unwrap_err().contains("only admins and team owners"));

    // Back to the default: members lose the right again.
    a.team(&a.tom, &a.tng, json!({"members_manage": false, "join_policy": "open"})).unwrap();
    assert!(a.join(&a.mia, &a.tng, &a.nia).unwrap_err().contains("only admins and team owners"));
    let row = a.rows("teams").into_iter().find(|t| t["id"] == a.tng).unwrap();
    assert_eq!((row["join_policy"].as_str(), row["members_manage"].as_bool()), (Some("open"), Some(false)));
}

// ---- MEM-11: owner-only configuration ------------------------------------------------------

#[test]
fn owner_only_configuration_keeps_settings_statuses_and_labels_with_owners() {
    let a = app();
    // Off (the default): members edit the team's settings, statuses and labels.
    a.team(&a.mia, &a.tng, json!({"name": "Tangent Core"})).unwrap();
    let label = uid();
    a.store.mutate(&a.mia, None, &[m("labels", &label, "create", json!({"team_id": a.tng, "name": "Bug"}))]).unwrap();

    assert!(a.team(&a.mia, &a.tng, json!({"owner_only_config": true})).unwrap_err().contains("only admins and team owners"));
    assert!(a.team(&a.mia, &a.tng, json!({"label_management": "owners"})).unwrap_err().contains("only admins and team owners"));
    // Settings and labels are two settings (MEM-11): with only settings kept, members still label.
    a.team(&a.tom, &a.tng, json!({"owner_only_config": true})).unwrap();
    a.store.mutate(&a.mia, None, &[m("labels", &uid(), "create", json!({"team_id": a.tng, "name": "Still mine"}))]).unwrap();
    a.team(&a.tom, &a.tng, json!({"label_management": "owners"})).unwrap();
    for err in [
        a.team(&a.mia, &a.tng, json!({"name": "Mine"})).unwrap_err(),
        a.team(&a.mia, &a.tng, json!({"estimates_enabled": true})).unwrap_err(),
        a.store.mutate(&a.mia, None, &[m("labels", &label, "update", json!({"name": "Defect"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("labels", &uid(), "create", json!({"team_id": a.tng, "name": "Ops"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("workflow_states", &uid(), "create", json!({"team_id": a.tng, "name": "QA", "type": "started"}))]).unwrap_err().message,
    ] {
        assert!(err.contains("only admins and team owners"), "{err}");
    }
    // Workspace labels and the team's issues are not configuration.
    a.store.mutate(&a.mia, None, &[m("labels", &uid(), "create", json!({"name": "Workspace-wide"}))]).unwrap();
    a.issue(&a.mia, &a.tng, "Still works").unwrap();
    // Owners and admins still configure.
    a.team(&a.tom, &a.tng, json!({"name": "Core"})).unwrap();
    a.store.mutate(&a.adam, None, &[m("labels", &label, "update", json!({"name": "Defect"}))]).unwrap();
    a.store.mutate(&a.tom, None, &[m("workflow_states", &uid(), "create", json!({"team_id": a.tng, "name": "QA", "type": "started"}))]).unwrap();
}

#[test]
fn owner_only_configuration_keeps_the_teams_shared_views_with_owners() {
    let a = app();
    let pinned = uid();
    a.store.mutate(&a.mia, None, &[m("views", &pinned, "create", json!({"team_id": a.tng, "name": "Bugs", "shared": true}))]).unwrap();
    // Settings alone do not cover views; the pinned-views setting does (MEM-11).
    a.team(&a.tom, &a.tng, json!({"owner_only_config": true})).unwrap();
    a.store.mutate(&a.mia, None, &[m("views", &pinned, "update", json!({"name": "Bugs and crashes"}))]).unwrap();
    a.team(&a.tom, &a.tng, json!({"view_management": "owners"})).unwrap();
    // Members no longer add, change, share or remove the team's shared views.
    for err in [
        a.store.mutate(&a.mia, None, &[m("views", &uid(), "create", json!({"team_id": a.tng, "name": "Mine too", "shared": true}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("views", &pinned, "update", json!({"name": "Defects"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("views", &pinned, "delete", json!({}))]).unwrap_err().message,
        // Nor pin one to the team's page.
        a.store.mutate(&a.mia, None, &[m("views", &uid(), "create", json!({"team_id": a.tng, "name": "Pinned", "pinned": true}))]).unwrap_err().message,
    ] {
        assert!(err.contains("only admins and team owners") && err.contains("views"), "{err}");
    }
    // Their personal views of the team stay theirs, but cannot be shared with it.
    let personal = uid();
    a.store.mutate(&a.mia, None, &[m("views", &personal, "create", json!({"team_id": a.tng, "name": "My queue"}))]).unwrap();
    a.store.mutate(&a.mia, None, &[m("views", &personal, "update", json!({"name": "My bugs"}))]).unwrap();
    assert!(a.store.mutate(&a.mia, None, &[m("views", &personal, "update", json!({"shared": true}))]).is_err());
    // Owners and admins still curate them.
    a.store.mutate(&a.tom, None, &[m("views", &pinned, "update", json!({"name": "Defects"}))]).unwrap();
    a.store.mutate(&a.adam, None, &[m("views", &uid(), "create", json!({"team_id": a.tng, "name": "Ops", "shared": true}))]).unwrap();
}

#[test]
fn owner_only_configuration_keeps_the_teams_templates_with_owners() {
    let a = app();
    let tpl = uid();
    a.store.mutate(&a.mia, None, &[m("templates", &tpl, "create", json!({"team_id": a.tng, "name": "Bug report", "title": "Bug: "}))]).unwrap();
    a.team(&a.tom, &a.tng, json!({"template_management": "owners"})).unwrap();
    // Members no longer create, change or delete the team's templates.
    for err in [
        a.store.mutate(&a.mia, None, &[m("templates", &uid(), "create", json!({"team_id": a.tng, "name": "Feature"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("templates", &tpl, "update", json!({"name": "Defect report"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("templates", &tpl, "delete", json!({}))]).unwrap_err().message,
        // Nor move a workspace template into the team.
        {
            let ws = uid();
            a.store.mutate(&a.mia, None, &[m("templates", &ws, "create", json!({"name": "Anywhere"}))]).unwrap();
            a.store.mutate(&a.mia, None, &[m("templates", &ws, "update", json!({"team_id": a.tng}))]).unwrap_err().message
        },
    ] {
        assert!(err.contains("only admins and team owners") && err.contains("templates"), "{err}");
    }
    // Workspace templates are not the team's configuration.
    a.store.mutate(&a.mia, None, &[m("templates", &uid(), "create", json!({"name": "Workspace-wide"}))]).unwrap();
    // Owners and admins still curate them.
    a.store.mutate(&a.tom, None, &[m("templates", &tpl, "update", json!({"name": "Defect report"}))]).unwrap();
    a.store.mutate(&a.adam, None, &[m("templates", &uid(), "create", json!({"team_id": a.tng, "name": "Ops"}))]).unwrap();
    a.store.mutate(&a.adam, None, &[m("templates", &tpl, "delete", json!({}))]).unwrap();
}

/// Recurring issues are team work (TEAM_WORK): owner-only configuration keeps them with
/// owners and admins, and a retired or deleted team refuses writes to them.
#[test]
fn recurring_issues_are_team_configuration_and_freeze_with_the_team() {
    let a = app();
    let series = |id: &str| m("recurring_issues", id, "create", json!({"team_id": a.tng, "title": "Weekly", "starts_on": "2027-03-03"}));
    let r = uid();
    a.store.mutate(&a.mia, None, &[series(&r)]).unwrap();
    a.team(&a.tom, &a.tng, json!({"owner_only_config": true})).unwrap();
    for err in [
        a.store.mutate(&a.mia, None, &[series(&uid())]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("recurring_issues", &r, "update", json!({"title": "Daily"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("recurring_issues", &r, "delete", json!({}))]).unwrap_err().message,
    ] {
        assert!(err.contains("only admins and team owners") && err.contains("recurring"), "{err}");
    }
    a.store.mutate(&a.tom, None, &[m("recurring_issues", &r, "update", json!({"title": "Daily"}))]).unwrap();
    a.team(&a.tom, &a.tng, json!({"retired_at": "now"})).unwrap();
    let err = a.store.mutate(&a.tom, None, &[m("recurring_issues", &r, "update", json!({"paused": true}))]).unwrap_err().message;
    assert!(err.contains("retired"), "{err}");
    let err = a.store.mutate(&a.adam, None, &[series(&uid())]).unwrap_err().message;
    assert!(err.contains("retired"), "{err}");
}

/// A series' assignee, labels and project are checked when the series is written, not only
/// when it files an issue.
#[test]
fn recurring_issue_references_are_checked_on_write() {
    let a = app();
    let (other, _) = seed::create_team(&a.store, &a.tom, "OTH", "Other", "#000").unwrap();
    a.store
        .mutate(&a.tom, None, &[
            m("labels", "tng-bug", "create", json!({"team_id": a.tng, "name": "Bug"})),
            m("labels", "oth-bug", "create", json!({"team_id": other, "name": "Bug"})),
            m("labels", "grp", "create", json!({"team_id": a.tng, "name": "Area", "is_group": true})),
            m("projects", "p-tng", "create", json!({"name": "In TNG", "team_ids": [a.tng]})),
            m("projects", "p-oth", "create", json!({"name": "Elsewhere", "team_ids": [other]})),
        ])
        .unwrap();
    let bot = a.store.ensure_system_user("system-github", "GitHub", "#000").unwrap();
    let base = |extra: Value| {
        let mut d = json!({"team_id": a.tng, "title": "Weekly", "starts_on": "2027-03-03"});
        for (k, v) in extra.as_object().unwrap() {
            d[k] = v.clone();
        }
        m("recurring_issues", &uid(), "create", d)
    };
    let refused = |extra: Value, needle: &str| {
        let err = a.store.mutate(&a.tom, None, &[base(extra.clone())]).unwrap_err().message;
        assert!(err.contains(needle), "{extra}: {err}");
    };
    refused(json!({"assignee_id": "nobody"}), "active workspace member");
    refused(json!({"assignee_id": bot}), "active workspace member");
    refused(json!({"label_ids": ["oth-bug"]}), "another team");
    refused(json!({"label_ids": ["grp"]}), "label group");
    refused(json!({"label_ids": ["missing"]}), "does not exist");
    refused(json!({"project_id": "p-oth"}), "does not include this team");
    refused(json!({"project_id": "missing"}), "does not exist");
    // In the private team, only its members.
    let err = a.store.mutate(&a.pia, None, &[m("recurring_issues", &uid(), "create", json!({"team_id": a.sec, "title": "x", "starts_on": "2027-03-03", "assignee_id": a.mia}))]).unwrap_err().message;
    assert!(err.contains("cannot work in this team"), "{err}");
    // Updates are checked too; good values pass.
    let r = uid();
    a.store.mutate(&a.tom, None, &[m("recurring_issues", &r, "create", json!({"team_id": a.tng, "title": "ok", "starts_on": "2027-03-03", "assignee_id": a.mia, "label_ids": ["tng-bug"], "project_id": "p-tng"}))]).unwrap();
    let err = a.store.mutate(&a.tom, None, &[m("recurring_issues", &r, "update", json!({"project_id": "p-oth"}))]).unwrap_err().message;
    assert!(err.contains("does not include this team"), "{err}");
}

// ---- invites into teams that were retired or deleted since ----------------------------------

#[tokio::test]
async fn accepted_invites_skip_teams_retired_or_deleted_since_they_were_sent() {
    let a = app();
    let (gone, _) = seed::create_team(&a.store, &a.tom, "GON", "Gone", "#000").unwrap();
    let (old, _) = seed::create_team(&a.store, &a.tom, "OLD", "Old", "#000").unwrap();
    let (s, body) = a.send(&a.olga, "POST", "/api/invites", Some(json!({"emails": ["new@example.com"], "role": "member", "team_ids": [a.tng, gone, old]}))).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let link = body["invites"][0]["link"].as_str().unwrap().to_string();
    let code = link.rsplit('/').next().unwrap().to_string();
    a.team(&a.tom, &gone, json!({"deleted_at": "now"})).unwrap();
    a.team(&a.tom, &old, json!({"retired_at": "now"})).unwrap();

    let req = Request::builder().method("POST").uri(format!("/api/invites/{code}/accept")).header("content-type", "application/json").body(Body::from(json!({"name": "Neo"}).to_string())).unwrap();
    let res = a.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let user = serde_json::from_slice::<Value>(&bytes).unwrap()["user"]["id"].as_str().unwrap().to_string();
    assert!(a.membership(&a.tng, &user).is_some(), "joins the live team");
    assert!(a.membership(&gone, &user).is_none(), "not the deleted one");
    assert!(a.membership(&old, &user).is_none(), "not the retired one");
}

// ---- MEM-23: bulk add -----------------------------------------------------------------------

#[tokio::test]
async fn admins_add_many_people_to_several_teams_in_one_request_or_none() {
    let a = app();
    let (ops_team, _) = seed::create_team(&a.store, &a.adam, "OPS", "Ops", "#000").unwrap();
    let people = [&a.nia, &a.mia, &a.gus];
    let batch = |teams: &[&String], extra: Option<Value>| {
        let mut muts: Vec<Value> = vec![];
        for t in teams {
            for p in people {
                if a.membership(t, p).is_none() {
                    muts.push(json!({"entity": "team_members", "id": uid(), "kind": "create", "data": {"team_id": t, "user_id": p}}));
                }
            }
        }
        muts.extend(extra);
        json!({"mutations": muts})
    };
    // One bad entry (a deactivated person) refuses the whole batch.
    let gone = a.store.create_user("Gone", Some("gone@example.com"), "#000").unwrap();
    a.store.with_conn(|c| c.execute("UPDATE users SET active = 0 WHERE id = ?1", [&gone])).unwrap();
    let bad = json!({"entity": "team_members", "id": uid(), "kind": "create", "data": {"team_id": ops_team, "user_id": gone}});
    let before = a.rows("team_members").len();
    let (s, body) = a.send(&a.adam, "POST", "/api/mutate", Some(batch(&[&a.tng, &ops_team], Some(bad)))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(a.rows("team_members").len(), before, "nothing was added");

    // Without it, everyone joins both teams at once (Mia and Gus were already in TNG).
    let (s, body) = a.send(&a.adam, "POST", "/api/mutate", Some(batch(&[&a.tng, &ops_team], None))).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(a.rows("team_members").len(), before + 4);
    for t in [&a.tng, &ops_team] {
        for p in people {
            assert!(a.membership(t, p).is_some(), "{p} in {t}");
        }
    }
    // A member cannot bulk-add others.
    let (s, _) = a.send(&a.mia, "POST", "/api/mutate", Some(json!({"mutations": [{"entity": "team_members", "id": uid(), "kind": "create", "data": {"team_id": ops_team, "user_id": a.pia}}]}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
}

// ---- TEAM-15: admin oversight ---------------------------------------------------------------

#[test]
fn admins_see_every_private_team_and_may_add_themselves() {
    let a = app();
    let secret = a.issue(&a.pia, &a.sec, "Secret plan").unwrap();
    // Adam (an admin, not a member) sees the team but not its work.
    assert!(a.ids(&a.adam, "teams").contains(&a.sec));
    assert!(!a.ids(&a.adam, "issues").contains(&secret));
    // Members, guests and outsiders do not see the team at all, and cannot join it.
    for u in [&a.mia, &a.gus, &a.nia] {
        assert!(!a.ids(u, "teams").contains(&a.sec), "{u}");
        assert!(a.join(u, &a.sec, u).is_err(), "{u} joined a private team");
    }
    // After the warning in the app, Adam adds himself and gets the team's issues.
    let seq = a.seq();
    a.join(&a.adam, &a.sec, &a.adam).unwrap();
    assert!(a.ids(&a.adam, "issues").contains(&secret));
    let ops = a.store.ops_for(seq, 1000, &a.adam).unwrap();
    assert!(ops.iter().any(|o| o.id == secret && o.kind == "upsert"), "his replica receives the issue");
}

// ---- TEAM-24: retire ------------------------------------------------------------------------

#[test]
fn retiring_needs_resolved_work_freezes_the_team_and_can_be_undone() {
    let a = app();
    let open = a.issue(&a.mia, &a.tng, "Unfinished").unwrap();
    let done = a.issue(&a.mia, &a.tng, "Finished").unwrap();
    a.store.mutate(&a.mia, None, &[m("issues", &done, "update", json!({"state_id": a.state(&a.tng, "completed")}))]).unwrap();

    assert!(a.team(&a.mia, &a.tng, json!({"retired_at": "now"})).unwrap_err().contains("only admins and team owners"));
    let err = a.team(&a.tom, &a.tng, json!({"retired_at": "now"})).unwrap_err();
    assert!(err.contains("1 open issue is left"), "{err}");
    a.store.mutate(&a.mia, None, &[m("issues", &open, "update", json!({"state_id": a.state(&a.tng, "canceled")}))]).unwrap();
    a.team(&a.tom, &a.tng, json!({"retired_at": "now"})).unwrap();
    let row = a.rows("teams").into_iter().find(|t| t["id"] == a.tng).unwrap();
    assert_eq!(row["retired_at"].as_str(), Some(tangent_server::time::format_ts(T0).as_str()), "the server stamps its own time");

    // Read-only: no new or changed issues, comments, statuses, labels, settings or members.
    for err in [
        a.issue(&a.mia, &a.tng, "New").unwrap_err(),
        a.store.mutate(&a.mia, None, &[m("issues", &done, "update", json!({"title": "Edited"}))]).unwrap_err().message,
        a.store.mutate(&a.mia, None, &[m("comments", &uid(), "create", json!({"issue_id": done, "body": "late"}))]).unwrap_err().message,
        a.store.mutate(&a.tom, None, &[m("workflow_states", &uid(), "create", json!({"team_id": a.tng, "name": "QA", "type": "started"}))]).unwrap_err().message,
        a.store.mutate(&a.tom, None, &[m("labels", &uid(), "create", json!({"team_id": a.tng, "name": "Ops"}))]).unwrap_err().message,
        a.team(&a.tom, &a.tng, json!({"name": "Renamed"})).unwrap_err(),
        a.join(&a.tom, &a.tng, &a.nia).unwrap_err(),
    ] {
        assert!(err.contains("retired"), "{err}");
    }
    // Still readable by its members.
    assert!(a.ids(&a.mia, "issues").contains(&done));
    // Restoring thaws it.
    a.team(&a.tom, &a.tng, json!({"retired_at": null})).unwrap();
    a.issue(&a.mia, &a.tng, "Back in business").unwrap();
}

// ---- TEAM-25: delete with recovery ----------------------------------------------------------

#[tokio::test]
async fn deleted_teams_hide_their_issues_for_thirty_days_and_can_be_restored() {
    let a = app();
    let issue = a.issue(&a.mia, &a.tng, "Doomed").unwrap();
    let comment = uid();
    a.store.mutate(&a.mia, None, &[m("comments", &comment, "create", json!({"issue_id": issue, "body": "bye"}))]).unwrap();
    let project = uid();
    a.store.mutate(&a.olga, None, &[m("projects", &project, "create", json!({"name": "Shared", "team_ids": [a.tng, a.sec]}))]).unwrap();

    // A team with issues is not removed at once, and only owners and admins delete it.
    let err = a.store.mutate(&a.tom, None, &[m("teams", &a.tng, "delete", json!({}))]).unwrap_err();
    assert!(err.message.contains("Recently deleted"), "{}", err.message);
    assert!(a.team(&a.mia, &a.tng, json!({"deleted_at": "now"})).unwrap_err().contains("only admins and team owners"));

    let seq = a.seq();
    a.team(&a.tom, &a.tng, json!({"deleted_at": "now"})).unwrap();
    // Nobody sees its issues any more, on bootstrap, the op log or GraphQL.
    for u in [&a.mia, &a.tom, &a.olga, &a.gus] {
        assert!(!a.ids(u, "issues").contains(&issue), "{u} bootstrap");
        assert!(!a.ids(u, "comments").contains(&comment), "{u} bootstrap");
        let ops = a.store.ops_for(seq, 1000, u).unwrap();
        assert!(ops.iter().any(|o| o.id == issue && o.kind == "delete"), "{u}'s replica drops the issue");
    }
    let (_, body) = a.send(&a.mia, "POST", "/graphql", Some(json!({"query": "{ issues { nodes { title } } }"}))).await;
    assert!(body.to_string().contains("nodes") && !body.to_string().contains("Doomed"), "{body}");
    // The team row stays for its owner and admins (Recently deleted), not for members.
    assert!(a.ids(&a.tom, "teams").contains(&a.tng));
    assert!(a.ids(&a.olga, "teams").contains(&a.tng));
    assert!(!a.ids(&a.mia, "teams").contains(&a.tng));
    // Nothing is written into it while it is deleted.
    assert!(a.issue(&a.tom, &a.tng, "sneak").is_err());
    assert!(a.team(&a.tom, &a.tng, json!({"name": "x"})).unwrap_err().contains("deleted"));

    // Restoring brings everything back to everyone who saw it.
    let seq = a.seq();
    a.team(&a.tom, &a.tng, json!({"deleted_at": null})).unwrap();
    for u in [&a.mia, &a.gus] {
        assert!(a.ids(u, "issues").contains(&issue), "{u}");
        let ops = a.store.ops_for(seq, 1000, u).unwrap();
        assert!(ops.iter().any(|o| o.id == issue && o.kind == "upsert"), "{u}'s replica gets the issue back");
        assert!(ops.iter().any(|o| o.id == comment && o.kind == "upsert"));
    }

    // Deleted again, it is purged after 30 days, issues and all, and nothing points at it.
    a.team(&a.adam, &a.tng, json!({"deleted_at": "now"})).unwrap();
    a.store.set_now(Some(T0 + 29 * DAY_MS));
    a.store.tick().unwrap();
    assert!(a.rows("teams").iter().any(|t| t["id"] == a.tng), "still restorable on day 29");
    a.store.set_now(Some(T0 + 31 * DAY_MS));
    a.store.tick().unwrap();
    assert!(!a.rows("teams").iter().any(|t| t["id"] == a.tng));
    for e in ["issues", "comments", "team_members", "workflow_states"] {
        assert!(!a.rows(e).iter().any(|r| r["team_id"] == a.tng || r["id"] == issue || r["id"] == comment), "{e}");
    }
    let p = a.rows("projects").into_iter().find(|p| p["id"] == project).unwrap();
    assert_eq!(p["team_ids"], json!([a.sec]), "the project forgets the team");
}

// ---- upgrades -------------------------------------------------------------------------------

#[test]
fn databases_from_before_team_owners_open_with_ordinary_members() {
    let dir = std::env::temp_dir().join(format!("tangent-teams-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tangent.db");
    let path = path.to_str().unwrap();
    let (ada, team);
    {
        let store = Store::open(path).unwrap();
        ada = store.create_user("Ada", Some("ada@example.com"), "#1").unwrap();
        auth::set_role(&store, &ada, "admin").unwrap();
        team = seed::create_team(&store, &ada, "ONE", "One", "#000").unwrap().0;
        store
            .with_conn(|c| {
                c.execute_batch(
                    "ALTER TABLE team_members DROP COLUMN role; ALTER TABLE teams DROP COLUMN join_policy; \
                     ALTER TABLE teams DROP COLUMN members_manage; ALTER TABLE teams DROP COLUMN owner_only_config; \
                     ALTER TABLE teams DROP COLUMN retired_at; ALTER TABLE teams DROP COLUMN deleted_at; \
                     DROP INDEX issues_pending_assignee; DROP INDEX projects_pending_lead; \
                     ALTER TABLE issues DROP COLUMN pending_assignee_email; ALTER TABLE projects DROP COLUMN pending_lead_email;",
                )
            })
            .unwrap();
    }
    for _ in 0..2 {
        let store = Store::open(path).unwrap();
        let boot = store.bootstrap().unwrap();
        let member = &boot["entities"]["team_members"][0];
        assert_eq!(member["role"], "member", "older memberships are not owners");
        let t = boot["entities"]["teams"].as_array().unwrap().iter().find(|t| t["id"] == team).unwrap().clone();
        assert_eq!((t["join_policy"].as_str(), t["members_manage"].as_bool(), t["owner_only_config"].as_bool()), (Some("open"), Some(false), Some(false)));
        assert!(t["retired_at"].is_null() && t["deleted_at"].is_null());
        // Invite-and-assign columns come back empty, and the tick that sweeps them runs.
        let issue = uuid::Uuid::new_v4().to_string();
        store.mutate(&ada, None, &[m("issues", &issue, "create", json!({"team_id": team, "title": "After upgrade"}))]).unwrap();
        assert!(store.bootstrap().unwrap()["entities"]["issues"].as_array().unwrap().iter().all(|i| i["pending_assignee_email"].is_null()));
        store.tick().unwrap();
        // Ada still runs the team, as a workspace admin.
        store.mutate(&ada, None, &[m("teams", &team, "update", json!({"join_policy": "invite"}))]).unwrap();
        store.mutate(&ada, None, &[m("teams", &team, "update", json!({"join_policy": "open"}))]).unwrap();
    }
    std::fs::remove_dir_all(&dir).ok();
}

// ---- TEAM-16 and MEM-14: projects that span hidden teams ------------------------------------

#[tokio::test]
async fn projects_hide_their_links_to_private_teams_and_guests_see_only_their_teams_work() {
    let a = app();
    let (oth, _) = seed::create_team(&a.store, &a.olga, "OTH", "Other", "#000").unwrap();
    a.join(&a.olga, &a.sec, &a.olga).unwrap();
    let project = uid();
    a.store.mutate(&a.olga, None, &[m("projects", &project, "create", json!({"name": "Launch", "team_ids": [a.sec, a.tng, oth], "lead_team_id": a.sec}))]).unwrap();
    let full = a.rows("projects").into_iter().find(|p| p["id"] == project).unwrap();
    assert_eq!(full["identifier"], "P-SEC-1");
    let mut issue_in = std::collections::HashMap::new();
    for (team, actor) in [(&a.sec, &a.pia), (&a.tng, &a.mia), (&oth, &a.olga)] {
        let id = uid();
        a.store.mutate(actor, None, &[m("issues", &id, "create", json!({"team_id": team, "title": format!("work of {team}"), "project_id": project}))]).unwrap();
        issue_in.insert(team.clone(), id);
    }

    // Pia (in SEC) and Olga see the project whole.
    let project_of = |u: &str| a.store.bootstrap_for(u).unwrap()["entities"]["projects"].as_array().unwrap().iter().find(|p| p["id"] == project).cloned();
    assert_eq!(project_of(&a.pia).unwrap()["team_ids"], json!([a.sec, a.tng, oth]));
    // Mia (outside SEC) sees the project without SEC: not its id, its lead or its key.
    let mia_view = project_of(&a.mia).unwrap();
    assert_eq!(mia_view["team_ids"], json!([a.tng, oth]));
    assert!(mia_view["lead_team_id"].is_null() && mia_view["identifier"].is_null(), "{mia_view}");
    assert!(!a.ids(&a.mia, "issues").contains(&issue_in[&a.sec]));
    // Gus (a guest of TNG) sees the project, but only TNG of it and only TNG's issues (MEM-14).
    let gus_view = project_of(&a.gus).expect("guests see projects of their teams");
    assert_eq!(gus_view["team_ids"], json!([a.tng]));
    let gus_issues = a.ids(&a.gus, "issues");
    assert!(gus_issues.contains(&issue_in[&a.tng]) && !gus_issues.contains(&issue_in[&oth]) && !gus_issues.contains(&issue_in[&a.sec]));

    // The op log, GraphQL and MCP give the same trimmed project.
    for u in [&a.mia, &a.gus] {
        let ops = a.store.ops_for(0, 100_000, u).unwrap();
        for o in ops.iter().filter(|o| o.entity == "projects" && o.id == project) {
            let d = o.data.as_ref().unwrap();
            assert!(!d.to_string().contains(&a.sec) && !d.to_string().contains("P-SEC"), "{u}: {d}");
        }
        let (_, body) = a.send(u, "POST", "/graphql", Some(json!({"query": format!("{{ project(id: \"{project}\") {{ name teams {{ nodes {{ key }} }} }} }}")}))).await;
        assert!(body.to_string().contains("Launch") && body.to_string().contains("TNG") && !body.to_string().contains("SEC"), "{u}: {body}");
        let (_, body) = a.send(u, "POST", "/mcp", Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_projects", "arguments": {}}}))).await;
        assert!(body.to_string().contains("Launch") && !body.to_string().contains(&a.sec) && !body.to_string().contains("P-SEC"), "{u}: {body}");
    }

    // Mia saves the teams she sees: the hidden link stays. She cannot add SEC or move the lead.
    a.store.mutate(&a.mia, None, &[m("projects", &project, "update", json!({"team_ids": [a.tng]}))]).unwrap();
    let stored = a.rows("projects").into_iter().find(|p| p["id"] == project).unwrap();
    assert_eq!(stored["team_ids"], json!([a.tng, a.sec]), "OTH was removed, SEC kept");
    assert_eq!(stored["lead_team_id"], a.sec);
    let err = a.store.mutate(&a.mia, None, &[m("projects", &project, "update", json!({"lead_team_id": a.tng}))]).unwrap_err();
    assert!(err.message.contains("lead team"), "{}", err.message);
    let other = uid();
    let err = a.store.mutate(&a.mia, None, &[m("projects", &other, "create", json!({"name": "Sneaky", "team_ids": [a.tng, a.sec]}))]).unwrap_err();
    assert!(err.message.contains("teams you can see"), "{}", err.message);
}

#[tokio::test]
async fn workspace_webhooks_get_projects_without_private_team_links() {
    let s = kit::Server::start().await;
    let (sec, _) = seed::create_team(&s.store, &s.admin, "SEC", "Secret", "#000").unwrap();
    s.native(&[kit::m("teams", &sec, "update", json!({"private": true}))]);
    let rx = kit::WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&rx.url, &["Project"]).await;
    s.native(&[kit::m("projects", "p1", "create", json!({"name": "Launch", "team_ids": [sec, s.team], "lead_team_id": sec}))]);
    let got = rx.verified(&secret, 1).await;
    let data = &got[0]["data"];
    assert_eq!(got[0]["action"], "create");
    assert_eq!(data["teamIds"], json!([s.team]), "{data}");
    assert!(data["leadTeamId"].is_null() && data["identifier"].is_null(), "{data}");
    assert!(!got[0].to_string().contains(&sec));
}

// ---- MEM-21: invite and assign --------------------------------------------------------------

impl App {
    async fn invite(&self, actor: &str, email: &str, role: &str, teams: &[&String]) -> (String, String) {
        let (s, body) = self.send(actor, "POST", "/api/invites", Some(json!({"emails": [email], "role": role, "team_ids": teams}))).await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
        let inv = &body["invites"][0];
        (inv["id"].as_str().unwrap().to_string(), inv["link"].as_str().unwrap().rsplit('/').next().unwrap().to_string())
    }

    async fn accept(&self, code: &str, name: &str) -> String {
        let req = Request::builder().method("POST").uri(format!("/api/invites/{code}/accept")).header("content-type", "application/json").body(Body::from(json!({"name": name}).to_string())).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()["user"]["id"].as_str().unwrap().to_string()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(entity).into_iter().find(|r| r["id"] == id).unwrap()
    }
}

#[tokio::test]
async fn issues_and_projects_wait_for_an_invited_person_and_go_to_them_when_they_join() {
    let a = app();
    let issue = a.issue(&a.mia, &a.tng, "Onboard the new designer").unwrap();
    a.store.mutate(&a.olga, None, &[m("issues", &issue, "update", json!({"assignee_id": a.mia}))]).unwrap();
    let project = uid();
    a.store.mutate(&a.olga, None, &[m("projects", &project, "create", json!({"name": "Rebrand", "team_ids": [a.tng]}))]).unwrap();
    let set = |actor: &str, entity: &str, id: &str, data: Value| a.store.mutate(actor, None, &[m(entity, id, "update", data)]).map(|_| ()).map_err(|e| e.message);

    // Nobody can be named before they are invited.
    let err = set(&a.olga, "issues", &issue, json!({"pending_assignee_email": "dana@example.com"})).unwrap_err();
    assert!(err.contains("no pending invite"), "{err}");
    let (_, code) = a.invite(&a.olga, "dana@example.com", "member", &[&a.tng]).await;

    // From the picker: Olga (who may invite) assigns the issue and the project lead to Dana.
    let err = set(&a.mia, "issues", &issue, json!({"pending_assignee_email": "dana@example.com"})).unwrap_err();
    assert!(err.contains("only people who may invite"), "{err}");
    set(&a.olga, "issues", &issue, json!({"pending_assignee_email": "Dana@Example.com"})).unwrap();
    let row = a.row("issues", &issue);
    assert_eq!((row["pending_assignee_email"].as_str(), row["assignee_id"].as_str()), (Some("dana@example.com"), None), "Dana replaces Mia");
    set(&a.olga, "projects", &project, json!({"pending_lead_email": "dana@example.com"})).unwrap();
    // Members see who it waits for, through the op log.
    let ops = a.store.ops_for(0, 100_000, &a.max).unwrap();
    assert!(ops.iter().any(|o| o.id == issue && o.data.as_ref().is_some_and(|d| d["pending_assignee_email"] == "dana@example.com")));

    // Picking a real person replaces the pending one, and back again.
    set(&a.olga, "issues", &issue, json!({"assignee_id": a.max})).unwrap();
    assert!(a.row("issues", &issue)["pending_assignee_email"].is_null());
    set(&a.olga, "issues", &issue, json!({"pending_assignee_email": "dana@example.com"})).unwrap();
    set(&a.olga, "issues", &issue, json!({"assignee_id": null})).unwrap();
    assert!(a.row("issues", &issue)["pending_assignee_email"].is_null(), "No assignee clears it too");
    set(&a.olga, "issues", &issue, json!({"pending_assignee_email": "dana@example.com"})).unwrap();

    // The invite must let them see the work: a guest invited to no team cannot take it.
    let (_, _) = a.invite(&a.olga, "gina@example.com", "guest", &[]).await;
    let err = set(&a.olga, "issues", &issue, json!({"pending_assignee_email": "gina@example.com"})).unwrap_err();
    assert!(err.contains("not invited to a team"), "{err}");
    let secret = a.issue(&a.pia, &a.sec, "Rotate keys").unwrap();
    a.join(&a.olga, &a.sec, &a.olga).unwrap();
    let err = set(&a.olga, "issues", &secret, json!({"pending_assignee_email": "dana@example.com"})).unwrap_err();
    assert!(err.contains("not invited to a team"), "a private team needs to be in the invite: {err}");

    // Dana accepts: the issue and the project are hers, through the normal write path.
    let seq = a.seq();
    let dana = a.accept(&code, "Dana").await;
    let row = a.row("issues", &issue);
    assert_eq!((row["assignee_id"].as_str(), row["pending_assignee_email"].as_str()), (Some(dana.as_str()), None));
    let p = a.row("projects", &project);
    assert_eq!((p["lead_id"].as_str(), p["pending_lead_email"].as_str()), (Some(dana.as_str()), None));
    let ops = a.store.ops_for(seq, 1000, &dana).unwrap();
    assert!(ops.iter().any(|o| o.id == issue && o.data.as_ref().is_some_and(|d| d["assignee_id"] == dana)), "her replica gets the assignment");
    // The hand-over reads as Olga's: she assigned it.
    let (_, body) = a.send(&a.max, "GET", &format!("/api/issues/{issue}/history"), None).await;
    let last = body["entries"].as_array().and_then(|h| h.iter().rev().find(|e| e["to"] == dana)).cloned().unwrap_or(Value::Null);
    assert_eq!(last["actor_id"], a.olga, "{body}");
    assert!(a.ids(&dana, "issues").contains(&issue));
}

#[tokio::test]
async fn revoked_or_expired_invites_leave_nothing_assigned_to_them() {
    let a = app();
    let first = a.issue(&a.mia, &a.tng, "One").unwrap();
    let second = a.issue(&a.mia, &a.tng, "Two").unwrap();
    let (revoked, _) = a.invite(&a.olga, "rex@example.com", "member", &[&a.tng]).await;
    a.invite(&a.olga, "eve@example.com", "member", &[]).await; // TNG is public: members see it
    a.store.mutate(&a.olga, None, &[m("issues", &first, "update", json!({"pending_assignee_email": "rex@example.com"}))]).unwrap();
    a.store.mutate(&a.olga, None, &[m("issues", &second, "update", json!({"pending_assignee_email": "eve@example.com"}))]).unwrap();

    let (s, _) = a.send(&a.olga, "DELETE", &format!("/api/invites/{revoked}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    a.store.tick().unwrap();
    assert!(a.row("issues", &first)["pending_assignee_email"].is_null(), "revoked");
    assert_eq!(a.row("issues", &second)["pending_assignee_email"], "eve@example.com", "still pending");
    a.store.set_now(Some(T0 + 8 * DAY_MS));
    a.store.tick().unwrap();
    assert!(a.row("issues", &second)["pending_assignee_email"].is_null(), "expired after 7 days");
    // A tick with nothing pending changes nothing.
    let seq = a.seq();
    a.store.tick().unwrap();
    assert!(!a.store.ops_since(seq, 100).unwrap().iter().any(|o| o.entity == "issues"));
}
