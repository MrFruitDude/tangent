//! Data export, backups, migration and compliance apps (wave 22, data-export): Fivetran,
//! Fibery, BackupLatte, SimpleBackups, ProBackup, Cloudback, Agiled, Shuttio, Vanta, Kawach AI
//! and Drata. Each test acts as the app over the GraphQL API (and file
//! uploads), the way its directory listing describes it:
//!
//! - **Replication** (Fivetran, Fibery) reads every table once, then only what changed, with an
//!   `updatedAt` cursor: `filter: {updatedAt: {gte: cursor}}` where Tangent filters on it
//!   (issues, comments), else `orderBy: updatedAt` newest first, stopping at the cursor.
//!   `includeArchived: true` brings trashed and archived rows, so deletions replicate too.
//! - **Backups** ([`snapshot`]) read every table, archived rows included, into one document per
//!   day. ProBackup restores an overwritten issue (`issueUpdate` back to the backup's values)
//!   and a deleted one (`issueUnarchive`); Cloudback restores an issue that is gone for good by
//!   filing it again with its comments.
//! - **Migration** (Agiled, Shuttio) matches people by email (`users(filter: {email})`), keeps
//!   the source's id on each record as a link attachment so a second run files nothing, and
//!   carries attachments as uploaded files (`fileUpload` + PUT).
//! - **Compliance** (Vanta, Kawach AI, Drata) reads the workspace (people, roles, teams) and
//!   files remediation tasks, one per failing check, found again by their link.

