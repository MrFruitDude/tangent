//! Inbound vendor adapters and email intake: one scenario per directory row.

use crate::kit::*;
use serde_json::{Value, json};

fn description(s: &Server, identifier: &str) -> String {
    s.issue(identifier)["description"].as_str().unwrap_or_default().to_string()
}

fn links(s: &Server, issue_id: &str) -> Vec<(String, String)> {
    s.attachments(issue_id).iter().filter(|a| a["kind"] == "link").map(|a| (a["title"].as_str().unwrap_or("").to_string(), a["url"].as_str().unwrap_or("").to_string())).collect()
}

/// DIR-144 Tally: a new Tally form response creates an issue.
#[tokio::test]
async fn dir_144_tally() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Tally bug form", "signing_secret": "tally-signing-secret", "template": {"labels": ["Bug"]}})).await;
    let body = fixture("directory/tally.json");
    let (_, b64) = hmac("tally-signing-secret", &body);

    // The address has a signing secret: unsigned and wrongly signed deliveries are refused.
    assert_eq!(inbound.adapter("tally", "application/json", body.clone(), &[]).await.status, 401);
    assert_eq!(inbound.adapter("tally", "application/json", body.clone(), &[("tally-signature", "AAAA".into())]).await.status, 401);
    assert_eq!(s.issue_count(), 0);

    let r = inbound.adapter("tally", "application/json", body.clone(), &[("tally-signature", b64.clone())]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(r.body["identifier"], "TNG-1");
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Export button does nothing on Safari", "the Summary answer names the issue");
    assert_eq!(issue["label_ids"], json!(["bug"]), "the address preset applies");
    assert_eq!(issue["creator_id"], "system-inbound");
    let d = description(&s, "TNG-1");
    for expected in ["**Email:** pat@customer.test", "**Severity:** Blocking", "**Browsers:** Safari, Firefox", "**How bad:** 4", "**Experience:** Support: Good", "**Screenshot:** export.png", "(Tally)"] {
        assert!(d.contains(expected), "description has {expected:?}: {d}");
    }
    assert!(!d.contains("Browsers (Safari)"), "per-option checkbox entries are folded into the main answer");
    let l = links(&s, issue["id"].as_str().unwrap());
    assert!(l.contains(&("Screenshot: export.png".into(), "https://storage.tally.test/export.png".into())), "{l:?}");
    assert!(l.iter().any(|(t, u)| t == "Tally response" && u.starts_with("https://tally.so/forms/VwbNEw/submissions/2wgx4n/preview")));

    // Tally retries until it gets a 2xx: a redelivery returns the first issue.
    let r = inbound.adapter("tally", "application/json", body, &[("tally-signature", b64)]).await;
    assert_eq!((r.status, r.body["duplicate"].clone(), r.body["identifier"].clone()), (200, json!(true), json!("TNG-1")));
    assert_eq!(s.issue_count(), 1);

    // Other event types are acknowledged, not filed.
    let ping = json!({"eventId": "x", "eventType": "PING", "data": {}}).to_string().into_bytes();
    let (_, sig) = hmac("tally-signing-secret", &ping);
    let r = inbound.adapter("tally", "application/json", ping, &[("tally-signature", sig)]).await;
    assert_eq!(r.status, 200);
    assert!(r.body["skipped"].is_string());
    assert_eq!(inbound.adapter("typeform-ish", "application/json", b"{}".to_vec(), &[]).await.status, 404, "unknown adapters are 404");
}

