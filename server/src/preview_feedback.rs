//! Feedback left on preview deployments (DIR-176 Vercel, DIR-335 Netlify), connector mode.
//!
//! An inbound address takes the hosting platform's signed comment-thread deliveries at
//! `POST /api/inbound/<token>/vercel` and `/netlify` (dispatched from `adapters.rs`):
//!
//! - a new thread on a preview becomes an issue (filed by `inbound::file_issue`, so the
//!   address presets, the "Inbound" user, sync and webhooks apply), with links to the thread,
//!   the page it was left on and the screenshot, and the reviewer's browser details;
//! - the issue is linked (a `related` relation) to the issue of the pull request the preview
//!   belongs to, found through the preview links GitHub deployments and deploy bots recorded on
//!   that pull request's attachment (GIT-23, `codehost::merge_previews`), else by its branch;
//! - a reply on the thread becomes a comment, and resolving the thread adds a note. Neither
//!   changes the issue's state: a resolved conversation is not a fixed bug.
//!
//! Signatures, checked when the address has a signing secret: Vercel's `x-vercel-signature`
//! (hex HMAC-SHA1 of the body) and Netlify's `X-Webhook-Signature` (a JWS, HS256, whose claims
//! carry `iss: "netlify"` and the body's SHA-256). Payload shapes: docs/integrations/inbound.md.

use crate::inbound::{self, Delivery, INBOUND_USER_ID, Target};
use crate::store::{Mutation, Store};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

type Fail = (StatusCode, String);

/// What a delivery says happened on a thread.
#[derive(Debug, PartialEq)]
enum Event {
    Opened,
    Replied,
    Resolved,
}

/// One comment-thread delivery, read from either platform.
#[derive(Debug)]
struct Thread {
    provider: &'static str,
    event: Event,
    id: String,
    url: Option<String>,
    deployment: Option<String>,
    page: Option<String>,
    branch: Option<String>,
    /// `owner/name` of the repository the preview was built from, lowercase.
    repo: Option<String>,
    /// What makes this delivery unique (the envelope's event id, else the comment's id, else
    /// the body's SHA-256): a retried reply or resolve is applied once.
    event_id: String,
    author: String,
    text: String,
    screenshot: Option<String>,
    browser: Vec<(String, String)>,
}

/// Handle a delivery for the `vercel` or `netlify` adapter; `None` for any other adapter.
pub fn handle(store: &Store, public_url: &str, target: &Target, adapter: &str, headers: &HeaderMap, body: &[u8]) -> Option<Response> {
    let parsed = match adapter {
        "vercel" => verify_vercel(target, headers, body).and_then(|_| vercel(body)),
        "netlify" => verify_netlify(target, headers, body).and_then(|_| netlify(body)),
        _ => return None,
    };
    // A delivery without an event or comment id is told apart by its body: a retry is the
    // same bytes.
    let parsed = parsed.map(|t| {
        t.map(|mut t| {
            if t.event_id.is_empty() {
                t.event_id = format!("sha256:{}", Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect::<String>());
            }
            t
        })
    });
    Some(inbound::respond(parsed.and_then(|t| match t {
        Some(t) => apply(store, public_url, target, t),
        None => Ok((StatusCode::OK, json!({ "skipped": "not a comment-thread event" }))),
    })))
}

// ---- signatures --------------------------------------------------------------------------

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

