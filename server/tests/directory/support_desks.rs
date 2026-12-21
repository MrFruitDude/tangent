//! Third-party help desks and support platforms (wave 23, package support-desk-clients). Each
//! scenario plays the desk's side over HTTP the way its tracker integration works: the desk is
//! an app installed for the workspace (`actor=app`, with a webhook URL) or a person's OAuth
//! grant, and it
//!
//! - searches issues (`searchIssues`, by words or identifier) to attach a ticket to an existing
//!   one, or files a new issue;
//! - links the ticket as an attachment with the ticket's URL (one per ticket, many tickets per
//!   issue, and one ticket on many issues), through `attachmentCreate` or the ticket links
//!   (`attachmentLinkZendesk`, `attachmentLinkSlack`, …), and optionally records a customer
//!   request for the requester's company (`customerUpsert` + `customerNeedCreate`, API-26);
//! - follows the issue through its signed webhook to post the status back to
//!   the ticket, carry comments across, and reopen the ticket when the issue is done.
//!
//! This is client mode: the desk calls Tangent's API with its own token. The signed sidebar
//! contexts of `support/` guard Tangent's hosted Zendesk, Intercom and Front sidebar only.
//! Help Scout, Chatwoot, Plain and Pylon follow their published guides step by step; the
//! others follow their directory listing.

use crate::kit::*;
use crate::mcp_kit::{make_owner, oauth_install};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// ---- the desk's side --------------------------------------------------------------------------

/// A server with Ada as owner and customer tracking on.
async fn world() -> Server {
    let s = Server::start().await;
    make_owner(&s);
    s.store.mutate("", None, &[m("customer_settings", "customers", "update", json!({"enabled": true}))]).unwrap();
    s
}

/// A help desk connected to the workspace: its API client, its own user id, and (for installed
/// apps) the receiver of its signed webhook.
struct Desk {
    name: &'static str,
    api: ApiKeyClient,
    me: String,
    rx: Option<(WebhookReceiver, String)>,
}

/// Ada installs the desk for the workspace as its own actor, with its webhook URL.
async fn install(s: &Server, name: &'static str, scope: &str) -> Desk {
    let rx = WebhookReceiver::start().await;
    let t = oauth_install(s, name, scope, Some(&rx.url)).await;
    let me = t.api.ok("{ viewer { id name } }", json!({})).await;
    assert_eq!(me["viewer"]["name"], name);
    Desk { name, api: t.api, me: me["viewer"]["id"].as_str().unwrap().to_string(), rx: Some((rx, t.webhook_secret.expect("a webhook secret"))) }
}

/// A ticket as the desk holds it.
fn ticket(id: &str, url: &str, subject: &str, body: &str, requester: (&str, &str), company: (&str, &str)) -> Value {
    json!({"id": id, "url": url, "subject": subject, "body": body, "requester": {"name": requester.0, "email": requester.1}, "company": {"name": company.0, "domain": company.1}, "status": "open", "notes": []})
}

const ISSUE: &str = "id identifier title description url priority state { name type } assignee { name } team { key } labels { nodes { name } }";

impl Desk {
    /// `searchIssues`: the desk's "link existing issue" search.
    async fn search(&self, term: &str) -> Vec<Value> {
        let d = self.api.ok(&format!("query($t: String!) {{ searchIssues(term: $t, first: 20) {{ nodes {{ {ISSUE} }} }} }}"), json!({"t": term})).await;
        d["searchIssues"]["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// A new issue from the ticket: its subject and message, a pointer back to the ticket, plus
    /// whatever the desk's form adds (`extra`: team, priority, assignee, labels, project).
    async fn file(&self, s: &Server, t: &Value, extra: Value) -> Value {
        let mut input = json!({"teamId": s.team, "title": t["subject"], "description": format!("{}\n\nFrom {} ticket {}", t["body"].as_str().unwrap(), self.name, t["url"].as_str().unwrap())});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            input[k] = v;
        }
        let d = self.api.ok(&format!("mutation($i: IssueCreateInput!) {{ issueCreate(input: $i) {{ success issue {{ {ISSUE} }} }} }}"), json!({"i": input})).await;
        assert_eq!(d["issueCreate"]["success"], true);
        let issue = d["issueCreate"]["issue"].clone();
        self.link(issue["id"].as_str().unwrap(), t).await;
        issue
    }

    /// The ticket as an attachment on `issue`: its URL, "<Desk> #id · subject", the requester,
    /// and the ticket id in metadata so the desk finds it again from a webhook.
    async fn link(&self, issue: &str, t: &Value) -> Value {
        let input = json!({
            "issueId": issue, "url": t["url"], "title": format!("{} #{}: {}", self.name, t["id"].as_str().unwrap(), t["subject"].as_str().unwrap()),
            "subtitle": t["requester"]["name"], "metadata": {"ticketId": t["id"], "desk": self.name, "status": t["status"]},
        });
        let d = self.api.ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle metadata source sourceType } } }", json!({"i": input})).await;
        assert_eq!(d["attachmentCreate"]["success"], true);
        d["attachmentCreate"]["attachment"].clone()
    }

    /// The customer request for the ticket's company: the company upserted by the desk's own id
    /// for it (then its domain), and a request quoting the ticket with the ticket as source.
    async fn request(&self, issue: &str, t: &Value) -> Value {
        let ext = format!("{}:{}", self.name.to_lowercase().replace(' ', "-"), t["company"]["domain"].as_str().unwrap());
        let up = self
            .api
            .ok(
                "mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { success customer { id name domains externalIds } } }",
                json!({"i": {"externalId": ext, "name": t["company"]["name"], "domains": [t["company"]["domain"]]}}),
            )
            .await;
        let customer = up["customerUpsert"]["customer"].clone();
        let d = self
            .api
            .ok(
                "mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success need { id body url customer { name } issue { identifier } } } }",
                json!({"i": {"customerId": customer["id"], "issueId": issue, "body": t["body"], "attachmentUrl": t["url"]}}),
            )
            .await;
        assert_eq!(d["customerNeedCreate"]["success"], true);
        d["customerNeedCreate"]["need"].clone()
    }

    /// The desk's tickets on an issue (attachments whose metadata names this desk).
    async fn tickets_on(&self, issue: &str) -> Vec<Value> {
        let d = self.api.ok("query($id: String!) { issue(id: $id) { attachments { nodes { id url title subtitle metadata } } } }", json!({"id": issue})).await;
        d["issue"]["attachments"]["nodes"].as_array().cloned().unwrap_or_default().into_iter().filter(|a| a["metadata"]["desk"] == self.name).collect()
    }

    /// The issues a ticket is linked to, with status and assignee (the desk's sidebar list).
    async fn linked(&self, url: &str) -> Vec<Value> {
        let d = self.api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { id issue { identifier title state { name type } assignee { name } } } } }", json!({"u": url})).await;
        d["attachmentsForURL"]["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// The newest signed delivery matching `what` (waits up to ten seconds).
    async fn event(&self, what: impl Fn(&Value) -> bool) -> Value {
        let (rx, secret) = self.rx.as_ref().expect("an installed desk");
        for _ in 0..40 {
            let n = rx.settle().await;
            if n > 0
                && let Some(e) = rx.verified(secret, n).await.into_iter().rev().find(|e| what(e))
            {
                return e;
            }
        }
        panic!("{}: no matching delivery", self.name);
    }

    /// Every signed delivery so far.
    async fn all(&self) -> Vec<Value> {
        let (rx, secret) = self.rx.as_ref().expect("an installed desk");
        let n = rx.settle().await;
        if n == 0 { vec![] } else { rx.verified(secret, n).await }
    }

    /// What the desk does with an Issue update that moved `issue` into a new status: for each of
    /// its tickets on the issue, a note naming the issue and status, and a reopen when the issue
    /// is done or canceled (the ticket comes back to the agent to tell the customer).
    async fn status_back(&self, e: &Value, desk: &mut BTreeMap<String, Value>) -> Vec<String> {
        let issue = e["data"]["id"].as_str().unwrap();
        let ty = e["data"]["state"]["type"].as_str().unwrap();
        let mut touched = vec![];
        for a in self.tickets_on(issue).await {
            let id = a["metadata"]["ticketId"].as_str().unwrap().to_string();
            let Some(t) = desk.get_mut(&id) else { continue };
            let note = format!("{} {} is now {}", e["data"]["identifier"].as_str().unwrap(), e["data"]["title"].as_str().unwrap(), e["data"]["state"]["name"].as_str().unwrap());
            t["notes"].as_array_mut().unwrap().push(json!(note));
            if matches!(ty, "completed" | "canceled") {
                t["status"] = json!("open");
            }
            touched.push(id);
        }
        touched
    }

    /// Comments made in the tracker by anyone but the desk, as notes on its tickets.
    async fn comments_back(&self, desk: &mut BTreeMap<String, Value>, skip_apps: bool) {
        for e in self.all().await {
            if e["type"] != "Comment" || e["action"] != "create" || e["actor"]["id"] == self.me.as_str() {
                continue;
            }
            if skip_apps && e["actor"]["type"] == "oauthClient" {
                continue;
            }
            let body = format!("{}: {}", e["actor"]["name"].as_str().unwrap_or("Someone"), e["data"]["body"].as_str().unwrap());
            for a in self.tickets_on(e["data"]["issueId"].as_str().unwrap()).await {
                let id = a["metadata"]["ticketId"].as_str().unwrap().to_string();
                if let Some(t) = desk.get_mut(&id)
                    && !t["notes"].as_array().unwrap().iter().any(|n| n == &json!(body))
                {
                    t["notes"].as_array_mut().unwrap().push(json!(body));
                }
            }
        }
    }

    async fn comment(&self, issue: &str, body: &str, as_user: Option<&str>) -> Value {
        let mut i = json!({"issueId": issue, "body": body});
        if let Some(u) = as_user {
            i["createAsUser"] = json!(u);
        }
        let d = self.api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body user { id name } botActor { name } } } }", json!({"i": i})).await;
        assert_eq!(d["commentCreate"]["success"], true);
        d["commentCreate"]["comment"].clone()
    }
}