/// DIR-137 Jotform: submissions (with signatures and uploads) become issues; a later
/// delivery for the same submission, such as a workflow step, is added to that issue.
#[tokio::test]
async fn dir_137_jotform() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Jotform onboarding"})).await;
    let f = fixture_json("directory/jotform.json");
    let parts: Vec<(String, String)> = f.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
    let refs: Vec<(&str, Option<&str>, Option<&str>, &[u8])> = parts.iter().map(|(k, v)| (k.as_str(), None, None, v.as_bytes())).collect();
    let (ct, body) = multipart(&refs);

    let r = inbound.adapter("jotform", &ct, body.clone(), &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Set up SSO", "the Request answer names the issue");
    let d = description(&s, "TNG-1");
    for expected in ["**Company:** Northwind", "**Contact email:** ops@northwind.test", "**Full name:** Ola Nord", "Jotform submission 5264586364403223222 on Vendor onboarding"] {
        assert!(d.contains(expected), "{expected:?} in {d}");
    }
    assert!(!d.contains("slug"), "Jotform's internal fields are left out");
    let l = links(&s, issue["id"].as_str().unwrap());
    assert!(l.iter().any(|(t, u)| t == "Signature" && u.ends_with("/signature.png")), "the e-signature is attached: {l:?}");
    assert!(l.iter().any(|(t, u)| t == "Documents 1" && u.ends_with("/w9.pdf")));

    // The same submission again (edited, or moved on by a workflow): one issue, plus a comment.
    let r = inbound.adapter("jotform", &ct, body, &[]).await;
    assert_eq!((r.status, r.body["duplicate"].clone(), r.body["commented"].clone()), (200, json!(true), json!(true)));
    assert_eq!(s.issue_count(), 1);
    let comments = s.comments(issue["id"].as_str().unwrap());
    assert_eq!(comments.len(), 1);
    assert!(comments[0].contains("sent this submission again"));

    // Without rawRequest, the `pretty` summary is read.
    let (ct, body) = multipart(&[("formID", None, None, b"1"), ("submissionID", None, None, b"99"), ("formTitle", None, None, b"Quick"), ("pretty", None, None, b"Name:Ann, Topic:Broken link")]);
    let r = inbound.adapter("jotform", &ct, body, &[]).await;
    assert_eq!(r.status, 201);
    assert_eq!(s.issue("TNG-2")["title"], "Broken link");
}

/// DIR-137 Jotform workflows: the Webhook element of a Jotform workflow, placed after an
/// approval's Approve or Deny outcome (or any other step), posts the documented key/value body.
/// On a submission already filed it becomes a comment on that issue; a workflow event for a
/// submission Tangent hasn't seen files an issue of its own. A retried event lands once.
#[tokio::test]
async fn dir_137_jotform_workflow_and_approval_events() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Jotform onboarding"})).await;
    let f = fixture_json("directory/jotform.json");
    let parts: Vec<(String, String)> = f.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
    let refs: Vec<(&str, Option<&str>, Option<&str>, &[u8])> = parts.iter().map(|(k, v)| (k.as_str(), None, None, v.as_bytes())).collect();
    let (ct, body) = multipart(&refs);
    assert_eq!(inbound.adapter("jotform", &ct, body, &[]).await.status, 201);
    let issue = s.issue("TNG-1");
    let id = issue["id"].as_str().unwrap().to_string();

    // The approval step approves it: JSON body, as the Webhook element's key/value pairs.
    let approved = fixture("directory/jotform-workflow-approved.json");
    let r = inbound.adapter("jotform", "application/json", approved.clone(), &[]).await;
    assert_eq!((r.status, r.body["identifier"].clone(), r.body["commented"].clone()), (200, json!("TNG-1"), json!(true)), "{}", r.body);
    let comments = s.comments(&id);
    assert_eq!(comments.len(), 1, "{comments:?}");
    assert!(comments[0].contains("Manager approval: Approved by Dana Lee"), "{}", comments[0]);
    assert!(comments[0].contains("Budget fits this quarter."), "{}", comments[0]);
    // Jotform retries: still one comment.
    let r = inbound.adapter("jotform", "application/json", approved, &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(s.comments(&id).len(), 1, "a retried event lands once");

    // A later step, form-encoded this time (the element's body may arrive either way).
    let form = "event=workflow&step=Security+review&outcome=denied&submissionID=5264586364403223222&formTitle=Vendor+onboarding&actor=Sam+Ortiz&note=Needs+a+DPA+first";
    let r = inbound.adapter("jotform", "application/x-www-form-urlencoded", form.as_bytes().to_vec(), &[]).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let comments = s.comments(&id);
    assert_eq!(comments.len(), 2);
    assert!(comments[1].contains("Security review: Denied by Sam Ortiz") && comments[1].contains("Needs a DPA first"), "{}", comments[1]);
    assert_eq!(s.issue_count(), 1);

    // A workflow event for a submission never filed files its own issue, and later events on
    // that submission comment on it.
    let fresh = r#"{"event":"workflow","step":"Finance approval","outcome":"approved","submissionID":"777","formTitle":"Purchase request","actor":"Kim Park","Item":"Standing desks","Quantity":"4"}"#;
    let r = inbound.adapter("jotform", "application/json", fresh.as_bytes().to_vec(), &[]).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("TNG-2")), "{}", r.body);
    let t = s.issue("TNG-2");
    assert_eq!(t["title"], "Purchase request: Finance approval approved");
    let d = description(&s, "TNG-2");
    for expected in ["**Item:** Standing desks", "**Quantity:** 4", "Finance approval: Approved by Kim Park", "Jotform submission 777 on Purchase request"] {
        assert!(d.contains(expected), "{expected:?} in {d}");
    }
    let done = r#"{"event":"workflow","step":"Order placed","outcome":"completed","submissionID":"777","formTitle":"Purchase request"}"#;
    let r = inbound.adapter("jotform", "application/json", done.as_bytes().to_vec(), &[]).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (200, json!("TNG-2")));
    assert!(s.comments(t["id"].as_str().unwrap())[0].contains("Order placed: Completed"));

    // Without a submission id there is nothing to attach it to.
    let r = inbound.adapter("jotform", "application/json", br#"{"event":"workflow","step":"x","outcome":"approved"}"#.to_vec(), &[]).await;
    assert_eq!(r.status, 400);
}

