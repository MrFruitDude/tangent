//! Inbox actions (INBOX-09, INBOX-10, INBOX-12): snoozed alerts come back on the server tick,
//! personal reminders fire on the store clock and stay private, and the inbox keeps at most
//! 2,000 open alerts per person.

use serde_json::{Value, json};
use tangent_server::store::Mutation;
use tangent_server::{Store, inbox, seed};

const T0: i64 = 1_800_000_000_000;
const MIN_MS: i64 = 60_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

struct App {
    store: Store,
    owner: String,
    mia: String,
    pia: String,
    tng: String,
    sec: String,
}

fn app() -> App {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(T0));
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    tangent_server::auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#222").unwrap();
    tangent_server::auth::set_role(&store, &mia, "member").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#333").unwrap();
    tangent_server::auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, user) in [(&tng, &mia), (&sec, &pia)] {
        store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": user}))]).unwrap();
    }
    App { store, owner, mia, pia, tng, sec }
}

impl App {
    fn write(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }
    fn create(&self, actor: &str, entity: &str, data: Value) -> Result<String, String> {
        let id = uid();
        self.write(actor, entity, &id, "create", data).map(|_| id)
    }
    fn rows(&self, viewer: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
    }
    fn row(&self, entity: &str, id: &str) -> Value {
        self.store.bootstrap().unwrap()["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }
}

fn ts(ms: i64) -> String {
    tangent_server::time::format_ts(ms)
}

#[test]
fn reminders_fire_on_the_clock_and_stay_private() {
    let a = app();
    let issue = a.create(&a.owner, "issues", json!({"team_id": a.tng, "title": "Follow up with design"})).unwrap();
    let project = a.create(&a.owner, "projects", json!({"name": "Launch", "team_ids": [a.tng]})).unwrap();
    // Mia asks to be reminded about the issue in an hour and the project tomorrow.
    let r1 = a.create(&a.mia, "reminders", json!({"issue_id": issue, "remind_at": ts(T0 + 60 * MIN_MS)})).unwrap();
    let r2 = a.create(&a.mia, "reminders", json!({"project_id": project, "remind_at": "2027-03-15T09:00:00Z"})).unwrap();
    assert_eq!(a.row("reminders", &r2)["remind_at"], "2027-03-15T09:00:00.000Z", "stored in one canonical form");
    assert_eq!(a.row("reminders", &r1)["user_id"], a.mia.as_str());
    // One per person and target; exactly one target; the time must be a timestamp.
    assert!(a.create(&a.mia, "reminders", json!({"issue_id": issue, "remind_at": ts(T0)})).unwrap_err().contains("already have a reminder"));
    assert!(a.create(&a.mia, "reminders", json!({"issue_id": issue, "project_id": project, "remind_at": ts(T0)})).unwrap_err().contains("exactly one"));
    assert!(a.create(&a.owner, "reminders", json!({"issue_id": issue, "remind_at": "next week"})).unwrap_err().contains("timestamp"));
    // Private: only Mia sees them; nobody else can reschedule or cancel them.
    assert_eq!(a.rows(&a.mia, "reminders").len(), 2);
    assert!(a.rows(&a.owner, "reminders").is_empty());
    assert!(a.write(&a.owner, "reminders", &r1, "update", json!({"remind_at": ts(T0)})).unwrap_err().contains("does not exist"));
    assert!(a.write(&a.owner, "reminders", &r1, "delete", json!({})).unwrap_err().contains("does not exist"));
    // Nobody sets a reminder on an issue they cannot see.
    let hidden = a.create(&a.pia, "issues", json!({"team_id": a.sec, "title": "Hidden"})).unwrap();
    assert!(a.create(&a.mia, "reminders", json!({"issue_id": hidden, "remind_at": ts(T0)})).is_err());
    // Not due yet: the tick sends nothing.
    a.store.set_now(Some(T0 + 59 * MIN_MS));
    let ops = a.store.tick().unwrap();
    assert!(ops.iter().all(|o| o.entity != "reminders" && o.entity != "notifications"));
    // Reschedule the issue reminder by ten minutes (the banner's "Reschedule").
    a.write(&a.mia, "reminders", &r1, "update", json!({"remind_at": ts(T0 + 70 * MIN_MS)})).unwrap();
    assert!(a.write(&a.mia, "reminders", &r1, "update", json!({"project_id": project})).unwrap_err().contains("stays on"));
    a.store.set_now(Some(T0 + 65 * MIN_MS));
    let t = a.store.tick().unwrap();
    assert!(t.iter().all(|o| o.entity != "notifications"), "rescheduled past the old time: {t:?}");
    // Due: Mia gets a `reminder` notification about the issue and the reminder is gone.
    a.store.set_now(Some(T0 + 70 * MIN_MS));
    let ops = a.store.tick().unwrap();
    let notes: Vec<_> = ops.iter().filter(|o| o.entity == "notifications" && o.kind == "upsert").collect();
    assert_eq!(notes.len(), 1);
    let n = notes[0].data.clone().unwrap();
    assert_eq!((n["kind"].as_str(), n["user_id"].as_str(), n["issue_id"].as_str()), (Some("reminder"), Some(a.mia.as_str()), Some(issue.as_str())));
    assert!(n["actor_id"].is_null(), "the server sends it, not a person");
    assert_eq!(notes[0].audience.as_deref(), Some(a.mia.as_str()));
    let gone: Vec<_> = ops.iter().filter(|o| o.entity == "reminders").collect();
    assert_eq!((gone.len(), gone[0].kind.as_str(), gone[0].audience.as_deref()), (1, "delete", Some(a.mia.as_str())));
    assert!(a.row("reminders", &r1).is_null());
    // A second tick at the same time changes nothing.
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "notifications" && o.entity != "reminders"));
    // Cancelling (delete) the project reminder means it never fires.
    a.write(&a.mia, "reminders", &r2, "delete", json!({})).unwrap();
    a.store.set_now(Some(T0 + 400 * 24 * 60 * MIN_MS));
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "notifications"));
    // Deleting the issue drops reminders on it.
    let r3 = a.create(&a.mia, "reminders", json!({"issue_id": issue, "remind_at": ts(T0 + 500 * 24 * 60 * MIN_MS)})).unwrap();
    a.write(&a.owner, "issues", &issue, "delete", json!({})).unwrap();
    assert!(a.row("reminders", &r3).is_null());
}