use crate::kit::*;
use crate::mcp_kit::{make_owner, oauth_install};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use tangent_server::store::Mutation;

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn s_(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// A workspace with something in every table: a project with a milestone, an update and a
/// link, a cycle, five issues (labels, assignees, a sub-issue, a relation), comments, an
/// attachment and a page.
struct Seeded {
    project: String,
    cycle: String,
    issues: Vec<String>,
}

fn seed(s: &Server) -> Seeded {
    let (project, cycle) = (uid(), uid());
    let issues: Vec<String> = (0..5).map(|_| uid()).collect();
    let mut muts: Vec<Mutation> = vec![
        m("projects", &project, "create", json!({"name": "Sync engine", "description": "Make sync instant.", "team_ids": [s.team], "lead_id": s.admin})),
        m("milestones", &uid(), "create", json!({"project_id": project, "name": "Beta"})),
        m("project_links", &uid(), "create", json!({"project_id": project, "label": "Spec", "url": "https://docs.example.com/spec"})),
        m("project_updates", &uid(), "create", json!({"project_id": project, "health": "on_track", "body": "On track for beta."})),
        m("cycles", &cycle, "create", json!({"team_id": s.team, "starts_at": "2030-01-01", "ends_at": "2030-01-14"})),
    ];
    let titles = ["Crash on launch", "Slow search", "Dark mode", "Export to PDF", "Typo on the sign-in page"];
    for (i, id) in issues.iter().enumerate() {
        let mut data = json!({"team_id": s.team, "title": titles[i], "description": format!("Details of {}.", titles[i]), "priority": (i % 4) + 1});
        if i == 0 {
            data["label_ids"] = json!(["bug"]);
            data["project_id"] = json!(project);
            data["cycle_id"] = json!(cycle);
            data["assignee_id"] = json!(s.sam);
        }
        if i == 4 {
            data["parent_id"] = json!(issues[0]);
        }
        muts.push(m("issues", id, "create", data));
    }
    muts.extend([
        m("issue_relations", &uid(), "create", json!({"issue_id": issues[0], "related_issue_id": issues[1], "type": "blocks"})),
        m("comments", &uid(), "create", json!({"issue_id": issues[0], "body": "Seen on 27.1 too."})),
        m("comments", &uid(), "create", json!({"issue_id": issues[1], "body": "Index is cold after restart."})),
        m("attachments", &uid(), "create", json!({"issue_id": issues[0], "kind": "link", "title": "Crash log", "url": "https://logs.example.com/1"})),
        m("documents", &uid(), "create", json!({"title": "Release plan", "body": "# Plan\nShip the beta.", "project_id": project})),
    ]);
    s.native(&muts);
    Seeded { project, cycle, issues }
}

/// Move the server's clock on, so later writes have later `updatedAt` values.
fn later(s: &Server, ms: i64) {
    let now = s.store.now_ms();
    s.store.set_now(Some(now + ms));
}

// ---- reading whole tables ------------------------------------------------------------------

/// The tables a backup or replication reads, with the fields it keeps.
const TABLES: &[(&str, &str)] = &[
    ("teams", "id key name"),
    ("users", "id name email active admin guest"),
    ("workflowStates", "id name type team { id }"),
    ("issueLabels", "id name color team { id }"),
    ("issues", "id identifier title description priority estimate dueDate createdAt updatedAt archivedAt trashed labelIds team { id } state { id name type } assignee { id email } project { id } cycle { id } parent { id }"),
    ("comments", "id body createdAt updatedAt issue { id } user { id name email }"),
    ("projects", "id name description updatedAt"),
    ("projectMilestones", "id name project { id }"),
    ("projectUpdates", "id body health project { id }"),
    ("cycles", "id number startsAt endsAt updatedAt team { id }"),
    ("issueRelations", "id type issue { id } relatedIssue { id }"),
    ("attachments", "id title url issue { id }"),
    ("documents", "id title content updatedAt"),
];

/// Every page of one table: `(rows, requests)`.
async fn read_all(api: &ApiKeyClient, root: &str, fields: &str, args: &str, page: i64) -> (Vec<Value>, usize) {
    let mut rows = Vec::new();
    let mut after: Option<String> = None;
    let mut requests = 0;
    loop {
        let q = format!("query($after: String) {{ {root}(first: {page}, after: $after{args}) {{ nodes {{ {fields} }} pageInfo {{ hasNextPage endCursor }} }} }}");
        let d = api.ok(&q, json!({"after": after})).await;
        requests += 1;
        rows.extend(d[root]["nodes"].as_array().cloned().unwrap_or_default());
        if d[root]["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = d[root]["pageInfo"]["endCursor"].as_str().map(str::to_string);
        assert!(requests < 200);
    }
    (rows, requests)
}

/// A backup: every table, archived and trashed rows included, keyed by table.
async fn snapshot(api: &ApiKeyClient) -> BTreeMap<String, Vec<Value>> {
    let mut out = BTreeMap::new();
    for (root, fields) in TABLES {
        let archived = if matches!(*root, "teams" | "users" | "workflowStates") { "" } else { ", includeArchived: true" };
        out.insert(root.to_string(), read_all(api, root, fields, archived, 50).await.0);
    }
    out
}

fn count(s: &Server, sql: &str) -> i64 {
    s.store.with_conn(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

fn by_id(rows: &[Value]) -> BTreeMap<String, Value> {
    rows.iter().map(|r| (s_(&r["id"]), r.clone())).collect()
}

// ---- DIR-088 Fivetran ----------------------------------------------------------------------------

/// DIR-088 Fivetran: a managed connector replicating the workspace into a warehouse. It
/// connects with OAuth (read scope), loads every table on the first sync, then each sync reads
/// only rows changed since its cursor: issues and comments with `updatedAt >= cursor`
/// (de-duplicated by id and `updatedAt`), projects and cycles newest first until the cursor.
/// Trashed issues arrive with `trashed: true` (soft delete in the warehouse); a hard-deleted
/// one disappears from a full re-read of ids, which Fivetran runs for deletes.
#[tokio::test]
async fn dir_088_fivetran_replicates_into_a_warehouse() {
    let s = Server::start().await;
    s.store.set_now(Some(1_900_000_000_000));
    let seeded = seed(&s);
    let fivetran = s.oauth_app("Fivetran").await.authorize_confidential("read").await;

    // Initial sync: every table, two rows a page.
    let mut warehouse: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    let mut cursors: BTreeMap<&str, String> = BTreeMap::new();
    for (root, fields) in TABLES {
        let archived = if matches!(*root, "teams" | "users" | "workflowStates") { "" } else { ", includeArchived: true" };
        let (rows, requests) = read_all(&fivetran, root, fields, archived, 2).await;
        if rows.len() > 2 {
            assert!(requests > 1, "{root} paged");
        }
        if let Some(max) = rows.iter().filter_map(|r| r["updatedAt"].as_str()).max() {
            cursors.insert(root, max.to_string());
        }
        warehouse.insert(root.to_string(), by_id(&rows));
    }
    assert_eq!(warehouse["issues"].len() as i64, count(&s, "SELECT COUNT(*) FROM issues"));
    assert_eq!(warehouse["comments"].len(), 2);
    assert_eq!(warehouse["projects"].len(), 1);
    assert_eq!(warehouse["cycles"].len(), 1);
    assert_eq!(warehouse["documents"].len(), 1);
    assert!(warehouse["documents"].values().next().unwrap()["content"].as_str().unwrap().contains("Ship the beta."));

    // Changes between syncs: an edit, a new issue, a trashed issue, a comment, a project rename.
    later(&s, 60_000);
    let new_issue = uid();
    s.native(&[
        m("issues", &seeded.issues[1], "update", json!({"title": "Slow search on large teams"})),
        m("issues", &new_issue, "create", json!({"team_id": s.team, "title": "Offline mode"})),
        m("issues", &seeded.issues[2], "update", json!({"trashed_at": tangent_server::time::format_ts(s.store.now_ms())})),
        m("comments", &uid(), "create", json!({"issue_id": seeded.issues[0], "body": "Fixed in 27.2."})),
        m("projects", &seeded.project, "update", json!({"name": "Sync engine v2"})),
    ]);

    // Incremental sync: issues by filter, projects by order.
    let issue_fields = TABLES.iter().find(|t| t.0 == "issues").unwrap().1;
    let filter = format!(", includeArchived: true, orderBy: updatedAt, filter: {{updatedAt: {{gte: \"{}\"}}}}", cursors["issues"]);
    let (changed, _) = read_all(&fivetran, "issues", issue_fields, &filter, 2).await;
    let fresh: Vec<&Value> = changed.iter().filter(|r| warehouse["issues"].get(&s_(&r["id"])).is_none_or(|old| old["updatedAt"] != r["updatedAt"])).collect();
    let ids: BTreeSet<String> = fresh.iter().map(|r| s_(&r["id"])).collect();
    assert_eq!(ids, [seeded.issues[1].clone(), seeded.issues[2].clone(), new_issue.clone()].into_iter().collect(), "exactly the changed issues");
    assert!(changed.len() <= 6, "the cursor keeps the read small: {}", changed.len());
    for r in fresh {
        warehouse.get_mut("issues").unwrap().insert(s_(&r["id"]), r.clone());
    }
    assert_eq!(warehouse["issues"][&seeded.issues[1]]["title"], "Slow search on large teams");
    assert_eq!(warehouse["issues"][&seeded.issues[2]]["trashed"], true, "deleted rows arrive soft-deleted");

    let comment_filter = format!(", includeArchived: true, filter: {{updatedAt: {{gte: \"{}\"}}}}", cursors["comments"]);
    let (comments, _) = read_all(&fivetran, "comments", "id body updatedAt", &comment_filter, 50).await;
    assert!(comments.iter().any(|c| c["body"] == "Fixed in 27.2."));

    // Projects: newest first, stop at the cursor.
    let mut got = vec![];
    let d = fivetran.ok("{ projects(first: 50, orderBy: updatedAt, includeArchived: true) { nodes { id name updatedAt } } }", json!({})).await;
    for p in d["projects"]["nodes"].as_array().unwrap() {
        if p["updatedAt"].as_str().unwrap() < cursors["projects"].as_str() {
            break;
        }
        got.push(p.clone());
    }
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["name"], "Sync engine v2");

    // A hard delete: gone from the next id scan, so Fivetran marks it deleted.
    s.native(&[m("issues", &seeded.issues[3], "delete", json!({}))]);
    let (ids_now, _) = read_all(&fivetran, "issues", "id", ", includeArchived: true", 50).await;
    let live: BTreeSet<String> = ids_now.iter().map(|r| s_(&r["id"])).collect();
    let deleted: Vec<&String> = warehouse["issues"].keys().filter(|k| !live.contains(*k)).collect();
    assert_eq!(deleted, vec![&seeded.issues[3]]);

    // The read grant cannot write.
    let body = fivetran.gql("mutation($i: IssueCreateInput!) { issueCreate(input: $i) { success } }", json!({"i": {"teamId": s.team, "title": "nope"}})).await;
    assert!(body["errors"].is_array(), "{body}");
}

// ---- DIR-256 Fibery ------------------------------------------------------------------------------

/// DIR-256 Fibery: syncs tracker data into Fibery databases on a schedule. A member authorizes
/// it as a public client (PKCE). Teams, states, cycles, projects and issues land in Fibery with
/// their relations resolved (issue → state, project, cycle, team; sub-issue → parent); later
/// syncs read issues changed since the cursor and update those entities only.
#[tokio::test]
async fn dir_256_fibery_syncs_tracker_data_into_fibery() {
    let s = Server::start().await;
    s.store.set_now(Some(1_900_000_000_000));
    let seeded = seed(&s);
    let fibery = s.public_oauth_app("Fibery").await.authorize_pkce("read").await;

    #[derive(Default)]
    struct Fibery {
        dbs: BTreeMap<String, BTreeMap<String, Value>>,
        cursor: String,
        updates: usize,
    }
    impl Fibery {
        fn put(&mut self, db: &str, id: String, v: Value) {
            if self.dbs.entry(db.into()).or_default().insert(id, v).is_some() {
                self.updates += 1;
            }
        }
    }
    let mut f = Fibery::default();
    async fn sync(api: &ApiKeyClient, f: &mut Fibery) {
        if f.cursor.is_empty() {
            for (db, root, fields) in [("Team", "teams", "id key name"), ("State", "workflowStates", "id name type team { id }"), ("Cycle", "cycles", "id number startsAt endsAt team { id }"), ("Project", "projects", "id name description")] {
                for r in read_all(api, root, fields, "", 50).await.0 {
                    f.put(db, s_(&r["id"]), r);
                }
            }
        }
        let filter = if f.cursor.is_empty() { String::new() } else { format!(", filter: {{updatedAt: {{gt: \"{}\"}}}}", f.cursor) };
        let (issues, _) = read_all(api, "issues", "id identifier title updatedAt state { id } project { id } cycle { id } team { id } parent { id }", &filter, 50).await;
        for i in issues {
            f.cursor = f.cursor.clone().max(s_(&i["updatedAt"]));
            f.put("Issue", s_(&i["id"]), i);
        }
    }
    sync(&fibery, &mut f).await;
    assert_eq!(f.dbs["Issue"].len(), 5);
    assert_eq!(f.dbs["Team"].len(), 1);
    assert!(f.dbs["State"].len() >= 5);
    let crash = &f.dbs["Issue"][&seeded.issues[0]];
    assert!(f.dbs["State"].contains_key(&s_(&crash["state"]["id"])), "issue → state resolves");
    assert!(f.dbs["Project"].contains_key(&s_(&crash["project"]["id"])), "issue → project resolves");
    assert_eq!(s_(&crash["cycle"]["id"]), seeded.cycle);
    assert!(f.dbs["Cycle"].contains_key(&seeded.cycle));
    assert_eq!(s_(&f.dbs["Issue"][&seeded.issues[4]]["parent"]["id"]), seeded.issues[0], "sub-issue → parent");
    assert_eq!(f.updates, 0);

    later(&s, 120_000);
    s.native(&[m("issues", &seeded.issues[3], "update", json!({"title": "Export to PDF and CSV", "state_id": s.state("started")}))]);
    sync(&fibery, &mut f).await;
    assert_eq!(f.updates, 1, "only the changed issue is written again");
    let pdf = &f.dbs["Issue"][&seeded.issues[3]];
    assert_eq!(pdf["title"], "Export to PDF and CSV");
    assert_eq!(f.dbs["State"][&s_(&pdf["state"]["id"])]["type"], "started");
    sync(&fibery, &mut f).await;
    assert_eq!(f.updates, 1, "nothing changed, nothing written");
}

// ---- DIR-363 BackupLatte ---------------------------------------------------------------------------

/// DIR-363 BackupLatte: daily workspace backups. Each day it reads every table (archived and
/// trashed rows too) with an admin's API key and keeps the snapshot; a day's backup shows what
/// changed since the day before.
#[tokio::test]
async fn dir_363_backuplatte_daily_backups() {
    let s = Server::start().await;
    s.store.set_now(Some(1_900_000_000_000));
    let seeded = seed(&s);
    let api = s.api_key();
    let mut backups: BTreeMap<String, BTreeMap<String, Vec<Value>>> = BTreeMap::new();

    backups.insert("2030-03-01".into(), snapshot(&api).await);
    let day1 = &backups["2030-03-01"];
    for (table, sql) in [("issues", "SELECT COUNT(*) FROM issues"), ("comments", "SELECT COUNT(*) FROM comments"), ("projects", "SELECT COUNT(*) FROM projects"), ("cycles", "SELECT COUNT(*) FROM cycles"), ("documents", "SELECT COUNT(*) FROM documents"), ("attachments", "SELECT COUNT(*) FROM attachments"), ("issueRelations", "SELECT COUNT(*) FROM issue_relations"), ("projectMilestones", "SELECT COUNT(*) FROM milestones"), ("projectUpdates", "SELECT COUNT(*) FROM project_updates")] {
        assert_eq!(day1[table].len() as i64, count(&s, sql), "{table} is complete");
    }
    assert_eq!(day1["teams"].len(), 1);
    assert_eq!(day1["users"].len(), 2);
    assert!(day1["documents"][0]["content"].as_str().unwrap().contains("Ship the beta."));

    later(&s, 86_400_000);
    s.native(&[
        m("issues", &seeded.issues[0], "update", json!({"description": "Rewritten by mistake."})),
        m("issues", &seeded.issues[1], "update", json!({"trashed_at": tangent_server::time::format_ts(s.store.now_ms())})),
    ]);
    backups.insert("2030-03-02".into(), snapshot(&api).await);
    let (d1, d2) = (by_id(&backups["2030-03-01"]["issues"]), by_id(&backups["2030-03-02"]["issues"]));
    assert_eq!(d2.len(), d1.len(), "the trashed issue is still in the backup");
    let changed: Vec<&String> = d2.keys().filter(|k| d1[*k]["updatedAt"] != d2[*k]["updatedAt"]).collect();
    assert_eq!(changed.len(), 2);
    assert_eq!(d2[&seeded.issues[1]]["trashed"], true);
    assert_eq!(d1[&seeded.issues[0]]["description"], "Details of Crash on launch.", "yesterday's backup keeps the old text");
}

// ---- DIR-366 SimpleBackups ---------------------------------------------------------------------------

/// DIR-366 SimpleBackups: backups of issues, projects and cycles, written to a file the user
/// stores where they like. The file is read back and checked against the workspace.
#[tokio::test]
async fn dir_366_simplebackups_issues_projects_and_cycles() {
    let s = Server::start().await;
    let seeded = seed(&s);
    let api = s.api_key();
    let mut doc = serde_json::Map::new();
    for root in ["issues", "projects", "cycles"] {
        let fields = TABLES.iter().find(|t| t.0 == root).unwrap().1;
        doc.insert(root.into(), json!(read_all(&api, root, fields, ", includeArchived: true", 50).await.0));
    }
    doc.insert("takenAt".into(), json!(tangent_server::time::format_ts(s.store.now_ms())));
    let path = std::env::temp_dir().join(format!("simplebackups-{}.json", uid()));
    std::fs::write(&path, serde_json::to_vec_pretty(&Value::Object(doc)).unwrap()).unwrap();

    let back: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(back["issues"].as_array().unwrap().len(), 5);
    assert_eq!(back["projects"].as_array().unwrap().len(), 1);
    assert_eq!(back["cycles"].as_array().unwrap().len(), 1);
    let crash = back["issues"].as_array().unwrap().iter().find(|i| i["id"] == json!(seeded.issues[0])).unwrap();
    assert_eq!(crash["identifier"], "TNG-1");
    assert_eq!(crash["project"]["id"], json!(seeded.project));
    assert_eq!(crash["cycle"]["id"], json!(seeded.cycle));
    assert_eq!(crash["labelIds"], json!(["bug"]));
    assert_eq!(back["cycles"][0]["startsAt"].as_str().unwrap()[..10], *"2030-01-01");
}

// ---- DIR-370 ProBackup -------------------------------------------------------------------------------

/// DIR-370 ProBackup: daily backups with restore of deleted or overwritten issues. After a
/// backup, a teammate overwrites an issue's title and description and deletes another. Through
/// the API, ProBackup compares the live issue with the backup, writes the backed-up values
/// back (`issueUpdate`), and brings the deleted one back from the trash (`issueUnarchive`).
#[tokio::test]
async fn dir_370_probackup_restores_overwritten_and_deleted_issues() {
    let s = Server::start().await;
    s.store.set_now(Some(1_900_000_000_000));
    let seeded = seed(&s);
    let probackup = s.oauth_app("ProBackup").await.authorize_confidential("read write").await;
    let backup = by_id(&snapshot(&probackup).await["issues"]);

    later(&s, 3_600_000);
    s.native(&[
        m("issues", &seeded.issues[0], "update", json!({"title": "asdf", "description": "", "priority": 4, "label_ids": []})),
    ]);
    let del = probackup.ok("mutation($id: String!) { issueDelete(id: $id) { success } }", json!({"id": seeded.issues[3]})).await;
    assert_eq!(del["issueDelete"]["success"], true);
    assert!(probackup.issues(json!({"id": {"eq": seeded.issues[3]}})).await.is_empty(), "deleted: gone from normal lists");

    // Restore: what differs from the backup goes back.
    let live = by_id(&snapshot(&probackup).await["issues"]);
    let mut restored = vec![];
    for (id, old) in &backup {
        let now = &live[id];
        if now["trashed"] == true && old["trashed"] != true {
            let d = probackup.ok("mutation($id: String!) { issueUnarchive(id: $id) { success } }", json!({"id": id})).await;
            assert_eq!(d["issueUnarchive"]["success"], true);
            restored.push(("undeleted", id.clone()));
        }
        let fields = ["title", "description", "priority", "labelIds"];
        if fields.iter().any(|f| now[*f] != old[*f]) {
            let d = probackup
                .ok(
                    "mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { success } }",
                    json!({"id": id, "i": {"title": old["title"], "description": old["description"], "priority": old["priority"], "labelIds": old["labelIds"]}}),
                )
                .await;
            assert_eq!(d["issueUpdate"]["success"], true);
            restored.push(("overwritten", id.clone()));
        }
    }
    assert_eq!(restored.len(), 2, "{restored:?}");
    let after = by_id(&snapshot(&probackup).await["issues"]);
    for (id, old) in &backup {
        for f in ["title", "description", "priority", "labelIds", "trashed"] {
            assert_eq!(after[id][f], old[f], "{id} {f} restored");
        }
    }
    let crash = s.issue(&seeded.issues[0]);
    assert_eq!(crash["title"], "Crash on launch");
    assert!(crash["trashed_at"].is_null() && s.issue(&seeded.issues[3])["trashed_at"].is_null());
}

// ---- DIR-371 Cloudback -------------------------------------------------------------------------------

/// DIR-371 Cloudback: automated daily backups with on-demand restore. An issue deleted for good
/// (no longer in the trash) is restored from the latest backup on request: filed again in its
/// team with its title, description, priority, labels and state, its comments re-posted under
/// their authors' names, and a note linking the backup it came from.
#[tokio::test]
async fn dir_371_cloudback_restores_from_a_backup_on_demand() {
    let s = Server::start().await;
    let seeded = seed(&s);
    make_owner(&s);
    // Installed for the workspace as its own actor, so restored comments carry their authors.
    let cloudback = oauth_install(&s, "Cloudback", "read write", None).await.api;
    let backup = snapshot(&cloudback).await;

    // Gone for good.
    let gone = seeded.issues[0].clone();
    s.native(&[m("issues", &seeded.issues[4], "update", json!({"parent_id": null})), m("issues", &gone, "delete", json!({}))]);
    assert!(cloudback.issues(json!({"id": {"eq": gone}})).await.is_empty());

    // On-demand restore of TNG-1 from the backup.
    let old = backup["issues"].iter().find(|i| i["id"] == json!(gone)).unwrap().clone();
    let restored = cloudback
        .create_issue(json!({
            "teamId": old["team"]["id"], "title": old["title"], "description": old["description"], "priority": old["priority"],
            "labelIds": old["labelIds"], "stateId": old["state"]["id"], "assigneeId": old["assignee"]["id"],
        }))
        .await;
    let rid = s_(&restored["id"]);
    for c in backup["comments"].iter().filter(|c| c["issue"]["id"] == json!(gone)) {
        cloudback
            .ok(
                "mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }",
                json!({"i": {"issueId": rid, "body": c["body"], "createAsUser": c["user"]["name"]}}),
            )
            .await;
    }
    cloudback
        .ok(
            "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }",
            json!({"i": {"issueId": rid, "title": "Restored by Cloudback", "subtitle": format!("From the backup of TNG-1"), "url": "https://app.cloudback.example/backups/2030-03-01/TNG-1"}}),
        )
        .await;

    let row = s.issue(&rid);
    assert_eq!(row["title"], "Crash on launch");
    assert_eq!(row["description"], "Details of Crash on launch.");
    assert_eq!(row["priority"], 1);
    assert_eq!(row["label_ids"], json!(["bug"]));
    assert_eq!(row["assignee_id"], json!(s.sam));
    assert_eq!(row["state_id"], old["state"]["id"]);
    assert_eq!(s.comments(&rid), vec!["Seen on 27.1 too.".to_string()]);
    assert!(s.attachments(&rid).iter().any(|a| a["title"] == "Restored by Cloudback"));
}

// ---- DIR-229 Agiled ------------------------------------------------------------------------------

/// DIR-229 Agiled: imports teams, projects and issues into Agiled, matching tracker members to
/// Agiled users by email. Issues assigned to someone with no Agiled account come in unassigned
/// and are listed for the admin; a second import adds only what is new.
#[tokio::test]
async fn dir_229_agiled_imports_with_member_matching() {
    let s = Server::start().await;
    let seeded = seed(&s);
    let api = s.api_key();
    // Agiled's own users: Sam has an account (different name, same email in another case).
    let agiled_users: BTreeMap<&str, &str> = [("SAM@example.com", "agiled-7"), ("owner@agiled.example", "agiled-1")].into_iter().collect();
    let match_user = |email: Option<&str>| email.and_then(|e| agiled_users.iter().find(|(k, _)| k.eq_ignore_ascii_case(e)).map(|(_, v)| v.to_string()));

    #[derive(Default)]
    struct Agiled {
        teams: BTreeMap<String, String>,
        projects: BTreeMap<String, Value>,
        tasks: BTreeMap<String, Value>,
        unmatched: BTreeSet<String>,
    }
    let mut agiled = Agiled::default();
    async fn import(api: &ApiKeyClient, a: &mut Agiled, match_user: &dyn Fn(Option<&str>) -> Option<String>) -> usize {
        let mut added = 0;
        let d = api.ok("{ teams { nodes { id key name } } users { nodes { id email } } }", json!({})).await;
        for t in d["teams"]["nodes"].as_array().unwrap() {
            a.teams.insert(s_(&t["id"]), s_(&t["name"]));
        }
        for p in read_all(api, "projects", "id name description lead { email } teams { nodes { id } }", "", 50).await.0 {
            if !a.projects.contains_key(&s_(&p["id"])) {
                added += 1;
            }
            a.projects.insert(s_(&p["id"]), json!({"name": p["name"], "manager": match_user(p["lead"]["email"].as_str())}));
        }
        for i in read_all(api, "issues", "id identifier title description project { id } team { id } assignee { email name } state { type }", "", 50).await.0 {
            if a.tasks.contains_key(&s_(&i["id"])) {
                continue;
            }
            added += 1;
            let owner = match_user(i["assignee"]["email"].as_str());
            if owner.is_none() && let Some(e) = i["assignee"]["email"].as_str() {
                a.unmatched.insert(e.to_string());
            }
            a.tasks.insert(s_(&i["id"]), json!({"name": format!("{} {}", s_(&i["identifier"]), s_(&i["title"])), "project": i["project"]["id"], "team": a.teams[&s_(&i["team"]["id"])], "owner": owner, "done": i["state"]["type"] == "completed"}));
        }
        added
    }
    assert_eq!(import(&api, &mut agiled, &match_user).await, 6);
    assert_eq!(agiled.teams.values().collect::<Vec<_>>(), vec!["Tangent"]);
    assert_eq!(agiled.projects[&seeded.project]["name"], "Sync engine");
    assert_eq!(agiled.projects[&seeded.project]["manager"], Value::Null, "Ada has no Agiled account");
    let crash = &agiled.tasks[&seeded.issues[0]];
    assert_eq!(crash["name"], "TNG-1 Crash on launch");
    assert_eq!(crash["owner"], "agiled-7", "Sam matched by email, case aside");
    assert_eq!(crash["project"], json!(seeded.project));
    assert_eq!(crash["team"], "Tangent");

    // Ada is assigned an issue; Agiled has no account for her.
    s.native(&[m("issues", &seeded.issues[2], "update", json!({"assignee_id": s.admin}))]);
    let new_issue = uid();
    s.native(&[m("issues", &new_issue, "create", json!({"team_id": s.team, "title": "Billing page", "assignee_id": s.admin}))]);
    assert_eq!(import(&api, &mut agiled, &match_user).await, 1, "only the new issue");
    assert_eq!(agiled.tasks[&new_issue]["owner"], Value::Null);
    assert_eq!(agiled.unmatched.iter().collect::<Vec<_>>(), vec!["ada@example.com"]);
}

// ---- DIR-350 Shuttio ---------------------------------------------------------------------------

/// DIR-350 Shuttio: migrates projects, tasks, comments and attachments from another tracker.
/// The export below is the other tracker's (an Asana-like JSON). Shuttio creates the project,
/// files each task with its assignee matched by email (unknown people stay unassigned and are
/// named in the description), posts comments under their authors' names, uploads attachments
/// (`fileUpload` + PUT) and links each task back to its source; a second run files nothing.
#[tokio::test]
async fn dir_350_shuttio_migrates_from_another_tracker() {
    let s = Server::start().await;
    make_owner(&s);
    // Installed as its own actor: comments keep their original authors' names.
    let api = oauth_install(&s, "Shuttio", "read write", None).await.api;
    let export = json!({
        "project": {"id": "p-77", "name": "Website relaunch", "notes": "Migrated from the old tracker."},
        "tasks": [
            {"id": "t-1", "name": "New pricing page", "notes": "Three tiers.", "assignee": "sam@example.com", "completed": false,
             "comments": [{"author": "Sam Lee", "email": "sam@example.com", "text": "Draft is in Figma."}, {"author": "Jo Vendor", "email": "jo@agency.example", "text": "Copy attached."}],
             "attachments": [{"name": "copy.txt", "type": "text/plain", "data": "Pricing copy v3"}]},
            {"id": "t-2", "name": "Redirect old URLs", "notes": "", "assignee": "jo@agency.example", "completed": true, "comments": [], "attachments": []},
            {"id": "t-3", "name": "Cookie banner", "notes": "Needs legal review.", "assignee": null, "completed": false, "comments": [], "attachments": []},
        ],
    });
    let source = |id: &str| format!("https://oldtracker.example/task/{id}");

    async fn run(s: &Server, api: &ApiKeyClient, export: &Value, source: &dyn Fn(&str) -> String) -> (usize, Option<String>) {
        let mut filed = 0;
        // The project: found by name, else created.
        let d = api.ok("query($n: String!) { projects(filter: {name: {eq: $n}}) { nodes { id } } }", json!({"n": export["project"]["name"]})).await;
        let project = match d["projects"]["nodes"][0]["id"].as_str() {
            Some(p) => p.to_string(),
            None => {
                let d = api
                    .ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { success project { id } } }", json!({"i": {"name": export["project"]["name"], "description": export["project"]["notes"], "teamIds": [s.team]}}))
                    .await;
                s_(&d["projectCreate"]["project"]["id"])
            }
        };
        let done = s.state("completed");
        for t in export["tasks"].as_array().unwrap() {
            let url = source(t["id"].as_str().unwrap());
            let found = api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { id } } } }", json!({"u": url})).await;
            if found["attachmentsForURL"]["nodes"].as_array().is_some_and(|n| !n.is_empty()) {
                continue;
            }
            let mut description = t["notes"].as_str().unwrap_or_default().to_string();
            let assignee = match t["assignee"].as_str() {
                Some(e) => {
                    let u = api.ok("query($e: String!) { users(filter: {email: {eq: $e}}) { nodes { id } } }", json!({"e": e})).await;
                    let id = u["users"]["nodes"][0]["id"].as_str().map(str::to_string);
                    if id.is_none() {
                        description.push_str(&format!("\n\nAssigned to {e} in the old tracker (no account here)."));
                    }
                    id
                }
                None => None,
            };
            for a in t["attachments"].as_array().unwrap() {
                let bytes = a["data"].as_str().unwrap().as_bytes();
                let d = api
                    .ok(
                        "mutation($c: String!, $f: String!, $s: Int!) { fileUpload(contentType: $c, filename: $f, size: $s) { success uploadFile { uploadUrl assetUrl headers { key value } } } }",
                        json!({"c": a["type"], "f": a["name"], "s": bytes.len()}),
                    )
                    .await;
                let f = &d["fileUpload"]["uploadFile"];
                let mut put = api.http.put(f["uploadUrl"].as_str().unwrap()).body(bytes.to_vec());
                for h in f["headers"].as_array().unwrap() {
                    put = put.header(h["key"].as_str().unwrap(), h["value"].as_str().unwrap());
                }
                assert_eq!(put.send().await.unwrap().status(), 200);
                description.push_str(&format!("\n\n[{}]({})", a["name"].as_str().unwrap(), f["assetUrl"].as_str().unwrap()));
            }
            let mut input = json!({"teamId": s.team, "title": t["name"], "description": description.trim(), "projectId": project});
            if let Some(a) = &assignee {
                input["assigneeId"] = json!(a);
            }
            if t["completed"] == true {
                input["stateId"] = json!(done);
            }
            let issue = api.create_issue(input).await;
            let id = s_(&issue["id"]);
            api.ok(
                "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }",
                json!({"i": {"issueId": id, "title": "Migrated from the old tracker", "subtitle": t["id"], "url": url, "metadata": {"source": "oldtracker", "externalId": t["id"]}}}),
            )
            .await;
            for c in t["comments"].as_array().unwrap() {
                api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": id, "body": c["text"], "createAsUser": c["author"]}})).await;
            }
            filed += 1;
        }
        (filed, Some(project))
    }
    let (filed, project) = run(&s, &api, &export, &source).await;
    assert_eq!(filed, 3);
    let project = project.unwrap();
    let pricing = api.find_issues("New pricing page").await;
    let row = s.issue(pricing[0]["id"].as_str().unwrap());
    assert_eq!(row["project_id"], json!(project));
    assert_eq!(row["assignee_id"], json!(s.sam), "matched by email");
    let desc = row["description"].as_str().unwrap();
    assert!(desc.starts_with("Three tiers."));
    let asset = desc.split("](").nth(1).unwrap().trim_end_matches(')').to_string();
    let file = s.http.get(&asset).header("authorization", &s.key).send().await.unwrap();
    assert_eq!(file.status(), 200, "{asset}");
    assert_eq!(file.text().await.unwrap(), "Pricing copy v3");
    assert_eq!(s.comments(&s_(&row["id"])), vec!["Draft is in Figma.".to_string(), "Copy attached.".to_string()]);
    let redirect = s.issue(api.find_issues("Redirect old URLs").await[0]["id"].as_str().unwrap());
    assert!(redirect["assignee_id"].is_null(), "unknown person: unassigned");
    assert!(redirect["description"].as_str().unwrap().contains("jo@agency.example"));
    assert_eq!(redirect["state_id"], json!(s.state("completed")));
    assert_eq!(s.attachments(&s_(&row["id"])).iter().filter(|a| a["url"] == json!(source("t-1"))).count(), 1);

    let (again, same_project) = run(&s, &api, &export, &source).await;
    assert_eq!(again, 0, "a second run files nothing");
    assert_eq!(same_project.unwrap(), project);
    assert_eq!(s.issue_count(), 3);
}