/// DIR-131 Fillout: custom intake form submissions create issues.
#[tokio::test]
async fn dir_131_fillout() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"template": {"labels": ["Feedback"], "priority": "low"}})).await;
    let wrapped = fixture("directory/fillout.json");
    let r = inbound.adapter("fillout", "application/json", wrapped.clone(), &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Bulk edit due dates");
    assert_eq!((issue["priority"].clone(), issue["label_ids"].clone()), (json!(4), json!(["feedback"])));
    let d = description(&s, "TNG-1");
    for expected in ["**Why:** We move 40 issues every sprint.", "**Plan:** Business", "**Score:** 8", "URL parameters: ref=changelog", "on Feature request"] {
        assert!(d.contains(expected), "{expected:?} in {d}");
    }
    assert!(links(&s, issue["id"].as_str().unwrap()).contains(&("Mockup: mock.pdf".into(), "https://files.fillout.test/mock.pdf".into())));

    // The unwrapped shape (a webhook made through Fillout's API sends the submission itself).
    let v: Value = serde_json::from_slice(&wrapped).unwrap();
    let mut sub = v["submission"].clone();
    assert_eq!(inbound.adapter("fillout", "application/json", sub.to_string().into_bytes(), &[]).await.body["duplicate"], true, "same submissionId");
    sub["submissionId"] = json!("another-id");
    let r = inbound.adapter("fillout", "application/json", sub.to_string().into_bytes(), &[]).await;
    assert_eq!((r.status, r.body["identifier"].clone()), (201, json!("TNG-2")));
}

/// DIR-287 Formspree: form submissions become issues.
#[tokio::test]
async fn dir_287_formspree() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({})).await;
    let body = fixture("directory/formspree.json");
    let r = inbound.adapter("formspree", "application/json", body.clone(), &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-1")["title"], "Pricing page typo", "`_subject` names the issue");
    let d = description(&s, "TNG-1");
    assert!(d.contains("**Message:** The annual plan says 'per mnth'.") && d.contains("**Email:** robin@site.test") && d.contains("Formspree form xkndqpzw"), "{d}");
    assert!(!d.contains("_date"));
    // Formspree retries up to ten times and sends no id: identical deliveries file once.
    assert_eq!(inbound.adapter("formspree", "application/json", body, &[]).await.body["duplicate"], true);
    assert_eq!(s.issue_count(), 1);
    assert_eq!(inbound.adapter("formspree", "application/json", b"{\"form\": \"x\"}".to_vec(), &[]).await.status, 400);
}