/// INBOX-10: reminders on documents and initiatives too, private, firing as `reminder`
/// notifications about the page or initiative, and going away with it.
#[test]
fn reminders_on_documents_and_initiatives_fire_and_go_with_their_target() {
    let a = app();
    let doc = a.create(&a.owner, "documents", json!({"title": "Launch plan", "workspace": true})).unwrap();
    a.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let init = a.create(&a.owner, "initiatives", json!({"name": "Ship 1.0"})).unwrap();
    let r1 = a.create(&a.mia, "reminders", json!({"document_id": doc, "remind_at": ts(T0 + 30 * MIN_MS)})).unwrap();
    let r2 = a.create(&a.mia, "reminders", json!({"initiative_id": init, "remind_at": ts(T0 + 90 * MIN_MS)})).unwrap();
    assert_eq!(a.row("reminders", &r1)["document_id"], doc.as_str());
    assert_eq!(a.row("reminders", &r2)["initiative_id"], init.as_str());
    assert!(a.create(&a.mia, "reminders", json!({"document_id": doc, "remind_at": ts(T0)})).unwrap_err().contains("already have a reminder"));
    assert!(a.create(&a.mia, "reminders", json!({"document_id": doc, "initiative_id": init, "remind_at": ts(T0)})).unwrap_err().contains("exactly one"));
    assert!(a.create(&a.mia, "reminders", json!({"document_id": "nope", "remind_at": ts(T0)})).is_err(), "no page, no reminder");
    assert!(a.write(&a.mia, "reminders", &r1, "update", json!({"initiative_id": init})).unwrap_err().contains("stays on"));
    // A private page of someone else's cannot carry Mia's reminder.
    let private = a.create(&a.pia, "documents", json!({"title": "Pia's notes"})).unwrap();
    assert!(a.create(&a.mia, "reminders", json!({"document_id": private, "remind_at": ts(T0)})).is_err());
    assert_eq!(a.rows(&a.mia, "reminders").len(), 2);
    assert!(a.rows(&a.owner, "reminders").is_empty(), "still private");
    // Due: a `reminder` notification about the page, then about the initiative.
    a.store.set_now(Some(T0 + 30 * MIN_MS));
    let ops = a.store.tick().unwrap();
    let n = ops.iter().find(|o| o.entity == "notifications" && o.kind == "upsert").and_then(|o| o.data.clone()).expect("a document reminder");
    assert_eq!((n["kind"].as_str(), n["user_id"].as_str(), n["document_id"].as_str()), (Some("reminder"), Some(a.mia.as_str()), Some(doc.as_str())));
    assert!(a.row("reminders", &r1).is_null());
    a.store.set_now(Some(T0 + 90 * MIN_MS));
    let ops = a.store.tick().unwrap();
    let n = ops.iter().find(|o| o.entity == "notifications" && o.kind == "upsert").and_then(|o| o.data.clone()).expect("an initiative reminder");
    assert_eq!((n["kind"].as_str(), n["initiative_id"].as_str()), (Some("reminder"), Some(init.as_str())));
    assert!(a.row("reminders", &r2).is_null());
    // Deleting the page or initiative drops reminders on it.
    let r3 = a.create(&a.mia, "reminders", json!({"document_id": doc, "remind_at": ts(T0 + 999 * MIN_MS)})).unwrap();
    let r4 = a.create(&a.mia, "reminders", json!({"initiative_id": init, "remind_at": ts(T0 + 999 * MIN_MS)})).unwrap();
    a.write(&a.owner, "documents", &doc, "delete", json!({})).unwrap();
    a.write(&a.owner, "initiatives", &init, "update", json!({"deleted_at":"now"})).unwrap();
    a.write(&a.owner, "initiatives", &init, "delete", json!({})).unwrap();
    assert!(a.row("reminders", &r3).is_null());
    assert!(a.row("reminders", &r4).is_null());
}