// ---- compliance ------------------------------------------------------------------------------

/// A remediation task for one failing check, unless one is already linked to it: `(issue id,
/// created)`.
async fn remediation(api: &ApiKeyClient, team: &str, url: &str, title: &str, description: &str, labels: &[String], due: Option<&str>, app: &str) -> (String, bool) {
    let found = api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { id } } } }", json!({"u": url})).await;
    if let Some(id) = found["attachmentsForURL"]["nodes"][0]["issue"]["id"].as_str() {
        return (id.to_string(), false);
    }
    let mut input = json!({"teamId": team, "title": title, "description": description, "labelIds": labels, "priority": 2});
    if let Some(d) = due {
        input["dueDate"] = json!(d);
    }
    let issue = api.create_issue(input).await;
    let id = s_(&issue["id"]);
    api.ok(
        "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }",
        json!({"i": {"issueId": id, "title": format!("{app}: {title}"), "url": url, "metadata": {"source": app}}}),
    )
    .await;
    (id, true)
}

/// A team label by name, created when missing.
async fn label(api: &ApiKeyClient, team: &str, name: &str) -> String {
    let d = api.ok("query($n: String!) { issueLabels(filter: {name: {eq: $n}}) { nodes { id } } }", json!({"n": name})).await;
    if let Some(id) = d["issueLabels"]["nodes"][0]["id"].as_str() {
        return id.to_string();
    }
    let d = api.ok("mutation($i: IssueLabelCreateInput!) { issueLabelCreate(input: $i) { success issueLabel { id } } }", json!({"i": {"name": name, "teamId": team}})).await;
    s_(&d["issueLabelCreate"]["issueLabel"]["id"])
}