/// DIR-170 Formcrafts: intake forms create issues (Form and JSON webhook formats, signed).
#[tokio::test]
async fn dir_170_formcrafts() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"signing_secret": "formcrafts-key-1"})).await;
    let form = fixture("directory/formcrafts.txt");
    let (hex, _) = hmac("formcrafts-key-1", &form);
    assert_eq!(inbound.adapter("formcrafts", "application/x-www-form-urlencoded", form.clone(), &[]).await.status, 401);
    let r = inbound.adapter("formcrafts", "application/x-www-form-urlencoded", form, &[("x-formcrafts-signature", hex)]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    assert_eq!(s.issue("TNG-1")["title"], "Cannot invite teammates");
    let d = description(&s, "TNG-1");
    assert!(d.contains("**Details:** Invite emails never arrive.") && d.contains("Formcrafts response fc_8812 on Support intake") && d.contains("Page: https://app.formcrafts.com/abcd1234"), "{d}");

    let json_body = fixture("directory/formcrafts.json");
    let (_, b64) = hmac("formcrafts-key-1", &json_body);
    let r = inbound.adapter("formcrafts", "application/json", json_body, &[("x-formcrafts-signature", b64)]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-2");
    assert_eq!(issue["title"], "SSO login loops");
    assert!(links(&s, issue["id"].as_str().unwrap()).iter().any(|(t, _)| t == "Upload: har.json"));
}

/// DIR-117 Survicate: survey responses become issues; later answers to the same response are
/// added as comments, and a retried delivery is not applied twice.
#[tokio::test]
async fn dir_117_survicate() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"signing_secret": "survicate-signing", "template": {"labels": ["Feedback"]}})).await;
    let send = |name: &'static str| {
        let body = fixture(&format!("directory/{name}"));
        let (hex, _) = hmac("survicate-signing", &body);
        (body, hex)
    };
    let (first, sig1) = send("survicate-answered.json");
    assert_eq!(inbound.adapter("survicate", "application/json", first.clone(), &[("hmac", "0".repeat(64))]).await.status, 401);
    let r = inbound.adapter("survicate", "application/json", first.clone(), &[("hmac", sig1.clone())]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Satisfaction: response from jo@customer.test");
    assert!(description(&s, "TNG-1").contains("**How would you rate our customer service?:** Poor (Waited three days)"));

    // The next answer of the same response: a comment on the same issue.
    let (second, sig2) = send("survicate-answered-2.json");
    let r = inbound.adapter("survicate", "application/json", second.clone(), &[("hmac", sig2.clone())]).await;
    assert_eq!((r.status, r.body["commented"].clone()), (200, json!(true)));
    // A retry of that delivery (same messageId) changes nothing.
    let r = inbound.adapter("survicate", "application/json", second, &[("hmac", sig2)]).await;
    assert_eq!((r.status, r.body["commented"].clone()), (200, json!(false)));
    let comments = s.comments(issue["id"].as_str().unwrap());
    assert_eq!(comments, vec!["**What should we fix first?:** Reply faster to tickets".to_string()]);

    // A completed response with all its answers.
    let (done, sig3) = send("survicate-completed.json");
    let r = inbound.adapter("survicate", "application/json", done, &[("hmac", sig3)]).await;
    assert_eq!(r.status, 201);
    let d = description(&s, "TNG-2");
    assert!(d.contains("**How would you rate our customer service?:** Great") && d.contains("**What should we fix first?:** Dark mode in the editor"), "{d}");
    assert_eq!(s.issue("TNG-2")["label_ids"], json!(["feedback"]));
}

