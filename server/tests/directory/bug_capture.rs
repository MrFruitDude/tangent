//! Bug capture, visual feedback and screen-recording tools (wave 15), client mode. Each test
//! acts as one product the way its listing in the integration directory describes it: sign in,
//! read the setup screen, upload the evidence (API-22), file the issue with a link back to the
//! report (API-24), and, for the two-way tools, follow the issue through webhooks. The shared
//! steps and the round-trip proof are in `bug_kit.rs`. Vercel and Netlify are in `preview.rs`.
//!
//! No vendor is contacted: each test plays the vendor. Where a product publishes how it signs
//! in (OAuth, a pasted API key), the test does the same; the rest use the method their listing
//! implies (browser extensions as public PKCE clients, web services as confidential clients).

use crate::bug_kit::*;
use crate::kit::*;
use serde_json::{Value, json};

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}

/// DIR-173 Bird Eats Bug: a screen recording with the console and network logs and the system
/// details, filed as an issue that links back to the recording page.
#[tokio::test]
async fn dir_173_bird_eats_bug_recording() {
    let s = Server::start().await;
    let tool = oauth(&s, "Bird Eats Bug", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Checkout button does nothing on Safari".into(),
                body: "Recorded on the checkout page: clicking Pay leaves the spinner running.".into(),
                evidence: vec![
                    ev("Screen recording", &webm("checkout"), "video/webm", "recording.webm"),
                    ev("Console log", &console_log(&["cart loaded", "Uncaught TypeError: pay is not a function"]), "application/json", "console.json"),
                    ev("Network log", &har("https://shop.example/api/pay", 500), "application/json", "network.har"),
                ],
                details: details(&[("Browser", "Safari 18.1"), ("OS", "macOS 15.2"), ("Screen", "1512x982"), ("Page", "https://shop.example/checkout")]),
                input: json!({"labelIds": [label(&s, "Bug")], "priority": 2}),
                link: link("https://app.birdeatsbug.example/sessions/s-8841", "Bird Eats Bug recording", "0:42 · 2 errors", json!({"duration": 42, "errors": 2})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(label_names(&f.issue), ["Bug"]);
    assert_eq!(f.issue["priority"], 2);
    assert!(f.issue["description"].as_str().unwrap().contains("| Browser | Safari 18.1 |"));
}

/// DIR-175 Jam: a browser capture with the screenshot, console logs, network requests and the
/// repro steps Jam recorded, into the team, label, priority and assignee picked in Jam's form.
#[tokio::test]
async fn dir_175_jam_capture() {
    let s = Server::start().await;
    let tool = oauth(&s, "Jam", "read,write", false).await;
    let setup = tool.setup().await;
    let team = setup["teams"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let sam = setup["users"]["nodes"].as_array().unwrap().iter().find(|u| u["name"] == "Sam Lee").unwrap()["id"].as_str().unwrap().to_string();
    let f = tool
        .send(
            &team,
            Report {
                title: "Search returns stale results after filter change".into(),
                body: "**Steps to reproduce**\n1. Open /search\n2. Type `invoice`\n3. Switch the Status filter to Paid\n4. Results still show Draft invoices".into(),
                evidence: vec![
                    ev("Screenshot", PNG, "image/png", "jam-screenshot.png"),
                    ev("Console logs", &console_log(&["GET /api/search?q=invoice 200", "filter changed: paid"]), "application/json", "console.json"),
                    ev("Network requests", &har("https://app.example/api/search?q=invoice&status=paid", 200), "application/json", "network.har"),
                ],
                details: details(&[("Browser", "Chrome 131"), ("OS", "Windows 11"), ("Viewport", "1440x900"), ("URL", "https://app.example/search")]),
                input: json!({"labelIds": [label(&s, "Bug")], "priority": 3, "assigneeId": sam}),
                link: link("https://jam.example/c/7f3a21", "Jam", "Screenshot · 3 console logs · 1 request", json!({"type": "screenshot", "consoleErrors": 0})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(f.issue["assignee"]["name"], "Sam Lee");
    assert!(f.issue["description"].as_str().unwrap().contains("**Steps to reproduce**"));
}

/// DIR-180 Huddlekit: a client's comment on the live site becomes an issue; status then stays
/// in step both ways. Huddlekit creates a webhook in the workspace; when the developer closes
/// the issue, the signed Issue event tells Huddlekit to resolve the comment, and a developer's
/// comment reaches the thread. When the client reopens the comment in Huddlekit, the issue
/// moves back to started.
#[tokio::test]
async fn dir_180_huddlekit_two_way() {
    let s = Server::start().await;
    let tool = oauth(&s, "Huddlekit", "read,write,admin", true).await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = tool.api.webhook(&hook.url, &["Issue", "Comment"]).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Hero image is cropped on tablets".into(),
                body: "Client comment from Huddlekit: \"The founder's face is cut off on my iPad.\"".into(),
                evidence: vec![ev("Annotated screenshot", PNG, "image/png", "huddle-pin.png")],
                details: details(&[("Page", "https://client.example/about"), ("Device", "iPad Air"), ("Viewport", "820x1180")]),
                input: json!({}),
                link: link("https://huddlekit.example/p/acme/c/311", "Huddlekit comment", "Open · Dana (client)", json!({"commentId": "311", "status": "open"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    let issue = id(&f.issue).to_string();
    // A developer (Ada, in Tangent) replies and closes the issue.
    let ada = s.api_key();
    ada.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue, "body": "Fixed the crop on tablet widths."}})).await;
    let done = tool.state("completed").await;
    ada.ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success } }", json!({"id": issue, "s": done})).await;
    let events = hook.verified(&secret, 3).await;
    assert!(events.iter().any(|e| e["type"] == "Comment" && e["data"]["body"] == "Fixed the crop on tablet widths." && e["data"]["issueId"] == json!(issue)));
    let closed = events.iter().find(|e| e["type"] == "Issue" && e["action"] == "update" && e["data"]["id"] == json!(issue) && e["data"]["state"]["type"] == "completed").expect("the close arrives");
    // Huddlekit resolves its comment from the event and records it on its own link.
    let mut resolved = f.link.clone();
    resolved.2 = "Resolved in Tangent".into();
    resolved.3 = json!({"commentId": "311", "status": "resolved", "by": closed["data"]["state"]["name"]});
    tool.link_back(&issue, &resolved).await;
    // The client reopens the comment in Huddlekit: the issue goes back to started.
    let started = tool.state("started").await;
    tool.set_state(&issue, &started).await;
    let now = tool.issue(&issue).await;
    assert_eq!(now["state"]["type"], "started");
    let att = now["attachments"]["nodes"].as_array().unwrap().iter().find(|a| a["url"] == f.link.0.as_str()).unwrap().clone();
    assert_eq!(att["metadata"]["status"], "resolved");
}

/// DIR-181 OverlayQA: website bug capture with the screenshot and the technical details
/// (browser, OS, viewport, URL, time) that OverlayQA collects.
#[tokio::test]
async fn dir_181_overlayqa_technical_details() {
    let s = Server::start().await;
    let tool = oauth(&s, "OverlayQA", "read,issues:create", false).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Pricing toggle misaligned".into(),
                body: "The monthly/yearly toggle sits 6px below the heading.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "overlay.png")],
                details: details(&[("Browser", "Firefox 133"), ("OS", "Ubuntu 24.04"), ("Viewport", "1280x720"), ("Device pixel ratio", "2"), ("URL", "https://site.example/pricing"), ("Captured", "2026-12-09 10:14 UTC")]),
                input: json!({}),
                link: link("https://overlayqa.example/r/552", "OverlayQA report", "Firefox 133 · 1280x720", json!({"browser": "Firefox 133", "viewport": "1280x720"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    // Its grant files issues with their attachments but cannot edit other work.
    let other = s.api_key().create_issue(json!({"teamId": s.team, "title": "Someone else's issue"})).await;
    let r = tool.api.gql("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"x\" }) { success } }", json!({"id": id(&other)})).await;
    assert!(r.get("errors").is_some(), "{r}");
}

/// DIR-183 Flowsery: a bug spotted in a session replay is filed with the recording attached:
/// a clip of the replay and a link to the full session with its timeline position.
#[tokio::test]
async fn dir_183_flowsery_session_replay() {
    let s = Server::start().await;
    let tool = oauth(&s, "Flowsery", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Rage clicks on Save in profile settings".into(),
                body: "Replay shows 7 clicks on Save in 3 seconds; the request never fires.".into(),
                evidence: vec![ev("Replay clip (01:12-01:30)", &mp4("profile-save"), "video/mp4", "replay-clip.mp4"), ev("Replay thumbnail", PNG, "image/png", "replay.png")],
                details: details(&[("Session", "sess_93kd"), ("User", "visitor 1182"), ("Country", "DE"), ("Errors in session", "1")]),
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link("https://flowsery.example/replays/sess_93kd?t=72", "Flowsery session replay", "at 01:12 · 4m 05s session", json!({"sessionId": "sess_93kd", "at": 72, "duration": 245})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-186 Ybug: visual site feedback filed ready for triage. Ybug reads whether the team uses
/// triage and files into its triage state, so the report waits there to be accepted.
#[tokio::test]
async fn dir_186_ybug_ready_for_triage() {
    let s = Server::start().await;
    s.native(&[m("teams", &s.team, "update", json!({"triage_enabled": true}))]);
    let tool = oauth(&s, "Ybug", "read,write", true).await;
    let setup = tool.setup().await;
    let t = &setup["teams"]["nodes"][0];
    assert_eq!(t["triageEnabled"], true);
    let triage = t["triageIssueState"]["id"].as_str().expect("the team's triage state").to_string();
    let f = tool
        .send(
            &t["id"].as_str().unwrap().to_string(),
            Report {
                title: "Newsletter form shows success on error".into(),
                body: "Visitor feedback: \"Said thanks but I never got the email.\"".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "ybug.png")],
                details: details(&[("Browser", "Edge 131"), ("OS", "Windows 10"), ("URL", "https://site.example/blog")]),
                input: json!({"stateId": triage}),
                link: link("https://ybug.example/feedback/f-204", "Ybug feedback", "New", json!({"feedbackId": "f-204"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(f.issue["state"]["type"], "triage");
    let q = s.api_key().issues(json!({"state": {"type": {"eq": "triage"}}})).await;
    assert_eq!(q.iter().map(|i| i["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Newsletter form shows success on error"]);
}

/// DIR-187 BetterBugs: the browser extension's visual report: an annotated screenshot, the
/// last minutes of console and network activity ("rewind"), and the system details.
#[tokio::test]
async fn dir_187_betterbugs_extension() {
    let s = Server::start().await;
    let tool = oauth(&s, "BetterBugs", "read,write", false).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Avatar upload fails silently".into(),
                body: "Annotated: the upload button greys out and nothing happens.".into(),
                evidence: vec![
                    ev("Annotated screenshot", PNG, "image/png", "annotated.png"),
                    ev("Rewind recording (last 2 min)", &webm("rewind"), "video/webm", "rewind.webm"),
                    ev("Console", &console_log(&["Uncaught (in promise) 413 Payload Too Large"]), "application/json", "console.json"),
                    ev("Network", &har("https://app.example/api/avatar", 413), "application/json", "network.har"),
                ],
                details: details(&[("Browser", "Brave 1.73"), ("OS", "macOS 15"), ("Network", "wifi")]),
                input: json!({"priority": 2}),
                link: link("https://betterbugs.example/b/9921", "BetterBugs report", "4 attachments", json!({"reportId": "9921"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-190 TalkThrough: voice and sketch annotations attached to an issue that already exists:
/// it finds the issue, uploads the voice note and the sketch, posts them as a comment and adds
/// a link to the walkthrough.
#[tokio::test]
async fn dir_190_talkthrough_voice_and_sketch() {
    let s = Server::start().await;
    let existing = s.api_key().create_issue(json!({"teamId": s.team, "title": "Onboarding checklist feels long"})).await;
    let tool = oauth(&s, "TalkThrough", "read,write", true).await;
    let found = tool.issue("TNG-1").await;
    assert_eq!(found["id"], existing["id"]);
    let voice = tool.upload(&ogg("walkthrough"), "audio/ogg", "voice-note.ogg").await;
    let sketch = tool.upload(PNG, "image/png", "sketch.png").await;
    tool.comment(id(&found), &format!("Voice note (0:38): [listen]({voice})\n\n![Sketch: merge steps 2 and 3]({sketch})")).await;
    let l = link("https://talkthrough.example/t/88", "TalkThrough walkthrough", "Voice 0:38 · 1 sketch", json!({"voiceSeconds": 38, "sketches": 1}));
    let a = tool.link_back(id(&found), &l).await;
    let f = Filed {
        issue: found.clone(),
        assets: vec![voice, sketch],
        attachment: a,
        evidence: vec![ev("Voice note", &ogg("walkthrough"), "audio/ogg", "voice-note.ogg"), ev("Sketch", PNG, "image/png", "sketch.png")],
        link: l,
    };
    // The files are in the comment, not the description: check those round trips here.
    let comments = s.comments(id(&found));
    assert_eq!(comments.len(), 1);
    for (e, url) in f.evidence.iter().zip(&f.assets) {
        assert!(comments[0].contains(url.strip_prefix(&s.base).unwrap()));
        let (status, ct, bytes) = tool.fetch(url).await;
        assert_eq!((status, ct.as_str(), bytes == e.bytes), (200, e.content_type.as_str(), true));
        let sam = tangent_server::compat::create_personal_key(&s.store, &s.sam, "t").unwrap();
        assert_eq!(fetch_as(&s.http, &sam, url).await.0, 200, "used in a comment of a public team's issue");
    }
    assert_eq!(f.attachment["metadata"]["voiceSeconds"], 38);
}

/// DIR-191 Marker.io: the website feedback widget files reports into the project picked in
/// Marker.io's destination settings, with the annotated screenshot, console log and the
/// reporter's environment.
#[tokio::test]
async fn dir_191_markerio_into_projects() {
    let s = Server::start().await;
    s.native(&[m("projects", "proj-site", "create", json!({"name": "Website relaunch", "team_ids": [s.team]}))]);
    let tool = oauth(&s, "Marker.io", "read,write", true).await;
    let setup = tool.setup().await;
    let project = setup["projects"]["nodes"].as_array().unwrap().iter().find(|p| p["name"] == "Website relaunch").expect("the destination project").clone();
    let team = setup["teams"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let f = tool
        .send(
            &team,
            Report {
                title: "Footer links 404 on the German site".into(),
                body: "Reported by guest reviewer Lena via the Marker.io widget.".into(),
                evidence: vec![ev("Annotated screenshot", PNG, "image/png", "marker.png"), ev("Console log", &console_log(&["GET /de/impressum 404"]), "application/json", "console.json")],
                details: details(&[("Website", "https://site.example/de"), ("Browser", "Chrome 131"), ("OS", "macOS 15"), ("Reporter", "lena@client.example")]),
                input: json!({"projectId": project["id"], "labelIds": [label(&s, "Bug")]}),
                link: link("https://app.marker.example/i/4410", "Marker.io issue", "Lena · guest", json!({"markerId": "4410", "reporter": "lena@client.example"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(f.issue["project"]["name"], "Website relaunch");
}

/// DIR-192 BugScreen: mobile screenshots with logs and device details. The mobile SDK posts
/// files as multipart forms with a pasted API key.
#[tokio::test]
async fn dir_192_bugscreen_mobile() {
    let s = Server::start().await;
    let tool = keyed(&s, "BugScreen");
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Keyboard covers the Send button".into(),
                body: "Shaken from the chat screen.".into(),
                evidence: vec![ev_form("Screenshot", PNG, "image/png", "IMG_0042.png"), ev_form("App log", b"12:01:03 ChatView appear\n12:01:09 keyboard will show h=336\n", "text/plain", "app.log")],
                details: details(&[("Device", "iPhone 15"), ("OS", "iOS 18.2"), ("App version", "3.4.1 (812)"), ("Battery", "64%"), ("Locale", "de_DE")]),
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link("https://bugscreen.example/reports/r-77", "BugScreen report", "iPhone 15 · iOS 18.2", json!({"device": "iPhone 15", "os": "iOS 18.2"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-194 BugHerd: a client pins feedback on a web page; the pin's page, CSS selector and
/// position travel with it, and the issue links back to the pin.
#[tokio::test]
async fn dir_194_bugherd_pinned_feedback() {
    let s = Server::start().await;
    let tool = oauth(&s, "BugHerd", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Make the logo link to the home page".into(),
                body: "Pinned by the client on the header logo.".into(),
                evidence: vec![ev("Screenshot with pin", PNG, "image/png", "bugherd-pin.png")],
                details: details(&[("Page", "https://client.example/services"), ("Selector", "header > a.logo > img"), ("Pin", "x 112, y 38"), ("Browser", "Safari 18"), ("Window", "1440x900")]),
                input: json!({}),
                link: link("https://bugherd.example/projects/12/tasks/57", "BugHerd task #57", "Pinned on /services", json!({"taskId": 57, "selector": "header > a.logo > img", "x": 112, "y": 38})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(f.attachment["metadata"]["selector"], "header > a.logo > img");
}

/// DIR-195 Iteration X: browser-based bug reporting: a screenshot, a DOM snapshot and the
/// console, into the team with a priority and an assignee.
#[tokio::test]
async fn dir_195_iterationx_browser_reports() {
    let s = Server::start().await;
    let tool = oauth(&s, "Iteration X", "read,write", false).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Date picker opens behind the modal".into(),
                body: "From the staging site.".into(),
                evidence: vec![
                    ev("Screenshot", PNG, "image/png", "ix.png"),
                    ev("DOM snapshot", b"<div class=\"modal\" style=\"z-index:1000\"><input type=date></div>", "text/html", "snapshot.html"),
                    ev("Console", &console_log(&["warn: z-index stacking context"]), "application/json", "console.json"),
                ],
                details: details(&[("URL", "https://staging.example/book"), ("Browser", "Chrome 131")]),
                input: json!({"priority": 1, "assigneeId": s.admin}),
                link: link("https://iterationx.example/reports/ix-31", "Iteration X report", "staging", json!({"env": "staging"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!((f.issue["priority"].as_i64(), f.issue["assignee"]["name"].as_str()), (Some(1), Some("Ada Admin")));
}

/// DIR-197 Lay: click any element of the running app and leave feedback on it; the element's
/// selector, component and markup travel with the issue.
#[tokio::test]
async fn dir_197_lay_element_feedback() {
    let s = Server::start().await;
    let tool = oauth(&s, "Lay", "read,write", false).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Primary button label should say \"Start trial\"".into(),
                body: "Feedback on the clicked element:\n\n```html\n<button class=\"btn-primary\">Get started</button>\n```".into(),
                evidence: vec![ev("Element screenshot", PNG, "image/png", "element.png")],
                details: details(&[("Selector", "main section.hero button.btn-primary"), ("Component", "HeroCTA (src/components/Hero.tsx)"), ("Page", "https://app.example/")]),
                input: json!({}),
                link: link("https://lay.example/f/e-19", "Lay feedback", "HeroCTA", json!({"selector": "main section.hero button.btn-primary", "component": "HeroCTA"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert!(f.issue["description"].as_str().unwrap().contains("```html"));
}

/// DIR-198 Supercut: a screen recording converted into an issue: the recording's summary as
/// the description, a thumbnail, and the link to the video.
#[tokio::test]
async fn dir_198_supercut_recording_to_issue() {
    let s = Server::start().await;
    let tool = oauth(&s, "Supercut", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Export to CSV drops the last row".into(),
                body: "Summary of the recording: exported 50 rows, the file has 49. Happens with any filter.\n\nTranscript excerpt: \"...and here the last invoice is missing.\"".into(),
                evidence: vec![ev("Thumbnail", PNG, "image/png", "thumb.png"), ev("Recording", &mp4("csv-export"), "video/mp4", "supercut.mp4")],
                details: details(&[("Length", "1:54"), ("Recorded by", "Ada Admin")]),
                input: json!({}),
                link: link("https://supercut.example/v/abc123", "Supercut video", "1:54", json!({"videoId": "abc123", "seconds": 114})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-201 Shake: in-app mobile bug reports. The SDK sends the screenshot, the activity
/// history and device data as multipart uploads with the workspace's API key, and the issue
/// links to the ticket in Shake's dashboard.
#[tokio::test]
async fn dir_201_shake_in_app() {
    let s = Server::start().await;
    let tool = keyed(&s, "Shake");
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "App freezes after rotating on the map screen".into(),
                body: "Reported by shaking the device.".into(),
                evidence: vec![
                    ev_form("Screenshot", PNG, "image/png", "shake.png"),
                    ev_form("Screen recording", &mp4("rotate"), "video/mp4", "shake.mp4"),
                    ev_form("Activity history", &console_log(&["MapActivity onConfigurationChanged", "ANR in 5s"]), "application/json", "activity.json"),
                ],
                details: details(&[("Device", "Pixel 8"), ("OS", "Android 15"), ("App", "2.9.0 (290)"), ("Network", "LTE"), ("Memory free", "1.2 GB")]),
                input: json!({"priority": 1}),
                link: link("https://app.shake.example/tickets/1203", "Shake ticket #1203", "Pixel 8 · Android 15", json!({"ticket": 1203})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-204 Capture.dev: website feedback and bug capture into the tracker: a screenshot and
/// the page's environment, filed with a Feedback label.
#[tokio::test]
async fn dir_204_capturedev_feedback() {
    let s = Server::start().await;
    let tool = oauth(&s, "Capture.dev", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Testimonials carousel skips slides".into(),
                body: "Visitor feedback from the landing page.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "capture.png"), ev("Console", &console_log(&["slide 2 -> 4"]), "application/json", "console.json")],
                details: details(&[("URL", "https://site.example/"), ("Browser", "Chrome 131"), ("Viewport", "390x844")]),
                input: json!({"labelIds": [label(&s, "Feedback")]}),
                link: link("https://capture.example/r/cd-7", "Capture.dev report", "390x844", json!({"id": "cd-7"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    assert_eq!(label_names(&f.issue), ["Feedback"]);
}

/// DIR-205 Usersnap: feedback with its evidence (screenshot, console, the rating and the
/// form's custom fields) flowing into an issue.
#[tokio::test]
async fn dir_205_usersnap_evidence() {
    let s = Server::start().await;
    let tool = oauth(&s, "Usersnap", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Hard to find the cancel subscription option".into(),
                body: "Rating: 2/5\n\n\"I looked everywhere in settings.\"".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "usersnap.png"), ev("Console", &console_log(&["route /settings/billing"]), "application/json", "console.json")],
                details: details(&[("Rating", "2/5"), ("Category", "Usability"), ("Email", "sam.customer@example.org"), ("URL", "https://app.example/settings")]),
                input: json!({"labelIds": [label(&s, "Feedback")]}),
                link: link("https://usersnap.example/p/9/f/2201", "Usersnap feedback", "Rating 2/5", json!({"rating": 2, "category": "Usability"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-208 Claap: a video bug recording creates an issue with the video and its timestamped
/// notes.
#[tokio::test]
async fn dir_208_claap_video_bug() {
    let s = Server::start().await;
    let tool = oauth(&s, "Claap", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Invite email link expires immediately".into(),
                body: "0:12 opens the invite\n0:31 \"link expired\" right after sending".into(),
                evidence: vec![ev("Video", &mp4("invite"), "video/mp4", "claap.mp4"), ev("Frame at 0:31", PNG, "image/png", "frame.png")],
                details: details(&[("Duration", "0:48")]),
                input: json!({"labelIds": [label(&s, "Bug")]}),
                link: link("https://claap.example/v/clp-55", "Claap video", "0:48", json!({"video": "clp-55"})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-211 Midge: a screen capture with its console and network logs, filed as an issue.
#[tokio::test]
async fn dir_211_midge_logs() {
    let s = Server::start().await;
    let tool = oauth(&s, "Midge", "read,write", false).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Dashboard chart empty for new accounts".into(),
                body: "Captured right after sign-up.".into(),
                evidence: vec![
                    ev("Screen capture", &webm("dashboard"), "video/webm", "midge.webm"),
                    ev("Console log", &console_log(&["Uncaught TypeError: Cannot read properties of undefined (reading 'series')"]), "application/json", "console.json"),
                    ev("Network log", &har("https://app.example/api/metrics?range=30d", 204), "application/json", "network.har"),
                ],
                details: details(&[("Browser", "Arc 1.70"), ("URL", "https://app.example/dashboard")]),
                input: json!({}),
                link: link("https://midge.example/c/m-401", "Midge capture", "1 error · 1 request", json!({"errors": 1})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// DIR-213 Feedbucket: website feedback submitted into the tracker, with the reviewer's
/// screenshot and video.
#[tokio::test]
async fn dir_213_feedbucket_website_feedback() {
    let s = Server::start().await;
    let tool = oauth(&s, "Feedbucket", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Contact form sends twice".into(),
                body: "Feedback from a client reviewer.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "feedbucket.png"), ev("Video", &webm("contact"), "video/webm", "feedbucket.webm")],
                details: details(&[("Page", "https://client.example/contact"), ("Reviewer", "Tom (client)")]),
                input: json!({}),
                link: link("https://feedbucket.example/f/88123", "Feedbucket feedback", "Tom (client)", json!({"feedback": 88123})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
}

/// The kind of asset a client comments on in Drobber and TweakTick, and what each report
/// carries for it.
fn asset_reports(s: &Server, base: &str) -> Vec<(Report, &'static str)> {
    vec![
        (
            Report {
                title: "Website: menu overlaps logo at 1024px".into(),
                body: "Comment on the live site.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "site.png")],
                details: details(&[("Asset", "Website"), ("Page", "https://client.example/")]),
                input: json!({"labelIds": [label(s, "Feedback")]}),
                link: link(&format!("{base}/site/c1"), "Website comment", "client.example", json!({"asset": "website"})),
            },
            "website",
        ),
        (
            Report {
                title: "PDF: wrong phone number on page 2".into(),
                body: "Comment on the brochure PDF, page 2.".into(),
                evidence: vec![ev("Brochure (as reviewed)", &pdf("brochure v3"), "application/pdf", "brochure-v3.pdf"), ev("Page 2 markup", PNG, "image/png", "page2.png")],
                details: details(&[("Asset", "PDF"), ("Page", "2")]),
                input: json!({"labelIds": [label(s, "Feedback")]}),
                link: link(&format!("{base}/pdf/c2"), "PDF comment", "brochure-v3.pdf · page 2", json!({"asset": "pdf", "page": 2})),
            },
            "pdf",
        ),
        (
            Report {
                title: "Image: logo too close to the edge".into(),
                body: "Comment on the banner image.".into(),
                evidence: vec![ev("Banner with markup", PNG, "image/png", "banner.png")],
                details: details(&[("Asset", "Image"), ("Region", "x 20-80, y 10-40")]),
                input: json!({"labelIds": [label(s, "Feedback")]}),
                link: link(&format!("{base}/image/c3"), "Image comment", "banner.png", json!({"asset": "image"})),
            },
            "image",
        ),
        (
            Report {
                title: "Video: music too loud at 0:14".into(),
                body: "Comment on the promo cut at 0:14.".into(),
                evidence: vec![ev("Promo cut", &mp4("promo"), "video/mp4", "promo.mp4")],
                details: details(&[("Asset", "Video"), ("Timestamp", "0:14")]),
                input: json!({"labelIds": [label(s, "Feedback")]}),
                link: link(&format!("{base}/video/c4"), "Video comment", "promo.mp4 · 0:14", json!({"asset": "video", "at": 14})),
            },
            "video",
        ),
    ]
}

/// DIR-214 Drobber: client feedback on sites, PDFs, images and video becomes issues, and the
/// status comes back: Drobber subscribes to Issue events and marks the comment done when the
/// issue is completed.
#[tokio::test]
async fn dir_214_drobber_assets_two_way() {
    let s = Server::start().await;
    let tool = oauth(&s, "Drobber", "read,write,admin", true).await;
    let hook = WebhookReceiver::start().await;
    let (_, secret) = tool.api.webhook(&hook.url, &["Issue"]).await;
    let team = tool.team_id("TNG").await;
    let mut filed = vec![];
    for (r, kind) in asset_reports(&s, "https://drobber.example/p/22") {
        let f = tool.send(&team, r).await;
        check(&s, &tool, &f).await;
        assert_eq!(f.attachment["metadata"]["asset"], kind);
        filed.push(f);
    }
    assert_eq!(s.issue_count(), 4);
    // The PDF fix ships: Drobber hears it and resolves that comment only.
    let pdf_issue = id(&filed[1].issue).to_string();
    let done = tool.state("completed").await;
    s.api_key().ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success } }", json!({"id": pdf_issue, "s": done})).await;
    let events = hook.verified(&secret, 5).await;
    let completed: Vec<&Value> = events.iter().filter(|e| e["action"] == "update" && e["data"]["completedAt"].is_string()).collect();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0]["data"]["id"], json!(pdf_issue));
    // A comment reopened in Drobber reopens its issue.
    tool.set_state(&pdf_issue, &tool.state("unstarted").await).await;
    assert_eq!(tool.issue(&pdf_issue).await["state"]["type"], "unstarted");
}

/// DIR-219 Userback: visual feedback and bug capture from a website (screenshot and session
/// video) and from an app (the mobile SDK's multipart upload), into the tracker.
#[tokio::test]
async fn dir_219_userback_web_and_app() {
    let s = Server::start().await;
    let tool = oauth(&s, "Userback", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let web = tool
        .send(
            &team,
            Report {
                title: "Web: tooltip text cut off".into(),
                body: "From the website widget.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "userback-web.png"), ev("Session video", &webm("session"), "video/webm", "session.webm")],
                details: details(&[("Source", "Website"), ("URL", "https://app.example/reports")]),
                input: json!({}),
                link: link("https://userback.example/f/web-1", "Userback feedback", "Website", json!({"source": "web"})),
            },
        )
        .await;
    check(&s, &tool, &web).await;
    let app = tool
        .send(
            &team,
            Report {
                title: "App: pull to refresh does nothing".into(),
                body: "From the iOS SDK.".into(),
                evidence: vec![ev_form("Screenshot", PNG, "image/png", "userback-app.png")],
                details: details(&[("Source", "iOS app"), ("Device", "iPhone 13"), ("OS", "iOS 17.6")]),
                input: json!({}),
                link: link("https://userback.example/f/app-2", "Userback feedback", "iOS app", json!({"source": "ios"})),
            },
        )
        .await;
    check(&s, &tool, &app).await;
}

/// DIR-243 Commented: pinned feedback on web and mobile projects: a pin on a web page (with
/// its selector) and a pin on a mobile screen (with its coordinates and device), both into
/// the reviewed project.
#[tokio::test]
async fn dir_243_commented_web_and_mobile_pins() {
    let s = Server::start().await;
    s.native(&[m("projects", "proj-app", "create", json!({"name": "Mobile app v2", "team_ids": [s.team]}))]);
    let tool = oauth(&s, "Commented", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    for (title, details_, meta) in [
        ("Web pin: align pricing cards", details(&[("Platform", "Web"), ("Page", "https://app.example/pricing"), ("Selector", ".cards > .card:nth-child(2)")]), json!({"platform": "web"})),
        ("Mobile pin: tab bar icon blurry", details(&[("Platform", "iOS"), ("Screen", "Home"), ("Pin", "x 0.72, y 0.95"), ("Device", "iPhone 15 Pro")]), json!({"platform": "ios", "x": 0.72, "y": 0.95})),
    ] {
        let f = tool
            .send(
                &team,
                Report {
                    title: title.into(),
                    body: "Pinned comment from Commented.".into(),
                    evidence: vec![ev("Pinned screenshot", PNG, "image/png", "pin.png")],
                    details: details_,
                    input: json!({"projectId": "proj-app"}),
                    link: link(&format!("https://commented.example/pins/{}", meta["platform"].as_str().unwrap()), "Commented pin", "Mobile app v2", meta),
                },
            )
            .await;
        check(&s, &tool, &f).await;
        assert_eq!(f.issue["project"]["name"], "Mobile app v2");
    }
}

/// DIR-247 Hotjar: report an issue from a recording or a heatmap: the recording link with the
/// moment it shows, and the heatmap snapshot.
#[tokio::test]
async fn dir_247_hotjar_recordings_and_heatmaps() {
    let s = Server::start().await;
    let tool = oauth(&s, "Hotjar", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let from_recording = tool
        .send(
            &team,
            Report {
                title: "Users miss the Continue button below the fold".into(),
                body: "From a recording: the visitor scrolls up and down for 20s.".into(),
                evidence: vec![],
                details: details(&[("Recording", "rec 4482 at 0:51"), ("Device", "Mobile"), ("Country", "FR")]),
                input: json!({}),
                link: link("https://insights.hotjar.example/r?site=1&recording=4482&t=51", "Hotjar recording", "0:51 · Mobile", json!({"recording": 4482, "at": 51})),
            },
        )
        .await;
    check(&s, &tool, &from_recording).await;
    let from_heatmap = tool
        .send(
            &team,
            Report {
                title: "Nobody clicks the comparison table".into(),
                body: "From the click heatmap of /plans (last 30 days).".into(),
                evidence: vec![ev("Heatmap snapshot", PNG, "image/png", "heatmap.png")],
                details: details(&[("Heatmap", "/plans · clicks · 30 days"), ("Sessions", "3,120")]),
                input: json!({}),
                link: link("https://insights.hotjar.example/heatmaps/77", "Hotjar heatmap", "/plans · clicks", json!({"heatmap": 77})),
            },
        )
        .await;
    check(&s, &tool, &from_heatmap).await;
}

/// DIR-274 Screenpresso: the desktop capture tool reports an issue with its screenshot and
/// video embedded, signed in with a personal API key.
#[tokio::test]
async fn dir_274_screenpresso_embedded_media() {
    let s = Server::start().await;
    let tool = keyed(&s, "Screenpresso");
    let team = tool.team_id("TNG").await;
    let f = tool
        .send(
            &team,
            Report {
                title: "Installer window too small on 4K".into(),
                body: "Captured with Screenpresso.".into(),
                evidence: vec![ev("Screenshot", PNG, "image/png", "Screenpresso_2026-12-09.png"), ev("Video", &mp4("installer"), "video/mp4", "Screenpresso_2026-12-09.mp4")],
                details: details(&[]),
                input: json!({}),
                link: link("https://screenpresso.example/share/sp-3", "Screenpresso capture", "image + video", json!({"items": 2})),
            },
        )
        .await;
    check(&s, &tool, &f).await;
    let d = f.issue["description"].as_str().unwrap();
    assert!(d.contains("![Screenshot]("), "the screenshot is embedded as an image: {d}");
}

/// DIR-308 Feeduna: the visual feedback widget holds submissions for review; only the ones a
/// reviewer approves (and may edit) are sent to the tracker. Rejected feedback never becomes
/// an issue.
#[tokio::test]
async fn dir_308_feeduna_review_before_sending() {
    let s = Server::start().await;
    let tool = oauth(&s, "Feeduna", "read,issues:create", true).await;
    let team = tool.team_id("TNG").await;
    // Three submissions wait in Feeduna's review queue; nothing reaches Tangent yet.
    let queue = [("dark mode plz", true, "Add a dark mode"), ("asdf", false, ""), ("Map pin wrong for Berlin store", true, "Store locator: Berlin pin in the wrong place")];
    assert_eq!(s.issue_count(), 0);
    let mut sent = vec![];
    for (i, (raw, approved, edited)) in queue.iter().enumerate() {
        if !approved {
            continue;
        }
        let f = tool
            .send(
                &team,
                Report {
                    title: edited.to_string(),
                    body: format!("Reviewed and approved in Feeduna.\n\nOriginal submission: \"{raw}\""),
                    evidence: vec![ev("Screenshot", PNG, "image/png", "feeduna.png")],
                    details: details(&[("Status in Feeduna", "Approved"), ("Reviewer", "Ada Admin")]),
                    input: json!({"labelIds": [label(&s, "Feedback")]}),
                    link: link(&format!("https://feeduna.example/f/{i}"), "Feeduna feedback", "Approved", json!({"approved": true})),
                },
            )
            .await;
        check(&s, &tool, &f).await;
        sent.push(f.issue["title"].as_str().unwrap().to_string());
    }
    assert_eq!(s.issue_count(), 2);
    assert_eq!(sent, ["Add a dark mode", "Store locator: Berlin pin in the wrong place"]);
    assert!(s.api_key().find_issues("asdf").await.is_empty(), "rejected feedback is never sent");
}

/// DIR-356 TweakTick: client feedback on sites, images, PDFs and video becomes issues, one per
/// comment, each with the asset it is about.
#[tokio::test]
async fn dir_356_tweaktick_assets() {
    let s = Server::start().await;
    let tool = oauth(&s, "TweakTick", "read,write", true).await;
    let team = tool.team_id("TNG").await;
    let mut kinds = vec![];
    for (r, _) in asset_reports(&s, "https://tweaktick.example/review/5") {
        let f = tool.send(&team, r).await;
        check(&s, &tool, &f).await;
        kinds.push(f.attachment["metadata"]["asset"].as_str().unwrap().to_string());
    }
    assert_eq!(kinds, ["website", "pdf", "image", "video"]);
    assert_eq!(s.api_key().issues(json!({"labels": {"name": {"eq": "Feedback"}}})).await.len(), 4);
}
