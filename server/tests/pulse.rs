//! Pulse (INBOX-22..26): the update feed with For me, Popular and Recent, private custom feeds,
//! the admin switch with a default digest schedule, and digests delivered at 06:00 local time.
//! See `server/src/pulse.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::time::{DAY_MS, days_from_civil};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const HOUR: i64 = 3_600_000;
const MIN: i64 = 60_000;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Midnight UTC of a civil date.
fn day(y: i64, mo: i64, d: i64) -> i64 {
    days_from_civil(y, mo, d) * DAY_MS
}

/// Olga the owner, Adam an admin, Mia, Ned and Tia members of TNG, Gus a guest of TNG, Pia a
/// member of the private team SEC.
struct W {
    store: Arc<Store>,
    router: Router,
    olga: String,
    adam: String,
    mia: String,
    ned: String,
    tia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(day(2026, 12, 28) + 10 * HOUR));
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let ned = user("Ned Member", "ned@example.com", "member");
    let tia = user("Tia Member", "tia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &ned), (&tng, &tia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&olga, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &mia, &ned, &tia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, olga, adam, mia, ned, tia, gus, pia, tng, sec, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).unwrap_or_else(|e| panic!("{entity} {id} {kind}: {}", e.message));
    }

    fn at(&self, ms: i64) {
        self.store.set_now(Some(ms));
    }

    fn rows(&self, viewer: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    /// `user`'s digests, oldest first: (schedule, local date, the update ids in it).
    fn digests(&self, user: &str) -> Vec<(String, String, Vec<String>)> {
        let mut d: Vec<Value> = self.rows(user, "notifications").into_iter().filter(|n| n["kind"] == "pulse_digest").collect();
        d.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
        d.into_iter()
            .map(|n| {
                let data = &n["data"];
                let ids = data["items"].as_array().unwrap().iter().map(|i| i["update_id"].as_str().unwrap().to_string()).collect();
                (data["schedule"].as_str().unwrap().to_string(), data["local_date"].as_str().unwrap().to_string(), ids)
            })
            .collect()
    }

    /// Writes `user`'s `pulse` preference (create or update).
    fn pref(&self, user: &str, value: Value) {
        let existing = self.rows(user, "user_preferences").into_iter().find(|r| r["key"] == "pulse");
        match existing {
            Some(r) => self.one(user, "user_preferences", r["id"].as_str().unwrap(), "update", json!({"value": value})),
            None => self.one(user, "user_preferences", &format!("pulse-{user}"), "create", json!({"key": "pulse", "value": value})),
        }
    }

    async fn http(&self, user: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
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

    async fn pulse(&self, enabled: bool, schedule: &str) {
        let (s, j) = self.http(&self.adam, "PUT", "/api/workspace/pulse", Some(json!({"enabled": enabled, "schedule": schedule}))).await;
        assert_eq!(s, StatusCode::OK, "{j}");
    }

    async fn feed(&self, user: &str, query: &str) -> (StatusCode, Vec<String>) {
        let (s, j) = self.http(user, "GET", &format!("/api/pulse?{query}"), None).await;
        let ids = j["updates"].as_array().map(|a| a.iter().map(|u| u["id"].as_str().unwrap().to_string()).collect()).unwrap_or_default();
        (s, ids)
    }

    /// Sync (TNG, Mia, Ned and Tia are members), Billing (TNG, nobody but its creator Adam),
    /// Vault (private SEC), and Olga's initiative Grow, which tracks Billing.
    fn plan(&self) {
        self.one(&self.adam, "projects", "sync", "create", json!({"name": "Sync", "team_ids": [self.tng], "status": "started", "member_ids": [self.mia, self.ned, self.tia]}));
        self.one(&self.adam, "projects", "billing", "create", json!({"name": "Billing", "team_ids": [self.tng], "status": "started"}));
        self.one(&self.pia, "projects", "vault", "create", json!({"name": "Vault", "team_ids": [self.sec], "status": "started"}));
    }

    async fn grow(&self) {
        let (s, j) = self.http(&self.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": true}))).await;
        assert_eq!(s, StatusCode::OK, "{j}");
        self.one(&self.olga, "initiatives", "grow", "create", json!({"name": "Grow", "status": "active"}));
        self.one(&self.olga, "initiative_projects", "grow-billing", "create", json!({"initiative_id": "grow", "project_id": "billing"}));
    }
}

#[tokio::test]
async fn the_feed_has_for_me_popular_and_recent_and_respects_who_sees_what() {
    let w = world();
    w.plan();
    w.grow().await;
    let t = day(2026, 12, 28) + 10 * HOUR;
    w.at(t);
    w.one(&w.adam, "project_updates", "u-sync", "create", json!({"project_id": "sync", "body": "Sync is on track."}));
    w.at(t + HOUR);
    w.one(&w.adam, "project_updates", "u-billing", "create", json!({"project_id": "billing", "health": "at_risk", "body": "Billing slips a week."}));
    w.at(t + 2 * HOUR);
    w.one(&w.pia, "project_updates", "u-vault", "create", json!({"project_id": "vault", "body": "Secret progress."}));
    w.at(t + 3 * HOUR);
    w.one(&w.olga, "initiative_updates", "i-grow", "create", json!({"initiative_id": "grow", "health": "on_track", "body": "Growth is fine."}));
    w.at(t + 4 * HOUR);

    // Off by default: the feed answers 409 until an admin turns Pulse on; members can't switch it.
    assert_eq!(w.feed(&w.mia, "tab=recent").await.0, StatusCode::CONFLICT);
    let (s, _) = w.http(&w.mia, "PUT", "/api/workspace/pulse", Some(json!({"enabled": true}))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, j) = w.http(&w.adam, "PUT", "/api/workspace/pulse", Some(json!({"schedule": "hourly"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{j}");
    w.pulse(true, "weekly").await;
    let (s, j) = w.http(&w.mia, "GET", "/api/workspace/pulse", None).await;
    assert_eq!((s, j), (StatusCode::OK, json!({"enabled": true, "schedule": "weekly"})));

    // Recent: everything Mia sees, newest first; the private team's update is not there.
    assert_eq!(w.feed(&w.mia, "tab=recent").await, (StatusCode::OK, vec!["i-grow".into(), "u-billing".into(), "u-sync".into()]));
    // For me: only Sync, whose member she is.
    assert_eq!(w.feed(&w.mia, "tab=for_me").await.1, vec!["u-sync".to_string()]);
    // Olga owns Grow: its update and Billing's, which rolls up to it.
    assert_eq!(w.feed(&w.olga, "tab=for_me").await.1, vec!["i-grow".to_string(), "u-billing".into()]);
    // Pia sees her own team's update.
    assert!(w.feed(&w.pia, "tab=recent").await.1.contains(&"u-vault".to_string()));
    // Guests can't use Pulse at all.
    assert_eq!(w.feed(&w.gus, "tab=recent").await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.feed(&w.mia, "tab=everything").await.0, StatusCode::BAD_REQUEST);

    // Subscribing in Pulse to the team, then to the initiative, widens For me.
    w.pref(&w.mia, json!({"teams": [w.tng]}));
    assert_eq!(w.feed(&w.mia, "tab=for_me").await.1, vec!["u-billing".to_string(), "u-sync".into()]);
    w.pref(&w.mia, json!({"initiatives": ["grow"]}));
    assert_eq!(w.feed(&w.mia, "tab=for_me").await.1, vec!["i-grow".to_string(), "u-billing".into(), "u-sync".into()]);
    // Following the project directly works too.
    w.pref(&w.ned, json!({}));
    w.one(&w.ned, "project_subscriptions", "ned-billing", "create", json!({"project_id": "billing", "user_id": w.ned}));
    assert_eq!(w.feed(&w.ned, "tab=for_me").await.1, vec!["u-billing".to_string(), "u-sync".into()]);

    // Popular: engagement first (comments weigh twice a reaction), then newest.
    w.one(&w.ned, "reactions", "r1", "create", json!({"emoji": "🎉", "project_update_id": "u-sync"}));
    w.one(&w.tia, "comments", "c1", "create", json!({"project_update_id": "u-billing", "body": "Need help?"}));
    assert_eq!(w.feed(&w.mia, "tab=popular").await.1, vec!["u-billing".to_string(), "u-sync".into(), "i-grow".into()]);
    // Popular forgets updates older than 30 days.
    w.at(t + 31 * DAY_MS);
    assert!(w.feed(&w.mia, "tab=popular").await.1.is_empty());
    assert_eq!(w.feed(&w.mia, "tab=recent").await.1.len(), 3);
}

#[tokio::test]
async fn custom_feeds_are_private_saved_filters() {
    let w = world();
    w.plan();
    w.grow().await;
    w.pulse(true, "weekly").await;
    let t = day(2026, 12, 28) + 10 * HOUR;
    w.at(t);
    w.one(&w.adam, "project_updates", "u-sync", "create", json!({"project_id": "sync", "body": "Fine."}));
    w.at(t + HOUR);
    w.one(&w.adam, "project_updates", "u-billing", "create", json!({"project_id": "billing", "health": "at_risk", "body": "Slipping."}));
    w.at(t + 2 * HOUR);
    w.one(&w.olga, "initiative_updates", "i-grow", "create", json!({"initiative_id": "grow", "health": "off_track", "body": "Behind."}));
    w.at(t + 3 * HOUR);

    w.pref(
        &w.mia,
        json!({"feeds": [
            {"id": "risky", "name": "At risk", "filter": {"health": ["at_risk", "off_track"]}},
            {"id": "projects", "name": "Projects only", "filter": {"kinds": ["project"], "teams": [w.tng]}},
            {"id": "grow", "name": "Grow", "filter": {"initiatives": ["grow"]}},
            {"id": "adam", "name": "Adam's", "filter": {"authors": [w.adam], "projects": ["sync"]}}
        ]}),
    );
    assert_eq!(w.feed(&w.mia, "tab=recent&feed=risky").await.1, vec!["i-grow".to_string(), "u-billing".into()]);
    assert_eq!(w.feed(&w.mia, "tab=recent&feed=projects").await.1, vec!["u-billing".to_string(), "u-sync".into()]);
    assert_eq!(w.feed(&w.mia, "tab=recent&feed=grow").await.1, vec!["i-grow".to_string()]);
    assert_eq!(w.feed(&w.mia, "tab=recent&feed=adam").await.1, vec!["u-sync".to_string()]);
    // A feed narrows the chosen tab: For me ∩ at risk is empty for Mia (she follows Sync only).
    assert!(w.feed(&w.mia, "tab=for_me&feed=risky").await.1.is_empty());

    // Nobody else can see, use or subscribe to Mia's feeds: her row never reaches them, and her
    // feed ids mean nothing to them.
    for other in [&w.olga, &w.adam, &w.ned] {
        assert!(w.rows(other, "user_preferences").iter().all(|r| r["user_id"] != w.mia.as_str()), "Mia's pulse row leaked");
        assert_eq!(w.feed(other, "tab=recent&feed=risky").await.0, StatusCode::NOT_FOUND);
    }
    // And nobody can write it for her.
    let row = w.rows(&w.mia, "user_preferences").into_iter().find(|r| r["key"] == "pulse").unwrap();
    let id = row["id"].as_str().unwrap();
    let err = w.store.mutate(&w.olga, None, &[m("user_preferences", id, "update", json!({"value": {"feeds": []}}))]).unwrap_err();
    assert!(err.message.contains("does not exist"), "{}", err.message);
}

#[test]
fn digest_slots_are_six_am_local_on_weekdays_or_mondays() {
    use tangent_server::pulse::slot;
    let zurich = jiff::tz::TimeZone::get("Europe/Zurich").unwrap();
    let mon = day(2027, 1, 4);
    // 05:00 UTC is 06:00 in Zurich in winter.
    assert_eq!(slot("weekly", &zurich, mon + 5 * HOUR - MIN), None);
    let (date, start, prev) = slot("weekly", &zurich, mon + 5 * HOUR).unwrap();
    assert_eq!((date.as_str(), start, prev), ("2027-01-04", mon + 5 * HOUR, mon + 5 * HOUR - 7 * DAY_MS));
    // Daily: Monday's slot before is Friday; Tuesday's is Monday; nothing on weekends.
    assert_eq!(slot("daily", &zurich, mon + 5 * HOUR).unwrap().2, mon + 5 * HOUR - 3 * DAY_MS);
    assert_eq!(slot("daily", &zurich, mon + DAY_MS + 9 * HOUR).unwrap().2, mon + 5 * HOUR);
    assert_eq!(slot("daily", &zurich, day(2027, 1, 9) + 9 * HOUR), None);
    assert_eq!(slot("daily", &zurich, day(2027, 1, 10) + 9 * HOUR), None);
    assert_eq!(slot("weekly", &zurich, mon + DAY_MS + 9 * HOUR), None);
    assert_eq!(slot("never", &zurich, mon + 9 * HOUR), None);
    // Summer time: 06:00 in Zurich is 04:00 UTC (Monday 2027-06-07).
    let june = day(2027, 6, 7);
    assert_eq!(slot("weekly", &zurich, june + 4 * HOUR - MIN), None);
    assert_eq!(slot("weekly", &zurich, june + 4 * HOUR).unwrap().1, june + 4 * HOUR);
}

#[tokio::test]
async fn digests_arrive_at_six_in_each_persons_time_zone_once() {
    let w = world();
    w.plan();
    w.pulse(true, "weekly").await;
    w.pref(&w.mia, json!({"timezone": "Europe/Zurich"}));
    w.pref(&w.ned, json!({"timezone": "America/New_York"}));
    w.pref(&w.tia, json!({"timezone": "Asia/Tokyo"}));
    // Sunday 2027-01-03 12:00 UTC: Adam posts on Sync, which all three follow as members.
    let sun = day(2027, 1, 3);
    w.at(sun + 12 * HOUR);
    w.one(&w.adam, "project_updates", "u5", "create", json!({"project_id": "sync", "health": "at_risk", "body": "Sync needs a second week."}));

    // Monday 06:00 in Tokyo is Sunday 21:00 UTC.
    let tick = |ms: i64| {
        w.at(ms);
        w.store.tick().unwrap();
    };
    tick(sun + 21 * HOUR - MIN);
    assert!(w.digests(&w.tia).is_empty());
    tick(sun + 21 * HOUR);
    assert_eq!(w.digests(&w.tia), vec![("weekly".into(), "2027-01-04".into(), vec!["u5".into()])]);
    assert!(w.digests(&w.mia).is_empty() && w.digests(&w.ned).is_empty());
    // Zurich: 05:00 UTC.
    let mon = day(2027, 1, 4);
    tick(mon + 5 * HOUR - MIN);
    assert!(w.digests(&w.mia).is_empty());
    tick(mon + 5 * HOUR);
    assert_eq!(w.digests(&w.mia), vec![("weekly".into(), "2027-01-04".into(), vec!["u5".into()])]);
    // New York: 11:00 UTC.
    tick(mon + 11 * HOUR - MIN);
    assert!(w.digests(&w.ned).is_empty());
    tick(mon + 11 * HOUR);
    assert_eq!(w.digests(&w.ned).len(), 1);
    // Later ticks the same day send nothing more; Adam wrote the update, so he gets none.
    tick(mon + 15 * HOUR);
    assert_eq!((w.digests(&w.tia).len(), w.digests(&w.mia).len(), w.digests(&w.ned).len()), (1, 1, 1));
    assert!(w.digests(&w.adam).is_empty());

    // The digest carries what the inbox shows and the narration reads: names, health, excerpt.
    let n = w.rows(&w.mia, "notifications").into_iter().find(|n| n["kind"] == "pulse_digest").unwrap();
    let item = &n["data"]["items"][0];
    assert_eq!((item["kind"].as_str(), item["target_name"].as_str(), item["health"].as_str()), (Some("project"), Some("Sync"), Some("at_risk")));
    assert_eq!(item["excerpt"], "Sync needs a second week.");
    assert_eq!(n["data"]["health"], json!({"at_risk": 1}));
    assert_eq!(n["data"]["timezone"], "Europe/Zurich");
    assert!(n["actor_id"].is_null());

    // A person without a Pulse zone uses their notification schedule's zone.
    w.one(
        &w.olga,
        "user_preferences",
        "olga-channels",
        "create",
        json!({"key": "notification_channels", "value": {"schedule": {"enabled": true, "days": [1,2,3,4,5], "start": "09:00", "end": "18:00", "timezone": "Asia/Tokyo"}}}),
    );
    w.one(&w.olga, "project_subscriptions", "olga-sync", "create", json!({"project_id": "sync", "user_id": w.olga}));
    // Next week: Adam posts Wednesday; Olga's digest comes at Monday 06:00 Tokyo (Sunday 21:00 UTC).
    w.at(day(2027, 1, 6) + 12 * HOUR);
    w.one(&w.adam, "project_updates", "u6", "create", json!({"project_id": "sync", "body": "Back on track."}));
    tick(day(2027, 1, 10) + 21 * HOUR - MIN);
    assert!(w.digests(&w.olga).is_empty());
    tick(day(2027, 1, 10) + 21 * HOUR);
    assert_eq!(w.digests(&w.olga), vec![("weekly".into(), "2027-01-11".into(), vec!["u6".into()])]);
    // Tia's second digest holds only what came after her first.
    assert_eq!(w.digests(&w.tia)[1].2, vec!["u6".to_string()]);
}

#[tokio::test]
async fn a_persons_schedule_overrides_the_workspace_default() {
    let w = world();
    w.plan();
    w.pulse(true, "weekly").await;
    w.pref(&w.mia, json!({"timezone": "UTC", "schedule": "daily"}));
    w.pref(&w.ned, json!({"timezone": "UTC", "schedule": "never"}));
    w.pref(&w.tia, json!({"timezone": "UTC"})); // follows the workspace
    let tick = |ms: i64| {
        w.at(ms);
        w.store.tick().unwrap();
    };
    let mon = day(2027, 1, 4);
    w.at(mon + 3 * HOUR);
    w.one(&w.adam, "project_updates", "a", "create", json!({"project_id": "sync", "body": "One"}));
    tick(mon + 6 * HOUR);
    assert_eq!(w.digests(&w.mia), vec![("daily".into(), "2027-01-04".into(), vec!["a".into()])]);
    assert_eq!(w.digests(&w.tia), vec![("weekly".into(), "2027-01-04".into(), vec!["a".into()])]);
    assert!(w.digests(&w.ned).is_empty(), "never wins over the workspace's weekly");

    // Tuesday: only the daily person hears about Monday's later update.
    w.at(mon + 9 * HOUR);
    w.one(&w.adam, "project_updates", "b", "create", json!({"project_id": "sync", "body": "Two"}));
    tick(mon + DAY_MS + 6 * HOUR);
    assert_eq!(w.digests(&w.mia).last().unwrap().2, vec!["b".to_string()]);
    assert_eq!((w.digests(&w.tia).len(), w.digests(&w.ned).len()), (1, 0));

    // The admin's default moves to never: people without their own choice get nothing, Mia's
    // daily still holds.
    w.pulse(true, "never").await;
    w.at(mon + DAY_MS + 9 * HOUR);
    w.one(&w.adam, "project_updates", "c", "create", json!({"project_id": "sync", "body": "Three"}));
    tick(mon + 2 * DAY_MS + 6 * HOUR);
    assert_eq!(w.digests(&w.mia).last().unwrap().2, vec!["c".to_string()]);
    assert_eq!(w.digests(&w.tia).len(), 1);
    // Tia picks weekly for herself again; Mia drops her override and follows never.
    w.pref(&w.tia, json!({"timezone": "UTC", "schedule": "weekly"}));
    w.pref(&w.mia, json!({"timezone": "UTC", "schedule": null}));
    w.at(mon + 2 * DAY_MS + 9 * HOUR);
    w.one(&w.adam, "project_updates", "d", "create", json!({"project_id": "sync", "body": "Four"}));
    tick(mon + 3 * DAY_MS + 6 * HOUR);
    assert_eq!(w.digests(&w.mia).len(), 3);
    tick(mon + 7 * DAY_MS + 6 * HOUR);
    assert_eq!(w.digests(&w.tia).last().unwrap().2, vec!["b".to_string(), "c".into(), "d".into()].into_iter().rev().collect::<Vec<_>>());

    // Nothing new: no digest. Pulse off: nothing at all.
    tick(mon + 14 * DAY_MS + 6 * HOUR);
    assert_eq!(w.digests(&w.tia).len(), 2);
    w.pref(&w.ned, json!({"timezone": "UTC", "schedule": "daily"}));
    w.pulse(false, "weekly").await;
    w.at(mon + 15 * DAY_MS + 3 * HOUR);
    w.one(&w.adam, "project_updates", "e", "create", json!({"project_id": "sync", "body": "Five"}));
    tick(mon + 15 * DAY_MS + 6 * HOUR);
    assert!(w.digests(&w.ned).is_empty());
    // Guests never get digests, and an update from a team someone can't see never reaches them.
    w.pulse(true, "daily").await;
    w.pref(&w.gus, json!({"timezone": "UTC"}));
    w.pref(&w.mia, json!({"timezone": "UTC", "teams": [w.sec]}));
    w.at(mon + 15 * DAY_MS + 7 * HOUR);
    w.one(&w.pia, "project_updates", "secret", "create", json!({"project_id": "vault", "body": "Hidden"}));
    tick(mon + 16 * DAY_MS + 6 * HOUR);
    assert!(w.digests(&w.gus).is_empty());
    assert!(w.digests(&w.mia).iter().all(|d| !d.2.contains(&"secret".to_string())));
    let _ = (&w.olga, &w.sec);
}

/// With initiatives switched off, initiative updates leave the feed and the summaries; project
/// updates stay.
#[tokio::test]
async fn the_initiatives_switch_keeps_initiative_updates_out_of_the_feed_and_summaries() {
    let w = world();
    w.plan();
    w.grow().await;
    w.pulse(true, "daily").await;
    w.pref(&w.mia, json!({"initiatives": ["grow"]}));
    // Monday 2026-12-28: Adam posts on Billing, Olga on Grow.
    let mon = day(2026, 12, 28);
    w.at(mon + 10 * HOUR);
    w.one(&w.adam, "project_updates", "u-billing", "create", json!({"project_id": "billing", "health": "at_risk", "body": "Billing slips a week."}));
    w.at(mon + 10 * HOUR + MIN);
    w.one(&w.olga, "initiative_updates", "i-grow", "create", json!({"initiative_id": "grow", "health": "on_track", "body": "Growth is fine."}));
    w.at(mon + 11 * HOUR);
    assert_eq!(w.feed(&w.mia, "tab=recent").await.1, vec!["i-grow".to_string(), "u-billing".into()]);
    let (s, _) = w.http(&w.adam, "PUT", "/api/workspace/initiatives", Some(json!({"enabled": false}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(w.feed(&w.mia, "tab=recent").await.1, vec!["u-billing".to_string()]);
    assert_eq!(w.feed(&w.mia, "tab=for_me").await.1, vec!["u-billing".to_string()]);
    assert_eq!(w.feed(&w.mia, "tab=popular").await.1, vec!["u-billing".to_string()]);
    // Tuesday 06:00 UTC: Mia's summary has Billing only.
    w.at(mon + DAY_MS + 6 * HOUR);
    w.store.tick().unwrap();
    assert_eq!(w.digests(&w.mia), vec![("daily".into(), "2026-12-29".into(), vec!["u-billing".into()])]);
}

/// The feed's errors don't use another product's name.
#[tokio::test]
async fn feed_errors_say_update_feed() {
    let w = world();
    let (s, j) = w.http(&w.mia, "GET", "/api/pulse?tab=recent", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(j["error"]["message"].as_str().or(j["error"].as_str()).unwrap_or_default().to_string(), "The update feed is off in this workspace; an admin can turn it on in Settings › Update feed", "{j}");
    w.pulse(true, "weekly").await;
    let (s, j) = w.http(&w.gus, "GET", "/api/pulse?tab=recent", None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(!j.to_string().contains("Pulse"), "{j}");
}