/// An Issue update that moved `issue` into a status of type `ty`.
fn moved(e: &Value, issue: &str, ty: &str) -> bool {
    e["type"] == "Issue" && e["action"] == "update" && e["data"]["id"] == issue && e["data"]["state"]["type"] == ty && e["updatedFrom"].get("stateId").is_some()
}

/// Ada moves an issue to the team's first status of type `ty` (what the Mac app sends).
fn ada_moves(s: &Server, issue: &str, ty: &str) {
    s.native(&[m("issues", issue, "update", json!({"state_id": s.state(ty)}))]);
}

fn ada_comments(s: &Server, issue: &str, body: &str) {
    s.native(&[m("comments", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "body": body}))]);
}

fn requests_on(s: &Server, issue: &str) -> Vec<(String, String)> {
    s.store.with_conn(|c| {
        let mut st = c.prepare("SELECT c.name, COALESCE(r.source_url, '') FROM customer_requests r JOIN customers c ON c.id = r.customer_id WHERE r.issue_id = ?1 ORDER BY c.name").unwrap();
        st.query_map([issue], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    })
}

fn sources_on(s: &Server, issue: &str) -> Vec<(String, String)> {
    s.attachments(issue).into_iter().map(|a| (a["source"].as_str().unwrap_or("-").to_string(), a["external_id"].as_str().unwrap_or("-").to_string())).collect()
}

fn desk_of(tickets: &[&Value]) -> BTreeMap<String, Value> {
    tickets.iter().map(|t| (t["id"].as_str().unwrap().to_string(), (*t).clone())).collect()
}

/// The standard round trip most desks list: file one ticket as an issue with a customer
/// request, attach a second ticket to it through search, then follow the issue (a status note,
/// a tracker comment as a ticket note, and a reopen of both tickets on completion).
async fn round_trip(s: &Server, d: &Desk, a: Value, b: Value, extra: Value, source: Option<&str>) -> (Value, BTreeMap<String, Value>) {
    let issue = d.file(s, &a, extra).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let need = d.request(&iid, &a).await;
    assert_eq!(need["customer"]["name"], a["company"]["name"]);
    assert_eq!(need["url"], a["url"]);
    // The second ticket is the same problem: the agent searches and attaches it.
    let words: Vec<&str> = a["subject"].as_str().unwrap().split_whitespace().take(2).collect();
    let found = d.search(&words.join(" ")).await;
    assert!(found.iter().any(|i| i["id"] == iid.as_str()), "{} finds {} by words: {found:?}", d.name, issue["identifier"]);
    let by_ident = d.search(issue["identifier"].as_str().unwrap()).await;
    assert_eq!(by_ident[0]["id"], iid.as_str(), "and by identifier");
    d.link(&iid, &b).await;
    d.request(&iid, &b).await;
    // A retry of the same link updates it in place: one attachment per ticket.
    d.link(&iid, &a).await;
    assert_eq!(d.tickets_on(&iid).await.len(), 2, "many tickets per issue, one attachment each");
    if let Some(src) = source {
        assert!(sources_on(s, &iid).iter().all(|(s, _)| s == src), "links read as {src}: {:?}", sources_on(s, &iid));
    }
    let linked = d.linked(a["url"].as_str().unwrap()).await;
    assert_eq!(linked[0]["issue"]["identifier"], issue["identifier"]);

    let mut desk = desk_of(&[&a, &b]);
    for t in desk.values_mut() {
        t["status"] = json!("pending");
    }
    ada_moves(s, &iid, "started");
    let e = d.event(|e| moved(e, &iid, "started")).await;
    assert_eq!(d.status_back(&e, &mut desk).await.len(), 2);
    assert!(desk.values().all(|t| t["status"] == "pending"), "a status note alone does not reopen");
    ada_comments(s, &iid, "Found it: the export job times out on large accounts.");
    d.event(|e| e["type"] == "Comment" && e["data"]["issueId"] == iid.as_str()).await;
    d.comments_back(&mut desk, false).await;
    ada_moves(s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    d.status_back(&e, &mut desk).await;
    for t in desk.values() {
        let notes: Vec<&str> = t["notes"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(t["status"], "open", "{}: the ticket is reopened when the issue is done", d.name);
        assert!(notes.iter().any(|n| n.ends_with("is now In Progress")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("Ada Admin: Found it")), "{notes:?}");
        assert!(notes.last().unwrap().ends_with("is now Done"), "{notes:?}");
    }
    let customers: Vec<String> = requests_on(s, &iid).into_iter().map(|(c, _)| c).collect();
    assert_eq!(customers.len(), 2, "{customers:?}");
    (issue, desk)
}

// ---- Ticket links on the API -----------------------------------------------------------

/// `attachmentLinkZendesk`, `…Intercom`, `…Front` and `…Slack` make the same external links the
/// native connectors make: a source and the record's id, one per ticket on an issue (a repeat
/// or a new URL for the same ticket updates it), many tickets per issue, `sourceType` naming the
/// product, and errors for missing ids or a non-Slack URL.
#[tokio::test]
async fn ticket_links_on_the_api_are_external_links() {
    let s = world().await;
    let api = s.api_key();
    let issue = api.create_issue(json!({"teamId": s.team, "title": "Login loops after password reset"})).await;
    let iid = issue["id"].as_str().unwrap();
    let q = "mutation($i: String!, $t: String!, $u: String) { attachmentLinkZendesk(issueId: $i, ticketId: $t, url: $u) { success attachment { id title url source sourceType } } }";
    let z = api.ok(q, json!({"i": issue["identifier"], "t": "4512", "u": "https://acme.zendesk.com/agent/tickets/4512"})).await["attachmentLinkZendesk"].clone();
    assert_eq!((z["success"].as_bool(), z["attachment"]["title"].as_str(), z["attachment"]["sourceType"].as_str()), (Some(true), Some("Zendesk ticket"), Some("zendesk")));
    // The same ticket again, at its new address: one link, updated.
    let again = api.ok(q, json!({"i": iid, "t": "4512", "u": "https://acme.zendesk.com/agent/tickets/4512?tab=1"})).await["attachmentLinkZendesk"]["attachment"].clone();
    assert_eq!(again["id"], z["attachment"]["id"]);
    assert_eq!(again["url"], "https://acme.zendesk.com/agent/tickets/4512?tab=1");
    api.ok(q, json!({"i": iid, "t": "4519", "u": "https://acme.zendesk.com/agent/tickets/4519"})).await;
    let missing = api.gql("mutation($i: String!) { attachmentLinkZendesk(issueId: $i, ticketId: \"1\") { success } }", json!({"i": iid})).await;
    assert!(missing["errors"][0]["message"].as_str().unwrap().contains("`url` is required"), "{missing}");

    let ic = api.ok("mutation($i: String!) { attachmentLinkIntercom(issueId: $i, conversationId: \"215\", partId: \"p2\") { attachment { title url } } }", json!({"i": iid})).await;
    assert_eq!(ic["attachmentLinkIntercom"]["attachment"]["title"], "Intercom conversation");
    assert!(ic["attachmentLinkIntercom"]["attachment"]["url"].as_str().unwrap().contains("conversation/215#part_id=p2"));
    let fr = api.ok("mutation($i: String!) { attachmentLinkFront(issueId: $i, conversationId: \"cnv_1\", title: \"Front: login loop\") { success attachment { title url } } }", json!({"i": iid})).await;
    assert_eq!(fr["attachmentLinkFront"]["attachment"]["url"], "https://app.frontapp.com/open/cnv_1");
    let sl = api
        .ok("mutation($i: String!, $u: String!) { attachmentLinkSlack(issueId: $i, url: $u) { attachment { title sourceType } } }", json!({"i": iid, "u": "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200"}))
        .await;
    assert_eq!(sl["attachmentLinkSlack"]["attachment"]["sourceType"], "slack");
    let bad = api.gql("mutation($i: String!) { attachmentLinkSlack(issueId: $i, url: \"https://example.com/x\") { success } }", json!({"i": iid})).await;
    assert!(bad["errors"][0]["message"].as_str().unwrap().contains("Slack message link"), "{bad}");
    let nosync = api.gql("mutation($i: String!) { attachmentLinkSlack(issueId: $i, url: \"https://acme.slack.com/archives/C0X/p1765229000000300\", syncToCommentThread: true) { success } }", json!({"i": iid})).await;
    assert!(nosync["errors"][0]["message"].as_str().unwrap().contains("connect Slack"), "{nosync}");

    let mut got = sources_on(&s, iid);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("front".into(), "cnv_1".into()),
            ("intercom".into(), "215#p2".into()),
            ("slack".into(), "C0SUPPORT/1765229000.000200".into()),
            ("zendesk".into(), "4512".into()),
            ("zendesk".into(), "4519".into()),
        ]
    );
    // A second issue may hold the same ticket.
    let other = api.create_issue(json!({"teamId": s.team, "title": "Reset email arrives late"})).await;
    api.ok(q, json!({"i": other["id"], "t": "4512", "u": "https://acme.zendesk.com/agent/tickets/4512"})).await;
    let d = api.ok("{ attachmentsForURL(url: \"https://acme.zendesk.com/agent/tickets/4512\") { nodes { issue { identifier } } } }", json!({})).await;
    assert_eq!(d["attachmentsForURL"]["nodes"].as_array().unwrap().len(), 1, "the first issue's link moved to its new URL");
    assert_eq!(d["attachmentsForURL"]["nodes"][0]["issue"]["identifier"], other["identifier"]);
}

// ---- one scenario per directory row -------------------------------------------------------------

/// DIR-199 Dixa: a conversation becomes an issue (or joins one), linked with its URL, with the
/// customer's company as a request; status notes go back to the conversation, which reopens when
/// the issue is done.
#[tokio::test]
async fn dir_199_dixa_links_conversations_to_issues() {
    let s = world().await;
    let d = install(&s, "Dixa", "read,write,customer:write").await;
    let a = ticket("77120", "https://acme.dixa.com/conversation/77120", "Export stalls on big accounts", "Our weekly export never finishes since Monday.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let b = ticket("77131", "https://acme.dixa.com/conversation/77131", "CSV export never arrives", "The export email does not come.", ("Ines Roy", "ines@initech.com"), ("Initech", "initech.com"));
    let (issue, _) = round_trip(&s, &d, a, b, json!({"priority": 2}), Some("dixa")).await;
    assert_eq!(issue["priority"], 2);
}

/// DIR-207 Thena: a Slack request becomes an issue linked with `attachmentLinkSlack`, a second
/// request in another channel joins it, and Thena posts each status change into both request
/// threads from the issue's webhook.
#[tokio::test]
async fn dir_207_thena_slack_requests_with_status_updates() {
    let s = world().await;
    let d = install(&s, "Thena", "read,write,customer:write").await;
    let issue = d.api.create_issue(json!({"teamId": s.team, "title": "SSO login fails for new hires", "description": "Requests from #acme-support and #globex-support."})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let link = "mutation($i: String!, $u: String!, $t: String) { attachmentLinkSlack(issueId: $i, url: $u, title: $t) { success attachment { id source sourceType url } } }";
    for (u, t) in [("https://acme.slack.com/archives/C0ACME/p1765229000000200", "Request from Acme"), ("https://acme.slack.com/archives/C0GLOBEX/p1765229100000300?thread_ts=1765229099.000100", "Request from Globex")] {
        let a = d.api.ok(link, json!({"i": iid, "u": u, "t": t})).await;
        assert_eq!(a["attachmentLinkSlack"]["attachment"]["sourceType"], "slack");
    }
    let mut got = sources_on(&s, &iid);
    got.sort();
    assert_eq!(got, vec![("slack".into(), "C0ACME/1765229000.000200".into()), ("slack".into(), "C0GLOBEX/1765229100.000300".into())]);
    // Thena's own record: request → thread. Each status change is posted to both.
    let mut posted: Vec<String> = vec![];
    for ty in ["started", "completed"] {
        let mut step = vec![];
        ada_moves(&s, &iid, ty);
        let e = d.event(|e| moved(e, &iid, ty)).await;
        let threads = d.api.ok("query($id: String!) { issue(id: $id) { attachments { nodes { url sourceType } } } }", json!({"id": iid})).await;
        for a in threads["issue"]["attachments"]["nodes"].as_array().unwrap().iter().filter(|a| a["sourceType"] == "slack") {
            step.push(format!("{} → {}", a["url"].as_str().unwrap().split('/').nth(4).unwrap(), e["data"]["state"]["name"].as_str().unwrap()));
        }
        step.sort();
        posted.extend(step);
    }
    assert_eq!(posted, vec!["C0ACME → In Progress", "C0GLOBEX → In Progress", "C0ACME → Done", "C0GLOBEX → Done"]);
}

/// DIR-230 Hipporello Service Desk: a service desk inside the tracker. A customer's portal form
/// files an issue shown as the customer (`createAsUser`) with a request for their company;
/// an agent's tracker comment is emailed to the customer; the customer's reply comes back as a
/// comment under their name; completing the issue sends the "resolved" email.
#[tokio::test]
async fn dir_230_hipporello_service_desk_in_the_tracker() {
    let s = world().await;
    let d = install(&s, "Hipporello", "read,write,customer:write").await;
    let t = ticket("SR-41", "https://desk.hipporello.com/acme/requests/SR-41", "Add our new office to the VPN", "We opened Lisbon; staff there need VPN access.", ("Maria Costa", "maria@acme.com"), ("Acme", "acme.com"));
    let issue = d.file(&s, &t, json!({"createAsUser": "Maria Costa (Acme)", "displayIconUrl": "https://desk.hipporello.com/avatars/maria.png"})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    d.request(&iid, &t).await;
    let shown = d.api.ok("query($id: String!) { issue(id: $id) { botActor { name } } }", json!({"id": iid})).await;
    assert!(shown["issue"]["botActor"]["name"].as_str().unwrap().contains("Maria Costa"), "{shown}");
    // Outbox: tracker comments by agents become emails to the requester; its own are not.
    let mut outbox: Vec<String> = vec![];
    ada_comments(&s, &iid, "Which subnet does Lisbon use?");
    d.event(|e| e["type"] == "Comment" && e["data"]["issueId"] == iid.as_str()).await;
    let reply = d.comment(&iid, "10.40.0.0/16, same as Porto.", Some("Maria Costa")).await;
    assert!(reply["botActor"]["name"].as_str().unwrap().contains("Maria Costa"), "{reply}");
    d.event(|e| e["type"] == "Comment" && e["data"]["id"] == reply["id"]).await;
    for e in d.all().await {
        if e["type"] == "Comment" && e["action"] == "create" && e["actor"]["id"] != d.me.as_str() {
            outbox.push(format!("to {}: {}", t["requester"]["email"].as_str().unwrap(), e["data"]["body"].as_str().unwrap()));
        }
    }
    assert_eq!(outbox, vec!["to maria@acme.com: Which subnet does Lisbon use?"], "the customer's own reply is not mailed back");
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    assert_eq!(e["data"]["identifier"], issue["identifier"]);
    assert_eq!(requests_on(&s, &iid), vec![("Acme".into(), "https://desk.hipporello.com/acme/requests/SR-41".into())]);
}

/// DIR-254 Git-Zen: from a Zendesk ticket, file an issue or attach an existing one with
/// `attachmentLinkZendesk` (the ticket id and URL; many tickets per issue); the issue's status
/// comes back as an internal note, and completion reopens each ticket.
#[tokio::test]
async fn dir_254_git_zen_files_and_links_from_zendesk() {
    let s = world().await;
    let d = install(&s, "Git-Zen", "read,write").await;
    let issue = d.api.create_issue(json!({"teamId": s.team, "title": "Invoices show the wrong VAT rate", "description": "Filed from Zendesk ticket 9001."})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let zd = "mutation($i: String!, $t: String!, $u: String!) { attachmentLinkZendesk(issueId: $i, ticketId: $t, url: $u) { success attachment { id title sourceType } } }";
    d.api.ok(zd, json!({"i": iid, "t": "9001", "u": "https://acme.zendesk.com/agent/tickets/9001"})).await;
    // Another agent searches and attaches their ticket.
    let found = d.search("VAT rate").await;
    assert_eq!(found[0]["identifier"], issue["identifier"]);
    d.api.ok(zd, json!({"i": found[0]["id"], "t": "9007", "u": "https://acme.zendesk.com/agent/tickets/9007"})).await;
    d.api.ok(zd, json!({"i": iid, "t": "9001", "u": "https://acme.zendesk.com/agent/tickets/9001"})).await;
    let mut got = sources_on(&s, &iid);
    got.sort();
    assert_eq!(got, vec![("zendesk".into(), "9001".into()), ("zendesk".into(), "9007".into())]);
    // Zendesk side: the tickets, pending while engineering works.
    let mut zendesk: BTreeMap<String, (String, Vec<String>)> = ["9001", "9007"].iter().map(|t| (t.to_string(), ("pending".into(), vec![]))).collect();
    for ty in ["started", "completed"] {
        ada_moves(&s, &iid, ty);
        let e = d.event(|e| moved(e, &iid, ty)).await;
        let atts = d.api.ok("query($id: String!) { issue(id: $id) { attachments { nodes { url sourceType } } } }", json!({"id": iid})).await;
        for a in atts["issue"]["attachments"]["nodes"].as_array().unwrap().iter().filter(|a| a["sourceType"] == "zendesk") {
            let id = a["url"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
            let t = zendesk.get_mut(&id).unwrap();
            t.1.push(format!("Internal note: {} is {}", e["data"]["identifier"].as_str().unwrap(), e["data"]["state"]["name"].as_str().unwrap()));
            if ty == "completed" {
                t.0 = "open".into();
            }
        }
    }
    for (status, notes) in zendesk.values() {
        assert_eq!(status, "open");
        assert_eq!(notes.len(), 2, "{notes:?}");
    }
}

/// DIR-265 ClearFeed: a Slack request tracked as an issue: linked with `attachmentLinkSlack`,
/// replies in the Slack thread become comments as the requester, tracker comments go back to
/// the thread (never echoing ClearFeed's own), and the close-out is posted when it is done.
#[tokio::test]
async fn dir_265_clearfeed_tracks_slack_requests() {
    let s = world().await;
    let d = install(&s, "ClearFeed", "read,write").await;
    let issue = d.api.create_issue(json!({"teamId": s.team, "title": "Dashboard widgets load slowly", "description": "Slack request from Jo in #help-desk.", "createAsUser": "Jo Requester"})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let url = "https://acme.slack.com/archives/C0HELP/p1765230000000100";
    d.api.ok("mutation($i: String!, $u: String!) { attachmentLinkSlack(issueId: $i, url: $u, title: \"Slack request from Jo\") { success } }", json!({"i": iid, "u": url})).await;
    let mut thread: Vec<String> = vec![];
    // Jo replies in Slack: ClearFeed adds it as a comment shown as Jo.
    let jo = d.comment(&iid, "It is worst around 9am.", Some("Jo Requester")).await;
    ada_comments(&s, &iid, "We are adding a cache for the widget queries.");
    d.event(|e| e["type"] == "Comment" && e["actor"]["id"] != d.me.as_str()).await;
    for e in d.all().await {
        if e["type"] == "Comment" && e["action"] == "create" && e["actor"]["id"] != d.me.as_str() {
            thread.push(format!("{}: {}", e["actor"]["name"].as_str().unwrap(), e["data"]["body"].as_str().unwrap()));
        }
    }
    assert!(jo["botActor"]["name"].as_str().unwrap().contains("Jo Requester"));
    assert_eq!(thread, vec!["Ada Admin: We are adding a cache for the widget queries."]);
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    let link = d.linked(url).await;
    assert_eq!(link[0]["issue"]["state"]["type"], "completed");
    thread.push(format!("{} is resolved ({})", e["data"]["identifier"].as_str().unwrap(), e["data"]["state"]["name"].as_str().unwrap()));
    assert!(thread.last().unwrap().ends_with("is resolved (Done)"));
}

/// DIR-283 HappyFox Help Desk: file an issue from a ticket or attach an existing one, with the
/// requester's company as a customer request; status comes back and done reopens the tickets.
#[tokio::test]
async fn dir_283_happyfox_files_or_attaches() {
    let s = world().await;
    let d = install(&s, "HappyFox Help Desk", "read,write,customer:write").await;
    let a = ticket("HF-2201", "https://acme.happyfox.com/staff/ticket/2201", "Password reset link expired", "The reset link expires before it arrives.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let b = ticket("HF-2207", "https://acme.happyfox.com/staff/ticket/2207", "Reset email late", "Reset emails arrive after 20 minutes.", ("Dana Ruiz", "dana@acme.com"), ("Acme", "acme.com"));
    round_trip(&s, &d, a, b, json!({}), Some("happyfox")).await;
}

/// DIR-290 Fernand: create an issue from a support conversation and keep it in sync both ways:
/// tracker comments land in the conversation, the agent's notes from Fernand land on the issue,
/// and the status follows.
#[tokio::test]
async fn dir_290_fernand_creates_and_syncs() {
    let s = world().await;
    let d = install(&s, "Fernand", "read,write,customer:write").await;
    let a = ticket("c_8812", "https://app.getfernand.com/conversations/c_8812", "Webhook retries flood our endpoint", "We get 40 retries per event.", ("Sam Ortiz", "sam@initech.com"), ("Initech", "initech.com"));
    let b = ticket("c_8820", "https://app.getfernand.com/conversations/c_8820", "Webhook retries too many", "Retries do not back off.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    let (issue, _) = round_trip(&s, &d, a, b, json!({}), Some("fernand")).await;
    // Fernand → tracker: the agent's note is a comment by the app, named for the agent.
    let note = d.comment(issue["id"].as_str().unwrap(), "Customer confirms 2xx responses within 300 ms.", Some("Agent Noor")).await;
    assert!(note["botActor"]["name"].as_str().unwrap().contains("Agent Noor"));
    assert!(s.comments(issue["id"].as_str().unwrap()).iter().any(|c| c.contains("2xx responses")));
}

/// DIR-293 SupportBee: a support ticket becomes an issue carrying the ticket's labels, linked
/// back; a duplicate ticket is attached instead of filed again; done reopens both tickets.
#[tokio::test]
async fn dir_293_supportbee_tickets_become_issues() {
    let s = world().await;
    let d = install(&s, "SupportBee", "read,write,customer:write").await;
    let bug = d.api.ok("{ issueLabels { nodes { id name } } }", json!({})).await["issueLabels"]["nodes"].as_array().unwrap().iter().find(|l| l["name"] == "Bug").unwrap()["id"].clone();
    let a = ticket("sb-501", "https://acme.supportbee.com/tickets/501", "Calendar sync duplicates events", "Every event shows twice after sync.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let b = ticket("sb-517", "https://acme.supportbee.com/tickets/517", "Calendar shows doubles", "Duplicates in the week view.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let (issue, _) = round_trip(&s, &d, a, b, json!({"labelIds": [bug]}), Some("supportbee")).await;
    assert_eq!(issue["labels"]["nodes"][0]["name"], "Bug");
}

/// DIR-296 Gleap: a bug report becomes an issue with its context (browser, console errors,
/// replay link) and the report linked with metadata; tracker comments and status changes flow
/// back to the Gleap ticket; Gleap's own comments are not echoed.
#[tokio::test]
async fn dir_296_gleap_bug_reports_with_status_and_comments_back() {
    let s = world().await;
    let d = install(&s, "Gleap", "read,write,customer:write").await;
    let report = json!({"id": "BUG-7781", "url": "https://app.gleap.io/projects/p1/bugs/BUG-7781", "browser": "Safari 18.2", "console": ["TypeError: undefined is not an object (evaluating 'cart.items')"], "replay": "https://app.gleap.io/replays/r-7781"});
    let issue = d
        .api
        .create_issue(json!({"teamId": s.team, "title": "Checkout crashes when the cart is empty", "description": format!("Reported in Gleap.\n\nBrowser: {}\nConsole: {}\nReplay: {}", report["browser"].as_str().unwrap(), report["console"][0].as_str().unwrap(), report["replay"].as_str().unwrap())}))
        .await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let att = d
        .api
        .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { attachment { id sourceType metadata } } }", json!({"i": {"issueId": iid, "url": report["url"], "title": "Gleap bug BUG-7781", "subtitle": "Safari 18.2", "metadata": {"ticketId": "BUG-7781", "desk": "Gleap", "browser": "Safari 18.2", "consoleErrors": 1}}}))
        .await;
    assert_eq!(att["attachmentCreate"]["attachment"]["sourceType"], "gleap");
    assert_eq!(att["attachmentCreate"]["attachment"]["metadata"]["consoleErrors"], 1);
    let mut gleap = desk_of(&[&json!({"id": "BUG-7781", "status": "OPEN", "notes": []})]);
    ada_comments(&s, &iid, "Fixed the empty-cart guard; shipping tomorrow.");
    d.comment(&iid, "Gleap: 3 more reports merged into this one.", None).await;
    d.event(|e| e["type"] == "Comment" && e["actor"]["id"] == d.me.as_str()).await;
    d.comments_back(&mut gleap, false).await;
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    d.status_back(&e, &mut gleap).await;
    let notes = gleap["BUG-7781"]["notes"].clone();
    assert_eq!(notes.as_array().unwrap().len(), 2, "{notes}");
    assert_eq!(notes[0], "Ada Admin: Fixed the empty-cart guard; shipping tomorrow.");
    assert!(notes[1].as_str().unwrap().ends_with("is now Done"));
}

/// DIR-297 Pylon, from its published guide: the issue sidebar's "Linear Details" creates an issue
/// in a picked team; linking finds issues by keyword, identifier or a pasted issue URL; Linear
/// comments become internal notes (with "Exclude comments from Linear apps"), Pylon's internal
/// thread posts back as comments; a completed or canceled issue moves the Pylon issue to
/// "Waiting On You"; customer requests are created.
#[tokio::test]
async fn dir_297_pylon_create_link_sync_and_waiting_on_you() {
    let s = world().await;
    let d = install(&s, "Pylon", "read,write,customer:write").await;
    let other = install(&s, "Triage Bot", "read,write").await;
    let a = ticket("1042", "https://app.usepylon.com/issues?issueNumber=1042", "Bulk edit drops custom fields", "Custom field values vanish after bulk edit.", ("Priya Shah", "priya@northwind.io"), ("Northwind", "northwind.io"));
    let issue = d.file(&s, &a, json!({})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    d.request(&iid, &a).await;
    // Linking: keyword, identifier, or a pasted issue URL.
    assert!(d.search("bulk edit").await.iter().any(|i| i["id"] == iid.as_str()));
    assert_eq!(d.search(issue["identifier"].as_str().unwrap()).await[0]["id"], iid.as_str());
    let pasted = issue["url"].as_str().unwrap().to_string();
    let ident = pasted.split("/issue/").nth(1).unwrap().split('/').next().unwrap();
    let by_url = d.api.ok(&format!("query($id: String!) {{ issue(id: $id) {{ {ISSUE} }} }}"), json!({"id": ident})).await;
    assert_eq!(by_url["issue"]["id"], iid.as_str());
    let b = ticket("1049", "https://app.usepylon.com/issues?issueNumber=1049", "Bulk edit loses fields", "Same as 1042.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    d.link(&iid, &b).await;
    d.request(&iid, &b).await;
    // Comment sync with "Exclude comments from Linear apps" on.
    let mut pylon = desk_of(&[&a, &b]);
    ada_comments(&s, &iid, "Root cause: the bulk editor sends partial field maps.");
    other.comment(&iid, "Triage Bot: likely duplicate of TNG-2.", None).await;
    d.comment(&iid, "Pylon internal thread (Sam): customer is blocked on this.", None).await;
    d.event(|e| e["type"] == "Comment" && e["actor"]["id"] == d.me.as_str()).await;
    d.comments_back(&mut pylon, true).await;
    for t in pylon.values() {
        assert_eq!(t["notes"], json!(["Ada Admin: Root cause: the bulk editor sends partial field maps."]), "apps' and Pylon's own comments are not imported");
    }
    assert!(s.comments(&iid).iter().any(|c| c.contains("customer is blocked")), "Pylon's internal thread posts to the tracker");
    // Completed or canceled: the Pylon issue moves to Waiting On You.
    for t in pylon.values_mut() {
        t["status"] = json!("On Hold");
    }
    ada_moves(&s, &iid, "canceled");
    let e = d.event(|e| moved(e, &iid, "canceled")).await;
    for id in d.status_back(&e, &mut pylon).await {
        pylon.get_mut(&id).unwrap()["status"] = json!("Waiting On You");
    }
    assert!(pylon.values().all(|t| t["status"] == "Waiting On You"));
    assert_eq!(requests_on(&s, &iid).len(), 2);
    assert!(sources_on(&s, &iid).iter().all(|(src, _)| src == "pylon"));
}

/// DIR-298 Aide: support conversations and the errors of Aide's own AI agent are filed as
/// issues. An agent error is filed once with its error code and Bug label; the same error again
/// is found by its attachment URL and only counted; a conversation is filed like a ticket.
#[tokio::test]
async fn dir_298_aide_conversations_and_agent_errors() {
    let s = world().await;
    let d = install(&s, "Aide", "read,write,customer:write").await;
    let bug = d.api.ok("{ issueLabels { nodes { id name } } }", json!({})).await["issueLabels"]["nodes"].as_array().unwrap().iter().find(|l| l["name"] == "Bug").unwrap()["id"].clone();
    let err_url = "https://app.aide.example/agent-errors/TOOL_TIMEOUT-refund_lookup";
    let mut filed = 0;
    for occurrence in 1..=3 {
        let found = d.api.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { id issue { id } metadata } } }", json!({"u": err_url})).await;
        match found["attachmentsForURL"]["nodes"].as_array().unwrap().first() {
            None => {
                let i = d.api.create_issue(json!({"teamId": s.team, "title": "AI agent error: TOOL_TIMEOUT in refund_lookup", "description": "The refund lookup tool timed out after 30 s.", "labelIds": [bug], "priority": 2})).await;
                d.api
                    .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": i["id"], "url": err_url, "title": "Aide agent error TOOL_TIMEOUT", "metadata": {"occurrences": 1, "code": "TOOL_TIMEOUT"}}}))
                    .await;
                filed += 1;
            }
            Some(a) => {
                d.api
                    .ok("mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success } }", json!({"i": {"issueId": a["issue"]["id"], "url": err_url, "title": "Aide agent error TOOL_TIMEOUT", "subtitle": format!("{occurrence} occurrences"), "metadata": {"occurrences": occurrence, "code": "TOOL_TIMEOUT"}}}))
                    .await;
            }
        }
    }
    assert_eq!(filed, 1, "repeats join the first issue");
    let issue = d.search("TOOL_TIMEOUT").await[0].clone();
    let att = s.attachments(issue["id"].as_str().unwrap());
    assert_eq!((att.len(), att[0]["subtitle"].as_str()), (1, Some("3 occurrences")));
    assert_eq!(issue["labels"]["nodes"][0]["name"], "Bug");
    let a = ticket("conv-31", "https://app.aide.example/conversations/conv-31", "Refund status never updates", "Customer asked three times about refund 8812.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let b = ticket("conv-36", "https://app.aide.example/conversations/conv-36", "Refund status stuck", "Refund 8890 shows pending.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    round_trip(&s, &d, a, b, json!({}), None).await;
}

/// DIR-299 Harmony: escalates a service desk ticket to the right team with labels and priority
/// its AI picked from the workspace's own teams and labels, attaches a duplicate instead of
/// filing it, and closes the loop with an automatic reply when the issue is done.
#[tokio::test]
async fn dir_299_harmony_escalates_with_ai_triage() {
    let s = world().await;
    let d = install(&s, "Harmony", "read,write,customer:write").await;
    let ctx = d.api.ok("{ teams { nodes { id key name } } issueLabels { nodes { id name } } }", json!({})).await;
    // Harmony's model sees the teams and labels and picks; here its pick is scripted.
    let pick = |text: &str| -> (Value, Vec<Value>, i64) {
        let team = ctx["teams"]["nodes"][0]["id"].clone();
        let labels: Vec<Value> = ctx["issueLabels"]["nodes"].as_array().unwrap().iter().filter(|l| text.contains("crash") && l["name"] == "Bug").map(|l| l["id"].clone()).collect();
        (team, labels, if text.contains("all users") { 1 } else { 3 })
    };
    let t = ticket("HR-310", "https://desk.harmony.example/tickets/HR-310", "App crash on launch for all users", "Every user sees a crash on launch since 8:00.", ("Ops Desk", "ops@acme.com"), ("Acme", "acme.com"));
    let (team, labels, priority) = pick(&format!("{} {}", t["subject"].as_str().unwrap(), t["body"].as_str().unwrap()).to_lowercase());
    let issue = d.file(&s, &t, json!({"teamId": team, "labelIds": labels, "priority": priority})).await;
    assert_eq!((issue["priority"].as_i64(), issue["labels"]["nodes"][0]["name"].as_str()), (Some(1), Some("Bug")));
    let iid = issue["id"].as_str().unwrap().to_string();
    d.request(&iid, &t).await;
    // The next ticket about the same crash is attached, not filed.
    let dup = ticket("HR-312", "https://desk.harmony.example/tickets/HR-312", "Crash on launch", "Crashes when opening the app.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    let found = d.search("crash launch").await;
    assert_eq!(found.len(), 1);
    d.link(found[0]["id"].as_str().unwrap(), &dup).await;
    let mut replies: Vec<String> = vec![];
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    for a in d.tickets_on(&iid).await {
        replies.push(format!("{}: fixed in {}", a["metadata"]["ticketId"].as_str().unwrap(), e["data"]["identifier"].as_str().unwrap()));
    }
    replies.sort();
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert!(replies[0].starts_with("HR-310") && replies[1].starts_with("HR-312"));
    assert_eq!(s.issue_count(), 1);
}

/// DIR-300 Holly Support: a support case filed with its investigation: reproduction, logs and
/// the customer's environment in the description, the case linked with what was checked, and a
/// `related` relation to an existing issue the investigation found.
#[tokio::test]
async fn dir_300_holly_files_cases_with_investigation_context() {
    let s = world().await;
    let ada = s.api_key();
    let earlier = ada.create_issue(json!({"teamId": s.team, "title": "Token refresh races on slow networks"})).await;
    let d = install(&s, "Holly Support", "read,write,customer:write").await;
    let related = d.search("token refresh").await;
    assert_eq!(related[0]["identifier"], earlier["identifier"]);
    let investigation = format!(
        "Customer reports being signed out every hour.\n\n## Investigation\n- Reproduced on iOS 18 with a 3G profile\n- Log: `401 invalid_token at 10:02:11Z` after refresh\n- Environment: app 4.12.0, SSO via Okta\n- Possibly related: {}",
        related[0]["identifier"].as_str().unwrap()
    );
    let t = ticket("case-118", "https://app.holly.example/cases/118", "Users signed out every hour", &investigation, ("Mia Chen", "mia@northwind.io"), ("Northwind", "northwind.io"));
    let issue = d.file(&s, &t, json!({"priority": 2})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    d.request(&iid, &t).await;
    // Naming the issue in the description already relates them (as mentions do); Holly adds the
    // relation only when it is missing, and a second one is refused.
    let have = d.api.ok("query($id: String!) { issue(id: $id) { relations { nodes { relatedIssue { id } } } inverseRelations { nodes { issue { id } } } } }", json!({"id": iid})).await;
    let linked = have["issue"]["relations"]["nodes"].as_array().unwrap().iter().any(|r| r["relatedIssue"]["id"] == earlier["id"])
        || have["issue"]["inverseRelations"]["nodes"].as_array().unwrap().iter().any(|r| r["issue"]["id"] == earlier["id"]);
    if !linked {
        d.api.ok("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": iid, "relatedIssueId": earlier["id"], "type": "related"}})).await;
    }
    let again = d.api.gql("mutation($i: IssueRelationCreateInput!) { issueRelationCreate(input: $i) { success } }", json!({"i": {"issueId": iid, "relatedIssueId": earlier["id"], "type": "related"}})).await;
    assert!(again["errors"][0]["message"].as_str().unwrap().contains("already related"), "{again}");
    let shown = d.api.ok("query($id: String!) { issue(id: $id) { description relations { nodes { type relatedIssue { identifier } } } inverseRelations { nodes { type issue { identifier } } } } }", json!({"id": iid})).await;
    assert!(shown["issue"]["description"].as_str().unwrap().contains("## Investigation"));
    assert!(shown["issue"]["description"].as_str().unwrap().contains("401 invalid_token"));
    let rel: Vec<Value> = shown["issue"]["relations"]["nodes"].as_array().unwrap().iter().map(|r| r["relatedIssue"]["identifier"].clone()).chain(shown["issue"]["inverseRelations"]["nodes"].as_array().unwrap().iter().map(|r| r["issue"]["identifier"].clone())).collect();
    assert_eq!(rel, vec![earlier["identifier"].clone()], "{shown}");
    let mut holly = desk_of(&[&t]);
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    assert_eq!(d.status_back(&e, &mut holly).await, vec!["case-118"]);
    assert_eq!(holly["case-118"]["status"], "open");
}

/// DIR-302 Startdeliver: customer tasks and their comments sync. The customer is upserted by
/// Startdeliver's id, a task becomes an issue with a request for that customer, task comments
/// arrive as comments named for the CSM, tracker comments return to the task, and the task's
/// status follows the issue.
#[tokio::test]
async fn dir_302_startdeliver_syncs_customer_tasks_and_comments() {
    let s = world().await;
    let d = install(&s, "Startdeliver", "read,write,customer:write").await;
    let cust = d
        .api
        .ok("mutation($i: CustomerUpsertInput!) { customerUpsert(input: $i) { customer { id name externalIds } } }", json!({"i": {"externalId": "sd-cust-88", "name": "Northwind", "domains": ["northwind.io"], "revenue": 240000}}))
        .await["customerUpsert"]["customer"]
        .clone();
    assert_eq!(cust["externalIds"], json!(["sd-cust-88"]));
    let task = ticket("task-5521", "https://app.startdeliver.com/customers/88/tasks/5521", "Onboarding: SCIM provisioning", "Northwind needs SCIM before go-live on Jan 15.", ("CSM Elin", "elin@vendor.example"), ("Northwind", "northwind.io"));
    let issue = d.file(&s, &task, json!({"dueDate": "2027-01-15"})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    d.api.ok("mutation($i: CustomerNeedCreateInput!) { customerNeedCreate(input: $i) { success } }", json!({"i": {"customerExternalId": "sd-cust-88", "issueId": iid, "body": task["body"], "attachmentUrl": task["url"]}})).await;
    let c = d.comment(&iid, "Go-live moved to Jan 20.", Some("CSM Elin")).await;
    assert!(c["botActor"]["name"].as_str().unwrap().contains("CSM Elin"));
    let mut sd = desk_of(&[&task]);
    ada_comments(&s, &iid, "SCIM groups are next in the cycle.");
    d.event(|e| e["type"] == "Comment" && e["actor"]["id"] != d.me.as_str()).await;
    d.comments_back(&mut sd, false).await;
    assert_eq!(sd["task-5521"]["notes"], json!(["Ada Admin: SCIM groups are next in the cycle."]));
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    sd.get_mut("task-5521").unwrap()["status"] = json!(if e["data"]["state"]["type"] == "completed" { "done" } else { "in progress" });
    assert_eq!(sd["task-5521"]["status"], "done");
    assert_eq!(requests_on(&s, &iid), vec![("Northwind".into(), "https://app.startdeliver.com/customers/88/tasks/5521".into())]);
}

/// DIR-305 Deskwoot: file an issue from a ticket or attach an existing one, and follow its
/// status in the ticket (the linked issues with status and assignee, refreshed from webhooks).
#[tokio::test]
async fn dir_305_deskwoot_files_attaches_and_follows() {
    let s = world().await;
    let d = install(&s, "Deskwoot", "read,write,customer:write").await;
    let a = ticket("DW-88", "https://acme.deskwoot.example/tickets/88", "Two-factor codes rejected", "Codes from the app are rejected as expired.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let b = ticket("DW-91", "https://acme.deskwoot.example/tickets/91", "Two-factor fails", "2FA code invalid.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let (issue, _) = round_trip(&s, &d, a.clone(), b, json!({"assigneeId": s.admin}), None).await;
    let shown = d.linked(a["url"].as_str().unwrap()).await;
    assert_eq!((shown[0]["issue"]["state"]["name"].as_str(), shown[0]["issue"]["assignee"]["name"].as_str()), (Some("Done"), Some("Ada Admin")));
    assert_eq!(shown[0]["issue"]["identifier"], issue["identifier"]);
}

/// Wave 23 fix: a second ticket under the same URL gets its own link instead of taking over the
/// first ticket's, and a plain link to the URL becomes the ticket's link.
#[tokio::test]
async fn ticket_links_keep_each_ticket() {
    let s = world().await;
    let api = s.api_key();
    let issue = api.create_issue(json!({"teamId": s.team, "title": "Export times out"})).await;
    let iid = issue["id"].as_str().unwrap();
    let q = "mutation($i: String!, $t: String!, $u: String) { attachmentLinkZendesk(issueId: $i, ticketId: $t, url: $u) { attachment { id } } }";
    let shared = "https://acme.zendesk.com/agent/filters/360";
    let a = api.ok(q, json!({"i": iid, "t": "4600", "u": shared})).await["attachmentLinkZendesk"]["attachment"]["id"].clone();
    let b = api.ok(q, json!({"i": iid, "t": "4601", "u": shared})).await["attachmentLinkZendesk"]["attachment"]["id"].clone();
    assert_ne!(a, b, "ticket 4601 gets its own link");
    let mut got = sources_on(&s, iid);
    got.sort();
    assert_eq!(got, vec![("zendesk".into(), "4600".into()), ("zendesk".into(), "4601".into())], "ticket 4600 keeps its link");
    // A plain link to a ticket's URL, made before, becomes that ticket's link.
    let plain = "https://acme.zendesk.com/agent/tickets/4602";
    let p = api.ok("mutation($i: String!, $u: String!) { attachmentCreate(input: {issueId: $i, url: $u, title: \"Ticket\"}) { attachment { id } } }", json!({"i": iid, "u": plain})).await["attachmentCreate"]["attachment"]["id"].clone();
    let z = api.ok(q, json!({"i": iid, "t": "4602", "u": plain})).await["attachmentLinkZendesk"]["attachment"]["id"].clone();
    assert_eq!(p, z);
    assert_eq!(sources_on(&s, iid).len(), 3);
}

/// Wave 23 fix: conversation ids outside ASCII are percent-encoded as their UTF-8 bytes.
#[tokio::test]
async fn ticket_link_ids_are_encoded_as_utf8() {
    let s = world().await;
    let api = s.api_key();
    let issue = api.create_issue(json!({"teamId": s.team, "title": "Umlauts in the export"})).await;
    let iid = issue["id"].as_str().unwrap();
    let fr = api.ok("mutation($i: String!) { attachmentLinkFront(issueId: $i, conversationId: \"cnv_é漢\") { attachment { url } } }", json!({"i": iid})).await;
    assert_eq!(fr["attachmentLinkFront"]["attachment"]["url"], "https://app.frontapp.com/open/cnv_%C3%A9%E6%BC%A2");
    let ic = api.ok("mutation($i: String!) { attachmentLinkIntercom(issueId: $i, conversationId: \"ü 1\", partId: \"ß\") { attachment { url } } }", json!({"i": iid})).await;
    assert!(ic["attachmentLinkIntercom"]["attachment"]["url"].as_str().unwrap().ends_with("conversation/%C3%BC%201#part_id=%C3%9F"), "{ic}");
}

/// DIR-306 Unthread: AI Slack ticketing linked to issues. The ticket's Slack thread is linked
/// with `attachmentLinkSlack(syncToCommentThread: true)`, so Tangent's Slack connector keeps the
/// thread: replies there become comments, comments made in Tangent reach the thread, and the
/// thread hears when the issue is done.
#[tokio::test]
async fn dir_306_unthread_slack_tickets_synced_with_issues() {
    use crate::slack_kit;
    use tower::ServiceExt;
    let app = slack_kit::app().await;
    let key = tangent_server::compat::create_personal_key(&app.store, &app.admin, "Unthread").unwrap();
    let gql = |q: &str, v: Value| {
        let req = axum::http::Request::builder().method("POST").uri("/graphql").header("authorization", key.clone()).header("content-type", "application/json").body(axum::body::Body::from(json!({"query": q, "variables": v}).to_string())).unwrap();
        let router = app.router.clone();
        async move {
            let res = router.oneshot(req).await.unwrap();
            slack_kit::body(res).await.1
        }
    };
    // A thread in a channel that isn't connected to the issue's team stays an unsynced link:
    // anyone who may edit an issue must not be able to make it post into any channel.
    let other = "https://acme.slack.com/archives/C0RANDOM/p1765229000000900";
    let out = gql("mutation($u: String!) { attachmentLinkSlack(issueId: \"i1\", url: $u, syncToCommentThread: true) { success attachment { sourceType } } }", json!({"u": other})).await;
    assert_eq!(out["data"]["attachmentLinkSlack"]["success"], true, "{out}");
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_threads")[0][0], json!(0), "not synced");
    assert_eq!(app.query("SELECT COUNT(*) FROM attachments WHERE issue_id = 'i1' AND external_id = 'C0RANDOM/1765229000.000900'")[0][0], json!(1), "but linked");
    // #support is connected to the team (new issues post there), so Unthread's threads there sync.
    let (st, v, _) = app.api("POST", "/api/slack/subscriptions", &app.admin_token, Some(json!({"target_kind": "team", "target_id": app.team, "channel_id": "C0SUPPORT", "events": ["issue_created"]}))).await;
    assert!(st.is_success(), "{v}");
    // Unthread's ticket lives in the #support thread of Jo's message.
    let url = "https://acme.slack.com/archives/C0SUPPORT/p1765229000000200";
    let out = gql("mutation($u: String!) { attachmentLinkSlack(issueId: \"i1\", url: $u, title: \"Unthread ticket #318\", syncToCommentThread: true) { success attachment { sourceType title } } }", json!({"u": url})).await;
    assert_eq!(out["data"]["attachmentLinkSlack"]["success"], true, "{out}");
    assert_eq!(app.query("SELECT channel, thread_ts, synced FROM chat_threads")[0], vec![json!("C0SUPPORT"), json!("1765229000.000200"), json!(1)]);
    // Linking again does not add a second thread.
    gql("mutation($u: String!) { attachmentLinkSlack(issueId: \"i1\", url: $u, syncToCommentThread: true) { success } }", json!({"u": url})).await;
    assert_eq!(app.query("SELECT COUNT(*) FROM chat_threads")[0][0], json!(1));
    app.dispatch().await;
    app.mock.clear();
    // A reply in the thread becomes a comment on the issue.
    let (status, _, _) = app.event(&slack_kit::fixture("event_message_reply")).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(app.query("SELECT COUNT(*) FROM comments WHERE issue_id = 'i1'")[0][0], json!(1));
    // A comment in Tangent reaches the thread, and so does the close-out.
    app.store.mutate(&app.admin, None, &[slack_kit::m("comments", "c-unthread", "create", json!({"issue_id": "i1", "body": "Shipping a fix today."}))]).unwrap();
    app.dispatch().await;
    app.store.mutate(&app.admin, None, &[slack_kit::m("issues", "i1", "update", json!({"state_id": app.state("Done")}))]).unwrap();
    app.dispatch().await;
    let posts = app.mock.calls("chat.postMessage");
    assert!(posts.iter().all(|p| p.body["channel"] == "C0SUPPORT" && p.body["thread_ts"] == "1765229000.000200"), "{posts:?}");
    let texts: Vec<String> = posts.iter().map(|p| p.body["text"].as_str().unwrap_or_default().to_string()).collect();
    assert!(texts.iter().any(|t| t.contains("Shipping a fix today.")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("is done (Done)")), "{texts:?}");
}

/// DIR-307 Atlas Support: customer requests linked to issues. The requester's company becomes a
/// customer, each conversation a request on the matching issue (found by search), and the
/// requests are read back per issue to tell those customers when it ships.
#[tokio::test]
async fn dir_307_atlas_links_customer_requests() {
    let s = world().await;
    let d = install(&s, "Atlas Support", "read,write,customer:write").await;
    let ada = s.api_key();
    let issue = ada.create_issue(json!({"teamId": s.team, "title": "Dark mode for the dashboard"})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    for t in [
        ticket("at-1", "https://app.atlas.so/conversations/at-1", "Dark mode please", "Our team works nights.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io")),
        ticket("at-2", "https://app.atlas.so/conversations/at-2", "Any dark theme?", "Eyes hurt at night.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org")),
    ] {
        let found = d.search("dark mode").await;
        assert_eq!(found[0]["id"], iid.as_str());
        d.link(&iid, &t).await;
        d.request(&iid, &t).await;
    }
    let needs = d.api.ok("query($id: String!) { issue(id: $id) { needs { nodes { body url customer { name } } } } }", json!({"id": iid})).await;
    let mut names: Vec<String> = needs["issue"]["needs"]["nodes"].as_array().unwrap().iter().map(|n| n["customer"]["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    assert_eq!(names, vec!["Globex", "Umbrella"]);
    ada_moves(&s, &iid, "completed");
    d.event(|e| moved(e, &iid, "completed")).await;
    let told: Vec<String> = needs["issue"]["needs"]["nodes"].as_array().unwrap().iter().map(|n| n["url"].as_str().unwrap().to_string()).collect();
    assert_eq!(told.len(), 2);
    assert!(sources_on(&s, &iid).iter().all(|(src, _)| src == "atlas"));
}

/// DIR-310 initdesk: file an issue from a ticket or attach an existing one.
#[tokio::test]
async fn dir_310_initdesk_files_or_attaches() {
    let s = world().await;
    let d = install(&s, "initdesk", "read,write,customer:write").await;
    let a = ticket("ID-640", "https://app.initdesk.example/tickets/640", "Search ignores accents", "Searching 'cafe' misses 'café'.", ("Lea Moreau", "lea@acme.com"), ("Acme", "acme.com"));
    let b = ticket("ID-652", "https://app.initdesk.example/tickets/652", "Search accents", "Accented names not found.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    round_trip(&s, &d, a, b, json!({"priority": 3}), None).await;
}

/// DIR-311 Help Scout, from its published guide: in the conversation sidebar, "Link an issue"
/// searches or creates (team, title, description, project, assignee, labels); with "Link Linear
/// issues as Customer Requests" on, linking adds a customer request; the sidebar shows each
/// linked issue's current status.
#[tokio::test]
async fn dir_311_help_scout_tracks_issues_from_conversations() {
    let s = world().await;
    let d = install(&s, "Help Scout", "read,write,customer:write").await;
    let project = d.api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id name } } }", json!({"i": {"name": "Billing revamp", "teamIds": [s.team]}})).await["projectCreate"]["project"].clone();
    let bug = d.api.ok("{ issueLabels { nodes { id name } } }", json!({})).await["issueLabels"]["nodes"].as_array().unwrap().iter().find(|l| l["name"] == "Bug").unwrap()["id"].clone();
    let a = ticket("2051188", "https://secure.helpscout.net/conversation/2051188/301", "Card declined but charged", "We were charged although the card was declined.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let issue = d.file(&s, &a, json!({"projectId": project["id"], "assigneeId": s.admin, "labelIds": [bug]})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let as_requests = true; // "Link Linear issues as Customer Requests"
    if as_requests {
        d.request(&iid, &a).await;
    }
    let full = d.api.ok("query($id: String!) { issue(id: $id) { project { name } assignee { name } labels { nodes { name } } } }", json!({"id": iid})).await;
    assert_eq!(full["issue"]["project"]["name"], "Billing revamp");
    assert_eq!(full["issue"]["assignee"]["name"], "Ada Admin");
    // Another conversation searches and links the same issue.
    let b = ticket("2051260", "https://secure.helpscout.net/conversation/2051260/302", "Charged twice", "Two charges, one order.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let found = d.search("charged").await;
    assert!(found.iter().any(|i| i["id"] == iid.as_str()));
    d.link(&iid, &b).await;
    d.request(&iid, &b).await;
    assert!(sources_on(&s, &iid).iter().all(|(src, _)| src == "helpscout"));
    // The sidebar: linked issues with their current status.
    let before = d.linked(a["url"].as_str().unwrap()).await;
    assert_ne!(before[0]["issue"]["state"]["type"], "started");
    ada_moves(&s, &iid, "started");
    let after = d.linked(b["url"].as_str().unwrap()).await;
    assert_eq!(after[0]["issue"]["state"]["name"], "In Progress");
    assert_eq!(requests_on(&s, &iid).len(), 2);
}

/// DIR-316 Plain, from its published guide: a thread creates or attaches an issue (also through
/// its `createThreadLink` API with a machine user); linking creates a Customer and a Customer
/// Request; when the issue is completed or canceled the thread moves to "Close the Loop" so the
/// agent updates the customer.
#[tokio::test]
async fn dir_316_plain_links_threads_and_closes_the_loop() {
    let s = world().await;
    let d = install(&s, "Plain", "read,write,customer:write").await;
    let a = ticket("th_01HZ", "https://app.plain.com/workspace/w_1/thread/th_01HZ", "Slack alerts arrive late", "Alerts reach Slack 10 minutes late.", ("Noor Ali", "noor@initech.com"), ("Initech", "initech.com"));
    let issue = d.file(&s, &a, json!({})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let need = d.request(&iid, &a).await;
    assert_eq!(need["customer"]["name"], "Initech");
    // createThreadLink from a machine user: attach another thread to the existing issue.
    let b = ticket("th_01J2", "https://app.plain.com/workspace/w_1/thread/th_01J2", "Late Slack alerts", "Same delay here.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    let found = d.search(issue["identifier"].as_str().unwrap()).await;
    d.link(found[0]["id"].as_str().unwrap(), &b).await;
    d.request(&iid, &b).await;
    let mut plain = desk_of(&[&a, &b]);
    for t in plain.values_mut() {
        t["status"] = json!("Waiting");
    }
    ada_moves(&s, &iid, "started");
    let e = d.event(|e| moved(e, &iid, "started")).await;
    d.status_back(&e, &mut plain).await;
    assert!(plain.values().all(|t| t["status"] == "Waiting"), "only completed or canceled moves the thread");
    ada_moves(&s, &iid, "completed");
    let e = d.event(|e| moved(e, &iid, "completed")).await;
    for id in d.status_back(&e, &mut plain).await {
        plain.get_mut(&id).unwrap()["status"] = json!("Close the Loop");
    }
    assert!(plain.values().all(|t| t["status"] == "Close the Loop"));
    assert_eq!(requests_on(&s, &iid).into_iter().map(|(c, _)| c).collect::<Vec<_>>(), vec!["Globex", "Initech"]);
    assert!(sources_on(&s, &iid).iter().all(|(src, _)| src == "plain"));
}

/// DIR-318 Chatwoot, from its published guide: an agent authorizes Chatwoot with OAuth; the
/// conversation's button creates an issue (title, description, team) linked back to the
/// conversation; the "link issue" tab searches and links; a link can be removed again.
#[tokio::test]
async fn dir_318_chatwoot_creates_links_and_unlinks() {
    let s = world().await;
    let app = s.oauth_app("Chatwoot").await;
    let api = app.authorize_confidential("read,write").await;
    let d = Desk { name: "Chatwoot", api, me: String::new(), rx: None };
    let a = ticket("1204", "https://app.chatwoot.com/app/accounts/3/conversations/1204", "Widget not loading on Safari", "The chat widget is blank on Safari 17.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let issue = d.file(&s, &a, json!({})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    assert!(issue["description"].as_str().unwrap().contains("https://app.chatwoot.com/app/accounts/3/conversations/1204"), "a link back in the issue");
    let creator = s.issue(&iid)["creator_id"].as_str().unwrap().to_string();
    assert_eq!(creator, s.admin, "filed as the agent who authorized");
    let b = ticket("1210", "https://app.chatwoot.com/app/accounts/3/conversations/1210", "Widget blank", "Blank widget.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let found = d.search("widget safari").await;
    assert_eq!(found[0]["id"], iid.as_str());
    let link = d.link(&iid, &b).await;
    assert_eq!(link["sourceType"], "chatwoot");
    assert_eq!(d.linked(b["url"].as_str().unwrap()).await.len(), 1);
    let gone = d.api.ok("mutation($id: String!) { attachmentDelete(id: $id) { success } }", json!({"id": link["id"]})).await;
    assert_eq!(gone["attachmentDelete"]["success"], true);
    assert!(d.linked(b["url"].as_str().unwrap()).await.is_empty());
    assert_eq!(d.tickets_on(&iid).await.len(), 1);
}

/// DIR-319 Deskpro: manage issues and projects without leaving Deskpro. From a ticket the agent
/// lists projects, files an issue into one, edits its status, assignee, labels and project,
/// reads the project's progress, and links a second ticket.
#[tokio::test]
async fn dir_319_deskpro_manages_issues_and_projects() {
    let s = world().await;
    let d = install(&s, "Deskpro", "read,write,customer:write").await;
    let p1 = d.api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id } } }", json!({"i": {"name": "Mobile app 5.0", "teamIds": [s.team]}})).await["projectCreate"]["project"]["id"].clone();
    let p2 = d.api.ok("mutation($i: ProjectCreateInput!) { projectCreate(input: $i) { project { id } } }", json!({"i": {"name": "Stability", "teamIds": [s.team]}})).await["projectCreate"]["project"]["id"].clone();
    let projects = d.api.ok("{ projects { nodes { id name progress } } }", json!({})).await;
    assert_eq!(projects["projects"]["nodes"].as_array().unwrap().len(), 2);
    let t = ticket("DP-7731", "https://acme.deskpro.com/app#/t/ticket/7731", "Push notifications stop after update", "No push since 4.9.", ("Mia Chen", "mia@northwind.io"), ("Northwind", "northwind.io"));
    let issue = d.file(&s, &t, json!({"projectId": p1})).await;
    let iid = issue["id"].as_str().unwrap().to_string();
    let bug = d.api.ok("{ issueLabels { nodes { id name } } }", json!({})).await["issueLabels"]["nodes"].as_array().unwrap().iter().find(|l| l["name"] == "Bug").unwrap()["id"].clone();
    let edited = d
        .api
        .ok("mutation($id: String!, $i: IssueUpdateInput!) { issueUpdate(id: $id, input: $i) { issue { state { type } assignee { name } labels { nodes { name } } project { name } } } }", json!({"id": iid, "i": {"stateId": s.state("started"), "assigneeId": s.admin, "labelIds": [bug], "projectId": p2}}))
        .await;
    assert_eq!(edited["issueUpdate"]["issue"], json!({"state": {"type": "started"}, "assignee": {"name": "Ada Admin"}, "labels": {"nodes": [{"name": "Bug"}]}, "project": {"name": "Stability"}}));
    let progress = d.api.ok("query($id: String!) { project(id: $id) { name issues { nodes { identifier state { type } } } } }", json!({"id": p2})).await;
    assert_eq!(progress["project"]["issues"]["nodes"][0]["identifier"], issue["identifier"]);
    let b = ticket("DP-7740", "https://acme.deskpro.com/app#/t/ticket/7740", "No push", "Push gone.", ("Kai Lund", "kai@globex.io"), ("Globex", "globex.io"));
    d.link(&iid, &b).await;
    assert_eq!(d.tickets_on(&iid).await.len(), 2);
    assert!(sources_on(&s, &iid).iter().all(|(src, _)| src == "deskpro"));
    // Deskpro's own edit comes back as its own change, which it does not apply twice.
    let e = d.event(|e| moved(e, &iid, "started")).await;
    assert_eq!(e["actor"]["id"], d.me.as_str());
}

/// DIR-320 SparrowDesk: file an issue from a helpdesk ticket (ticket priority mapped) or attach
/// an existing one.
#[tokio::test]
async fn dir_320_sparrowdesk_files_or_attaches() {
    let s = world().await;
    let d = install(&s, "SparrowDesk", "read,write,customer:write").await;
    let map = |p: &str| match p {
        "urgent" => 1,
        "high" => 2,
        "medium" => 3,
        _ => 4,
    };
    let a = ticket("SD-1180", "https://acme.sparrowdesk.com/tickets/1180", "Attachments over 10 MB fail", "Uploads fail at 10 MB.", ("Ana Ruiz", "ana@umbrella.org"), ("Umbrella", "umbrella.org"));
    let b = ticket("SD-1193", "https://acme.sparrowdesk.com/tickets/1193", "Attachments fail to upload", "Large uploads fail.", ("Lee Park", "lee@globex.io"), ("Globex", "globex.io"));
    let (issue, _) = round_trip(&s, &d, a, b, json!({"priority": map("high")}), Some("sparrowdesk")).await;
    assert_eq!(issue["priority"], 2);
}
