//! Sharing single issues outside their team (TEAM-17, MEM-15) and the per-area owner-only
//! settings (MEM-11): `issue_sharing.rs`, `access.rs`, `teams.rs`.

use serde_json::{Value, json};
use tangent_server::auth;
use tangent_server::store::Mutation;
use tangent_server::{Store, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace. SEC is private: Pia created it (owner), Max is a member. TNG is
/// public: Tom created it, Gus is its guest. Mia is a member of the workspace in no team; Gia
/// is a guest of no team.
struct W {
    store: Store,
    olga: String,
    pia: String,
    max: String,
    mia: String,
    tom: String,
    gus: String,
    gia: String,
    sec: String,
    tng: String,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let person = |name: &str, role: &str| {
        let id = store.create_user(name, Some(&format!("{}@example.com", name.to_lowercase())), "#123").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = person("Olga", "owner");
    let pia = person("Pia", "member");
    let max = person("Max", "member");
    let mia = person("Mia", "member");
    let tom = person("Tom", "member");
    let gus = person("Gus", "guest");
    let gia = person("Gia", "guest");
    let (sec, _) = seed::create_team(&store, &pia, "SEC", "Security", "#000").unwrap();
    let (tng, _) = seed::create_team(&store, &tom, "TNG", "Tangent", "#000").unwrap();
    store.mutate(&pia, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&pia, None, &[m("team_members", &uid(), "create", json!({"team_id": sec, "user_id": max}))]).unwrap();
    store.mutate(&tom, None, &[m("team_members", &uid(), "create", json!({"team_id": tng, "user_id": gus}))]).unwrap();
    W { store, olga, pia, max, mia, tom, gus, gia, sec, tng }
}

impl W {
    fn try_(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }
    fn ok(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
        self.try_(actor, entity, id, kind, data.clone()).unwrap_or_else(|e| panic!("{entity} {kind} {data}: {e}"));
    }
    fn err(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> String {
        self.try_(actor, entity, id, kind, data).expect_err("refused")
    }
    fn issue(&self, actor: &str, team: &str, title: &str, extra: Value) -> String {
        let id = uid();
        let mut data = json!({"team_id": team, "title": title});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.ok(actor, "issues", &id, "create", data);
        id
    }
    fn rows(&self, user: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(user).unwrap()["entities"][entity].as_array().unwrap().clone()
    }
    fn row(&self, user: &str, entity: &str, id: &str) -> Option<Value> {
        self.rows(user, entity).into_iter().find(|r| r["id"] == id)
    }
    fn share(&self, actor: &str, issue: &str, user: &str) -> Result<String, String> {
        let id = uid();
        self.try_(actor, "issue_shares", &id, "create", json!({"issue_id": issue, "user_id": user}))?;
        Ok(id)
    }
    fn seq(&self) -> i64 {
        self.store.ops_since(0, 1_000_000).unwrap().last().map(|o| o.seq).unwrap_or(0)
    }
}

// ---- TEAM-17: share single issues from a private team ----------------------------------------

#[test]
fn owners_allow_sharing_and_a_shared_issue_tree_reaches_outsiders_with_limited_fields() {
    let w = world();
    let project = uid();
    w.ok(&w.pia, "projects", &project, "create", json!({"name": "Audit", "team_ids": [w.sec]}));
    let parent = w.issue(&w.pia, &w.sec, "Patch the token leak", json!({"project_id": project}));
    let child = w.issue(&w.pia, &w.sec, "Rotate keys", json!({"parent_id": parent}));
    let grandchild = w.issue(&w.max, &w.sec, "Rotate the signing key", json!({"parent_id": child}));
    let other = w.issue(&w.pia, &w.sec, "Unrelated secret work", json!({}));

    // Off by default; only owners and admins switch it.
    let e = w.share(&w.pia, &parent, &w.mia).unwrap_err();
    assert!(e.contains("does not allow sharing"), "{e}");
    let e = w.err(&w.max, "teams", &w.sec, "update", json!({"issue_sharing": "members"}));
    assert!(e.contains("only admins and team owners"), "{e}");
    let e = w.err(&w.pia, "teams", &w.sec, "update", json!({"issue_sharing": "everyone"}));
    assert!(e.contains("off, owners or members"), "{e}");
    w.ok(&w.pia, "teams", &w.sec, "update", json!({"issue_sharing": "owners"}));
    // With "owners", members of the team may not share; the owner may.
    let e = w.share(&w.max, &parent, &w.mia).unwrap_err();
    assert!(e.contains("only team owners and admins"), "{e}");
    let since = w.seq();
    let share = w.share(&w.pia, &parent, &w.mia).unwrap();
    // Someone who already sees the team is not shared with.
    let e = w.share(&w.pia, &parent, &w.max).unwrap_err();
    assert!(e.contains("already sees"), "{e}");
    assert!(w.share(&w.pia, &parent, &w.mia).unwrap_err().contains("already shared"));

    // Mia sees the issue and its whole sub-issue tree, not the team's other work.
    let ids: Vec<String> = w.rows(&w.mia, "issues").iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    for i in [&parent, &child, &grandchild] {
        assert!(ids.contains(i), "shared tree reaches Mia");
    }
    assert!(!ids.contains(&other));
    // Limited fields: no project (nor the project itself), and only the team's name and key.
    let p = w.row(&w.mia, "issues", &parent).unwrap();
    assert!(p["project_id"].is_null() && p["cycle_id"].is_null() && p["milestone_id"].is_null(), "{p}");
    assert_eq!(p["shared_only"], true);
    assert!(w.row(&w.mia, "projects", &project).is_none());
    let team = w.row(&w.mia, "teams", &w.sec).expect("the team's name and key reach Mia");
    assert_eq!((team["key"].as_str(), team["shared_only"].as_bool()), (Some("SEC"), Some(true)));
    assert!(team.get("join_policy").is_none() && team.get("triage_owner_ids").is_none(), "{team}");
    // She can pick the team's statuses and labels to work on it.
    assert!(w.rows(&w.mia, "workflow_states").iter().any(|s| s["team_id"] == w.sec));
    // Pia and Max see the issue whole.
    assert_eq!(w.row(&w.max, "issues", &parent).unwrap()["project_id"], project.as_str());

    // Her sync got the tree as ops for her alone, and she is told in her inbox.
    let ops = w.store.ops_for(since, 100_000, &w.mia).unwrap();
    for i in [&parent, &child, &grandchild] {
        assert!(ops.iter().any(|o| o.entity == "issues" && &o.id == i && o.data.is_some()), "op for {i}");
    }
    assert!(ops.iter().filter(|o| o.entity == "issues").all(|o| o.data.as_ref().is_none_or(|d| d["project_id"].is_null())));
    let note = w.rows(&w.mia, "notifications").into_iter().find(|n| n["kind"] == "issue_shared").expect("inbox notification");
    assert_eq!(note["issue_id"], parent.as_str());

    // She comments and edits most details of the tree.
    w.ok(&w.mia, "comments", &uid(), "create", json!({"issue_id": child, "body": "Done on staging"}));
    let started = w.rows(&w.pia, "workflow_states").into_iter().find(|s| s["team_id"] == w.sec && s["type"] == "started").unwrap()["id"].as_str().unwrap().to_string();
    w.ok(&w.mia, "issues", &grandchild, "update", json!({"title": "Rotate the signing keys", "state_id": started, "priority": 2}));
    // She cannot move it to a project, cycle or team, re-parent it, delete it or file new issues.
    for (data, what) in [(json!({"project_id": null}), "project"), (json!({"team_id": w.tng}), "team"), (json!({"parent_id": null}), "parent")] {
        let e = w.err(&w.mia, "issues", &grandchild, "update", data);
        assert!(e.contains("cannot change its") && e.contains(what), "{e}");
    }
    assert!(w.err(&w.mia, "issues", &grandchild, "delete", json!({})).contains("cannot delete"));
    let e = w.err(&w.mia, "issues", &uid(), "create", json!({"team_id": w.sec, "title": "Mine", "parent_id": parent}));
    assert!(e.contains("cannot add sub-issues"), "{e}");
    assert!(w.try_(&w.mia, "issues", &uid(), "create", json!({"team_id": w.sec, "title": "Mine"})).is_err());
    // Nor share it again.
    let e = w.share(&w.mia, &parent, &w.tom).unwrap_err();
    assert!(e.contains("only people who can see the team"), "{e}");
    // The rest of the team stays closed to her.
    assert!(w.try_(&w.mia, "issues", &other, "update", json!({"title": "x"})).is_err());

    // New sub-issues join the shared tree as they are filed.
    let late = w.issue(&w.pia, &w.sec, "Revoke old sessions", json!({"parent_id": parent}));
    assert!(w.row(&w.mia, "issues", &late).is_some());
    assert!(w.store.ops_for(since, 100_000, &w.mia).unwrap().iter().any(|o| o.id == late));

    // A sub-issue is shared on its own: Tom gets it and below, not its parent.
    w.share(&w.pia, &child, &w.tom).unwrap();
    let toms: Vec<String> = w.rows(&w.tom, "issues").iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    assert!(toms.contains(&child) && toms.contains(&grandchild) && !toms.contains(&parent));

    // Unsharing takes it all away again, in her sync too.
    let since = w.seq();
    w.ok(&w.pia, "issue_shares", &share, "delete", json!({}));
    assert!(w.row(&w.mia, "issues", &parent).is_none() && w.row(&w.mia, "issues", &grandchild).is_none());
    assert!(w.row(&w.mia, "teams", &w.sec).is_none() && !w.rows(&w.mia, "workflow_states").iter().any(|s| s["team_id"] == w.sec));
    let ops = w.store.ops_for(since, 100_000, &w.mia).unwrap();
    assert!(ops.iter().any(|o| o.entity == "issues" && o.id == parent && o.data.is_none()), "delete op for Mia");
    // Tom still has his share; he may hand it back himself.
    let toms_share = w.rows(&w.tom, "issue_shares").into_iter().find(|s| s["user_id"] == w.tom.as_str()).unwrap()["id"].as_str().unwrap().to_string();
    w.ok(&w.tom, "issue_shares", &toms_share, "delete", json!({}));
    assert!(w.row(&w.tom, "issues", &child).is_none());

    // With "members", members of the team share too.
    w.ok(&w.olga, "teams", &w.sec, "update", json!({"issue_sharing": "members"}));
    w.share(&w.max, &other, &w.mia).unwrap();
    assert!(w.row(&w.mia, "issues", &other).is_some());
}

// ---- MEM-15: share issues with guests ---------------------------------------------------------

#[test]
fn a_team_toggle_lets_members_hand_single_issues_to_guests_outside_the_team() {
    let w = world();
    let mine = w.issue(&w.tom, &w.tng, "Fix the login screen", json!({}));
    let theirs = w.issue(&w.tom, &w.tng, "Roadmap draft", json!({}));
    // Gia, a guest of no team, sees none of TNG.
    assert!(w.rows(&w.gia, "issues").is_empty());
    assert!(w.share(&w.tom, &mine, &w.gia).unwrap_err().contains("does not allow sharing"));
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"issue_sharing": "members"}));
    // Members of the team share; people outside it and guests do not.
    assert!(w.share(&w.mia, &mine, &w.gia).unwrap_err().contains("join the team"));
    assert!(w.share(&w.gus, &mine, &w.gia).unwrap_err().contains("guests cannot share"));
    w.ok(&w.tom, "team_members", &uid(), "create", json!({"team_id": w.tng, "user_id": w.max}));
    w.share(&w.max, &mine, &w.gia).unwrap();
    // A member of the workspace already sees a public team: only guests are handed issues.
    assert!(w.share(&w.max, &mine, &w.mia).unwrap_err().contains("already sees"));
    assert!(w.share(&w.max, &mine, &w.gus).unwrap_err().contains("already sees"));

    let gias: Vec<String> = w.rows(&w.gia, "issues").iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(gias, vec![mine.clone()], "only the shared issue");
    w.ok(&w.gia, "comments", &uid(), "create", json!({"issue_id": mine, "body": "Seen on my phone too"}));
    w.ok(&w.gia, "issues", &mine, "update", json!({"priority": 1, "assignee_id":w.gia}));
    assert_eq!(w.row(&w.tom, "issues", &mine).unwrap()["assignee_id"], w.gia.as_str());
    assert!(w.try_(&w.tom, "issues", &theirs, "update", json!({"assignee_id":w.gia})).is_err());
    assert!(w.try_(&w.gia, "issues", &theirs, "update", json!({"priority": 1})).is_err());
    // The team turns sharing off: existing shares stay, new ones are refused.
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"issue_sharing": "off"}));
    assert!(w.share(&w.tom, &theirs, &w.gia).unwrap_err().contains("does not allow sharing"));
    assert!(w.row(&w.gia, "issues", &mine).is_some());
}

