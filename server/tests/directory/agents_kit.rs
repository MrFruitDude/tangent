//! The reference coding agent for the delegated-agent directory rows (Codex, Cursor, Copilot,
//! Devin and the other agents that turn issues into pull requests). It plays the vendor's side of
//! Tangent's agent protocol over real HTTP, the way such a product integrates:
//!
//! 1. it is registered as an OAuth app and an admin installs it as an app actor
//!    (`actor=app`, `app:assignable` and/or `app:mentionable`) through the consent page, picking
//!    the teams it may work in;
//! 2. people delegate an issue to it (or "assign" it, or @mention it); it hears about the new
//!    session from the signed `AgentSessionEvent` webhook, or, as a self-hosted runner with no
//!    public address, by polling `agentSessions` with its own token;
//! 3. it works the session through `/graphql`: thought, action and response activities, a plan,
//!    external links, moving the issue to the team's first started state (the agent
//!    guidance), elicitations when it needs a person;
//! 4. it "opens a pull request": the PR is replayed as a signed GitHub webhook delivery (a
//!    fixture in `tests/fixtures/github/`) to `/api/github/webhook`, so the existing GitHub
//!    connector links it back to the issue; it adds the PR to the session's external links;
//! 5. its response ends the session.
//!
//! No vendor service is reached: the agent's "work" is scripted; what is real is every call it
//! makes to Tangent and every delivery Tangent makes to it.

#![allow(dead_code)]

use crate::kit::*;
use axum::Router;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tangent_server::compat::{self, Config};
use tangent_server::{Store, router_with, seed};
use tokio::sync::mpsc;

pub const CALLBACK: &str = "https://agent.example/oauth/callback";
pub const REPO: &str = "acme/app";

const ACTIVITY: &str = "mutation($i: AgentActivityCreateInput!) { agentActivityCreate(input: $i) { success agentActivity { id } } }";
const UPDATE: &str = "mutation($id: String!, $i: AgentSessionUpdateInput!) { agentSessionUpdate(id: $id, input: $i) { success agentSession { status externalLinks { label url } } } }";
const ISSUE: &str =
    "query($id: String!) { issue(id: $id) { id identifier title description branchName state { id type } delegate { id } team { id key states { nodes { id name type position } } } } }";

/// A Tangent server like the kit's [`Server`], plus the agent-event dispatcher and a GitHub
/// webhook secret, so agent sessions reach their apps and replayed PRs link back.
pub struct Hub {
    pub s: Server,
    pub github_secret: String,
    next_pr: Arc<AtomicU64>,
}

