//! Feedback-board adapters for the inbound endpoint: `POST /api/inbound/<token>/canny` and
//! `/featurebase`. A board's own webhook (no OAuth app, no tracker connection on the vendor's
//! side) files each new post as an issue, turns votes into customer requests (demand), and adds
//! status changes and portal comments to that issue.
//!
//! - **Posts** (`post.created`): one issue per post (`inbound_sources`, so a redelivery or a later
//!   event for the same post finds it), linked to the post's page, with the board and author in
//!   the description. The author becomes the first request when customer tracking is on and the
//!   author's email domain is eligible. New domains create customers with the request.
//! - **Votes** (Canny `vote.created`, Featurebase `post.voted`): a customer request on the post's
//!   issue for the voter's customer (matched by email domain, `customers::customer_for_email`).
//!   A voter without an eligible email (or a workspace with customer tracking off) is noted as a
//!   comment instead. Each vote counts once (its id is remembered). The answer carries `demand`:
//!   the issue's request count, and `votes`: the board's own count when the payload has one.
//! - **Status changes** (Canny `post.status_changed`, Featurebase `post.updated`) and **comments**
//!   (`comment.created`) become comments by the Inbound user, each once.
//! - **Signatures** when the address has a signing secret: Canny signs per Standard Webhooks
//!   (`webhook-id`, `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256 of
//!   "id.timestamp.body">`, key = the `whsec_` secret base64-decoded); Featurebase sends
//!   `X-Webhook-Signature` (hex HMAC-SHA256 of `"timestamp.body"`) and `X-Webhook-Timestamp`.
//!   Both refuse a timestamp more than five minutes off.
//!
//! The completion side (telling voters the work shipped) is the board's own job: it subscribes to
//! Issue webhooks (`compat/webhooks.rs`) or polls, as `tests/directory/feedback.rs` shows.

use crate::adapters::{bad, hex, same};
use crate::inbound::{self, Delivery, INBOUND_USER_ID, Target};
use crate::store::{Mutation, Store};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value as Json, json};
use sha2::Sha256;

/// The adapter names this module answers.
pub const NAMES: &[&str] = &["canny", "featurebase"];

/// How far a signed timestamp may be from the server's clock.
const TOLERANCE_MS: i64 = 5 * 60 * 1000;

#[derive(Default, Clone)]
struct Person {
    name: Option<String>,
    email: Option<String>,
}

#[derive(Default, Clone)]
struct Post {
    id: String,
    title: String,
    details: String,
    url: Option<String>,
    votes: Option<i64>,
    status: Option<String>,
    board: Option<String>,
    author: Person,
}

enum Event {
    Post(Post),
    Vote { id: String, post: Post, voter: Person },
    Status(Post),
    Comment { id: String, post: Post, author: Person, text: String },
    Skip(String),
}

type Err = (StatusCode, String);

pub fn handle(store: &Store, public_url: &str, target: &Target, adapter: &str, headers: &HeaderMap, body: &[u8]) -> Option<Response> {
    let now = store.now_ms();
    let (vendor, event) = match adapter {
        "canny" => ("Canny", canny(target, headers, body, now)),
        "featurebase" => ("Featurebase", featurebase(target, headers, body, now)),
        _ => return None,
    };
    Some(inbound::respond(event.and_then(|e| apply(store, public_url, target, vendor, e))))
}

// ---- signatures ----------------------------------------------------------------------------

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

/// A timestamp in seconds (or milliseconds) within the tolerance of `now`.
fn fresh(ts: &str, now: i64) -> Result<(), Err> {
    let n: i64 = ts.parse().map_err(|_| (StatusCode::UNAUTHORIZED, "the signature timestamp is not a number".to_string()))?;
    let ms = if n > 100_000_000_000 { n } else { n * 1000 };
    if (now - ms).abs() > TOLERANCE_MS {
        return Err((StatusCode::UNAUTHORIZED, "the signature timestamp is too old or in the future".into()));
    }
    Ok(())
}

/// Standard Webhooks, as Canny signs.
fn check_standard(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<(), Err> {
    let Some(secret) = target.signing_secret.as_deref() else { return Ok(()) };
    let (Some(id), Some(ts), Some(sigs)) = (header(headers, "webhook-id"), header(headers, "webhook-timestamp"), header(headers, "webhook-signature")) else {
        return Err((StatusCode::UNAUTHORIZED, "this address needs a signed delivery (webhook-signature)".into()));
    };
    fresh(ts, now)?;
    let raw = secret.strip_prefix("whsec_").unwrap_or(secret);
    let key = base64::engine::general_purpose::STANDARD.decode(raw).unwrap_or_else(|_| raw.as_bytes().to_vec());
    let want = base64::engine::general_purpose::STANDARD.encode(mac(&key, &[id.as_bytes(), b".", ts.as_bytes(), b".", body]));
    if sigs.split_whitespace().filter_map(|s| s.strip_prefix("v1,")).any(|s| same(s, &want)) {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "the signature does not match this address's signing secret".into()))
    }
}