// ---- MEM-11: one owner-only setting per area --------------------------------------------------

#[test]
fn labels_templates_and_pinned_views_each_have_their_own_owner_only_setting() {
    let w = world();
    w.ok(&w.tom, "team_members", &uid(), "create", json!({"team_id": w.tng, "user_id": w.mia}));
    for (k, v) in [("label_management", "admins"), ("template_management", "all"), ("view_management", "")] {
        assert!(w.err(&w.tom, "teams", &w.tng, "update", json!({k: v})).contains("must be members or owners"));
    }
    let label = |actor: &str| w.try_(actor, "labels", &uid(), "create", json!({"team_id": w.tng, "name": format!("L{}", uid())}));
    let template = |actor: &str| w.try_(actor, "templates", &uid(), "create", json!({"team_id": w.tng, "name": "T"}));
    let pin = |actor: &str| w.try_(actor, "views", &uid(), "create", json!({"team_id": w.tng, "name": "V", "pinned": true}));
    // Labels kept with owners: templates and pinned views stay open to members.
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"label_management": "owners"}));
    assert!(label(&w.mia).unwrap_err().contains("this team's labels"));
    template(&w.mia).unwrap();
    pin(&w.mia).unwrap();
    // Templates, then pinned views.
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"template_management": "owners"}));
    assert!(template(&w.mia).unwrap_err().contains("this team's templates"));
    pin(&w.mia).unwrap();
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"view_management": "owners"}));
    assert!(pin(&w.mia).unwrap_err().contains("pinned and shared views"));
    // Settings stay open while only the three areas are kept.
    w.ok(&w.mia, "teams", &w.tng, "update", json!({"name": "Tangent Core"}));
    // Owners and admins do all of it.
    for actor in [&w.tom, &w.olga] {
        label(actor).unwrap();
        template(actor).unwrap();
        pin(actor).unwrap();
    }
}