pub async fn hub() -> Hub {
    let store = Store::open_memory().unwrap();
    // The reference agent listens on loopback: an operator who allows private outbound.
    store.set_allow_private_outbound(true);
    // Agents upload maps, charts and other files (`fileUpload`).
    store.set_files_dir(Some(std::env::temp_dir().join(format!("tangent-agents-{}", uuid::Uuid::new_v4().simple()))));
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let sam = store.create_user("Sam Lee", Some("sam@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &sam, "member").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
    store
        .mutate(
            &admin,
            None,
            &[
                m("labels", "bug", "create", json!({"team_id": team, "name": "Bug"})),
                m("labels", "feature", "create", json!({"team_id": team, "name": "Feature"})),
                m("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({"team_id": team, "user_id": sam})),
            ],
        )
        .unwrap();
    let token = store.create_token(&admin, "native").unwrap();
    let key = compat::create_personal_key(&store, &admin, "directory").unwrap();
    let store = Arc::new(store);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let github_secret = format!("gh-{}", uuid::Uuid::new_v4().simple());
    let mut config = Config::new(base.clone());
    config.webhook_retries = vec![Duration::from_millis(50)];
    config.webhook_timeout = Duration::from_secs(5);
    config.github_webhook_secret = Some(github_secret.clone());
    compat::webhooks::spawn(store.clone(), Arc::new(config.clone()));
    tangent_server::agent_apps::events::spawn(store.clone(), Arc::new(config.clone()));
    let app = router_with(store.clone(), config);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    Hub { s: Server { base, store, admin, sam, team, token, key, http }, github_secret, next_pr: Arc::new(AtomicU64::new(100)) }
}

/// How the agent hears about new sessions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Delivery {
    /// Signed `AgentSessionEvent` webhooks to the agent's URL (hosted agents).
    Webhook,
    /// No webhook URL: a self-hosted runner polls `agentSessions` with its token.
    Poll,
}

/// A new session as the agent sees it.
#[derive(Clone, Debug)]
pub struct Job {
    pub session: String,
    pub issue_id: String,
    pub identifier: String,
    /// `delegation`, `mention` or `api`.
    pub source: String,
    /// What the agent was asked: the prompt context (webhook) or the thread / issue text (poll).
    pub prompt: String,
    pub guidance: Vec<String>,
    pub via: Delivery,
}

/// A pull request the agent opened, as replayed to GitHub's webhook.
#[derive(Clone, Debug)]
pub struct Pr {
    pub number: u64,
    pub url: String,
    pub branch: String,
    pub sha: String,
    pub payload: Value,
}

pub struct RefAgent {
    pub name: String,
    pub client_id: String,
    pub user_id: String,
    /// GraphQL as the agent's app user (`Bearer` OAuth token).
    pub api: ApiKeyClient,
    pub hook_secret: Option<String>,
    events: Option<mpsc::UnboundedReceiver<Value>>,
    /// Deliveries whose `Linear-Signature` did not verify (always expected to stay 0).
    pub bad_signatures: Arc<AtomicU64>,
    seen: HashSet<String>,
    base: String,
    http: reqwest::Client,
    github_secret: String,
    next_pr: Arc<AtomicU64>,
    /// The branch prefix it pushes to (`codex/`, `cursor/`, …).
    pub branch_prefix: String,
}

impl Hub {
    /// Register `name` and have Ada install it as an agent for TNG through the consent page.
    pub async fn install(&self, name: &str, scope: &str, delivery: Delivery) -> RefAgent {
        let s = &self.s;
        let got: Arc<Mutex<Option<String>>> = Arc::default();
        let bad = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::unbounded_channel::<Value>();
        let mut webhook_url = None;
        if delivery == Delivery::Webhook {
            let (secret, bad2) = (got.clone(), bad.clone());
            let app = Router::new().route(
                "/agent",
                axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                    let (secret, bad, tx) = (secret.clone(), bad2.clone(), tx.clone());
                    async move {
                        let want = secret.lock().unwrap().clone().map(|k| compat::webhooks::sign(&k, &body));
                        let sig = headers.get("linear-signature").and_then(|v| v.to_str().ok()).map(str::to_string);
                        if want.is_none() || want != sig {
                            bad.fetch_add(1, Ordering::SeqCst);
                            return axum::http::StatusCode::UNAUTHORIZED;
                        }
                        let _ = tx.send(serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null));
                        axum::http::StatusCode::OK
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            webhook_url = Some(format!("http://{}/agent", listener.local_addr().unwrap()));
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        }
        let mut reg_body = json!({"name": name, "redirectUris": [CALLBACK], "description": format!("{name} works delegated issues"), "developer": format!("{name} Inc.")});
        if let Some(u) = &webhook_url {
            reg_body["webhookUrl"] = json!(u);
        }
        let res = s.http.post(format!("{}/api/oauth/apps", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body((reg_body).to_string()).send().await.unwrap();
        assert_eq!(res.status(), 200);
        let reg = body_json(res).await;
        let cid = reg["clientId"].as_str().unwrap().to_string();
        let csecret = reg["clientSecret"].as_str().unwrap().to_string();
        let hook_secret = reg["webhookSecret"].as_str().map(str::to_string);
        assert_eq!(hook_secret.is_some(), webhook_url.is_some(), "a webhook secret comes with a webhook URL: {reg}");
        *got.lock().unwrap() = hook_secret.clone();

        // Consent as Ada: an app-actor install with a team reach.
        let flow: Vec<(&str, String)> = vec![
            ("client_id", cid.clone()),
            ("redirect_uri", CALLBACK.into()),
            ("response_type", "code".into()),
            ("scope", scope.into()),
            ("state", "dir".into()),
            ("actor", "app".into()),
        ];
        let cookie = format!("tangent_oauth={}", s.token);
        let page = s.http.get(format!("{}/oauth/authorize?{}", s.base, serde_urlencoded::to_string(&flow).unwrap())).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
        assert!(page.contains("Teams this agent can work in"), "the install page asks for the agent's teams: {page}");
        assert_eq!(page.contains("Be delegated issues"), scope.contains("app:assignable"));
        let csrf = {
            let at = page.find("name=\"csrf\" value=\"").expect("csrf") + 19;
            page[at..at + page[at..].find('"').unwrap()].to_string()
        };
        let mut form = flow.clone();
        form.extend([("csrf", csrf), ("decision", "approve".into()), ("reach_mode", "some".into()), ("reach", s.team.clone())]);
        let res = s
            .http
            .post(format!("{}/oauth/authorize", s.base))
            .header("cookie", &cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(serde_urlencoded::to_string(&form).unwrap())
            .send()
            .await
            .unwrap();
        assert!(res.status().is_redirection(), "approval redirects back");
        let loc = res.headers()["location"].to_str().unwrap().to_string();
        let code = serde_urlencoded::from_str::<Vec<(String, String)>>(loc.split_once('?').unwrap().1).unwrap().into_iter().find(|(k, _)| k == "code").unwrap().1;
        let res = s
            .http
            .post(format!("{}/oauth/token", s.base))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", &code), ("client_id", &cid), ("client_secret", &csecret), ("redirect_uri", CALLBACK)]).unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let tok = body_json(res).await;
        let api = ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: format!("Bearer {}", tok["access_token"].as_str().unwrap()) };
        let me = api.ok("{ viewer { id name app supportsAgentSessions } }", json!({})).await;
        assert_eq!(me["viewer"]["name"], name);
        assert_eq!(me["viewer"]["app"], true, "it acts as its own app user");
        assert_eq!(me["viewer"]["supportsAgentSessions"], true);
        let prefix: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        RefAgent {
            name: name.into(),
            client_id: cid,
            user_id: me["viewer"]["id"].as_str().unwrap().to_string(),
            api,
            hook_secret,
            events: webhook_url.map(|_| rx),
            bad_signatures: bad,
            seen: HashSet::new(),
            base: s.base.clone(),
            http: s.http.clone(),
            github_secret: self.github_secret.clone(),
            next_pr: self.next_pr.clone(),
            branch_prefix: format!("{}/", prefix.trim_matches('-')),
        }
    }

    /// An issue in TNG (created by Ada); returns its id.
    pub fn issue(&self, title: &str, description: &str) -> String {
        self.issue_in_state(title, description, None)
    }

    /// An issue in TNG in the state of this type (`backlog`, `unstarted`, …).
    pub fn issue_in_state(&self, title: &str, description: &str, state_type: Option<&str>) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = json!({"team_id": self.s.team, "title": title, "description": description});
        if let Some(t) = state_type {
            data["state_id"] = json!(self.s.state(t));
        }
        self.s.native(&[m("issues", &id, "create", data)]);
        id
    }

    /// A person delegates the issue to the agent (Ada, through the native write path the apps use).
    pub fn delegate(&self, issue: &str, agent: &RefAgent) {
        self.s.native(&[m("issues", issue, "update", json!({"delegate_id": agent.user_id}))]);
    }

    /// A person "assigns" the issue to the agent: Tangent delegates it and keeps a person assignee.
    pub fn assign(&self, issue: &str, agent: &RefAgent) {
        self.s.native(&[m("issues", issue, "update", json!({"assignee_id": agent.user_id}))]);
    }

    /// Ada @mentions the agent in a new comment on the issue; returns the comment id.
    pub fn mention(&self, issue: &str, agent: &RefAgent, text: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.s.native(&[m("comments", &id, "create", json!({"issue_id": issue, "body": format!("[@{}](tangent://user/{}) {text}", agent.name, agent.user_id)}))]);
        id
    }

    /// Ada replies in a comment thread.
    pub fn reply(&self, issue: &str, parent: &str, text: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.s.native(&[m("comments", &id, "create", json!({"issue_id": issue, "body": text, "parent_id": parent}))]);
        id
    }

    /// A person acts on a session over the people's API (`select`, `prompt`, `stop`, …).
    pub async fn session_action(&self, session: &str, action: &str, body: Value) -> Value {
        let res = self.s.http.post(format!("{}/api/agent-sessions/{session}/{action}", self.s.base)).bearer_auth(&self.s.token).header("content-type", "application/json").body((body).to_string()).send().await.unwrap();
        let status = res.status();
        let v = body_json(res).await;
        assert_eq!(status, 200, "{action}: {v}");
        v
    }

    /// Deliver a GitHub webhook signed with the configured secret; it must be accepted.
    pub async fn github(&self, event: &str, payload: &Value) -> Value {
        github_post(&self.s.http, &self.s.base, &self.github_secret, event, payload).await
    }

    /// The PR merges on GitHub.
    pub async fn merge(&self, pr: &Pr) {
        let mut p = pr.payload.clone();
        p["action"] = json!("closed");
        p["pull_request"]["state"] = json!("closed");
        p["pull_request"]["merged"] = json!(true);
        p["pull_request"]["draft"] = json!(false);
        p["pull_request"]["merged_at"] = json!("2026-12-08T12:00:00Z");
        p["pull_request"]["closed_at"] = json!("2026-12-08T12:00:00Z");
        p["pull_request"]["updated_at"] = json!("2026-12-08T12:00:00Z");
        self.github("pull_request", &p).await;
    }

    /// CI finishes on the PR's head with this conclusion.
    pub async fn checks(&self, pr: &Pr, conclusion: &str) {
        let mut p = fixture_json("github/check_suite_completed.json");
        p["check_suite"]["head_branch"] = json!(pr.branch);
        p["check_suite"]["head_sha"] = json!(pr.sha);
        p["check_suite"]["conclusion"] = json!(conclusion);
        p["check_suite"]["pull_requests"] = json!([{"id": pr.payload["pull_request"]["id"], "number": pr.number, "head": {"ref": pr.branch, "sha": pr.sha}, "base": {"ref": "main", "sha": "0a1b2c3"}}]);
        p["repository"] = pr.payload["repository"].clone();
        self.github("check_suite", &p).await;
    }

    /// A person reviews the PR on GitHub (`approved`, `changes_requested`, `commented`).
    pub async fn review(&self, pr: &Pr, login: &str, state: &str) {
        let mut p = fixture_json("github/pull_request_review_approved.json");
        p["review"]["state"] = json!(state);
        p["review"]["user"] = json!({"login": login, "id": 5050});
        p["pull_request"] = pr.payload["pull_request"].clone();
        p["pull_request"]["updated_at"] = json!("2026-12-08T11:00:00Z");
        p["repository"] = pr.payload["repository"].clone();
        p["sender"] = json!({"login": login, "id": 5050});
        self.github("pull_request_review", &p).await;
    }

    /// A preview deployment of the PR's branch succeeds at `url`.
    pub async fn preview(&self, pr: &Pr, url: &str) {
        let mut p = fixture_json("github/deployment_status_success.json");
        p["deployment"]["ref"] = json!(pr.branch);
        p["deployment"]["sha"] = json!(pr.sha);
        p["deployment_status"]["environment_url"] = json!(url);
        p["repository"] = pr.payload["repository"].clone();
        self.github("deployment_status", &p).await;
    }

    // ---- reading back ----------------------------------------------------------------------

    pub fn session(&self, id: &str) -> Value {
        self.s.store.with_conn(|c| tangent_server::agent_apps::session(c, id)).unwrap().unwrap()
    }

    pub fn sessions_on(&self, issue: &str) -> Vec<Value> {
        let ids: Vec<String> = self
            .s
            .store
            .with_conn(|c| c.prepare("SELECT id FROM agent_sessions WHERE issue_id = ?1 ORDER BY created_at, rowid")?.query_map([issue], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>())
            .unwrap();
        ids.iter().map(|i| self.session(i)).collect()
    }

    /// `(type, body or action, signal)` of a session's activities, oldest first.
    pub fn activities(&self, session: &str) -> Vec<(String, String, Option<String>)> {
        self.s
            .store
            .with_conn(|c| {
                c.prepare("SELECT type, COALESCE(body, action, ''), signal FROM agent_activities WHERE session_id = ?1 ORDER BY created_at, rowid")?
                    .query_map([session], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
    }

    pub fn kinds(&self, session: &str) -> Vec<String> {
        self.activities(session).into_iter().map(|(k, _, _)| k).collect()
    }

    /// The name of the issue's workflow state.
    pub fn state_name(&self, issue: &str) -> String {
        self.s.store.with_conn(|c| c.query_row("SELECT w.name FROM issues i JOIN workflow_states w ON w.id = i.state_id WHERE i.id = ?1", [issue], |r| r.get(0))).unwrap()
    }

    pub fn delegate_of(&self, issue: &str) -> (Option<String>, Option<String>) {
        self.s.store.with_conn(|c| c.query_row("SELECT assignee_id, delegate_id FROM issues WHERE id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?)))).unwrap()
    }

    /// The PR attachments on the issue.
    pub fn prs(&self, issue: &str) -> Vec<Value> {
        self.s.attachments(issue).into_iter().filter(|a| a["kind"] == "pull_request").collect()
    }

    /// The single PR attachment on the issue with this URL; its metadata parsed.
    pub fn pr_meta(&self, issue: &str, url: &str) -> Value {
        let found: Vec<Value> = self.prs(issue).into_iter().filter(|a| a["url"] == url).collect();
        assert_eq!(found.len(), 1, "one attachment for {url}: {:?}", self.prs(issue));
        match &found[0]["metadata"] {
            Value::String(s) => serde_json::from_str(s).unwrap(),
            v => v.clone(),
        }
    }

    /// Comments on the issue by this user, oldest first.
    pub fn comments_by(&self, issue: &str, user: &str) -> Vec<String> {
        self.s.store.with_conn(|c| {
            let mut st = c.prepare("SELECT body FROM comments WHERE issue_id = ?1 AND user_id = ?2 ORDER BY created_at, rowid").unwrap();
            st.query_map([issue, user], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        })
    }

    /// The common end state of a coding-agent run: the session is complete with thought, action
    /// and response activities, the response is the agent's comment in the session's thread, the
    /// PR is linked to the issue by the GitHub connector and listed on the session.
    pub fn assert_pr_run(&self, agent: &RefAgent, job: &Job, pr: &Pr) {
        let row = self.session(&job.session);
        assert_eq!(row["status"], "complete", "{row}");
        assert!(row["ended_at"].is_string(), "the session ended");
        assert_eq!(row["app_user_id"], json!(agent.user_id));
        let kinds = self.kinds(&job.session);
        for k in ["thought", "action", "response"] {
            assert!(kinds.iter().any(|x| x == k), "{k} activity in {kinds:?}");
        }
        assert_eq!(kinds.last().map(String::as_str), Some("response"), "the response ends it: {kinds:?}");
        let links = row["external_links"].as_array().cloned().unwrap_or_default();
        assert!(links.iter().any(|l| l["url"] == pr.url), "the PR is on the session: {links:?}");
        let meta = self.pr_meta(&job.issue_id, &pr.url);
        assert_eq!(meta["number"], json!(pr.number), "{meta}");
        let thread = row["comment_id"].as_str().expect("the response opened or joined a thread");
        let (author, _): (String, String) = self.s.store.with_conn(|c| {
            c.query_row("SELECT user_id, body FROM comments WHERE id = (SELECT id FROM comments WHERE (id = ?1 OR parent_id = ?1) AND user_id = ?2 ORDER BY created_at DESC, rowid DESC LIMIT 1)", [thread, &agent.user_id], |r| Ok((r.get(0)?, r.get(1)?)))
        })
        .unwrap();
        assert_eq!(author, agent.user_id, "the response is the agent's comment");
        assert_eq!(agent.bad_signatures.load(Ordering::SeqCst), 0, "every event verified");
    }
}

pub async fn github_post(http: &reqwest::Client, base: &str, secret: &str, event: &str, payload: &Value) -> Value {
    let body = serde_json::to_vec(payload).unwrap();
    let res = http
        .post(format!("{base}/api/github/webhook"))
        .header("content-type", "application/json")
        .header("x-github-event", event)
        .header("x-hub-signature-256", tangent_server::github::sign(secret, &body))
        .body(body)
        .send()
        .await
        .unwrap();
    let status = res.status();
    let v = body_json(res).await;
    assert_eq!(status, 200, "{event}: {v}");
    v
}

impl RefAgent {
    /// The next new session for this agent: from a verified `created` webhook, or by polling.
    pub async fn next_job(&mut self) -> Job {
        match self.events.as_mut() {
            Some(rx) => loop {
                let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a session-created event").unwrap();
                if ev["type"] != "AgentSessionEvent" || ev["action"] != "created" {
                    continue;
                }
                assert_eq!(ev["appUserId"], json!(self.user_id));
                let sess = &ev["agentSession"];
                let id = sess["id"].as_str().unwrap().to_string();
                self.seen.insert(id.clone());
                let src = self.api.ok("query($id: String!) { agentSession(id: $id) { sourceMetadata } }", json!({"id": id})).await;
                return Job {
                    session: id,
                    issue_id: sess["issue"]["id"].as_str().or(sess["issueId"].as_str()).unwrap().to_string(),
                    identifier: sess["issue"]["identifier"].as_str().unwrap_or_default().to_string(),
                    source: src["agentSession"]["sourceMetadata"]["type"].as_str().unwrap_or_default().to_string(),
                    prompt: ev["promptContext"].as_str().unwrap_or_default().to_string(),
                    guidance: ev["guidance"].as_array().into_iter().flatten().filter_map(|g| g["body"].as_str().map(str::to_string)).collect(),
                    via: Delivery::Webhook,
                };
            },
            None => self.poll().await.expect("a pending session to pick up"),
        }
    }

    /// Self-hosted runner: look for a pending session of ours we have not picked up yet.
    pub async fn poll(&mut self) -> Option<Job> {
        for _ in 0..100 {
            let d = self
                .api
                .ok("{ agentSessions(first: 100) { nodes { id status sourceMetadata appUser { id } comment { body } issue { id identifier title description } } } }", json!({}))
                .await;
            for n in d["agentSessions"]["nodes"].as_array().into_iter().flatten() {
                let id = n["id"].as_str().unwrap().to_string();
                if n["appUser"]["id"] != json!(self.user_id) || n["status"] != "pending" || self.seen.contains(&id) {
                    continue;
                }
                self.seen.insert(id.clone());
                let issue = &n["issue"];
                let prompt = n["comment"]["body"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}\n\n{}", issue["title"].as_str().unwrap_or(""), issue["description"].as_str().unwrap_or("")));
                return Some(Job {
                    session: id,
                    issue_id: issue["id"].as_str().unwrap().to_string(),
                    identifier: issue["identifier"].as_str().unwrap().to_string(),
                    source: n["sourceMetadata"]["type"].as_str().unwrap_or_default().to_string(),
                    prompt,
                    guidance: vec![],
                    via: Delivery::Poll,
                });
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        None
    }

    /// Another worker of the same install (same token) with no address: it polls.
    pub fn poller(&self) -> RefAgent {
        RefAgent {
            name: self.name.clone(),
            client_id: self.client_id.clone(),
            user_id: self.user_id.clone(),
            api: ApiKeyClient { http: self.api.http.clone(), url: self.api.url.clone(), auth: self.api.auth.clone() },
            hook_secret: None,
            events: None,
            bad_signatures: Arc::new(AtomicU64::new(0)),
            seen: HashSet::new(),
            base: self.base.clone(),
            http: self.http.clone(),
            github_secret: self.github_secret.clone(),
            next_pr: self.next_pr.clone(),
            branch_prefix: format!("{}local/", self.branch_prefix),
        }
    }

    /// Mark a session as handled elsewhere, so polling skips it.
    pub fn seen_session(&mut self, id: &str) {
        self.seen.insert(id.to_string());
    }

    /// The next `prompted` event (a person's reply, choice or stop request).
    pub async fn next_prompt(&mut self) -> Value {
        let rx = self.events.as_mut().expect("a webhook agent");
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a prompted event").unwrap();
            if ev["action"] == "prompted" {
                return ev;
            }
        }
    }

    /// The next verified delivery to the app's webhook for which `pred` holds: an
    /// `AgentSessionEvent` or one of the data webhooks an installed app also gets (`Issue`,
    /// `Comment`, …). Deliveries that don't match are skipped.
    pub async fn next_event(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        let rx = self.events.as_mut().expect("a webhook agent");
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("a matching delivery").unwrap();
            if pred(&ev) {
                return ev;
            }
        }
    }

    /// No further agent-session event arrives for a moment (data webhooks the app also gets,
    /// like `Issue` changes, are ignored).
    pub async fn quiet(&mut self) {
        let Some(rx) = self.events.as_mut() else { return };
        let until = tokio::time::Instant::now() + Duration::from_millis(400);
        while let Ok(Some(ev)) = tokio::time::timeout_at(until, rx.recv()).await {
            assert_ne!(ev["type"], "AgentSessionEvent", "no session event expected: {ev}");
        }
    }

    async fn activity(&self, job: &Job, content: Value, extra: Value) {
        let mut input = json!({"agentSessionId": job.session, "content": content});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            input[k] = v;
        }
        let d = self.api.ok(ACTIVITY, json!({"i": input})).await;
        assert_eq!(d["agentActivityCreate"]["success"], true);
    }

    pub async fn thought(&self, job: &Job, body: &str) {
        self.activity(job, json!({"type": "thought", "body": body}), json!({})).await;
    }

    pub async fn action(&self, job: &Job, action: &str, parameter: &str, result: &str) {
        self.activity(job, json!({"type": "action", "action": action, "parameter": parameter, "result": result}), json!({})).await;
    }

    pub async fn respond(&self, job: &Job, body: &str) {
        self.activity(job, json!({"type": "response", "body": body}), json!({})).await;
    }

    pub async fn error(&self, job: &Job, body: &str) {
        self.activity(job, json!({"type": "error", "body": body}), json!({})).await;
    }

    /// Ask the person to pick one of `options` (the `select` signal).
    pub async fn ask(&self, job: &Job, body: &str, options: &[&str]) {
        let opts: Vec<Value> = options.iter().map(|o| json!({"value": o})).collect();
        self.activity(job, json!({"type": "elicitation", "body": body}), json!({"signal": "select", "signalMetadata": {"options": opts}})).await;
    }

    /// Set the plan (and optionally a summary and an added external link).
    pub async fn plan(&self, job: &Job, steps: &[(&str, &str)], summary: Option<&str>, link: Option<(&str, &str)>) {
        let mut input = json!({"plan": steps.iter().map(|(c, s)| json!({"content": c, "status": s})).collect::<Vec<_>>()});
        if let Some(s) = summary {
            input["summary"] = json!(s);
        }
        if let Some((label, url)) = link {
            input["addedExternalUrls"] = json!([{"label": label, "url": url}]);
        }
        let d = self.api.ok(UPDATE, json!({"id": job.session, "i": input})).await;
        assert_eq!(d["agentSessionUpdate"]["success"], true);
    }

    pub async fn link(&self, job: &Job, label: &str, url: &str) {
        let d = self.api.ok(UPDATE, json!({"id": job.session, "i": {"addedExternalUrls": [{"label": label, "url": url}]}})).await;
        assert_eq!(d["agentSessionUpdate"]["success"], true);
    }

    /// The issue as the agent reads it.
    pub async fn read_issue(&self, issue: &str) -> Value {
        self.api.ok(ISSUE, json!({"id": issue})).await["issue"].clone()
    }

    /// The agent guidance: a delegated issue not yet started, completed or canceled moves to
    /// the team's first started state when the agent begins. Returns the state's name.
    pub async fn begin(&self, job: &Job) -> String {
        let issue = self.read_issue(&job.issue_id).await;
        let ty = issue["state"]["type"].as_str().unwrap_or_default();
        if matches!(ty, "started" | "completed" | "canceled") {
            return String::new();
        }
        let mut started: Vec<&Value> = issue["team"]["states"]["nodes"].as_array().unwrap().iter().filter(|s| s["type"] == "started").collect();
        started.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
        let first = started.first().expect("a started state");
        let d = self.api.ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success issue { state { name } } } }", json!({"id": job.issue_id, "s": first["id"]})).await;
        d["issueUpdate"]["issue"]["state"]["name"].as_str().unwrap().to_string()
    }

    /// "Open" a pull request for the job: the agent's PR replayed as a signed GitHub delivery
    /// whose branch carries the issue's branch name and whose body closes the issue; the PR's
    /// URL is added to the session's external links.
    pub async fn open_pr(&self, job: &Job, draft: bool) -> Pr {
        let issue = self.read_issue(&job.issue_id).await;
        let number = self.next_pr.fetch_add(1, Ordering::SeqCst);
        let branch = format!("{}{}", self.branch_prefix, issue["branchName"].as_str().unwrap());
        let sha = format!("{:07x}", 0xa9e000 + number);
        let url = format!("https://github.com/{REPO}/pull/{number}");
        let login = format!("{}[bot]", self.branch_prefix.trim_end_matches('/'));
        let mut p = fixture_json("github/agent_pull_request_opened.json");
        p["number"] = json!(number);
        let pr = &mut p["pull_request"];
        pr["id"] = json!(990000 + number);
        pr["number"] = json!(number);
        pr["html_url"] = json!(url);
        pr["draft"] = json!(draft);
        pr["title"] = json!(format!("{} {}", job.identifier, issue["title"].as_str().unwrap()));
        pr["body"] = json!(format!("Fixes {}.\n\nOpened by {} from its Tangent session.", job.identifier, self.name));
        pr["head"]["ref"] = json!(branch);
        pr["head"]["sha"] = json!(sha);
        pr["user"]["login"] = json!(login);
        p["sender"]["login"] = json!(login);
        github_post(&self.http, &self.base, &self.github_secret, "pull_request", &p).await;
        self.link(job, &format!("Pull request #{number}"), &url).await;
        self.action(job, "Opened pull request", &branch, &url).await;
        Pr { number, url, branch, sha, payload: p }
    }

    /// The usual coding run up to an open PR: acknowledge, start the issue, plan, work, open it.
    pub async fn work_to_pr(&self, job: &Job, runner: (&str, &str), draft: bool) -> Pr {
        self.thought(job, &format!("Picked up {}", job.identifier)).await;
        self.begin(job).await;
        self.plan(job, &[("Read the issue and the code", "completed"), ("Make the change", "inProgress"), ("Open a pull request", "pending")], None, Some(runner)).await;
        self.action(job, "Cloned", REPO, "main @ 0a1b2c3").await;
        self.action(job, "Ran tests", "cargo test", "all passed").await;
        let pr = self.open_pr(job, draft).await;
        self.plan(job, &[("Read the issue and the code", "completed"), ("Make the change", "completed"), ("Open a pull request", "completed")], None, None).await;
        pr
    }
}