/// DIR-135 Training Enquiry Intake: a course enquiry form on a website becomes an issue, with
/// the address's presets, and the visitor is sent back to the site.
#[tokio::test]
async fn dir_135_course_enquiry() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Course enquiries", "template": {"title_prefix": "Course enquiry: ", "labels": ["Feedback"], "assignee": "sam@example.com"}})).await;
    let body = serde_urlencoded::to_string([
        ("_form", "Course enquiry"),
        ("subject", "Rust for teams, March cohort"),
        ("name", "Mina Park"),
        ("email", "mina@school.test"),
        ("course_interest", "Rust for teams"),
        ("group_size", "12"),
        ("_next", "https://training.example/thanks"),
    ])
    .unwrap();
    let r = inbound.adapter("form", "application/x-www-form-urlencoded", body.into_bytes(), &[]).await;
    assert_eq!(r.status, 303, "a browser post is redirected back");
    assert_eq!(r.location.as_deref(), Some("https://training.example/thanks"));
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Course enquiry: Rust for teams, March cohort");
    assert_eq!(issue["assignee_id"], json!(s.sam));
    let d = description(&s, "TNG-1");
    assert!(d.contains("**Course interest:** Rust for teams") && d.contains("**Group size:** 12") && d.contains("Sent from Course enquiry."), "{d}");
}