fn verify_vercel(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<(), Fail> {
    let Some(secret) = &target.signing_secret else { return Ok(()) };
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    let want: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    match header(headers, "x-vercel-signature") {
        Some(sig) if sig.eq_ignore_ascii_case(&want) => Ok(()),
        _ => Err((StatusCode::UNAUTHORIZED, "x-vercel-signature is missing or does not match".into())),
    }
}

fn verify_netlify(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<(), Fail> {
    let Some(secret) = &target.signing_secret else { return Ok(()) };
    let refused = || (StatusCode::UNAUTHORIZED, "X-Webhook-Signature is missing or does not match".to_string());
    let jws = header(headers, "x-webhook-signature").ok_or_else(refused)?;
    let mut parts = jws.split('.');
    let (Some(head), Some(claims), Some(sig), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(refused()) };
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let head: Json = b64.decode(head).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(refused)?;
    if head["alg"] != "HS256" {
        return Err(refused());
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(format!("{}.{claims}", jws.split('.').next().unwrap_or_default()).as_bytes());
    let sig = b64.decode(sig).map_err(|_| refused())?;
    mac.verify_slice(&sig).map_err(|_| refused())?;
    let claims: Json = b64.decode(claims).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(refused)?;
    let digest: String = Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
    if claims["iss"] != "netlify" || claims["sha256"].as_str() != Some(digest.as_str()) {
        return Err(refused());
    }
    Ok(())
}

// ---- payloads ----------------------------------------------------------------------------

fn s(v: &Json) -> Option<String> {
    v.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
}

fn https(v: &Json) -> Option<String> {
    s(v).filter(|u| u.starts_with("https://") || u.starts_with("http://"))
}

/// `owner/name` from a repository URL (`https://github.com/acme/web(.git)`) or a bare
/// `owner/name`, lowercase.
fn repo_slug(v: &str) -> Option<String> {
    let v = v.trim().trim_end_matches('/').trim_end_matches(".git");
    let path = match v.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => v.strip_prefix("git@").and_then(|r| r.split_once(':')).map(|(_, p)| p).unwrap_or(v),
    };
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    Some(format!("{owner}/{name}").to_ascii_lowercase())
}

fn person(v: &Json) -> String {
    s(&v["name"]).or_else(|| s(&v["username"])).or_else(|| s(&v["email"])).unwrap_or_else(|| "A reviewer".into())
}

fn browser(v: &Json) -> Vec<(String, String)> {
    let Some(map) = v.as_object() else { return vec![] };
    map.iter()
        .filter_map(|(k, v)| {
            let text = match v {
                Json::String(t) => t.trim().to_string(),
                Json::Number(n) => n.to_string(),
                Json::Bool(b) => b.to_string(),
                _ => return None,
            };
            (!text.is_empty()).then(|| (k.clone(), text))
        })
        .take(20)
        .collect()
}

/// Vercel's webhook envelope `{id, type, createdAt, payload}`, with the thread, the comment and
/// the deployment in `payload`. Types: `comment.created` (a new thread), `comment.replied`,
/// `comment.resolved`.
fn vercel(body: &[u8]) -> Result<Option<Thread>, Fail> {
    let v: Json = serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("the body is not JSON: {e}")))?;
    let event = match v["type"].as_str() {
        Some("comment.created") => Event::Opened,
        Some("comment.replied") => Event::Replied,
        Some("comment.resolved") => Event::Resolved,
        _ => return Ok(None),
    };
    let p = &v["payload"];
    let thread = &p["thread"];
    let comment = if p["comment"].is_object() { &p["comment"] } else { thread };
    let id = s(&thread["id"]).ok_or_else(|| (StatusCode::BAD_REQUEST, "payload.thread.id is missing".to_string()))?;
    let meta = &p["deployment"]["meta"];
    let repo = match (s(&meta["githubCommitOrg"]).or_else(|| s(&meta["githubOrg"])), s(&meta["githubCommitRepo"]).or_else(|| s(&meta["githubRepo"]))) {
        (Some(o), Some(r)) => Some(format!("{o}/{r}").to_ascii_lowercase()),
        _ => s(&p["repository"]).or_else(|| s(&p["deployment"]["repository"])).and_then(|r| repo_slug(&r)),
    };
    let event_id = s(&v["id"]).or_else(|| s(&p["comment"]["id"])).unwrap_or_default();
    Ok(Some(Thread {
        provider: "vercel",
        repo,
        event_id,
        event,
        id,
        url: https(&thread["url"]),
        deployment: https(&p["deployment"]["url"]).or_else(|| s(&p["deployment"]["url"]).map(|h| format!("https://{h}"))),
        page: https(&thread["page"]["url"]).or_else(|| https(&thread["pageUrl"])),
        branch: s(&p["deployment"]["meta"]["githubCommitRef"]).or_else(|| s(&p["deployment"]["branch"])),
        author: person(if v["type"] == "comment.resolved" { &p["resolvedBy"] } else { &comment["author"] }),
        text: s(&comment["text"]).unwrap_or_default(),
        screenshot: https(&comment["screenshotUrl"]).or_else(|| https(&thread["screenshotUrl"])),
        browser: browser(&comment["browser"]),
    }))
}

