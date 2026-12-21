//! Feedback on preview deployments: DIR-176 Vercel and DIR-335 Netlify. Both halves of each
//! integration are played here:
//!
//! - connector: the platform's signed comment-thread delivery reaches an inbound address
//!   (`/api/inbound/<token>/vercel`, `/netlify`, `preview_feedback.rs`). A new thread becomes
//!   an issue linked to the issue of the pull request the preview belongs to, found through
//!   the preview links recorded on that pull request (GIT-23) or its branch; replies become
//!   comments and resolving adds a note;
//! - client: the platform's own "convert to issue" (Vercel) or "new issue" (Netlify Drawer)
//!   signs in with OAuth, uploads the screenshot and files the issue with the thread and a link
//!   back (API-22, API-24).

use crate::bug_kit::*;
use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;

/// TNG-1 "Redesign pricing page" with its pull request, as the GitHub integration records it
/// after a deployment or deploy-bot comment (codehost.rs `merge_previews`).
fn pr_issue(s: &Server, branch: &str, previews: Value) -> Value {
    let now = tangent_server::time::format_ts(tangent_server::compat::db::now_ms());
    let previews: Vec<Value> = previews.as_array().unwrap().iter().map(|p| json!({"label": "Preview", "url": p, "provider": tangent_server::codehost::preview_provider(p.as_str().unwrap()).unwrap_or("custom"), "seen_at": now})).collect();
    s.native(&[
        m("issues", "pr-issue", "create", json!({"team_id": s.team, "title": "Redesign pricing page"})),
        m(
            "attachments",
            "pr-att",
            "create",
            json!({"issue_id": "pr-issue", "kind": "pull_request", "title": "Redesign pricing page", "url": "https://github.com/acme/web/pull/42",
                   "metadata": {"provider": "github", "repo": "acme/web", "number": 42, "branch": branch, "state": "open", "previews": previews}}),
        ),
    ]);
    s.issue("pr-issue")
}