#[test]
fn snoozed_alerts_return_on_the_tick() {
    let a = app();
    let issue = a.create(&a.owner, "issues", json!({"team_id": a.tng, "title": "Snooze me", "assignee_id": a.mia})).unwrap();
    let n = a.rows(&a.mia, "notifications")[0].clone();
    let id = n["id"].as_str().unwrap().to_string();
    assert_eq!(n["issue_id"], issue.as_str());
    // Mia reads it, then snoozes it for two hours.
    a.write(&a.mia, "notifications", &id, "update", json!({"read_at": ts(T0), "snoozed_until": "2027-01-15T11:00:00+02:00"})).unwrap();
    assert_eq!(a.row("notifications", &id)["snoozed_until"], "2027-01-15T09:00:00.000Z", "normalized to UTC");
    a.write(&a.mia, "notifications", &id, "update", json!({"snoozed_until": ts(T0 + 120 * MIN_MS)})).unwrap();
    assert!(a.write(&a.mia, "notifications", &id, "update", json!({"snoozed_until": "soon"})).is_err());
    a.store.set_now(Some(T0 + 119 * MIN_MS));
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "notifications"));
    a.store.set_now(Some(T0 + 121 * MIN_MS));
    let ops = a.store.tick().unwrap();
    let woke: Vec<_> = ops.iter().filter(|o| o.entity == "notifications").collect();
    assert_eq!(woke.len(), 1);
    assert_eq!(woke[0].audience.as_deref(), Some(a.mia.as_str()));
    let row = a.row("notifications", &id);
    assert!(row["snoozed_until"].is_null() && row["read_at"].is_null(), "back in the inbox, unread: {row}");
    assert_eq!(row["data"]["woke_at"], ts(T0 + 121 * MIN_MS));
    assert!(a.store.tick().unwrap().iter().all(|o| o.entity != "notifications"));
}