#[test]
fn databases_from_before_area_settings_keep_owner_only_teams_with_their_owners() {
    let dir = std::env::temp_dir().join(format!("tangent-areas-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tangent.db");
    let path = path.to_str().unwrap();
    let (ada, kept, open);
    {
        let store = Store::open(path).unwrap();
        ada = store.create_user("Ada", Some("ada@example.com"), "#1").unwrap();
        auth::set_role(&store, &ada, "admin").unwrap();
        kept = seed::create_team(&store, &ada, "ONE", "One", "#000").unwrap().0;
        open = seed::create_team(&store, &ada, "TWO", "Two", "#000").unwrap().0;
        store.mutate(&ada, None, &[m("teams", &kept, "update", json!({"owner_only_config": true}))]).unwrap();
        store
            .with_conn(|c| {
                c.execute_batch(
                    "ALTER TABLE teams DROP COLUMN label_management; ALTER TABLE teams DROP COLUMN template_management; \
                     ALTER TABLE teams DROP COLUMN view_management; ALTER TABLE teams DROP COLUMN issue_sharing; \
                     DROP TABLE issue_shares; DELETE FROM applied_upgrades WHERE name = 'team_area_permissions_from_owner_only';",
                )
            })
            .unwrap();
    }
    for _ in 0..2 {
        let store = Store::open(path).unwrap();
        let teams = store.bootstrap().unwrap()["entities"]["teams"].as_array().unwrap().clone();
        let t = |id: &str| teams.iter().find(|t| t["id"] == id).unwrap().clone();
        for k in ["label_management", "template_management", "view_management"] {
            assert_eq!(t(&kept)[k], "owners", "{k}");
            assert_eq!(t(&open)[k], "members", "{k}");
        }
        assert_eq!(t(&kept)["issue_sharing"], "off");
        // Changed back on purpose, it stays changed on the next open.
        store.mutate(&ada, None, &[m("teams", &kept, "update", json!({"label_management": "members"}))]).unwrap();
        store.mutate(&ada, None, &[m("teams", &kept, "update", json!({"label_management": "owners"}))]).unwrap();
    }
    std::fs::remove_dir_all(&dir).ok();
}

// ---- MEM-09: owners alone delete and privatise ------------------------------------------------

#[test]
fn owners_of_one_team_do_not_run_another() {
    let w = world();
    // Pia owns SEC, not TNG: she can neither make TNG private nor delete it, nor share its issues.
    let e = w.err(&w.pia, "teams", &w.tng, "update", json!({"private": true}));
    assert!(e.contains("only admins and team owners"), "{e}");
    let e = w.err(&w.pia, "teams", &w.tng, "update", json!({"deleted_at": "now"}));
    assert!(e.contains("only admins and team owners"), "{e}");
    let (empty, _) = seed::create_team(&w.store, &w.tom, "EMP", "Empty", "#000").unwrap();
    assert!(w.err(&w.pia, "teams", &empty, "delete", json!({})).contains("only admins and team owners can delete"));
    assert!(w.err(&w.pia, "teams", &w.tng, "update", json!({"issue_sharing": "members"})).contains("only admins and team owners"));
    // Tom, TNG's owner, does all three; a workspace admin counts as an owner of every team.
    w.ok(&w.tom, "teams", &w.tng, "update", json!({"private": true}));
    w.ok(&w.olga, "teams", &w.tng, "update", json!({"private": false}));
    w.ok(&w.tom, "teams", &empty, "delete", json!({}));
}

#[test]
fn assignment_follows_direct_and_inherited_issue_access() {
    let w = world();
    w.ok(&w.pia, "teams", &w.sec, "update", json!({"issue_sharing":"owners"}));
    let parent = w.issue(&w.pia, &w.sec, "Private launch", json!({}));
    let child = w.issue(&w.pia, &w.sec, "Review copy", json!({"parent_id":parent}));
    let other = w.issue(&w.pia, &w.sec, "Unshared", json!({}));
    for person in [&w.mia, &w.gia] {
        let assign = json!({"assignee_id":person});
        assert!(w.try_(&w.pia, "issues", &parent, "update", assign.clone()).is_err());
        let direct = w.share(&w.pia, &parent, person).unwrap();
        w.ok(&w.pia, "issues", &parent, "update", assign.clone());
        w.ok(person, "issues", &child, "update", assign.clone());
        assert_eq!(w.row(person, "issues", &child).unwrap()["assignee_id"], person.as_str());
        assert!(w.try_(&w.pia, "issues", &other, "update", assign.clone()).is_err());
        assert!(w.try_(&w.pia, "issues", &child, "update", json!({"parent_id":null,"assignee_id":person})).is_err());
        w.ok(&w.pia, "issues", &child, "update", json!({"parent_id":null}));
        assert!(w.row(&w.pia, "issues", &child).unwrap()["assignee_id"].is_null());
        let separate = w.share(&w.pia, &child, person).unwrap();
        w.ok(&w.pia, "issues", &child, "update", json!({"parent_id":parent, "assignee_id":person}));
        w.ok(&w.pia, "issue_shares", &direct, "delete", json!({}));
        assert!(w.row(&w.pia, "issues", &parent).unwrap()["assignee_id"].is_null());
        assert_eq!(w.row(person, "issues", &child).unwrap()["assignee_id"], person.as_str());
        w.ok(&w.pia, "issue_shares", &separate, "delete", json!({}));
        assert!(w.row(&w.pia, "issues", &child).unwrap()["assignee_id"].is_null());
        assert!(w.row(person, "issues", &child).is_none());
    }
}