/// Netlify's collaborative deploy-preview events `{event, site_name, deploy_ssl_url, branch,
/// review_id, annotation|comment}`: `annotation.created` (a new thread with its screenshot and
/// browser metadata), `comment.created` (a reply), `annotation.resolved`.
fn netlify(body: &[u8]) -> Result<Option<Thread>, Fail> {
    let v: Json = serde_json::from_slice(body).map_err(|e| (StatusCode::BAD_REQUEST, format!("the body is not JSON: {e}")))?;
    let event = match v["event"].as_str() {
        Some("annotation.created") => Event::Opened,
        Some("comment.created") => Event::Replied,
        Some("annotation.resolved") => Event::Resolved,
        _ => return Ok(None),
    };
    let a = &v["annotation"];
    let c = if event == Event::Replied { &v["comment"] } else { a };
    let id = s(&a["id"]).or_else(|| s(&v["comment"]["annotation_id"])).ok_or_else(|| (StatusCode::BAD_REQUEST, "annotation.id is missing".to_string()))?;
    let repo = s(&v["repo_url"]).or_else(|| s(&v["site"]["build_settings"]["repo_url"])).or_else(|| s(&v["commit_url"])).and_then(|r| repo_slug(&r));
    let event_id = match event {
        Event::Opened => s(&a["id"]),
        Event::Replied => s(&v["comment"]["id"]),
        Event::Resolved => s(&a["resolved_at"]).map(|at| format!("{id}:resolved:{at}")),
    }
    .or_else(|| s(&v["id"]))
    .unwrap_or_default();
    Ok(Some(Thread {
        provider: "netlify",
        repo,
        event_id,
        event,
        id,
        url: https(&a["url"]),
        deployment: https(&v["deploy_ssl_url"]).or_else(|| https(&v["deploy_url"])),
        page: https(&a["page_url"]),
        branch: s(&v["branch"]),
        author: person(&c["author"]),
        text: s(&c["body"]).unwrap_or_default(),
        screenshot: https(&a["screenshot_url"]),
        browser: browser(&a["browser"]),
    }))
}

// ---- filing ------------------------------------------------------------------------------

fn host(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    Some(rest.split(['/', '?', '#']).next()?.split(':').next()?.to_ascii_lowercase())
}

/// The issues whose pull request this preview belongs to: a recorded preview on the same host
/// (GIT-23), else a pull request on the same branch of the same repository. Only issues the
/// address's team may be linked to: its own team's and public teams', never trashed ones.
fn pull_request_issues(store: &Store, target: &Target, thread: &Thread) -> Vec<String> {
    let hosts: Vec<String> = [&thread.deployment, &thread.page].into_iter().flatten().filter_map(|u| host(u)).collect();
    let rows: Vec<(String, String)> = store
        .with_conn(|c| {
            let mut st = c.prepare(
                "SELECT a.issue_id, COALESCE(a.metadata, '{}') FROM attachments a
                   JOIN issues i ON i.id = a.issue_id JOIN teams t ON t.id = i.team_id
                  WHERE a.kind = 'pull_request' AND i.trashed_at IS NULL AND t.deleted_at IS NULL
                    AND (i.team_id = ?1 OR COALESCE(t.private, 0) = 0)
                  ORDER BY a.created_at",
            )?;
            let r = st.query_map([&target.team_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>();
            r
        })
        .unwrap_or_default();
    let mut by_preview = vec![];
    let mut by_branch = vec![];
    for (issue, meta) in rows {
        let meta: Json = serde_json::from_str(&meta).unwrap_or(Json::Null);
        let previews = meta["previews"].as_array().cloned().unwrap_or_default();
        if previews.iter().filter_map(|p| p["url"].as_str()).filter_map(host).any(|h| hosts.contains(&h)) {
            if !by_preview.contains(&issue) {
                by_preview.push(issue);
            }
        } else if thread.branch.is_some()
            && meta["branch"].as_str() == thread.branch.as_deref()
            && thread.repo.is_some()
            && meta["repo"].as_str().and_then(repo_slug) == thread.repo
            && !by_branch.contains(&issue)
        {
            by_branch.push(issue);
        }
    }
    if by_preview.is_empty() { by_branch } else { by_preview }
}

fn provider_name(p: &str) -> &'static str {
    if p == "vercel" { "Vercel" } else { "Netlify" }
}

fn describe(t: &Thread) -> String {
    let mut out = format!("{}\n\n", t.text);
    out.push_str(&format!("Left by {} on a {} preview", t.author, provider_name(t.provider)));
    if let Some(page) = &t.page {
        out.push_str(&format!(" at {page}"));
    }
    out.push('.');
    if let Some(shot) = &t.screenshot {
        out.push_str(&format!("\n\n![Screenshot]({shot})"));
    }
    if !t.browser.is_empty() {
        out.push_str("\n\n| Browser detail | Value |\n|---|---|");
        for (k, v) in &t.browser {
            out.push_str(&format!("\n| {} | {} |", k.replace('|', "/"), v.replace('|', "/")));
        }
    }
    out
}

fn title(text: &str) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("Preview feedback");
    let mut t: String = first.chars().take(80).collect();
    if first.chars().count() > 80 {
        t.push('…');
    }
    t
}