async fn state_type(api: &ApiKeyClient, issue: &str) -> String {
    let d = api.ok("query($id: String!) { issue(id: $id) { state { type } } }", json!({"id": issue})).await;
    s_(&d["issue"]["state"]["type"])
}

/// DIR-362 Vanta: compliance automation that tracks remediation tasks as issues. Vanta reads
/// the workspace's people (admins, guests, who is active) as an access-review source, and for
/// each failing test files a task with a due date from its SLA, labelled "Compliance" and
/// linked to the test. A second run files nothing; when the task is done, Vanta reads it as
/// remediated.
#[tokio::test]
async fn dir_362_vanta_tracks_remediation_tasks() {
    let s = Server::start().await;
    make_owner(&s);
    let vanta = s.oauth_app("Vanta").await.authorize_confidential("read write").await;
    let people = vanta.ok("{ organization { name } users { nodes { id name email admin guest active } } }", json!({})).await;
    let users = people["users"]["nodes"].as_array().unwrap();
    assert_eq!(users.len(), 2);
    assert!(users.iter().any(|u| u["email"] == "ada@example.com" && u["admin"] == true));

    let tests = [("vt-mfa", "Enable MFA for the identity provider", "2030-02-01"), ("vt-offboard", "Remove access for departed employees", "2030-01-20")];
    let compliance = label(&vanta, &s.team, "Compliance").await;
    let mut tasks = BTreeMap::new();
    for (id, title, due) in tests {
        let url = format!("https://app.vanta.example/tests/{id}");
        let (issue, created) = remediation(&vanta, &s.team, &url, title, &format!("Vanta test **{title}** is failing. Fix it and mark this done."), &[compliance.clone()], Some(due), "Vanta").await;
        assert!(created);
        tasks.insert(id, issue);
    }
    for (id, title, due) in tests {
        let (issue, created) = remediation(&vanta, &s.team, &format!("https://app.vanta.example/tests/{id}"), title, "", &[compliance.clone()], Some(due), "Vanta").await;
        assert!(!created, "found by its link");
        assert_eq!(issue, tasks[id]);
    }
    assert_eq!(s.issue_count(), 2);
    let mfa = s.issue(&tasks["vt-mfa"]);
    assert_eq!(mfa["due_date"], "2030-02-01");
    assert_eq!(mfa["label_ids"], json!([compliance]));

    // Done in the tracker: Vanta reads it as remediated.
    s.native(&[m("issues", &tasks["vt-mfa"], "update", json!({"state_id": s.state("completed")}))]);
    let mut remediated = vec![];
    for (id, ..) in tests {
        if state_type(&vanta, &tasks[id]).await == "completed" {
            remediated.push(id);
        }
    }
    assert_eq!(remediated, vec!["vt-mfa"]);
}

