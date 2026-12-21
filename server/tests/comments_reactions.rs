//! Comment threads and reactions (comments.rs): resolving threads (ISS-29), inline comments
//! anchored to the description (ISS-33), reactions on issues and comments (ISS-31), custom emoji
//! (ISS-32), comment links (ISS-26), following issues for others and in bulk (ISS-41) and the
//! "Activity" list of My issues (ISS-43).

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";
const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0\xff\xd9";
const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
const WEBP: &[u8] = b"RIFF\x1a\0\0\0WEBPVP8L\x0d\0\0\0/\0\0\0\x10\x07\x10\x11\x11\x88\x88\xfe\x07\0";

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// Olga the owner, Adam an admin, Mia a member of TNG, Gus a guest of TNG, Pia a member of the
/// private team SEC (the others cannot see SEC). Issue `i` in TNG, issue `s` in SEC.
struct W {
    store: Arc<Store>,
    router: Router,
    owner: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tok: std::collections::HashMap<String, String>,
    _dir: Option<std::path::PathBuf>,
}

fn world() -> W {
    world_at(Store::open_memory().unwrap(), None)
}

/// A world on disk, so `/api/files` has somewhere to keep uploads.
fn world_with_files() -> W {
    let dir = std::env::temp_dir().join(format!("tangent-comments-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    world_at(Store::open(path.to_str().unwrap()).unwrap(), Some(dir))
}

fn world_at(store: Store, dir: Option<std::path::PathBuf>) -> W {
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let owner = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&owner, None, &[m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    store
        .mutate(&owner, None, &[m("issues", "i", "create", json!({"team_id": tng, "title": "Login", "description": "The login button is misaligned on Safari. The login button is fine elsewhere."}))])
        .unwrap();
    store.mutate(&owner, None, &[m("issues", "s", "create", json!({"team_id": sec, "title": "Secret", "description": "Hidden"}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&owner, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, owner, adam, mia, gus, pia, tok, _dir: dir }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map_err(|e| e.message)
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        let b = self.store.bootstrap().unwrap();
        b["entities"][entity].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
    }

    fn rows_for(&self, viewer: &str, entity: &str) -> Vec<Value> {
        self.store.bootstrap_for(viewer).unwrap()["entities"][entity].as_array().unwrap().clone()
    }

    async fn send(&self, user: Option<&str>, method: &str, path: &str, content_type: &str, body: Vec<u8>) -> (StatusCode, Option<String>, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", content_type);
        if let Some(u) = user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let res = self.router.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
        let status = res.status();
        let location = res.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, location, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Uploads bytes as `user`, claiming `content_type`; returns the file id.
    async fn upload(&self, user: &str, content_type: &str, body: &[u8]) -> String {
        let (status, _, v) = self.send(Some(user), "POST", "/api/files", content_type, body.to_vec()).await;
        assert_eq!(status, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_string()
    }
}

// MARK: ISS-29 resolve threads

#[test]
fn resolve_rules_anyone_who_sees_the_thread_resolves_from_a_reply_and_a_new_reply_reopens_it() {
    let w = world();
    w.one(&w.owner, "comments", "c1", "create", json!({"issue_id": "i", "body": "Which font?"})).unwrap();
    w.one(&w.mia, "comments", "r1", "create", json!({"issue_id": "i", "parent_id": "c1", "body": "Inter"})).unwrap();
    w.one(&w.adam, "comments", "c2", "create", json!({"issue_id": "i", "body": "Another thread"})).unwrap();
    w.one(&w.adam, "comments", "r2", "create", json!({"issue_id": "i", "parent_id": "c2", "body": "Other reply"})).unwrap();
    let updated_before = w.row("comments", "c1")["updated_at"].clone();

    // A new comment is never resolved yet.
    let e = w.one(&w.mia, "comments", "x", "create", json!({"issue_id": "i", "body": "x", "resolved_at": "now"})).unwrap_err();
    assert!(e.contains("cannot be resolved"), "{e}");
    // Only the thread's first comment resolves; the answer must be a reply in this thread.
    assert!(w.one(&w.mia, "comments", "r1", "update", json!({"resolved_at": "now"})).unwrap_err().contains("first comment"));
    assert!(w.one(&w.mia, "comments", "c1", "update", json!({"resolved_at": "now", "resolving_comment_id": "r2"})).unwrap_err().contains("reply in this thread"));
    assert!(w.one(&w.mia, "comments", "c1", "update", json!({"resolving_comment_id": "r1"})).unwrap_err().contains("resolve the thread"));
    // Resolution goes on its own: not mixed with an edit, by the author or anyone else.
    assert!(w.one(&w.mia, "comments", "c1", "update", json!({"resolved_at": "now", "body": "hijack"})).unwrap_err().contains("only the author"));
    assert!(w.one(&w.owner, "comments", "c1", "update", json!({"resolved_at": "now", "body": "edit"})).unwrap_err().contains("on its own"));
    // Someone who cannot see the issue cannot resolve its thread.
    assert!(w.one(&w.pia, "comments", "c1", "update", json!({"resolved_at": "now"})).is_ok(), "Pia sees TNG (not private)");
    w.one(&w.pia, "comments", "c1", "update", json!({"resolved_at": null})).unwrap();
    w.one(&w.pia, "comments", "sc", "create", json!({"issue_id": "s", "body": "secret thread"})).unwrap();
    assert!(w.one(&w.mia, "comments", "sc", "update", json!({"resolved_at": "now"})).is_err(), "Mia cannot see SEC");

    // Mia (not the author) resolves Olga's thread from her reply: the server stamps who and when.
    w.one(&w.mia, "comments", "c1", "update", json!({"resolved_at": "whatever", "resolving_comment_id": "r1"})).unwrap();
    let c1 = w.row("comments", "c1");
    assert_eq!(c1["resolved_by"], json!(w.mia));
    assert_eq!(c1["resolving_comment_id"], "r1");
    assert!(c1["resolved_at"].as_str().is_some_and(|t| t.contains('T')), "{c1}");
    assert_eq!(c1["updated_at"], updated_before, "resolving is not an edit");

    // A new reply reopens the thread, as an op everyone receives.
    let ops = w.one(&w.adam, "comments", "r3", "create", json!({"issue_id": "i", "parent_id": "c1", "body": "Actually, no"})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "comments" && o.id == "c1" && o.data.as_ref().is_some_and(|d| d["resolved_at"].is_null())));
    let c1 = w.row("comments", "c1");
    assert!(c1["resolved_at"].is_null() && c1["resolved_by"].is_null() && c1["resolving_comment_id"].is_null(), "{c1}");

    // Resolved again from a reply; deleting that reply keeps the thread resolved, without an answer.
    w.one(&w.owner, "comments", "c1", "update", json!({"resolved_at": "now", "resolving_comment_id": "r3"})).unwrap();
    let ops = w.one(&w.adam, "comments", "r3", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.id == "c1" && o.data.as_ref().is_some_and(|d| d["resolving_comment_id"].is_null())), "the answer goes as an op");
    let c1 = w.row("comments", "c1");
    assert!(c1["resolved_at"].is_string() && c1["resolving_comment_id"].is_null(), "{c1}");

    // Reopening clears who resolved it and the answer.
    w.one(&w.gus, "comments", "c1", "update", json!({"resolved_at": null})).unwrap();
    let c1 = w.row("comments", "c1");
    assert!(c1["resolved_at"].is_null() && c1["resolved_by"].is_null(), "{c1}");
}

// MARK: ISS-33 inline comments

#[test]
fn inline_comments_quote_the_description_on_a_top_level_issue_comment_and_never_move() {
    let w = world();
    w.one(&w.mia, "comments", "a", "create", json!({"issue_id": "i", "body": "Which Safari?", "anchor_quote": "misaligned on Safari", "anchor_offset": 21})).unwrap();
    let a = w.row("comments", "a");
    assert_eq!((a["anchor_quote"].as_str(), a["anchor_offset"].as_i64()), (Some("misaligned on Safari"), Some(21)));

    let bad = [
        (json!({"issue_id": "i", "body": "x", "anchor_quote": "not there"}), "not in the issue's description"),
        (json!({"issue_id": "i", "body": "x", "anchor_quote": "   "}), "needs the quoted text"),
        (json!({"issue_id": "i", "body": "x", "anchor_quote": "login", "anchor_offset": -1}), "whole number"),
        (json!({"issue_id": "i", "body": "x", "anchor_quote": "login", "parent_id": "a"}), "first comment"),
    ];
    for (i, (data, why)) in bad.into_iter().enumerate() {
        let e = w.one(&w.mia, "comments", &format!("bad{i}"), "create", data).unwrap_err();
        assert!(e.contains(why), "{e} / {why}");
    }
    // The author edits the body; the anchor stays where it was put.
    w.one(&w.mia, "comments", "a", "update", json!({"body": "Which Safari version?"})).unwrap();
    assert!(w.one(&w.mia, "comments", "a", "update", json!({"anchor_quote": "login button"})).unwrap_err().contains("anchor cannot change"));
    assert!(w.one(&w.mia, "comments", "a", "update", json!({"anchor_offset": 3})).unwrap_err().contains("anchor cannot change"));
    // An anchored thread resolves like any other.
    w.one(&w.owner, "comments", "a", "update", json!({"resolved_at": "now"})).unwrap();
    assert!(w.row("comments", "a")["resolved_at"].is_string());
    // Editing the description later keeps the comment (clients look for the quote again).
    w.one(&w.owner, "issues", "i", "update", json!({"description": "Rewritten entirely."})).unwrap();
    assert_eq!(w.row("comments", "a")["anchor_quote"], "misaligned on Safari");
}

// MARK: ISS-31 reactions on issue bodies and comments

#[test]
fn reaction_uniqueness_on_issues_and_comments_any_unicode_emoji_and_only_what_you_see() {
    let w = world();
    w.one(&w.owner, "comments", "c", "create", json!({"issue_id": "i", "body": "Ship it?"})).unwrap();
    w.one(&w.mia, "reactions", "r1", "create", json!({"issue_id": "i", "emoji": "👍"})).unwrap();
    let e = w.one(&w.mia, "reactions", "r2", "create", json!({"issue_id": "i", "emoji": "👍"})).unwrap_err();
    assert!(e.contains("already reacted"), "{e}");
    // The same emoji by someone else, on the comment, and a different one on the issue.
    w.one(&w.adam, "reactions", "r3", "create", json!({"issue_id": "i", "emoji": "👍"})).unwrap();
    w.one(&w.mia, "reactions", "r4", "create", json!({"comment_id": "c", "emoji": "👍"})).unwrap();
    // Any Unicode emoji: a skin tone, a flag, a ZWJ sequence, a keycap.
    for (i, e) in ["👍🏾", "🇨🇭", "👩‍💻", "1️⃣", "🫠"].into_iter().enumerate() {
        w.one(&w.mia, "reactions", &format!("u{i}"), "create", json!({"comment_id": "c", "emoji": e})).unwrap();
    }
    // Not words, not text, not an unknown custom emoji.
    for e in ["lol", "thumbs up", ":nope:"] {
        assert!(w.one(&w.mia, "reactions", "bad", "create", json!({"comment_id": "c", "emoji": e})).is_err(), "{e}");
    }
    // Someone who cannot see the issue cannot react to it or its comments.
    w.one(&w.pia, "comments", "sc", "create", json!({"issue_id": "s", "body": "secret"})).unwrap();
    assert!(w.one(&w.mia, "reactions", "x1", "create", json!({"issue_id": "s", "emoji": "👀"})).is_err());
    assert!(w.one(&w.mia, "reactions", "x2", "create", json!({"comment_id": "sc", "emoji": "👀"})).is_err());
    // Only the person who reacted takes it back; a deleted comment takes its reactions along.
    assert!(w.one(&w.adam, "reactions", "r1", "delete", json!({})).is_err());
    w.one(&w.mia, "reactions", "r1", "delete", json!({})).unwrap();
    w.one(&w.owner, "comments", "c", "delete", json!({})).unwrap();
    assert!(w.store.bootstrap().unwrap()["entities"]["reactions"].as_array().unwrap().iter().all(|r| r["comment_id"].is_null()));
    // Guests see reactions on what they can see.
    assert!(w.rows_for(&w.gus, "reactions").iter().any(|r| r["id"] == "r3"));
    assert!(w.rows_for(&w.mia, "reactions").iter().all(|r| r["issue_id"] != "s"));
}

// MARK: ISS-32 custom emoji

#[tokio::test]
async fn emoji_upload_type_checks_admins_add_png_jpeg_gif_judged_by_their_bytes() {
    let w = world_with_files();
    let png = w.upload(&w.adam, "image/png", PNG).await;
    let gif = w.upload(&w.adam, "image/gif", GIF).await;
    let jpeg = w.upload(&w.owner, "image/jpeg", JPEG).await;
    let svg = w.upload(&w.adam, "image/png", SVG).await; // claims PNG, is SVG
    let webp = w.upload(&w.adam, "image/webp", WEBP).await;
    let lying = w.upload(&w.adam, "image/gif", b"just text").await;
    let mut big = PNG.to_vec();
    big.resize(600 * 1024, 0);
    let big = w.upload(&w.adam, "image/png", &big).await;

    // Members cannot add emoji; admins and owners can.
    let e = w.one(&w.mia, "custom_emoji", "e0", "create", json!({"name": "ship_it", "file_id": png})).unwrap_err();
    assert!(e.contains("only workspace admins"), "{e}");
    w.one(&w.adam, "custom_emoji", "e1", "create", json!({"name": ":Ship_It:", "file_id": png})).unwrap();
    w.one(&w.adam, "custom_emoji", "e2", "create", json!({"name": "party-parrot", "file_id": gif})).unwrap();
    w.one(&w.owner, "custom_emoji", "e3", "create", json!({"name": "tada2", "file_id": jpeg})).unwrap();
    let e1 = w.row("custom_emoji", "e1");
    assert_eq!(e1["name"], "ship_it", "names are stored without colons, lower case");
    assert_eq!(e1["url"], json!(format!("/api/files/{png}")));
    assert_eq!(e1["creator_id"], json!(w.adam));

    // The bytes decide: an SVG or text labelled as an image, a WebP, a file too large.
    for (id, file, why) in [("b1", &svg, "PNG, JPEG or GIF"), ("b2", &webp, "PNG, JPEG or GIF"), ("b3", &lying, "PNG, JPEG or GIF"), ("b4", &big, "at most 512 KB")] {
        let e = w.one(&w.adam, "custom_emoji", id, "create", json!({"name": format!("x{id}"), "file_id": file})).unwrap_err();
        assert!(e.contains(why), "{id}: {e}");
    }
    // Names: unique, 2-32 characters of letters, digits, _, + and -.
    assert!(w.one(&w.adam, "custom_emoji", "d", "create", json!({"name": "SHIP_IT", "file_id": png})).unwrap_err().contains("already"));
    assert!(w.one(&w.adam, "custom_emoji", "d", "create", json!({"name": "no spaces", "file_id": png})).unwrap_err().contains("2-32"));
    assert!(w.one(&w.adam, "custom_emoji", "d", "create", json!({"name": "x", "file_id": png})).unwrap_err().contains("2-32"));
    assert!(w.one(&w.adam, "custom_emoji", "e1", "update", json!({"file_id": gif})).unwrap_err().contains("cannot change"));
    assert!(w.one(&w.mia, "custom_emoji", "e1", "update", json!({"name": "renamed"})).is_err());

    // Everyone, guests too, gets the list and can load the image; anyone reacts with one.
    assert!(w.rows_for(&w.gus, "custom_emoji").iter().any(|r| r["name"] == "ship_it"));
    let (status, _, _) = w.send(Some(&w.gus), "GET", &format!("/api/files/{png}"), "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::OK);
    w.one(&w.mia, "reactions", "r", "create", json!({"issue_id": "i", "emoji": ":ship_it:"})).unwrap();
    assert!(w.one(&w.mia, "reactions", "r2", "create", json!({"issue_id": "i", "emoji": ":unknown_one:"})).unwrap_err().contains("no custom emoji"));

    // Members cannot remove one; the admin who added it can.
    assert!(w.one(&w.mia, "custom_emoji", "e1", "delete", json!({})).unwrap_err().contains("only workspace admins"));
    w.one(&w.adam, "custom_emoji", "e1", "delete", json!({})).unwrap();
    assert!(w.row("custom_emoji", "e1").is_null());
}

/// ISS-32: an emoji makes its image public, so it takes only a file the admin uploaded: not
/// someone else's upload, which stays private to whoever may read it.
#[tokio::test]
async fn a_custom_emoji_takes_only_your_own_upload() {
    let w = world_with_files();
    let mine = w.upload(&w.adam, "image/png", PNG).await;
    let theirs = w.upload(&w.mia, "image/png", PNG).await;
    let e = w.one(&w.adam, "custom_emoji", "e1", "create", json!({"name": "borrowed", "file_id": theirs})).unwrap_err();
    assert!(e.contains("yourself"), "{e}");
    let (status, _, _) = w.send(Some(&w.gus), "GET", &format!("/api/files/{theirs}"), "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "Mia's upload stays private");
    w.one(&w.adam, "custom_emoji", "e2", "create", json!({"name": "mine", "file_id": mine})).unwrap();
    // An image already public as an emoji can be reused (an alias).
    w.one(&w.owner, "custom_emoji", "e3", "create", json!({"name": "mine2", "file_id": mine})).unwrap();
    let (status, _, _) = w.send(Some(&w.gus), "GET", &format!("/api/files/{mine}"), "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::OK, "fetchable through its emoji");
}

// MARK: ISS-26 comment links

#[tokio::test]
async fn a_comment_address_opens_the_comment_in_the_app() {
    let w = world();
    let (status, location, _) = w.send(None, "GET", "/comment/0b9e-4f1a", "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(location.as_deref(), Some("tangent://comment/0b9e-4f1a"));
    let (_, location, _) = w.send(None, "GET", "/comment/a%22%3E%3Cscript%3E", "text/plain", vec![]).await;
    assert_eq!(location.as_deref(), Some("tangent://comment/ascript"), "only letters, digits and dashes pass");
}

// MARK: ISS-41 subscriptions

#[test]
fn followers_can_be_added_for_others_in_bulk_but_only_people_who_see_the_issue() {
    let w = world();
    w.one(&w.owner, "issues", "j", "create", json!({"team_id": w.row("issues", "i")["team_id"], "title": "Second"})).unwrap();
    // One batch follows two issues for two people (the selection bar's bulk action).
    let batch: Vec<Mutation> = [("i", &w.gus), ("j", &w.gus), ("i", &w.adam), ("j", &w.adam)]
        .iter()
        .enumerate()
        .map(|(n, (issue, user))| m("issue_subscriptions", &format!("s{n}"), "create", json!({"issue_id": issue, "user_id": user})))
        .collect();
    let ops = w.store.mutate(&w.mia, None, &batch).unwrap();
    assert_eq!(ops.iter().filter(|o| o.entity == "issue_subscriptions").count(), 4);
    // Someone who cannot see the issue cannot be made to follow it.
    let e = w.one(&w.owner, "issue_subscriptions", "x", "create", json!({"issue_id": "s", "user_id": w.mia})).unwrap_err();
    assert!(e.contains("cannot see this issue"), "{e}");
    w.one(&w.owner, "issue_subscriptions", "ok", "create", json!({"issue_id": "s", "user_id": w.pia})).unwrap();
    // Editing the list: Mia removes Gus; following twice is refused.
    w.one(&w.mia, "issue_subscriptions", "s0", "delete", json!({})).unwrap();
    assert!(w.one(&w.mia, "issue_subscriptions", "dup", "create", json!({"issue_id": "j", "user_id": w.gus})).is_err());
    let followers: Vec<String> =
        w.rows_for(&w.mia, "issue_subscriptions").iter().filter(|s| s["issue_id"] == "i").map(|s| s["user_id"].as_str().unwrap().to_string()).collect();
    assert!(followers.contains(&w.adam) && !followers.contains(&w.gus), "{followers:?}");
}

// MARK: ISS-43 My issues › Activity

#[tokio::test]
async fn my_activity_lists_issues_i_acted_on_newest_first_and_only_ones_i_can_see() {
    let w = world();
    let tng = w.row("issues", "i")["team_id"].clone();
    for id in ["a", "b", "c", "d"] {
        w.one(&w.owner, "issues", id, "create", json!({"team_id": tng, "title": format!("Issue {id}")})).unwrap();
    }
    w.one(&w.owner, "comments", "cc", "create", json!({"issue_id": "c", "body": "hello"})).unwrap();
    // Mia: edits a, comments on b, reacts to a comment on c, then edits a again.
    w.one(&w.mia, "issues", "a", "update", json!({"priority": 2})).unwrap();
    w.one(&w.mia, "comments", "mb", "create", json!({"issue_id": "b", "body": "on it"})).unwrap();
    w.one(&w.mia, "reactions", "mr", "create", json!({"comment_id": "cc", "emoji": "👀"})).unwrap();
    w.one(&w.mia, "issues", "i", "update", json!({"title": "Login (Safari)"})).unwrap();
    let (status, _, v) = w.send(Some(&w.mia), "GET", "/api/me/activity", "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = v["issues"].as_array().unwrap().iter().map(|e| e["issue_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["i", "c", "b", "a"], "newest first, once each; d was never touched by Mia");
    assert!(v["issues"][0]["at"].is_string());
    let (_, _, v) = w.send(Some(&w.mia), "GET", "/api/me/activity?limit=2", "text/plain", vec![]).await;
    assert_eq!(v["issues"].as_array().unwrap().len(), 2);
    // Olga acted on the private SEC issue; when she no longer sees it, it drops out of her list.
    let (_, _, v) = w.send(Some(&w.owner), "GET", "/api/me/activity", "text/plain", vec![]).await;
    assert!(v["issues"].as_array().unwrap().iter().any(|e| e["issue_id"] == "s"));
    // Pia's list leaves out what she cannot see (nothing of hers there), and a deleted issue goes.
    w.one(&w.mia, "issues", "b", "delete", json!({})).unwrap();
    let (_, _, v) = w.send(Some(&w.mia), "GET", "/api/me/activity", "text/plain", vec![]).await;
    assert!(v["issues"].as_array().unwrap().iter().all(|e| e["issue_id"] != "b"));
    let (status, _, _) = w.send(None, "GET", "/api/me/activity", "text/plain", vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