fn comment(store: &Store, issue: &str, body: String) -> Result<(), Fail> {
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut data = Map::new();
    data.insert("issue_id".into(), json!(issue));
    data.insert("body".into(), json!(body));
    let m = Mutation { mutation_id: None, entity: "comments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data };
    store.mutate(INBOUND_USER_ID, Some("inbound"), &[m]).map(|_| ()).map_err(|e| (StatusCode::BAD_REQUEST, e.message))
}

fn issue_team(store: &Store, id: &str) -> Option<String> {
    store.with_conn(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [id], |r| r.get(0)).ok())
}

fn identifier(store: &Store, id: &str) -> String {
    store.with_conn(|c| crate::lookup::issue(c, id).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default())
}

fn apply(store: &Store, public_url: &str, target: &Target, t: Thread) -> Result<(StatusCode, Json), Fail> {
    let source = format!("{}-thread", t.provider);
    let filed = inbound::seen(store, &target.team_id, &source, &t.id);
    match (&t.event, filed) {
        (Event::Opened, None) => {}
        (Event::Opened, Some(issue)) => return Ok((StatusCode::OK, json!({ "id": issue, "identifier": identifier(store, &issue), "duplicate": true }))),
        (_, None) => return Ok((StatusCode::OK, json!({ "skipped": "this thread was never filed here" }))),
        (event, Some(issue)) => {
            // Each reply or resolve is applied once: a retried delivery (same event) answers
            // as before without a second comment. The event is recorded only after its
            // comment is written, so a failed write is applied when it is delivered again.
            let events = format!("{}-event", t.provider);
            if inbound::seen(store, &target.team_id, &events, &t.event_id).is_some() {
                return Ok((StatusCode::OK, json!({ "id": issue, "identifier": identifier(store, &issue), "commented": true, "duplicate": true })));
            }
            let body = if *event == Event::Replied {
                format!("{} replied on the {} preview:\n\n{}", t.author, provider_name(t.provider), t.text)
            } else {
                format!("{} resolved the thread on the {} preview.", t.author, provider_name(t.provider))
            };
            comment(store, &issue, body)?;
            inbound::remember(store, &target.team_id, &events, &t.event_id, &issue);
            return Ok((StatusCode::OK, json!({ "id": issue, "identifier": identifier(store, &issue), "commented": true })));
        }
    }
    let mut input = Map::new();
    input.insert("title".into(), json!(title(&t.text)));
    input.insert("description".into(), json!(describe(&t)));
    let name = provider_name(t.provider);
    let mut links = vec![];
    if let Some(u) = &t.url {
        links.push((format!("{name} comment thread"), u.clone()));
    }
    if let Some(u) = t.page.as_ref().or(t.deployment.as_ref()) {
        links.push((format!("{name} preview"), u.clone()));
    }
    let delivery = Delivery { source: Some((source, t.id.clone())), links, ..Default::default() };
    let (status, mut body) = inbound::file_issue(store, public_url, target, &input, delivery)?;
    let Some(new_issue) = body["id"].as_str().map(str::to_string) else { return Ok((status, body)) };
    let linked = pull_request_issues(store, target, &t).into_iter().filter(|i| *i != new_issue).collect::<Vec<_>>();
    if !linked.is_empty() {
        let muts: Vec<Mutation> = linked
            .iter()
            .map(|other| {
                let mut data = Map::new();
                data.insert("issue_id".into(), json!(new_issue));
                data.insert("related_issue_id".into(), json!(other));
                data.insert("type".into(), json!("related"));
                Mutation { mutation_id: None, entity: "issue_relations".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data }
            })
            .collect();
        store.mutate(INBOUND_USER_ID, Some("inbound"), &muts).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    }
    // The vendor is told about issues in the address's own team only; a link to another
    // (public) team's issue is made but not named back to it.
    let own: Vec<String> = linked.iter().filter(|i| issue_team(store, i).as_deref() == Some(target.team_id.as_str())).map(|i| identifier(store, i)).collect();
    if own.len() < linked.len() {
        body["linked_elsewhere"] = json!(linked.len() - own.len());
    }
    body["linked"] = json!(own);
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_and_hosts() {
        assert_eq!(super::title("\n  Button overlaps footer\nmore"), "Button overlaps footer");
        assert_eq!(super::title(&"x".repeat(90)).chars().count(), 81);
        assert_eq!(super::host("https://App-git-x.vercel.app:443/pricing?q=1").as_deref(), Some("app-git-x.vercel.app"));
        assert_eq!(super::repo_slug("https://github.com/Acme/Web.git").as_deref(), Some("acme/web"));
        assert_eq!(super::repo_slug("git@github.com:acme/web.git").as_deref(), Some("acme/web"));
        assert_eq!(super::repo_slug("acme/web").as_deref(), Some("acme/web"));
        assert_eq!(super::repo_slug("https://github.com/acme/web/commit/abc").as_deref(), Some("acme/web"));
    }
}