/// DIR-364 Kawach AI: policy compliance checks on the workspace. It reads the organization,
/// people and teams, checks them against its policies (no more than one admin per five
/// members, no guests, every team private or with an owner-approved public flag, no
/// deactivated accounts still holding issues) and files one task per violation, linked to the
/// policy; checks that pass file nothing, and a rerun files nothing new.
#[tokio::test]
async fn dir_364_kawach_policy_checks() {
    let s = Server::start().await;
    make_owner(&s);
    let api = s.api_key();
    let guest = s.store.create_user("Gail Guest", Some("gail@example.com"), "#999").unwrap();
    tangent_server::auth::set_role(&s.store, &guest, "guest").unwrap();
    tangent_server::auth::set_role(&s.store, &s.sam, "admin").unwrap();

    async fn check(api: &ApiKeyClient, team: &str) -> Vec<(String, bool)> {
        let w = api.ok("{ organization { name } users(includeDisabled: true) { nodes { id email admin guest active } } teams { nodes { id key private } } }", json!({})).await;
        let users = w["users"]["nodes"].as_array().unwrap();
        let admins = users.iter().filter(|u| u["admin"] == true).count();
        let members = users.iter().filter(|u| u["guest"] != true && u["active"] == true).count();
        let mut violations: Vec<(&str, String)> = vec![];
        if admins * 5 > members.max(5) {
            violations.push(("admins", format!("{admins} admins for {members} members; the policy allows one per five")));
        }
        for g in users.iter().filter(|u| u["guest"] == true) {
            violations.push(("guests", format!("Guest account {} has workspace access", s_(&g["email"]))));
        }
        for t in w["teams"]["nodes"].as_array().unwrap().iter().filter(|t| t["private"] != true) {
            violations.push(("public-teams", format!("Team {} is visible to every member", s_(&t["key"]))));
        }
        let policy = label(api, team, "Policy").await;
        let mut out = vec![];
        for (rule, text) in violations {
            let url = format!("https://kawach.example/policies/{rule}#{}", text.split_whitespace().take(3).collect::<Vec<_>>().join("-"));
            let (id, created) = remediation(api, team, &url, &text, &format!("Kawach AI found a violation of the **{rule}** policy: {text}."), std::slice::from_ref(&policy), None, "Kawach AI").await;
            out.push((id, created));
        }
        out
    }
    let first = check(&api, &s.team).await;
    assert_eq!(first.len(), 3, "too many admins, a guest, a public team");
    assert!(first.iter().all(|(_, created)| *created));
    let titles: BTreeSet<String> = first.iter().map(|(id, _)| s_(&s.issue(id)["title"])).collect();
    assert!(titles.contains("Guest account gail@example.com has workspace access"), "{titles:?}");
    assert!(titles.contains("Team TNG is visible to every member"));
    assert!(titles.iter().any(|t| t.starts_with("2 admins for 2 members")), "{titles:?}");
    let again = check(&api, &s.team).await;
    assert!(again.iter().all(|(_, created)| !*created), "a rerun files nothing new");
    assert_eq!(s.issue_count(), 3);

    // Fixed: the guest is removed and the team made private; those checks pass now.
    tangent_server::auth::set_role(&s.store, &guest, "member").unwrap();
    s.native(&[m("teams", &s.team, "update", json!({"private": true}))]);
    let third = check(&api, &s.team).await;
    assert_eq!(third.len(), 1, "only the admin ratio is still failing");
}