fn related(s: &Server, issue: &str) -> Vec<String> {
    s.store.with_conn(|c| {
        let mut st = c
            .prepare("SELECT i.number, r.type FROM issue_relations r JOIN issues i ON i.id = r.related_issue_id WHERE r.issue_id = ?1 ORDER BY i.number")
            .unwrap();
        st.query_map([issue], |r| Ok(format!("TNG-{} {}", r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).unwrap().map(Result::unwrap).collect()
    })
}

fn link_titles(s: &Server, issue: &str) -> Vec<String> {
    s.attachments(issue).iter().map(|a| format!("{}|{}", a["title"].as_str().unwrap_or_default(), a["url"].as_str().unwrap_or_default())).collect()
}

fn vercel_sig(secret: &str, body: &[u8]) -> String {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn netlify_jws(secret: &str, body: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let head = b64.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let digest: String = sha2::Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect();
    let claims = b64.encode(json!({"iss": "netlify", "sha256": digest}).to_string());
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{head}.{claims}").as_bytes());
    format!("{head}.{claims}.{}", b64.encode(mac.finalize().into_bytes()))
}

fn vercel_event(ty: &str, thread: &str, text: &str, extra: Value) -> Value {
    let mut v = json!({
        "id": format!("evt_{thread}_{ty}"),
        "type": ty,
        "createdAt": 1_765_270_000_000i64,
        "payload": {
            "thread": {"id": thread, "url": format!("https://vercel.com/acme/web/comments/{thread}"), "page": {"url": "https://web-git-ada-tng-1-pricing-acme.vercel.app/pricing"}},
            "comment": {"text": text, "author": {"name": "Priya (design)", "email": "priya@acme.example"}, "screenshotUrl": "https://vercel-comments.example/shots/s1.png",
                        "browser": {"name": "Chrome", "version": "131", "os": "macOS", "viewport": "1440x900"}},
            "deployment": {"url": "web-git-ada-tng-1-pricing-acme.vercel.app", "meta": {"githubCommitRef": "ada/tng-1-pricing"}},
            "project": {"name": "web"}
        }
    });
    for (k, val) in extra.as_object().cloned().unwrap_or_default() {
        v["payload"][k] = val;
    }
    v
}

/// DIR-176 Vercel: comments on preview deployments become issues.
#[tokio::test]
async fn dir_176_vercel_preview_comments() {
    let s = Server::start().await;
    pr_issue(&s, "ada/tng-1-pricing", json!(["https://web-git-ada-tng-1-pricing-acme.vercel.app"]));
    let inbound = s.inbound(json!({"label": "Vercel previews", "signing_secret": "vercel-hook-secret", "template": {"labels": ["Feedback"]}})).await;
    let send = |body: &Value, sig: Option<String>| {
        let raw = serde_json::to_vec(body).unwrap();
        let headers: Vec<(&str, String)> = sig.map(|v| vec![("x-vercel-signature", v)]).unwrap_or_default();
        let inbound = &inbound;
        async move { inbound.adapter("vercel", "application/json", raw, &headers).await }
    };

    // Connector: a new thread on the preview.
    let opened = vercel_event("comment.created", "th_01", "Plan cards jump when toggling yearly\nThe second card shifts 8px.", json!({}));
    let raw = serde_json::to_vec(&opened).unwrap();
    assert_eq!(send(&opened, None).await.status, 401, "unsigned");
    assert_eq!(send(&opened, Some(vercel_sig("wrong", &raw))).await.status, 401, "wrong secret");
    let r = send(&opened, Some(vercel_sig("vercel-hook-secret", &raw))).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["linked"], json!(["TNG-1"]), "linked to the pull request's issue through its recorded preview");
    let issue = r.body["id"].as_str().unwrap().to_string();
    let row = s.issue(&issue);
    assert_eq!(row["title"], "Plan cards jump when toggling yearly");
    let d = row["description"].as_str().unwrap();
    assert!(d.contains("Left by Priya (design) on a Vercel preview at https://web-git-ada-tng-1-pricing-acme.vercel.app/pricing."), "{d}");
    assert!(d.contains("![Screenshot](https://vercel-comments.example/shots/s1.png)") && d.contains("| viewport | 1440x900 |"), "{d}");
    assert_eq!(related(&s, &issue), ["TNG-1 related"]);
    assert_eq!(
        link_titles(&s, &issue),
        ["Vercel comment thread|https://vercel.com/acme/web/comments/th_01", "Vercel preview|https://web-git-ada-tng-1-pricing-acme.vercel.app/pricing"]
    );
    let labels: Vec<String> = s.api_key().issues(json!({"id": {"eq": issue}})).await[0]["labels"]["nodes"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(labels, ["Feedback"], "the address presets apply");

    // A retried delivery files nothing new; a reply becomes a comment; resolving adds a note
    // but leaves the issue open.
    let again = send(&opened, Some(vercel_sig("vercel-hook-secret", &raw))).await;
    assert_eq!((again.status, again.body["duplicate"].as_bool()), (200, Some(true)));
    for ev in [
        vercel_event("comment.replied", "th_01", "Also on Safari.", json!({})),
        vercel_event("comment.resolved", "th_01", "", json!({"resolvedBy": {"name": "Ada Admin"}})),
    ] {
        let raw = serde_json::to_vec(&ev).unwrap();
        let r = send(&ev, Some(vercel_sig("vercel-hook-secret", &raw))).await;
        assert_eq!((r.status, r.body["commented"].as_bool()), (200, Some(true)), "{:?}", r.body);
    }
    assert_eq!(s.comments(&issue), ["Priya (design) replied on the Vercel preview:\n\nAlso on Safari.", "Ada Admin resolved the thread on the Vercel preview."]);
    // Vercel retries a delivery it didn't see answered: the same event (envelope id) is applied
    // once, for replies and resolves too.
    for ev in [
        vercel_event("comment.replied", "th_01", "Also on Safari.", json!({})),
        vercel_event("comment.resolved", "th_01", "", json!({"resolvedBy": {"name": "Ada Admin"}})),
    ] {
        let raw = serde_json::to_vec(&ev).unwrap();
        let r = send(&ev, Some(vercel_sig("vercel-hook-secret", &raw))).await;
        assert_eq!((r.status, r.body["duplicate"].as_bool()), (200, Some(true)), "{:?}", r.body);
    }
    assert_eq!(s.comments(&issue).len(), 2, "a retried reply or resolve adds no second comment: {:?}", s.comments(&issue));
    // A second, different reply on the same thread is its own event.
    let mut second = vercel_event("comment.replied", "th_01", "And on Firefox.", json!({}));
    second["id"] = json!("evt_th_01_reply_2");
    let r = send(&second, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&second).unwrap()))).await;
    assert_eq!(r.body["duplicate"], Value::Null, "{:?}", r.body);
    assert_eq!(s.comments(&issue).len(), 3);
    assert_ne!(s.issue(&issue)["state_id"], json!(s.state("completed")));
    // Other events are acknowledged and skipped; a reply to a thread never filed is skipped.
    let deploy = json!({"id": "evt_d", "type": "deployment.succeeded", "payload": {}});
    let r = send(&deploy, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&deploy).unwrap()))).await;
    assert_eq!((r.status, r.body["skipped"].is_string()), (200, true));
    let stray = vercel_event("comment.replied", "th_99", "?", json!({}));
    let r = send(&stray, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&stray).unwrap()))).await;
    assert_eq!(r.body["skipped"], "this thread was never filed here");
    // A thread on a preview no pull request recorded is filed, unlinked.
    let elsewhere = vercel_event("comment.created", "th_02", "Typo in footer", json!({"deployment": {"url": "web-git-main-acme.vercel.app"}}));
    let mut elsewhere = elsewhere;
    elsewhere["payload"]["thread"]["page"]["url"] = json!("https://web-git-main-acme.vercel.app/");
    let r = send(&elsewhere, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&elsewhere).unwrap()))).await;
    assert_eq!((r.status, r.body["linked"].clone()), (201, json!([])));
    // A newer preview no pull request recorded yet falls back to the branch, but only for the
    // same repository: `fix` on acme/ios is not acme/web's pull request.
    let branch_only = |thread: &str, repo: &str| {
        let mut e = vercel_event(
            "comment.created",
            thread,
            "Spacing off",
            json!({"deployment": {"url": format!("{repo}-git-ada-tng-1-pricing-acme.vercel.app"), "meta": {"githubCommitRef": "ada/tng-1-pricing", "githubCommitOrg": "acme", "githubCommitRepo": repo}}}),
        );
        e["payload"]["thread"]["page"]["url"] = json!(format!("https://{repo}-git-ada-tng-1-pricing-acme.vercel.app/"));
        e
    };
    let other_repo = branch_only("th_04", "ios");
    let r = send(&other_repo, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&other_repo).unwrap()))).await;
    assert_eq!((r.status, r.body["linked"].clone()), (201, json!([])), "same branch, another repository");
    let same_repo = branch_only("th_05", "web");
    let r = send(&same_repo, Some(vercel_sig("vercel-hook-secret", &serde_json::to_vec(&same_repo).unwrap()))).await;
    assert_eq!((r.status, r.body["linked"].clone()), (201, json!(["TNG-1"])), "same branch and repository");

    // Client: "Convert to Issue" from the thread, as Vercel's integration does it.
    let tool = oauth(&s, "Vercel", "read,write", true).await;
    let setup = tool.setup().await;
    let team = setup["teams"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let f = tool
        .send(
            &team,
            Report {
                title: "Hero headline wraps badly on mobile".into(),
                body: "**Priya (design):** The headline breaks after \"the\".\n\n**Ada Admin:** Agreed, let's balance it.".into(),
                evidence: vec![ev("Comment screenshot", PNG, "image/png", "vercel-comment.png")],
                details: details(&[("Preview", "https://web-git-ada-tng-1-pricing-acme.vercel.app/"), ("Branch", "ada/tng-1-pricing")]),
                input: json!({}),
                link: link("https://vercel.com/acme/web/comments/th_03", "Vercel comment thread", "Resolved on conversion · 2 comments", json!({"threadId": "th_03", "deployment": "web-git-ada-tng-1-pricing-acme.vercel.app"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-335 Netlify: feedback on deploy previews, linked to the tracker. The Netlify Drawer's
/// annotations arrive signed with a JWS; the issue is linked to the pull request's issue by
/// the recorded deploy preview, or by branch when no preview was recorded yet.
#[tokio::test]
async fn dir_335_netlify_deploy_preview_feedback() {
    let s = Server::start().await;
    pr_issue(&s, "ada/tng-1-pricing", json!(["https://deploy-preview-42--acme-web.netlify.app"]));
    let inbound = s.inbound(json!({"label": "Netlify previews", "signing_secret": "netlify-jws-secret"})).await;
    let send = |body: Value, secret: Option<&str>| {
        let raw = serde_json::to_vec(&body).unwrap();
        let headers: Vec<(&str, String)> = secret.map(|k| vec![("x-webhook-signature", netlify_jws(k, &raw))]).unwrap_or_default();
        let inbound = &inbound;
        async move { inbound.adapter("netlify", "application/json", raw, &headers).await }
    };
    let annotation = |id: &str, site: &str, branch: &str, text: &str| {
        json!({
            "event": "annotation.created", "site_name": "acme-web", "deploy_ssl_url": format!("https://{site}"), "branch": branch, "review_id": 42,
            "repo_url": "https://github.com/acme/web",
            "annotation": {"id": id, "url": format!("https://app.netlify.example/sites/acme-web/reviews/{id}"), "page_url": format!("https://{site}/pricing"), "body": text,
                           "author": {"name": "Leo (QA)"}, "screenshot_url": "https://netlify-drawer.example/shots/a.png",
                           "browser": {"browser": "Firefox 133", "os": "Windows 11", "screen": "1920x1080"}}
        })
    };
    let opened = annotation("an_1", "deploy-preview-42--acme-web.netlify.app", "ada/tng-1-pricing", "FAQ accordion won't close");
    assert_eq!(send(opened.clone(), None).await.status, 401);
    assert_eq!(send(opened.clone(), Some("other")).await.status, 401);
    // A JWS for a different body is refused too (the claim carries the body's SHA-256).
    let raw = serde_json::to_vec(&opened).unwrap();
    let forged = inbound.adapter("netlify", "application/json", raw.clone(), &[("x-webhook-signature", netlify_jws("netlify-jws-secret", b"{}"))]).await;
    assert_eq!(forged.status, 401);
    let r = send(opened.clone(), Some("netlify-jws-secret")).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["linked"], json!(["TNG-1"]));
    let issue = r.body["id"].as_str().unwrap().to_string();
    assert_eq!(related(&s, &issue), ["TNG-1 related"]);
    let d = s.issue(&issue)["description"].as_str().unwrap().to_string();
    assert!(d.contains("Left by Leo (QA) on a Netlify preview") && d.contains("| browser | Firefox 133 |"), "{d}");
    assert_eq!(
        link_titles(&s, &issue),
        ["Netlify comment thread|https://app.netlify.example/sites/acme-web/reviews/an_1", "Netlify preview|https://deploy-preview-42--acme-web.netlify.app/pricing"]
    );
    let reply = json!({"event": "comment.created", "branch": "ada/tng-1-pricing", "annotation": {"id": "an_1"}, "comment": {"id": "cm_1", "body": "Fixed in the next deploy?", "author": {"name": "Ada Admin"}}});
    assert_eq!(send(reply.clone(), Some("netlify-jws-secret")).await.body["commented"], true);
    assert_eq!(s.comments(&issue), ["Ada Admin replied on the Netlify preview:\n\nFixed in the next deploy?"]);
    // Retried reply and resolve deliveries are applied once (by comment id, else by body).
    assert_eq!(send(reply, Some("netlify-jws-secret")).await.body["duplicate"], true);
    let resolved = json!({"event": "annotation.resolved", "branch": "ada/tng-1-pricing", "annotation": {"id": "an_1", "author": {"name": "Ada Admin"}}});
    assert_eq!(send(resolved.clone(), Some("netlify-jws-secret")).await.body["commented"], true);
    assert_eq!(send(resolved, Some("netlify-jws-secret")).await.body["duplicate"], true);
    assert_eq!(s.comments(&issue).len(), 2, "{:?}", s.comments(&issue));
    // A newer deploy preview no pull request recorded yet: linked by the branch.
    let newer = annotation("an_2", "deploy-preview-43--acme-web.netlify.app", "ada/tng-1-pricing", "Logo blurry on retina");
    let r = send(newer, Some("netlify-jws-secret")).await;
    assert_eq!((r.status, r.body["linked"].clone()), (201, json!(["TNG-1"])));
    // The same branch name in another repository is not this pull request; without a
    // repository the branch alone links nothing.
    let mut elsewhere = annotation("an_4", "deploy-preview-7--acme-ios.netlify.app", "ada/tng-1-pricing", "Tab bar clipped");
    elsewhere["repo_url"] = json!("https://github.com/acme/ios");
    assert_eq!(send(elsewhere, Some("netlify-jws-secret")).await.body["linked"], json!([]));
    let mut unknown = annotation("an_5", "deploy-preview-8--acme-x.netlify.app", "ada/tng-1-pricing", "Typo");
    unknown.as_object_mut().unwrap().remove("repo_url");
    assert_eq!(send(unknown, Some("netlify-jws-secret")).await.body["linked"], json!([]));

    // Client: the Drawer's "New issue", signed in to the tracker, with the screenshot and the
    // browser metadata the Drawer appends.
    let tool = oauth(&s, "Netlify", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Testimonials slider autoplays too fast".into(),
                body: "Filed from the Netlify Drawer on Deploy Preview #42.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "drawer.png"), ev("Screen recording", &webm("drawer"), "video/webm", "drawer.webm")],
                details: details(&[("Deploy preview", "https://deploy-preview-42--acme-web.netlify.app/"), ("Browser", "Firefox 133"), ("OS", "Windows 11"), ("Screen", "1920x1080")]),
                input: json!({}),
                link: link("https://app.netlify.example/sites/acme-web/reviews/an_3", "Netlify Drawer feedback", "Deploy Preview #42", json!({"review": 42})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// Preview feedback is linked only to pull requests the address's team may see, and the vendor
/// is told only about issues in that team: a private team's pull request on the same preview is
/// neither linked nor named, a public team's is linked but not named.
#[tokio::test]
async fn preview_links_stay_inside_what_the_address_may_reveal() {
    let s = Server::start().await;
    let (sec, _) = tangent_server::seed::create_team(&s.store, &s.admin, "SEC", "Security", "#000").unwrap();
    let (ops, _) = tangent_server::seed::create_team(&s.store, &s.admin, "OPS", "Operations", "#000").unwrap();
    s.native(&[m("teams", &sec, "update", json!({"private": true}))]);
    for (team, n, host) in [(&sec, "sec", "app-git-sec-acme.vercel.app"), (&ops, "ops", "app-git-ops-acme.vercel.app")] {
        s.native(&[
            m("issues", &format!("{n}-issue"), "create", json!({"team_id": team, "title": format!("Secret {n} work")})),
            m(
                "attachments",
                &format!("{n}-att"),
                "create",
                json!({"issue_id": format!("{n}-issue"), "kind": "pull_request", "title": "PR", "url": format!("https://github.com/acme/{n}/pull/1"),
                       "metadata": {"provider": "github", "repo": format!("acme/{n}"), "number": 1, "branch": "hotfix", "state": "open",
                                    "previews": [{"label": "Preview", "url": format!("https://{host}"), "provider": "vercel"}]}}),
            ),
        ]);
    }
    let inbound = s.inbound(json!({"label": "Vercel previews"})).await;
    let thread = |id: &str, host: &str, repo: &str| {
        let mut e = vercel_event("comment.created", id, "Broken", json!({"deployment": {"url": host, "meta": {"githubCommitRef": "hotfix", "githubCommitOrg": "acme", "githubCommitRepo": repo}}}));
        e["payload"]["thread"]["page"]["url"] = json!(format!("https://{host}/"));
        serde_json::to_vec(&e).unwrap()
    };
    // The private team's pull request: by preview and by branch alike, nothing.
    let r = inbound.adapter("vercel", "application/json", thread("th_s", "app-git-sec-acme.vercel.app", "sec"), &[]).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["linked"], json!([]), "{:?}", r.body);
    assert!(!r.body.to_string().contains("SEC-"), "{:?}", r.body);
    assert_eq!(related(&s, r.body["id"].as_str().unwrap()), Vec::<String>::new());
    // A public team's: related, but not named to the vendor.
    let r = inbound.adapter("vercel", "application/json", thread("th_o", "app-git-ops-acme.vercel.app", "ops"), &[]).await;
    assert_eq!((r.body["linked"].clone(), r.body["linked_elsewhere"].clone()), (json!([]), json!(1)), "{:?}", r.body);
    assert!(!r.body.to_string().contains("OPS-"), "{:?}", r.body);
    let n: i64 = s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issue_relations WHERE issue_id = ?1 AND related_issue_id = 'ops-issue'", [r.body["id"].as_str().unwrap()], |r| r.get(0)).unwrap());
    assert_eq!(n, 1);
}