/// Featurebase: hex HMAC of `timestamp.body` with the secret as given.
fn check_featurebase(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<(), Err> {
    let Some(secret) = target.signing_secret.as_deref() else { return Ok(()) };
    let (Some(sig), Some(ts)) = (header(headers, "x-webhook-signature"), header(headers, "x-webhook-timestamp")) else {
        return Err((StatusCode::UNAUTHORIZED, "this address needs a signed delivery (X-Webhook-Signature)".into()));
    };
    fresh(ts, now)?;
    let want = hex(&mac(secret.as_bytes(), &[ts.as_bytes(), b".", body]));
    if same(&sig.trim_start_matches("sha256=").to_ascii_lowercase(), &want) {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "the signature does not match this address's signing secret".into()))
    }
}

// ---- payloads ------------------------------------------------------------------------------

fn text(v: &Json, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k).and_then(Json::as_str)).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn id_of(v: &Json) -> Option<String> {
    match v.get("id") {
        Some(Json::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Json::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn person(v: &Json) -> Person {
    Person { name: text(v, &["name", "displayName"]), email: text(v, &["email"]).map(|e| e.to_lowercase()) }
}

fn parse(body: &[u8]) -> Result<Json, Err> {
    serde_json::from_slice(body).map_err(|e| bad(format!("the body is not JSON: {e}")))
}

fn canny_post(p: &Json) -> Result<Post, Err> {
    let id = id_of(p).ok_or_else(|| bad("the post has no id"))?;
    Ok(Post {
        id,
        title: text(p, &["title"]).unwrap_or_else(|| "Untitled post".into()),
        details: text(p, &["details"]).unwrap_or_default(),
        url: text(p, &["url"]),
        votes: p.get("score").and_then(Json::as_i64),
        status: text(p, &["status"]),
        board: p.get("board").and_then(|b| text(b, &["name"])),
        author: p.get("author").map(person).unwrap_or_default(),
    })
}

/// Canny's event: `{created, object, objectType, type}` (developers.canny.io, Webhooks).
fn canny(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Event, Err> {
    check_standard(target, headers, body, now)?;
    let v = parse(body)?;
    let ty = v["type"].as_str().unwrap_or_default();
    let o = &v["object"];
    Ok(match ty {
        "post.created" => Event::Post(canny_post(o)?),
        "post.status_changed" => Event::Status(canny_post(o)?),
        "vote.created" => Event::Vote { id: id_of(o).ok_or_else(|| bad("the vote has no id"))?, post: canny_post(&o["post"])?, voter: person(&o["voter"]) },
        "comment.created" => Event::Comment {
            id: id_of(o).ok_or_else(|| bad("the comment has no id"))?,
            post: canny_post(&o["post"])?,
            author: person(&o["author"]),
            text: text(o, &["value"]).unwrap_or_default(),
        },
        "" => return Err(bad("the event has no `type`")),
        other => Event::Skip(format!("{other} is not filed")),
    })
}

/// The object a Featurebase event is about: under `data.item`, `data`, or `item`.
fn fb_item(v: &Json) -> &Json {
    for p in ["/data/item", "/data", "/item"] {
        if let Some(x) = v.pointer(p).filter(|x| x.is_object()) {
            return x;
        }
    }
    v
}

fn fb_post(p: &Json) -> Result<Post, Err> {
    let id = id_of(p).ok_or_else(|| bad("the post has no id"))?;
    let author = match p.get("user").or(p.get("author")) {
        Some(u) if u.is_object() => person(u),
        _ => Person { name: text(p, &["author", "authorName"]), email: text(p, &["authorEmail"]).map(|e| e.to_lowercase()) },
    };
    Ok(Post {
        id,
        title: text(p, &["title"]).unwrap_or_else(|| "Untitled post".into()),
        details: text(p, &["content", "description"]).unwrap_or_default(),
        url: text(p, &["postUrl", "url", "link"]),
        votes: p.get("upvotes").and_then(Json::as_i64),
        status: p.get("postStatus").and_then(|s| text(s, &["name"])).or_else(|| text(p, &["status"])),
        board: p.get("postCategory").and_then(|c| text(c, &["category", "name"])).or_else(|| text(p, &["board"])),
        author,
    })
}

/// Featurebase's event: `{topic, …}` with the post (or vote, comment) as its item.
fn featurebase(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Event, Err> {
    check_featurebase(target, headers, body, now)?;
    let v = parse(body)?;
    let topic = v["topic"].as_str().unwrap_or_default();
    let item = fb_item(&v);
    Ok(match topic {
        "post.created" => Event::Post(fb_post(item)?),
        "post.updated" => Event::Status(fb_post(item)?),
        "post.voted" => {
            let post = fb_post(item.get("post").filter(|p| p.is_object()).unwrap_or(item))?;
            let voter = item.get("voter").or(item.get("user")).map(person).unwrap_or_default();
            let id = item.get("vote").and_then(id_of).or_else(|| id_of(&v)).unwrap_or_else(|| format!("{}:{}", post.id, voter.email.clone().unwrap_or_default()));
            Event::Vote { id, post, voter }
        }
        "comment.created" => {
            let post = item.get("post").filter(|p| p.is_object()).map(fb_post).transpose()?;
            let post = match post {
                Some(p) => p,
                None => Post { id: text(item, &["postId", "submissionId"]).ok_or_else(|| bad("the comment names no post"))?, ..Default::default() },
            };
            Event::Comment {
                id: id_of(item).ok_or_else(|| bad("the comment has no id"))?,
                post,
                author: item.get("author").or(item.get("user")).map(person).unwrap_or_default(),
                text: text(item, &["content", "body"]).unwrap_or_default(),
            }
        }
        "" => return Err(bad("the event has no `topic`")),
        other => Event::Skip(format!("{other} is not filed")),
    })
}

// ---- applying ------------------------------------------------------------------------------

fn internal(e: impl std::fmt::Display) -> Err {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

fn answer(store: &Store, public_url: &str, issue: &str) -> Json {
    store.with_conn(|c| {
        let identifier = crate::lookup::issue(c, issue).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default();
        json!({ "id": issue, "identifier": identifier, "url": format!("{public_url}/issue/{identifier}") })
    })
}

fn source_key(vendor: &str) -> String {
    vendor.to_lowercase()
}

/// The post's issue: found by an earlier event, else filed now. `(issue id, filed now)`.
fn issue_for(store: &Store, public_url: &str, target: &Target, vendor: &str, post: &Post) -> Result<(String, bool), Err> {
    let key = source_key(vendor);
    if let Some(id) = inbound::seen(store, &target.team_id, &key, &post.id) {
        return Ok((id, false));
    }
    if post.title.is_empty() || post.title == "Untitled post" && post.details.is_empty() && post.url.is_none() {
        return Err(bad(format!("no issue was filed for {vendor} post {} yet, and this event does not carry the post", post.id)));
    }
    let mut lines = vec![];
    if !post.details.is_empty() {
        lines.push(post.details.clone());
        lines.push(String::new());
    }
    let mut meta = vec![];
    if let Some(b) = &post.board {
        meta.push(format!("Board: {b}"));
    }
    if let Some(name) = post.author.name.as_ref().or(post.author.email.as_ref()) {
        meta.push(format!("Posted by: {name}"));
    }
    if let Some(n) = post.votes {
        meta.push(format!("Votes when filed: {n}"));
    }
    if let Some(s) = &post.status {
        meta.push(format!("{vendor} status: {s}"));
    }
    if !meta.is_empty() {
        lines.push(format!("From {vendor} · {}", meta.join(" · ")));
    }
    let mut input = Map::new();
    input.insert("title".into(), json!(post.title));
    input.insert("description".into(), json!(lines.join("\n").trim().to_string()));
    let delivery = Delivery {
        source: Some((key, post.id.clone())),
        links: post.url.iter().map(|u| (format!("{vendor}: {}", post.title), u.clone())).collect(),
        ..Default::default()
    };
    let (_, body) = inbound::file_issue(store, public_url, target, &input, delivery)?;
    let id = body["id"].as_str().ok_or_else(|| internal("filing returned no id"))?.to_string();
    Ok((id, true))
}

fn comment(store: &Store, issue: &str, text: &str) -> Result<(), Err> {
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(internal)?;
    let mut data = Map::new();
    data.insert("issue_id".into(), json!(issue));
    data.insert("body".into(), json!(text));
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data };
    store.mutate(INBOUND_USER_ID, Some("inbound"), &[m]).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    Ok(())
}

/// A customer request on `issue` for this person's customer, when customer tracking is on and
/// their email is eligible. A new company and its first request commit together.
fn request(store: &Store, vendor: &str, issue: &str, who: &Person, quote: &str, source: Option<&str>) -> Result<Option<String>, Err> {
    let Some(email) = who.email.as_deref() else { return Ok(None) };
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(internal)?;
    let mut id = None;
    store.mutate_computed(INBOUND_USER_ID, Some("inbound"), |conn| {
        let config = crate::customers::settings(conn)?;
        if !config.automatic(vendor) {
            return Ok(vec![]);
        }
        let mut batch = vec![];
        if let Some(customer) = crate::customers::plan_domain(conn, &config, email, &mut batch)? {
            let req = crate::customers::issue_request(&customer, issue, quote, who.name.as_deref(), Some(email), source);
            id = Some(req.id.clone());
            batch.push(req);
        }
        Ok(batch)
    }).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    Ok(id)
}

fn demand(store: &Store, issue: &str) -> i64 {
    store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM customer_requests WHERE issue_id = ?1", [issue], |r| r.get(0))).unwrap_or(0)
}

/// Has `(kind, id)` not been applied yet? Each event is applied once: check with `unapplied`, write,
/// then `done`. It is marked only after its write succeeds, so a delivery whose write failed is
/// applied when the vendor sends it again.
fn unapplied(store: &Store, target: &Target, kind: &str, id: &str) -> bool {
    inbound::seen(store, &target.team_id, kind, id).is_none()
}

fn done(store: &Store, target: &Target, kind: &str, id: &str, issue: &str) {
    inbound::remember(store, &target.team_id, kind, id, issue);
}

fn apply(store: &Store, public_url: &str, target: &Target, vendor: &str, event: Event) -> Result<(StatusCode, Json), Err> {
    let key = source_key(vendor);
    match event {
        Event::Skip(reason) => Ok((StatusCode::OK, json!({ "skipped": reason }))),
        Event::Post(post) => {
            let (issue, filed) = issue_for(store, public_url, target, vendor, &post)?;
            let mut body = answer(store, public_url, &issue);
            // The author asked first. Checked on a repeat too: if the request failed to save
            // after the issue was filed, the redelivery adds it.
            let author = format!("{key}-author");
            let req = if unapplied(store, target, &author, &post.id) {
                let quote = if post.details.is_empty() { post.title.clone() } else { post.details.clone() };
                let req = request(store, &key, &issue, &post.author, &quote, post.url.as_deref())?;
                done(store, target, &author, &post.id, &issue);
                req
            } else {
                None
            };
            if !filed {
                body["duplicate"] = json!(true);
                if req.is_some() {
                    body["request"] = json!(req);
                    body["demand"] = json!(demand(store, &issue));
                }
                return Ok((StatusCode::OK, body));
            }
            body["request"] = json!(req);
            body["demand"] = json!(demand(store, &issue));
            Ok((StatusCode::CREATED, body))
        }
        Event::Vote { id, post, voter } => {
            let (issue, _) = issue_for(store, public_url, target, vendor, &post)?;
            let mut body = answer(store, public_url, &issue);
            let votes_seen = format!("{key}-vote");
            if !unapplied(store, target, &votes_seen, &id) {
                body["duplicate"] = json!(true);
                body["demand"] = json!(demand(store, &issue));
                return Ok((StatusCode::OK, body));
            }
            let quote = format!("Voted for \u{201c}{}\u{201d} on {vendor}.", post.title);
            let req = request(store, &key, &issue, &voter, &quote, post.url.as_deref())?;
            if req.is_none() {
                let who = voter.name.clone().or(voter.email.clone()).unwrap_or_else(|| "Someone".into());
                let votes = post.votes.map(|n| format!(" ({n} votes now)")).unwrap_or_default();
                comment(store, &issue, &format!("{who} voted for this on {vendor}{votes}."))?;
            }
            done(store, target, &votes_seen, &id, &issue);
            body["request"] = json!(req);
            body["commented"] = json!(req.is_none());
            body["demand"] = json!(demand(store, &issue));
            body["votes"] = json!(post.votes);
            Ok((StatusCode::OK, body))
        }
        Event::Status(post) => {
            let (issue, _) = issue_for(store, public_url, target, vendor, &post)?;
            let mut body = answer(store, public_url, &issue);
            let Some(status) = post.status.clone() else {
                body["skipped"] = json!("the event carries no status");
                return Ok((StatusCode::OK, body));
            };
            let (seen_as, seen_id) = (format!("{key}-status"), format!("{}:{status}", post.id));
            let commented = unapplied(store, target, &seen_as, &seen_id);
            if commented {
                comment(store, &issue, &format!("Status on {vendor} is now \u{201c}{status}\u{201d}."))?;
                done(store, target, &seen_as, &seen_id, &issue);
            }
            body["commented"] = json!(commented);
            Ok((StatusCode::OK, body))
        }
        Event::Comment { id, post, author, text } => {
            let (issue, _) = issue_for(store, public_url, target, vendor, &post)?;
            let mut body = answer(store, public_url, &issue);
            let seen_as = format!("{key}-comment");
            let commented = !text.is_empty() && unapplied(store, target, &seen_as, &id);
            if commented {
                let who = author.name.or(author.email).unwrap_or_else(|| "Someone".into());
                comment(store, &issue, &format!("{who} commented on {vendor}: \u{201c}{}\u{201d}", text.trim()))?;
                done(store, target, &seen_as, &id, &issue);
            }
            body["commented"] = json!(commented);
            Ok((StatusCode::OK, body))
        }
    }
}