/// DIR-365 Drata: compliance framework management (SOC 2, ISO 27001, PCI DSS) with tracker
/// tasks. Each control without evidence becomes a task labelled with every framework that maps
/// to it and linked to the control; Drata reads the task's status to mark the control's
/// evidence collected, and a reopened task un-collects it.
#[tokio::test]
async fn dir_365_drata_framework_controls_as_tasks() {
    let s = Server::start().await;
    let drata = s.public_oauth_app("Drata").await.authorize_pkce("read write").await;
    let controls = [
        ("DCF-1", "Encrypt data at rest", vec!["SOC 2", "ISO 27001", "PCI DSS"]),
        ("DCF-12", "Quarterly access reviews", vec!["SOC 2", "ISO 27001"]),
        ("DCF-40", "Card data segmentation", vec!["PCI DSS"]),
    ];
    let mut tasks = BTreeMap::new();
    for (id, name, frameworks) in &controls {
        let mut labels = vec![];
        for f in frameworks {
            labels.push(label(&drata, &s.team, f).await);
        }
        let (issue, created) = remediation(&drata, &s.team, &format!("https://app.drata.example/controls/{id}"), &format!("{id}: {name}"), &format!("Collect evidence for **{name}** ({}).", frameworks.join(", ")), &labels, None, "Drata").await;
        assert!(created);
        tasks.insert(*id, issue);
    }
    let names = |issue: &str| -> BTreeSet<String> {
        let ids = s.issue(issue)["label_ids"].as_array().cloned().unwrap_or_default();
        s.store.with_conn(|c| ids.iter().map(|l| c.query_row("SELECT name FROM labels WHERE id = ?1", [l.as_str().unwrap()], |r| r.get::<_, String>(0)).unwrap()).collect())
    };
    assert_eq!(names(&tasks["DCF-1"]), ["ISO 27001", "PCI DSS", "SOC 2"].iter().map(|x| x.to_string()).collect());
    assert_eq!(names(&tasks["DCF-40"]), ["PCI DSS"].iter().map(|x| x.to_string()).collect());
    assert_eq!(count(&s, "SELECT COUNT(*) FROM labels WHERE name IN ('SOC 2', 'ISO 27001', 'PCI DSS')"), 3, "one label per framework");

    // Evidence: done → collected; reopened → not.
    s.native(&[m("issues", &tasks["DCF-12"], "update", json!({"state_id": s.state("completed")}))]);
    let collected = |st: &str| st == "completed";
    assert!(collected(&state_type(&drata, &tasks["DCF-12"]).await));
    assert!(!collected(&state_type(&drata, &tasks["DCF-1"]).await));
    s.native(&[m("issues", &tasks["DCF-12"], "update", json!({"state_id": s.state("started")}))]);
    assert!(!collected(&state_type(&drata, &tasks["DCF-12"]).await), "reopened: evidence is due again");
    // Per framework: SOC 2 has two open controls.
    let soc2 = label(&drata, &s.team, "SOC 2").await;
    let open = drata.issues(json!({"labels": {"id": {"eq": soc2}}, "state": {"type": {"nin": ["completed", "canceled"]}}})).await;
    assert_eq!(open.len(), 2);
}