#[test]
fn the_inbox_keeps_at_most_two_thousand_open_alerts() {
    let a = app();
    assert_eq!(inbox::INBOX_CAP, 2000);
    // 2,000 assignments fill Mia's inbox exactly.
    let batch = |n: usize, at: i64| {
        a.store.set_now(Some(at));
        let ms: Vec<Mutation> =
            (0..n).map(|i| m("issues", &uid(), "create", json!({"team_id": a.tng, "title": format!("Issue {i} at {at}"), "assignee_id": a.mia}))).collect();
        a.store.mutate(&a.owner, None, &ms).unwrap()
    };
    batch(1000, T0);
    batch(1000, T0 + MIN_MS);
    let first = a.rows(&a.mia, "notifications");
    assert_eq!(first.len(), 2000);
    let oldest: Vec<String> = {
        let mut v: Vec<&Value> = first.iter().filter(|n| n["created_at"] == ts(T0)).collect();
        v.sort_by_key(|n| n["created_at"].as_str().unwrap().to_string());
        v.iter().map(|n| n["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(oldest.len(), 1000);
    // Three more: the three oldest open alerts are dropped, each as a delete op for Mia only.
    let ops = batch(3, T0 + 2 * MIN_MS);
    let after = a.rows(&a.mia, "notifications");
    assert_eq!(after.len(), 2000);
    assert_eq!(after.iter().filter(|n| n["created_at"] == ts(T0 + 2 * MIN_MS)).count(), 3, "the newest stay");
    assert_eq!(after.iter().filter(|n| n["created_at"] == ts(T0)).count(), 997, "the oldest go");
    // The mutate response leaves Mia's private ops out for the owner; the log has them.
    assert!(ops.iter().all(|o| o.entity != "notifications" || o.audience.as_deref() != Some(a.owner.as_str())));
    let mine: Vec<_> = a.store.ops_since(0, 100_000).unwrap().into_iter().filter(|o| o.entity == "notifications" && o.kind == "delete").collect();
    assert_eq!(mine.len(), 3);
    assert!(mine.iter().all(|o| o.audience.as_deref() == Some(a.mia.as_str()) && oldest.contains(&o.id)));
    // Alerts Mia deleted (soft, `deleted_at`) do not count against the cap.
    let some = after[0]["id"].as_str().unwrap().to_string();
    a.write(&a.mia, "notifications", &some, "update", json!({"deleted_at": ts(T0 + 2 * MIN_MS)})).unwrap();
    batch(1, T0 + 3 * MIN_MS);
    let open = a.rows(&a.mia, "notifications").iter().filter(|n| n["deleted_at"].is_null()).count();
    assert_eq!(open, 2000);
    // The owner's inbox is untouched (they acted, so they got nothing).
    assert!(a.rows(&a.owner, "notifications").is_empty());
}

/// The plan SQLite picks for `sql`, one line per step.
fn plan(store: &Store, sql: &str) -> String {
    store.with_conn(|c| {
        let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let n = stmt.parameter_count();
        let args: Vec<String> = (0..n).map(|_| "1".to_string()).collect();
        stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect::<Vec<_>>().join("\n")
    })
}

#[test]
fn the_tick_and_the_cap_use_indexes_also_on_older_databases() {
    let dir = std::env::temp_dir().join(format!("tangent-inbox-idx-{}", uid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let path = path.to_str().unwrap();
    {
        let store = Store::open(path).unwrap();
        drop(store);
        // A database from before the indexes.
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("DROP INDEX IF EXISTS notifications_snoozed; DROP INDEX IF EXISTS notifications_open; DROP INDEX IF EXISTS issues_snoozed;").unwrap();
    }
    let store = Store::open(path).unwrap();
    // The tick looks up due snoozes without reading every alert.
    let wake = plan(&store, inbox::WAKE_SQL);
    assert!(wake.contains("USING INDEX notifications_snoozed"), "{wake}");
    assert!(!wake.contains("SCAN notifications"), "{wake}");
    // The cap walks one person's open alerts in order, with no sort.
    let cap = plan(&store, inbox::CAP_SQL);
    assert!(cap.contains("USING INDEX notifications_open"), "{cap}");
    assert!(!cap.contains("TEMP B-TREE"), "{cap}");
    // Snoozed triage issues, woken by the same tick.
    let issues = plan(&store, "SELECT id, snoozed_until FROM issues WHERE snoozed_until IS NOT NULL");
    assert!(issues.contains("USING INDEX issues_snoozed"), "{issues}");
    std::fs::remove_dir_all(&dir).ok();
}