/// DIR-291 WeInc: website form entries (with uploads) become issues; spam is dropped.
#[tokio::test]
async fn dir_291_website_form() {
    let s = Server::start().await;
    let inbound = s.inbound(json!({"label": "Website contact"})).await;
    let (ct, body) = multipart(&[
        ("name", None, None, b"Leo"),
        ("email", None, None, b"leo@visitor.test"),
        ("message", None, None, b"The contact page map is broken."),
        ("screenshot", Some("map.png"), Some("image/png"), b"\x89PNG fake bytes"),
        ("_gotcha", None, None, b""),
    ]);
    let r = inbound.adapter("form", &ct, body, &[]).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Website form: response from Leo");
    let files: Vec<Value> = s.attachments(issue["id"].as_str().unwrap()).into_iter().filter(|a| a["kind"] == "file").collect();
    assert_eq!(files.len(), 1, "the upload is stored and attached");
    let file_id = files[0]["file_id"].as_str().unwrap();
    let res = s.http.get(format!("{}/api/files/{file_id}", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"\x89PNG fake bytes");

    // A bot fills the hidden honeypot: acknowledged, nothing filed.
    let spam = serde_urlencoded::to_string([("name", "x"), ("message", "cheap pills"), ("_gotcha", "http://spam")]).unwrap();
    let r = inbound.adapter("form", "application/x-www-form-urlencoded", spam.into_bytes(), &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(s.issue_count(), 1);
}

/// DIR-120 Create issues via email: per-team and per-template addresses turn emails into
/// issues, with attachments uploaded and attached.
#[tokio::test]
async fn dir_120_email_addresses() {
    let s = Server::start().await;
    // One plain address for the team, one with a template of presets.
    let team = s.inbound(json!({"label": "TNG email", "email_alias": "tng"})).await;
    let bugs = s.inbound(json!({"label": "Bug email", "email_alias": "tng-bugs", "template": {"title_prefix": "[Email] ", "labels": ["Bug"], "priority": "high"}})).await;
    assert_eq!(team.created["email_address"], format!("tng@{EMAIL_DOMAIN}"));
    assert_eq!(bugs.created["email_address"], format!("tng-bugs@{EMAIL_DOMAIN}"));
    let listed: Value = body_json(s.http.get(format!("{}/api/inbound-tokens", s.base)).bearer_auth(&s.token).send().await.unwrap()).await;
    assert!(listed["tokens"].as_array().unwrap().iter().any(|t| t["email_address"] == format!("tng-bugs@{EMAIL_DOMAIN}") && t["template"]["priority"] == "high"));
    // Aliases are unique.
    let res = s.http.post(format!("{}/api/inbound-tokens", s.base)).bearer_auth(&s.token).body(json!({"team": "TNG", "email_alias": "tng"}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 409);

    // Postmark: the intake secret is required.
    let body = fixture("directory/postmark.json");
    assert_eq!(s.email("postmark", "", "application/json", body.clone()).await.0, 401);
    assert_eq!(s.email("postmark", "key=wrong", "application/json", body.clone()).await.0, 401);
    let (status, reply) = s.email("postmark", &format!("key={EMAIL_SECRET}"), "application/json", body.clone()).await;
    assert_eq!(status, 201, "{reply}");
    assert_eq!(reply["address"], format!("tng-bugs+urgent@{EMAIL_DOMAIN}"), "a +tag still reaches the address");
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "[Email] Sync stalls after sleep", "template prefix, reply prefix removed");
    assert_eq!((issue["priority"].clone(), issue["label_ids"].clone()), (json!(2), json!(["bug"])));
    let d = description(&s, "TNG-1");
    assert!(d.contains("nothing syncs until I restart the app") && d.contains("Emailed by Pat Customer <pat@customer.test>"), "{d}");
    let files: Vec<Value> = s.attachments(issue["id"].as_str().unwrap()).into_iter().filter(|a| a["kind"] == "file").collect();
    assert_eq!(files.len(), 2, "both attachments are stored through files.rs");
    let log_id = files.iter().map(|f| f["file_id"].as_str().unwrap().to_string()).find(|id| {
        s.store.with_conn(|c| c.query_row("SELECT filename FROM files WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap()) == "sync.log"
    });
    let res = s.http.get(format!("{}/api/files/{}", s.base, log_id.unwrap())).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), "09:01 ws closed\n09:02 retry\n");

    // Basic auth works too; the same Message-ID is not filed twice, and leaves no stray files.
    let files = |s: &Server| s.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM files", [], |r| r.get::<_, i64>(0))).unwrap();
    let before = files(&s);
    let res = s.http.post(format!("{}/api/inbound-email/postmark", s.base)).basic_auth("postmark", Some(EMAIL_SECRET)).body(body).send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(body_json(res).await["duplicate"], true);
    assert_eq!(files(&s), before, "a redelivery adds no file rows");

    // Mailgun's forward(): multipart, verified by its signature (the intake secret is the key).
    let now = (s.store.now_ms() / 1000).to_string();
    let sig = tangent_server::email_intake::mailgun_signature(EMAIL_SECRET, &now, "tok123");
    let (ct, mg) = multipart(&[
        ("recipient", None, None, b"tng@intake.tangent.test"),
        ("sender", None, None, b"lee@customer.test"),
        ("from", None, None, b"Lee <lee@customer.test>"),
        ("subject", None, None, b"Dark mode request"),
        ("body-plain", None, None, b"Please add a dark theme."),
        ("Message-Id", None, None, b"<mg-1@customer.test>"),
        ("timestamp", None, None, now.as_bytes()),
        ("token", None, None, b"tok123"),
        ("signature", None, None, sig.as_bytes()),
        ("attachment-1", Some("mock.txt"), Some("text/plain"), b"mock"),
    ]);
    let (status, reply) = s.email("mailgun", "", &ct, mg.clone()).await;
    assert_eq!(status, 201, "{reply}");
    let plain = s.issue("TNG-2");
    assert_eq!(plain["title"], "Dark mode request", "the team address has no presets");
    assert_eq!(plain["label_ids"], json!([]));
    assert_eq!(s.attachments(plain["id"].as_str().unwrap()).len(), 1);
    let forged = String::from_utf8(mg).unwrap().replace(&sig, &"0".repeat(64));
    assert_eq!(s.email("mailgun", "", &ct, forged.into_bytes()).await.0, 401);
    // A correctly signed post from an hour ago is a replay.
    let old = (s.store.now_ms() / 1000 - 3600).to_string();
    let old_sig = tangent_server::email_intake::mailgun_signature(EMAIL_SECRET, &old, "tok-old");
    let (ct, replay) = multipart(&[
        ("recipient", None, None, b"tng@intake.tangent.test"),
        ("from", None, None, b"Lee <lee@customer.test>"),
        ("subject", None, None, b"Replayed"),
        ("body-plain", None, None, b"Old."),
        ("Message-Id", None, None, b"<mg-old@customer.test>"),
        ("timestamp", None, None, old.as_bytes()),
        ("token", None, None, b"tok-old"),
        ("signature", None, None, old_sig.as_bytes()),
    ]);
    assert_eq!(s.email("mailgun", "", &ct, replay).await.0, 401);

    // Unknown aliases and other domains are not filed.
    let mut other: Value = fixture_json("directory/postmark.json");
    other["OriginalRecipient"] = json!("nobody@intake.tangent.test");
    other["ToFull"] = json!([{"Email": "tng@elsewhere.test"}]);
    other["To"] = json!("tng@elsewhere.test");
    other["Headers"] = json!([]);
    other["MessageID"] = json!("other-1");
    assert_eq!(s.email("postmark", &format!("key={EMAIL_SECRET}"), "application/json", other.to_string().into_bytes()).await.0, 404);
    assert_eq!(s.issue_count(), 2);
}

/// DIR-157 Quicktion: forwarded emails become issues under the original subject and sender.
#[tokio::test]
async fn dir_157_forwarded_email() {
    let s = Server::start().await;
    s.inbound(json!({"label": "Support email", "email_alias": "tng-support"})).await;

    // Forwarded as an attachment (message/rfc822), posted raw by a mail worker.
    let raw = fixture("directory/forwarded-attached.eml");
    let (status, reply) = s.email("raw", &format!("key={EMAIL_SECRET}"), "message/rfc822", raw).await;
    assert_eq!(status, 201, "{reply}");
    let issue = s.issue("TNG-1");
    assert_eq!(issue["title"], "Export is empty – CSV", "the original's encoded subject");
    let d = description(&s, "TNG-1");
    assert!(d.starts_with("Customer report below, can we take this?"), "the forwarder's note comes first: {d}");
    assert!(d.contains("The CSV export has no rows since Friday. Café team is blocked."), "{d}");
    assert!(d.contains("Forwarded by Sam Lee <sam@example.com>") && d.contains("Originally from René Customer <rene@customer.test>"), "{d}");
    let files = s.attachments(issue["id"].as_str().unwrap());
    assert_eq!(files.len(), 1, "the original's PDF is attached");

    // Forwarded inline (Gmail style) from a personal mailbox: `To:` is the person, the envelope
    // recipient is the intake address. Delivered through SES (SNS notification).
    let inline = String::from_utf8(fixture("directory/forwarded-inline.eml")).unwrap();
    let ses = json!({
        "Type": "Notification",
        "MessageId": "sns-1",
        "TopicArn": "arn:aws:sns:us-east-1:000000000000:intake",
        "Message": json!({
            "notificationType": "Received",
            "receipt": {"recipients": [format!("tng-support@{EMAIL_DOMAIN}")], "action": {"type": "SNS", "encoding": "UTF8"}},
            "mail": {"source": "sam@example.com"},
            "content": inline,
        }).to_string(),
    });
    let (status, reply) = s.email("ses", &format!("key={EMAIL_SECRET}"), "text/plain", ses.to_string().into_bytes()).await;
    assert_eq!(status, 201, "{reply}");
    let issue = s.issue("TNG-2");
    assert_eq!(issue["title"], "Invoice PDF is blank");
    let d = description(&s, "TNG-2");
    assert!(d.starts_with("Another one for the queue."), "{d}");
    assert!(d.contains("blank page since the update. Order 5512."), "quoted-printable soft breaks are joined: {d}");
    assert!(d.contains("Originally from Kim Buyer <kim@shop.test>"), "{d}");

    // An SNS subscription confirmation is acknowledged, never fetched.
    let confirm = json!({"Type": "SubscriptionConfirmation", "SubscribeURL": "https://sns.example/confirm?x"});
    let (status, reply) = s.email("ses", &format!("key={EMAIL_SECRET}"), "text/plain", confirm.to_string().into_bytes()).await;
    assert_eq!(status, 200);
    assert!(reply["skipped"].as_str().unwrap().contains("SubscribeURL") || reply["skipped"].as_str().unwrap().contains("https://sns.example/confirm"));
}
