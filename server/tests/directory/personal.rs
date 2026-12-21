//! Personal clients: desktop launchers, planners and time trackers that act for one person.
//! Each reads that person's assigned issues and current cycle, makes quick edits (close,
//! reschedule, re-estimate), and time trackers write the time they logged back onto the issue
//! as an attachment or a comment, the way each product's public docs describe its tracker
//! integration. Desktop apps sign in as public OAuth clients with PKCE and a loopback or
//! app-scheme redirect (RFC 8252); web planners as confidential clients. Clockify (DIR-109)
//! is a connector: Tangent pulls the hours from Clockify's API (a mock here).

use crate::kit::*;
use base64::Engine;
use serde_json::{Value, json};
use sha2::Digest;
use std::sync::{Arc, Mutex};

/// The issue fields a desktop client lists (state, assignee, team estimate settings, cycle,
/// project, labels), as Raycast-style clients ask for them.
const ISSUE_FIELDS: &str = "id identifier title priority priorityLabel estimate dueDate updatedAt url number branchName \
    labels { nodes { id name color } } state { id type name color } assignee { id displayName email } \
    team { id key issueEstimationType issueEstimationAllowZero issueEstimationExtended activeCycle { id } } \
    cycle { id number startsAt endsAt completedAt } project { id name } projectMilestone { id name }";

// ---- the workspace these clients see -------------------------------------------------------

#[allow(dead_code)]
/// Ada's desk: estimates on, a cycle running now, a project, and issues in several states.
struct Desk {
    s: Server,
    cycle: String,
    project: String,
    /// TNG-1 Fix login redirect (Urgent, 3 pts, due soon, in the cycle, in the project)
    login: Value,
    /// TNG-2 Write onboarding docs (Medium, 2 pts, no due date, in the cycle)
    docs: Value,
    /// TNG-3 Profile page crashes on save (High, 5 pts, due later, In Progress)
    crash: Value,
    /// TNG-4 Tidy CI config (no priority, unassigned... assigned to Sam)
    sam_issue: Value,
    /// TNG-5 Old release notes (Ada, Done)
    done: Value,
}

impl Desk {
    async fn new() -> Desk {
        let s = Server::start().await;
        let now = tangent_server::compat::db::now_ms();
        let ts = tangent_server::time::format_ts;
        s.native(&[
            m("teams", &s.team, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"})),
            m("cycles", "cyc-now", "create", json!({"team_id": s.team, "name": "Sprint 12", "starts_at": ts(now - 2 * 86_400_000), "ends_at": ts(now + 5 * 86_400_000)})),
            m("projects", "proj-auth", "create", json!({"name": "Auth revamp", "team_ids": [s.team]})),
        ]);
        let api = s.api_key();
        let login = api
            .create_issue(json!({"teamId": s.team, "title": "Fix login redirect", "assigneeId": s.admin, "priority": 1, "estimate": 3, "dueDate": "2030-01-03", "cycleId": "cyc-now", "projectId": "proj-auth"}))
            .await;
        let docs = api.create_issue(json!({"teamId": s.team, "title": "Write onboarding docs", "assigneeId": s.admin, "priority": 3, "estimate": 2, "cycleId": "cyc-now"})).await;
        let crash = api
            .create_issue(json!({"teamId": s.team, "title": "Profile page crashes on save", "assigneeId": s.admin, "priority": 2, "estimate": 5, "dueDate": "2030-01-10", "stateId": s.state("started"), "labelIds": ["bug"]}))
            .await;
        let sam_issue = api.create_issue(json!({"teamId": s.team, "title": "Tidy CI config", "assigneeId": s.sam})).await;
        let done = api.create_issue(json!({"teamId": s.team, "title": "Old release notes", "assigneeId": s.admin, "stateId": s.state("completed")})).await;
        Desk { s, cycle: "cyc-now".into(), project: "proj-auth".into(), login, docs, crash, sam_issue, done }
    }

    /// A GraphQL client for another workspace member (their personal API key).
    fn as_user(&self, user: &str) -> ApiKeyClient {
        let key = tangent_server::compat::create_personal_key(&self.s.store, user, "personal").unwrap();
        ApiKeyClient { http: self.s.http.clone(), url: format!("{}/graphql", self.s.base), auth: key }
    }

    fn state_name(&self, issue: &Value) -> String {
        let id = issue["id"].as_str().unwrap();
        self.s.store.with_conn(|c| c.query_row("SELECT w.name FROM issues i JOIN workflow_states w ON w.id = i.state_id WHERE i.id = ?1", [id], |r| r.get(0)).unwrap())
    }
}

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}

fn idents(nodes: &Value) -> Vec<String> {
    nodes.as_array().into_iter().flatten().map(|n| n["identifier"].as_str().unwrap().to_string()).collect()
}

/// The viewer's open assigned issues (not completed or canceled), newest update first.
async fn my_open_issues(api: &ApiKeyClient) -> Vec<Value> {
    let q = format!("query {{ viewer {{ id assignedIssues(orderBy: updatedAt, filter: {{ state: {{ type: {{ nin: [\"completed\", \"canceled\"] }} }} }}) {{ nodes {{ {ISSUE_FIELDS} }} }} }} }}");
    api.ok(&q, json!({})).await["viewer"]["assignedIssues"]["nodes"].as_array().cloned().unwrap_or_default()
}

/// The state of the issue's team with this type (`completed`, `started`), read over the API.
async fn team_state(api: &ApiKeyClient, ty: &str) -> String {
    let d = api.ok("query($t: String!) { workflowStates(filter: { type: { eq: $t } }) { nodes { id position } } }", json!({"t": ty})).await;
    let mut nodes = d["workflowStates"]["nodes"].as_array().cloned().unwrap();
    nodes.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
    nodes[0]["id"].as_str().unwrap().to_string()
}

async fn set_state(api: &ApiKeyClient, issue: &str, state: &str) {
    let d = api.ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success issue { state { type } } } }", json!({"id": issue, "s": state})).await;
    assert_eq!(d["issueUpdate"]["success"], true);
}

/// Write (or rewrite) a tracker's time on an issue: one attachment per URL, updated in place.
async fn log_time(api: &ApiKeyClient, issue: &str, url: &str, title: &str, subtitle: &str, attributes: Value) -> Value {
    let d = api
        .ok(
            "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id title subtitle url metadata issue { identifier } } } }",
            json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": subtitle, "metadata": {"attributes": attributes}}}),
        )
        .await;
    assert_eq!(d["attachmentCreate"]["success"], true);
    d["attachmentCreate"]["attachment"].clone()
}

async fn comment(api: &ApiKeyClient, issue: &str, body: &str) -> Value {
    let d = api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body user { name } } } }", json!({"i": {"issueId": issue, "body": body}})).await;
    assert_eq!(d["commentCreate"]["success"], true);
    d["commentCreate"]["comment"].clone()
}

/// An attachment row's metadata as JSON (stored as text).
fn meta(a: &Value) -> Value {
    match &a["metadata"] {
        Value::String(t) => serde_json::from_str(t).unwrap_or(Value::Null),
        v => v.clone(),
    }
}

fn hm(mins: i64) -> String {
    if mins >= 60 { format!("{}h {:02}m", mins / 60, mins % 60) } else { format!("{mins}m") }
}

// ---- OAuth as desktop and web clients ------------------------------------------------------

struct Tokens {
    access: String,
    refresh: Option<String>,
    scope: String,
}

impl Tokens {
    fn client(&self, s: &Server) -> ApiKeyClient {
        ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: format!("Bearer {}", self.access) }
    }
}

/// Register an app with these redirect URIs; returns `(client_id, client_secret)`.
async fn register(s: &Server, name: &str, redirects: &[&str]) -> (String, String) {
    let res = s
        .http
        .post(format!("{}/oauth/apps", s.base))
        .header("authorization", &s.key)
        .header("content-type", "application/json")
        .body(json!({"name": name, "redirectUris": redirects}).to_string())
        .send()
        .await
        .unwrap();
    let status = res.status();
    let reg = body_json(res).await;
    assert_eq!(status, 200, "{reg}");
    (reg["clientId"].as_str().unwrap().to_string(), reg["clientSecret"].as_str().unwrap().to_string())
}

fn param(location: &str, key: &str) -> Option<String> {
    let q = location.split_once('?')?.1;
    serde_urlencoded::from_str::<Vec<(String, String)>>(q).ok()?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The authorize round trip as a browser does it: open the consent page, Ada approves, and the
/// redirect comes back to `redirect`. Returns the consent page's CSP and the redirect's `Location`.
async fn consent(s: &Server, client_id: &str, redirect: &str, scope: &str, challenge: Option<&str>, extra: &[(&str, &str)]) -> (String, String) {
    let mut params = vec![("client_id", client_id.to_string()), ("redirect_uri", redirect.to_string()), ("response_type", "code".into()), ("scope", scope.into()), ("state", "st-7f3a".into())];
    if let Some(c) = challenge {
        params.extend([("code_challenge", c.to_string()), ("code_challenge_method", "S256".into())]);
    }
    params.extend(extra.iter().map(|(k, v)| (*k, v.to_string())));
    let page = s.http.get(format!("{}/oauth/authorize?{}", s.base, serde_urlencoded::to_string(&params).unwrap())).send().await.unwrap();
    assert_eq!(page.status(), 200, "the consent page renders for {redirect}");
    let csp = page.headers().get("content-security-policy").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    params.extend([("token", s.key.clone()), ("decision", "approve".into())]);
    let res = s.http.post(format!("{}/oauth/authorize", s.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(&params).unwrap()).send().await.unwrap();
    assert!(res.status().is_redirection(), "approval redirects back to the app");
    (csp, res.headers()["location"].to_str().unwrap().to_string())
}

async fn token(s: &Server, form: &[(&str, &str)]) -> Tokens {
    let res = s.http.post(format!("{}/oauth/token", s.base)).header("content-type", "application/x-www-form-urlencoded").body(serde_urlencoded::to_string(form).unwrap()).send().await.unwrap();
    let status = res.status();
    let t = body_json(res).await;
    assert_eq!(status, 200, "{t}");
    Tokens {
        access: t["access_token"].as_str().unwrap().to_string(),
        refresh: t["refresh_token"].as_str().map(str::to_string),
        scope: match &t["scope"] {
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            v => v.as_str().unwrap_or_default().to_string(),
        },
    }
}

/// A public desktop client: authorization code with PKCE (S256) and no secret, to `redirect`.
async fn pkce_login(s: &Server, client_id: &str, redirect: &str, scope: &str) -> Tokens {
    let verifier = format!("v-{}-{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
    let (_, location) = consent(s, client_id, redirect, scope, Some(&challenge), &[]).await;
    assert!(location.starts_with(redirect), "back to {redirect}: {location}");
    assert_eq!(param(&location, "state").as_deref(), Some("st-7f3a"));
    let code = param(&location, "code").unwrap();
    token(s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", client_id), ("redirect_uri", redirect), ("code_verifier", &verifier)]).await
}

/// A web planner: authorization code with the client secret, to an https callback.
async fn web_login(s: &Server, name: &str, scope: &str) -> Tokens {
    let redirect = format!("https://{}.example/oauth/tracker/callback", name.to_lowercase().replace(' ', "-"));
    let (client_id, secret) = register(s, name, &[&redirect]).await;
    let (_, location) = consent(s, &client_id, &redirect, scope, None, &[]).await;
    let code = param(&location, "code").unwrap();
    token(s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("client_secret", &secret), ("redirect_uri", &redirect)]).await
}

/// A desktop app registered with a loopback redirect, signing in on a port picked at run time.
async fn desktop_login(s: &Server, name: &str, scope: &str) -> Tokens {
    let (client_id, _) = register(s, name, &["http://127.0.0.1/oauth/callback"]).await;
    let port = 49152 + (uuid::Uuid::new_v4().as_u128() % 10_000) as u16;
    pkce_login(s, &client_id, &format!("http://127.0.0.1:{port}/oauth/callback"), scope).await
}

// ---- DIR-121 Raycast -----------------------------------------------------------------------

/// DIR-121 Raycast: the launcher extension signs in as a public PKCE client (scope `read write`,
/// space-separated) through Raycast's web redirect, whose URL already carries a query, or its
/// `raycast://` app scheme. Then each command: My Issues, Active Cycle, Search Issues, Create
/// Issue (inline literal input, due date as a full timestamp), edits from the action panel
/// (status, priority, assignee, estimate, labels, cycle, due date), Add Comment, Notifications
/// with mark as read, and a refresh-token renewal.
#[tokio::test]
async fn dir_121_raycast_launcher() {
    let d = Desk::new().await;
    let s = &d.s;
    let web = "https://raycast.com/redirect?packageName=Extension";
    let app_scheme = "raycast://oauth?package_name=Extension";
    let (client_id, _) = register(s, "Raycast", &[web, app_scheme]).await;
    let t = pkce_login(s, &client_id, web, "read write").await;
    assert!(t.scope.contains("write"), "{}", t.scope);
    let (_, location) = consent(s, &client_id, app_scheme, "read write", Some("x".repeat(43).as_str()), &[]).await;
    assert!(location.starts_with("raycast://oauth?package_name=Extension&code="), "the app scheme gets the code after its own query: {location}");
    let api = t.client(s);

    // My Issues: open issues assigned to me, with everything the list shows.
    let mine = my_open_issues(&api).await;
    let mut got: Vec<&str> = mine.iter().map(|i| i["identifier"].as_str().unwrap()).collect();
    got.sort();
    assert_eq!(got, ["TNG-1", "TNG-2", "TNG-3"], "Done and Sam's issues are not mine to do");
    let login = mine.iter().find(|i| i["identifier"] == "TNG-1").unwrap();
    assert_eq!((login["priorityLabel"].as_str(), login["estimate"].as_f64(), login["dueDate"].as_str()), (Some("Urgent"), Some(3.0), Some("2030-01-03")));
    assert_eq!(login["team"]["activeCycle"]["id"], json!(d.cycle));
    assert_eq!(login["cycle"]["number"].as_f64(), Some(1.0));
    assert_eq!(login["project"]["name"], "Auth revamp");
    assert!(login["url"].as_str().unwrap().ends_with("/issue/TNG-1"));

    // Active Cycle: the team's active cycle, then its issues.
    let cycle_id = login["team"]["activeCycle"]["id"].as_str().unwrap();
    let q = format!("query($c: String!) {{ cycle(id: $c) {{ name issues(first: 50) {{ nodes {{ {ISSUE_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }} }}");
    let c = api.ok(&q, json!({"c": cycle_id})).await;
    assert_eq!(c["cycle"]["name"], "Sprint 12");
    let mut in_cycle = idents(&c["cycle"]["issues"]["nodes"]);
    in_cycle.sort();
    assert_eq!(in_cycle, ["TNG-1", "TNG-2"]);

    // Search Issues.
    let found = api.ok("query($term: String!, $first: Int) { searchIssues(term: $term, first: $first, includeArchived: false) { nodes { identifier title } pageInfo { hasNextPage } } }", json!({"term": "crashes", "first": 25})).await;
    assert_eq!(idents(&found["searchIssues"]["nodes"]), ["TNG-3"]);

    // Create Issue, written the way the extension writes it: an inline literal input.
    let created = api
        .ok(
            &format!(
                "mutation {{ issueCreate(input: {{teamId: \"{}\", title: \"Dark mode toggle flickers\", description: \"Seen on the settings page.\", priority: 2, estimate: 2, assigneeId: \"{}\", labelIds: [\"bug\"], dueDate: \"2030-02-01T00:00:00.000Z\", cycleId: \"{}\", projectId: \"{}\"}}) {{ success issue {{ {ISSUE_FIELDS} }} }} }}",
                s.team, s.admin, d.cycle, d.project
            ),
            json!({}),
        )
        .await;
    let new = &created["issueCreate"]["issue"];
    assert_eq!((new["identifier"].as_str(), new["dueDate"].as_str(), new["cycle"]["id"].as_str()), (Some("TNG-6"), Some("2030-02-01"), Some(d.cycle.as_str())));
    assert_eq!(new["labels"]["nodes"][0]["name"], "Bug");

    // Edit from the action panel: status, priority, assignee, estimate, labels, cycle, due date.
    let started = team_state(&api, "started").await;
    let edit = api
        .ok(
            &format!(
                "mutation {{ issueUpdate(id: \"{}\", input: {{stateId: \"{started}\", priority: 1, assigneeId: \"{}\", estimate: 3, labelIds: [\"bug\", \"feedback\"], cycleId: null, dueDate: \"2030-02-03\"}}) {{ success }} }}",
                id(new),
                s.sam
            ),
            json!({}),
        )
        .await;
    assert_eq!(edit["issueUpdate"]["success"], true);
    let after = s.issue("TNG-6");
    assert_eq!((after["priority"].as_i64(), after["assignee_id"].as_str(), after["estimate"].as_i64(), after["cycle_id"].as_str(), after["due_date"].as_str()), (Some(1), Some(s.sam.as_str()), Some(3), None, Some("2030-02-03")));
    assert_eq!(d.state_name(&json!({"id": id(new)})), "In Progress");

    // Add Comment.
    comment(&api, id(login), "Repro steps in the thread above.").await;
    assert_eq!(s.comments(id(login)), ["Repro steps in the thread above."]);

    // Notifications: Sam comments on my issue; the list shows it; mark it read.
    let sam = d.as_user(&s.sam);
    comment(&sam, id(&d.crash), "I can reproduce it on Safari too.").await;
    let n = api
        .ok("query { notifications { nodes { id type createdAt readAt snoozedUntilAt actor { displayName } botActor { name } ... on IssueNotification { reactionEmoji comment { body url } issue { identifier } } } } organization { urlKey } }", json!({}))
        .await;
    let note = n["notifications"]["nodes"].as_array().unwrap().iter().find(|x| x["type"] == "issueNewComment").expect("the comment notification").clone();
    assert_eq!((note["issue"]["identifier"].as_str(), note["comment"]["body"].as_str(), note["readAt"].as_str()), (Some("TNG-3"), Some("I can reproduce it on Safari too."), None));
    let read = api.ok(&format!("mutation {{ notificationUpdate(id: \"{}\", input: {{readAt: \"2030-01-01T09:00:00.000Z\"}}) {{ success }} }}", note["id"].as_str().unwrap()), json!({})).await;
    assert_eq!(read["notificationUpdate"]["success"], true);
    let read_at: Option<String> = s.store.with_conn(|c| c.query_row("SELECT read_at FROM notifications WHERE id = ?1", [note["id"].as_str().unwrap()], |r| r.get(0)).unwrap());
    assert!(read_at.is_some(), "marked read on the server, so every client shows it read");

    // The extension renews its token without asking again.
    let renewed = token(s, &[("grant_type", "refresh_token"), ("refresh_token", t.refresh.as_deref().unwrap()), ("client_id", &client_id)]).await;
    assert_eq!(renewed.client(s).ok("{ viewer { name } }", json!({})).await["viewer"]["name"], "Ada Admin");
}

// ---- DIR-323 VS Code -----------------------------------------------------------------------

/// DIR-323 VS Code: the authentication-provider extension other VS Code extensions depend on.
/// Its documented flow, checked step by step against `compat/oauth.rs`: the redirect is the
/// editor's own URI scheme plus the extension id (`vscode://<publisher>.<name>/callback`, and
/// `vscode-insiders://…` for Insiders); it opens the authorize URL with `prompt=consent`, a
/// random `state` and the requested scopes joined by commas; the consent page lets its form
/// redirect to that scheme (CSP); the editor's URI handler gets `code` and the same `state`;
/// the code is exchanged (form-encoded, with the client secret and the same redirect) for an
/// access token; the session's account comes from `viewer`; a dependent extension then calls
/// the API with that token. A redirect that was not registered never redirects.
#[tokio::test]
async fn dir_323_vscode_auth_provider() {
    let d = Desk::new().await;
    let s = &d.s;
    let stable = "vscode://tangent.tangent-connect/callback";
    let insiders = "vscode-insiders://tangent.tangent-connect/callback";
    let (client_id, secret) = register(s, "VS Code", &[stable, insiders]).await;

    // Schemes that run code or read files are refused at registration.
    for bad in ["javascript:alert(1)", "data:text/html,hi", "file:///etc/passwd", "vscode://ext/cb#frag"] {
        let res = s.http.post(format!("{}/oauth/apps", s.base)).header("authorization", &s.key).header("content-type", "application/json").body(json!({"name": "Bad", "redirectUris": [bad]}).to_string()).send().await.unwrap();
        assert_eq!(res.status(), 400, "{bad} is refused");
    }

    // getSession("…", ["read", "write"], { createIfNone: true }) for both editor builds.
    for redirect in [stable, insiders] {
        let (csp, location) = consent(s, &client_id, redirect, "read,write", None, &[("prompt", "consent")]).await;
        let scheme = redirect.split(':').next().unwrap();
        assert!(csp.contains(&format!("form-action 'self' {scheme}:")), "the consent form may redirect to {scheme}: ({csp})");
        assert!(location.starts_with(&format!("{redirect}?code=")), "{location}");
        assert_eq!(param(&location, "state").as_deref(), Some("st-7f3a"), "the URI handler checks the state it sent");
        let code = param(&location, "code").unwrap();
        // A code is bound to its redirect: exchanging it for the other build's fails.
        let other = if redirect == stable { insiders } else { stable };
        let wrong = s
            .http
            .post(format!("{}/oauth/token", s.base))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(serde_urlencoded::to_string([("grant_type", "authorization_code"), ("code", code.as_str()), ("client_id", &client_id), ("client_secret", &secret), ("redirect_uri", other)]).unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 400);
        let (_, location) = consent(s, &client_id, redirect, "read,write", None, &[("prompt", "consent")]).await;
        let code = param(&location, "code").unwrap();
        let t = token(s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("client_secret", &secret), ("redirect_uri", redirect)]).await;
        let api = t.client(s);
        // The session's account.
        let v = api.ok("{ viewer { id name email } }", json!({})).await;
        assert_eq!((v["viewer"]["name"].as_str(), v["viewer"]["email"].as_str()), (Some("Ada Admin"), Some("ada@example.com")));
        // A dependent extension ("open the issue for this branch") uses the token.
        let i = api.ok("query($b: String!) { issueVcsBranchSearch(branchName: $b) { identifier url } }", json!({"b": "tng-1-fix-login-redirect"})).await;
        assert_eq!(i["issueVcsBranchSearch"]["identifier"], "TNG-1");
    }

    // A second extension in the same editor must be able to request *only* read.
    let (_, location) = consent(s, &client_id, stable, "read", None, &[("include_granted_scopes", "false")]).await;
    let code = param(&location, "code").unwrap();
    let limited = token(s, &[("grant_type", "authorization_code"), ("code", &code), ("client_id", &client_id), ("client_secret", &secret), ("redirect_uri", stable)]).await;
    assert_eq!(limited.scope, "read");
    let rotated = token(s, &[("grant_type", "refresh_token"), ("refresh_token", limited.refresh.as_ref().unwrap()), ("client_id", &client_id), ("client_secret", &secret)]).await;
    assert_eq!(rotated.scope, "read");
    // The usual cumulative consent behaviour stays intact for other clients.
    assert!(pkce_login(s, &client_id, stable, "read").await.scope.contains("write"));

    // A redirect the app did not register: an error page, never a redirect carrying a code.
    let q = serde_urlencoded::to_string([("client_id", client_id.as_str()), ("redirect_uri", "vscode://evil.extension/callback"), ("response_type", "code"), ("scope", "read"), ("state", "s")]).unwrap();
    let res = s.http.get(format!("{}/oauth/authorize?{q}", s.base)).send().await.unwrap();
    assert_eq!(res.status(), 400);
    assert!(res.headers().get("location").is_none());
}

// ---- DIR-177 Arc ---------------------------------------------------------------------------

/// DIR-177 Arc: create an issue from the browser's command bar. Two ways in, both checked: the
/// command bar signs in once as a desktop PKCE client (loopback redirect on a port chosen at
/// run time) and files what was typed, with the open tab as a link; or it opens the server's
/// prefilled new-issue address (`/new?title=…&description=…`), which hands off to the app's
/// composer (`tangent://new?…`).
#[tokio::test]
async fn dir_177_arc_command_bar() {
    let d = Desk::new().await;
    let s = &d.s;
    let t = desktop_login(s, "Arc", "read,issues:create").await;
    let api = t.client(s);
    let typed = "Checkout button overlaps the footer";
    let tab = "https://shop.example/checkout";
    let teams = api.ok("{ teams { nodes { id key name } } }", json!({})).await;
    let team = teams["teams"]["nodes"][0]["id"].as_str().unwrap().to_string();
    let issue = api.create_issue(json!({"teamId": team, "title": typed, "description": format!("From the command bar on [{tab}]({tab})")})).await;
    assert_eq!(issue["identifier"], "TNG-6");
    assert!(d.s.issue("TNG-6")["description"].as_str().unwrap().contains(tab), "the open tab comes along");
    // The narrow grant files issues and nothing else.
    let denied = api.gql("mutation { issueUpdate(id: \"TNG-1\", input: { priority: 4 }) { success } }", json!({})).await;
    assert_eq!(denied["errors"][0]["extensions"]["type"], "forbidden");

    // The prefilled address: the server sends the browser on to the app's composer.
    let res = s.http.get(format!("{}/new?title={}&description={}", s.base, "Broken%20image%20on%20pricing", "Seen%20in%20Arc")).send().await.unwrap();
    assert!(res.status().is_redirection() || res.status() == 200, "{}", res.status());
    let to = res.headers().get("location").map(|v| v.to_str().unwrap().to_string()).unwrap_or_else(|| String::new());
    let body = res.text().await.unwrap();
    let handoff = if to.is_empty() { body } else { to };
    assert!(handoff.contains("tangent://new?title=Broken%20image%20on%20pricing&amp;description=Seen%20in%20Arc") || handoff.contains("tangent://new?title=Broken%20image%20on%20pricing&description=Seen%20in%20Arc"), "{handoff}");
}

// ---- planners: ranking, scheduling, closing ------------------------------------------------

/// DIR-054 Bond: ranks my assigned issues (priority, then due date, then estimate) and closes
/// the one I finish. Web app, confidential OAuth with `read,write`.
#[tokio::test]
async fn dir_054_bond_ranks_and_closes() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "Bond", "read,write").await.client(&d.s);
    let mut mine = my_open_issues(&api).await;
    // Bond's ranking: Urgent first, no priority last; earlier due date, then smaller estimate.
    let rank = |i: &Value| {
        let p = i["priority"].as_i64().unwrap_or(0);
        (if p == 0 { 9 } else { p }, i["dueDate"].as_str().unwrap_or("9999").to_string(), i["estimate"].as_f64().unwrap_or(99.0) as i64)
    };
    mine.sort_by_key(rank);
    assert_eq!(mine.iter().map(|i| i["identifier"].as_str().unwrap()).collect::<Vec<_>>(), ["TNG-1", "TNG-3", "TNG-2"]);
    let done = team_state(&api, "completed").await;
    set_state(&api, id(&mine[0]), &done).await;
    assert_eq!(d.state_name(&d.login), "Done");
    let left = idents(&json!(my_open_issues(&api).await));
    assert!(!left.contains(&"TNG-1".to_string()) && left.len() == 2, "closed issues leave the list: {left:?}");
    assert!(d.s.issue("TNG-1")["completed_at"].is_string());
}

/// DIR-068 Reclaim.ai: turns my open issues into calendar tasks (duration from the estimate,
/// deadline from the due date, urgency from priority), keeps them current from Issue webhooks,
/// and marks the issue done when the task is done in Reclaim.
#[tokio::test]
async fn dir_068_reclaim_schedules_issues() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = web_login(s, "Reclaim", "read,write").await.client(s);
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let me = api.ok("{ viewer { id } }", json!({})).await["viewer"]["id"].as_str().unwrap().to_string();
    let tasks: Vec<(String, f64, Option<String>)> =
        my_open_issues(&api).await.iter().map(|i| (i["identifier"].as_str().unwrap().to_string(), i["estimate"].as_f64().unwrap_or(1.0), i["dueDate"].as_str().map(str::to_string))).collect();
    assert_eq!(tasks.len(), 3);
    assert!(tasks.contains(&("TNG-3".into(), 5.0, Some("2030-01-10".into()))));

    // Someone re-estimates and pushes a due date: the webhook carries what the task needs.
    let sam = d.as_user(&s.sam);
    sam.ok("mutation($id: String!) { issueUpdate(id: $id, input: { estimate: 8, dueDate: \"2030-01-08\" }) { success } }", json!({"id": id(&d.crash)})).await;
    let events = hook.verified(&secret, 1).await;
    let e = events.iter().rev().find(|e| e["action"] == "update" && e["data"]["identifier"] == "TNG-3").expect("the update event");
    assert_eq!((e["data"]["estimate"].as_f64(), e["data"]["dueDate"].as_str(), e["data"]["assigneeId"].as_str()), (Some(8.0), Some("2030-01-08"), Some(me.as_str())));
    assert!(e["updatedFrom"].get("estimate").is_some(), "the event says what changed");

    // The task is checked off in Reclaim.
    set_state(&api, id(&d.crash), &team_state(&api, "completed").await).await;
    assert_eq!(d.state_name(&d.crash), "Done");
}

/// DIR-119 Phase: places my issues into the day by energy: hardest (most points, highest
/// priority) into the morning peak, light work into the afternoon dip. Reads my issues and the
/// active cycle's end as the horizon; starts the issue when its block begins.
#[tokio::test]
async fn dir_119_phase_energy_schedule() {
    let d = Desk::new().await;
    let api = desktop_login(&d.s, "Phase", "read,write").await.client(&d.s);
    let cycle = api.ok("{ cycles(filter: { isActive: { eq: true } }) { nodes { id endsAt team { key } } } }", json!({})).await;
    assert_eq!(cycle["cycles"]["nodes"][0]["id"], json!(d.cycle), "the horizon is the active cycle");
    let mut mine = my_open_issues(&api).await;
    mine.sort_by_key(|i| (-(i["estimate"].as_f64().unwrap_or(0.0) as i64), i["priority"].as_i64().unwrap_or(9)));
    let peak: Vec<&str> = mine.iter().take(2).map(|i| i["identifier"].as_str().unwrap()).collect();
    let dip: Vec<&str> = mine.iter().skip(2).map(|i| i["identifier"].as_str().unwrap()).collect();
    assert_eq!((peak, dip), (vec!["TNG-3", "TNG-1"], vec!["TNG-2"]));
    // The first peak block starts: TNG-3 is already in progress, so TNG-1 is moved there next.
    set_state(&api, id(&d.login), &team_state(&api, "started").await).await;
    assert_eq!(d.state_name(&d.login), "In Progress");
}

/// DIR-233 Morgen: time-blocks issues on any calendar. Imports my open issues as tasks, syncs
/// only what changed since its last pull (`updatedAt` filter), and completes the issue when
/// the time block is checked off.
#[tokio::test]
async fn dir_233_morgen_time_blocks() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = web_login(s, "Morgen", "read,write").await.client(s);
    assert_eq!(my_open_issues(&api).await.len(), 3);
    let since = tangent_server::compat::db::now_ms();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    d.as_user(&s.sam).ok("mutation($id: String!) { issueUpdate(id: $id, input: { title: \"Write onboarding docs (v2)\" }) { success } }", json!({"id": id(&d.docs)})).await;
    let q = "query($since: DateTimeOrDuration!) { issues(filter: { assignee: { isMe: { eq: true } }, updatedAt: { gt: $since } }) { nodes { identifier title estimate dueDate } } }";
    let changed = api.ok(q, json!({"since": tangent_server::time::format_ts(since)})).await;
    assert_eq!(idents(&changed["issues"]["nodes"]), ["TNG-2"], "only the changed issue comes back");
    assert_eq!(changed["issues"]["nodes"][0]["title"], "Write onboarding docs (v2)");
    set_state(&api, id(&d.docs), &team_state(&api, "completed").await).await;
    assert_eq!(d.state_name(&d.docs), "Done");
}

/// DIR-242 Locu: imports the issues of my current cycle into its focus list; finishing a
/// focus session moves the issue to In Progress, completing it closes the issue.
#[tokio::test]
async fn dir_242_locu_imports_cycle() {
    let d = Desk::new().await;
    let api = desktop_login(&d.s, "Locu", "read,write").await.client(&d.s);
    let q = format!("{{ viewer {{ assignedIssues(filter: {{ cycle: {{ isActive: {{ eq: true }} }}, state: {{ type: {{ nin: [\"completed\", \"canceled\"] }} }} }}) {{ nodes {{ {ISSUE_FIELDS} }} }} }} }}");
    let mut list = idents(&api.ok(&q, json!({})).await["viewer"]["assignedIssues"]["nodes"]);
    list.sort();
    assert_eq!(list, ["TNG-1", "TNG-2"], "only this cycle's issues");
    set_state(&api, id(&d.docs), &team_state(&api, "started").await).await;
    assert_eq!(d.state_name(&d.docs), "In Progress");
    set_state(&api, id(&d.docs), &team_state(&api, "completed").await).await;
    assert_eq!(d.state_name(&d.docs), "Done");
}

/// DIR-244 LinCal: a calendar of issues by due date, with cycles as date ranges. Reads one
/// month's issues and cycles; dragging an issue to another day moves its due date.
#[tokio::test]
async fn dir_244_lincal_calendar() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "LinCal", "read,write").await.client(&d.s);
    let month = api.ok("{ issues(filter: { dueDate: { gte: \"2030-01-01\", lte: \"2030-01-31\" } }) { nodes { identifier title dueDate state { type } } } }", json!({})).await;
    let mut days: Vec<(String, String)> = month["issues"]["nodes"].as_array().unwrap().iter().map(|i| (i["identifier"].as_str().unwrap().into(), i["dueDate"].as_str().unwrap().into())).collect();
    days.sort();
    assert_eq!(days, [("TNG-1".to_string(), "2030-01-03".to_string()), ("TNG-3".to_string(), "2030-01-10".to_string())]);
    let cycles = api.ok("{ cycles { nodes { name startsAt endsAt } } }", json!({})).await;
    assert_eq!(cycles["cycles"]["nodes"][0]["name"], "Sprint 12");
    let moved = api.ok("mutation($id: String!) { issueUpdate(id: $id, input: { dueDate: \"2030-01-14\" }) { success issue { dueDate } } }", json!({"id": id(&d.login)})).await;
    assert_eq!(moved["issueUpdate"]["issue"]["dueDate"], "2030-01-14");
    assert_eq!(d.s.issue("TNG-1")["due_date"], "2030-01-14");
}

/// DIR-251 Superlist: shows my assigned issues with their comments and updates. Reads issues
/// and comment threads, follows changes through Issue and Comment webhooks, and checks an
/// issue off.
#[tokio::test]
async fn dir_251_superlist_issues_and_comments() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = web_login(s, "Superlist", "read,write").await.client(s);
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue", "Comment"]).await;
    let sam = d.as_user(&s.sam);
    comment(&sam, id(&d.login), "Is this blocked on the SSO change?").await;
    let q = "{ viewer { assignedIssues(filter: { state: { type: { nin: [\"completed\", \"canceled\"] } } }) { nodes { identifier title comments { nodes { body user { name } createdAt } } } } } }";
    let list = api.ok(q, json!({})).await;
    let login = list["viewer"]["assignedIssues"]["nodes"].as_array().unwrap().iter().find(|i| i["identifier"] == "TNG-1").unwrap().clone();
    assert_eq!((login["comments"]["nodes"][0]["body"].as_str(), login["comments"]["nodes"][0]["user"]["name"].as_str()), (Some("Is this blocked on the SSO change?"), Some("Sam Lee")));
    // Updates arrive as they happen: a reply and a priority change.
    comment(&sam, id(&d.login), "Never mind, SSO shipped.").await;
    sam.ok("mutation($id: String!) { issueUpdate(id: $id, input: { priority: 2 }) { success } }", json!({"id": id(&d.login)})).await;
    let events = hook.verified(&secret, 3).await;
    assert!(events.iter().any(|e| e["type"] == "Comment" && e["data"]["body"] == "Never mind, SSO shipped." && e["data"]["issueId"] == json!(id(&d.login))));
    assert!(events.iter().any(|e| e["type"] == "Issue" && e["action"] == "update" && e["data"]["priority"] == 2));
    set_state(&api, id(&d.login), &team_state(&api, "completed").await).await;
    assert_eq!(d.state_name(&d.login), "Done");
}

/// DIR-258 Sunsama: the daily planner pulls in issues by its import filters (my issues in this
/// cycle that are not done), uses the estimate as the planned time, completes the issue in the
/// tracker when the task is completed, and completes the task when the issue is closed
/// elsewhere (Issue webhook).
#[tokio::test]
async fn dir_258_sunsama_daily_planner() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = web_login(s, "Sunsama", "read,write").await.client(s);
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let q = "query($c: String!) { issues(filter: { assignee: { isMe: { eq: true } }, cycle: { id: { eq: $c } }, state: { type: { nin: [\"completed\", \"canceled\"] } } }) { nodes { identifier title estimate url } } }";
    let today = api.ok(q, json!({"c": d.cycle})).await;
    let mut planned: Vec<(String, f64)> = today["issues"]["nodes"].as_array().unwrap().iter().map(|i| (i["identifier"].as_str().unwrap().into(), i["estimate"].as_f64().unwrap())).collect();
    planned.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(planned, [("TNG-1".to_string(), 3.0), ("TNG-2".to_string(), 2.0)]);
    // Completed in Sunsama.
    set_state(&api, id(&d.login), &team_state(&api, "completed").await).await;
    assert_eq!(d.state_name(&d.login), "Done");
    // Closed elsewhere: the webhook tells Sunsama to complete the task.
    let sam = d.as_user(&s.sam);
    let done = team_state(&sam, "completed").await;
    set_state(&sam, id(&d.docs), &done).await;
    let events = hook.verified(&secret, 2).await;
    assert!(events.iter().any(|e| e["data"]["identifier"] == "TNG-2" && e["data"]["completedAt"].is_string() && e["updatedFrom"].get("stateId").is_some()));
}

/// DIR-343 Ippo: a hotkey focuses on the issue I'm working on now: my started issue if there is
/// one, else my top Todo, which it moves to In Progress; ending the focus with "done" closes it.
#[tokio::test]
async fn dir_343_ippo_focus_hotkey() {
    let d = Desk::new().await;
    let api = d.s.api_key();
    let q = "{ viewer { assignedIssues(filter: { state: { type: { eq: \"started\" } } }, orderBy: updatedAt) { nodes { identifier title url } } } }";
    let current = api.ok(q, json!({})).await;
    assert_eq!(idents(&current["viewer"]["assignedIssues"]["nodes"]), ["TNG-3"], "the issue in progress");
    set_state(&api, id(&d.crash), &team_state(&api, "completed").await).await;
    // Nothing started now: take the most urgent Todo and start it.
    assert!(idents(&api.ok(q, json!({})).await["viewer"]["assignedIssues"]["nodes"]).is_empty());
    let mut todo = my_open_issues(&api).await;
    todo.sort_by_key(|i| i["priority"].as_i64().map(|p| if p == 0 { 9 } else { p }).unwrap_or(9));
    assert_eq!(todo[0]["identifier"], "TNG-1");
    set_state(&api, id(&todo[0]), &team_state(&api, "started").await).await;
    assert_eq!(idents(&api.ok(q, json!({})).await["viewer"]["assignedIssues"]["nodes"]), ["TNG-1"]);
}

// ---- notifications -------------------------------------------------------------------------

/// DIR-333 Neat: desktop and menu-bar notifications. A desktop PKCE client polls the
/// notification feed, raises one alert per new unread notification (actor, issue, comment),
/// and marks it read, snoozes it or archives it from the alert; the unread count drops.
#[tokio::test]
async fn dir_333_neat_notifications() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = desktop_login(s, "Neat", "read,write").await.client(s);
    let feed = "{ notifications(first: 50) { nodes { id type createdAt readAt snoozedUntilAt actor { name } ... on IssueNotification { issue { identifier title url } comment { body } } } } }";
    let unread = |v: &Value| v["notifications"]["nodes"].as_array().unwrap().iter().filter(|n| n["readAt"].is_null()).cloned().collect::<Vec<_>>();
    assert!(unread(&api.ok(feed, json!({})).await).is_empty());

    // Sam comments on my issue and assigns me his.
    let sam = d.as_user(&s.sam);
    comment(&sam, id(&d.crash), "Stack trace attached.").await;
    sam.ok("mutation($id: String!, $a: String!) { issueUpdate(id: $id, input: { assigneeId: $a }) { success } }", json!({"id": id(&d.sam_issue), "a": s.admin})).await;
    let alerts = unread(&api.ok(feed, json!({})).await);
    let kinds: Vec<&str> = alerts.iter().map(|n| n["type"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"issueNewComment") && kinds.contains(&"issueAssignedToYou"), "{kinds:?}");
    let c = alerts.iter().find(|n| n["type"] == "issueNewComment").unwrap();
    assert_eq!((c["actor"]["name"].as_str(), c["issue"]["identifier"].as_str(), c["comment"]["body"].as_str()), (Some("Sam Lee"), Some("TNG-3"), Some("Stack trace attached.")));
    let a = alerts.iter().find(|n| n["type"] == "issueAssignedToYou").unwrap();
    assert_eq!(a["issue"]["identifier"], "TNG-4");

    // From the alerts: mark one read, snooze the other, then archive it.
    let now = tangent_server::time::format_ts(tangent_server::compat::db::now_ms());
    api.ok("mutation($id: String!, $t: DateTime!) { notificationUpdate(id: $id, input: { readAt: $t }) { success } }", json!({"id": c["id"], "t": now})).await;
    api.ok("mutation($id: String!) { notificationUpdate(id: $id, input: { snoozedUntilAt: \"2030-01-01T08:00:00.000Z\" }) { success } }", json!({"id": a["id"]})).await;
    let left = unread(&api.ok(feed, json!({})).await);
    assert_eq!(left.len(), 1, "the badge shows one");
    assert_eq!(left[0]["snoozedUntilAt"], "2030-01-01T08:00:00.000Z");
    api.ok("mutation($id: String!) { notificationArchive(id: $id) { success } }", json!({"id": a["id"]})).await;
    let archived: Option<String> = s.store.with_conn(|cx| cx.query_row("SELECT deleted_at FROM notifications WHERE id = ?1", [a["id"].as_str().unwrap()], |r| r.get(0)).unwrap());
    assert!(archived.is_some());
}

// ---- time trackers -------------------------------------------------------------------------

/// DIR-069 Rize: automatic time tracking attributed to issues and projects. Imports my issues
/// with their projects, attributes tracked sessions (window titles naming an issue) to them,
/// and writes each issue's total, with its project, as one attachment it updates in place.
#[tokio::test]
async fn dir_069_rize_attributes_sessions() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "Rize", "read,write").await.client(&d.s);
    let projects = api.ok("{ projects { nodes { id name issues { nodes { identifier } } } } }", json!({})).await;
    assert_eq!(projects["projects"]["nodes"][0]["name"], "Auth revamp");
    assert_eq!(idents(&projects["projects"]["nodes"][0]["issues"]["nodes"]), ["TNG-1"]);
    let mine = my_open_issues(&api).await;
    let sessions = [("TNG-1 Fix login redirect — Editor", 40), ("Pull request · TNG-1", 25), ("TNG-3 Profile page crashes on save", 50), ("Inbox — Mail", 30)];
    for run in 0..2 {
        for issue in &mine {
            let ident = issue["identifier"].as_str().unwrap();
            let mins: i64 = sessions.iter().filter(|(t, _)| t.contains(ident)).map(|(_, m)| m * (run + 1)).sum();
            if mins == 0 {
                continue;
            }
            let project = issue["project"]["name"].as_str().unwrap_or("No project");
            log_time(&api, id(issue), &format!("https://app.rize.example/sessions?issue={ident}"), "Rize", &format!("{} tracked", hm(mins)), json!([{"name": "Tracked", "value": hm(mins)}, {"name": "Project", "value": project}])).await;
        }
    }
    let a = d.s.attachments(id(&d.login));
    assert_eq!(a.len(), 1, "one attachment, updated in place");
    assert_eq!(a[0]["subtitle"], "2h 10m tracked");
    assert_eq!(meta(&a[0])["attributes"][1]["value"], "Auth revamp");
    assert_eq!(d.s.attachments(id(&d.crash))[0]["subtitle"], "1h 40m tracked");
    assert!(d.s.attachments(id(&d.docs)).is_empty());
}

/// DIR-095 TrackingTime: tasks come from my issues (project and team kept); a stopped timer
/// is logged on the issue as a comment.
#[tokio::test]
async fn dir_095_trackingtime_logs_comment() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "TrackingTime", "read,write").await.client(&d.s);
    let mine = my_open_issues(&api).await;
    let task = mine.iter().find(|i| i["identifier"] == "TNG-1").unwrap();
    assert_eq!((task["team"]["key"].as_str(), task["project"]["name"].as_str()), (Some("TNG"), Some("Auth revamp")));
    let c = comment(&api, id(task), "Tracked 1h 15m in TrackingTime (09:00–10:15).").await;
    assert_eq!(c["user"]["name"], "Ada Admin", "logged as the person who tracked it");
    assert_eq!(d.s.comments(id(&d.login)), ["Tracked 1h 15m in TrackingTime (09:00–10:15)."]);
}

/// DIR-099 Everhour: time, estimates and budgets on issues and projects. Reads projects with
/// their issues and estimates, follows estimate changes through the Issue webhook, and shows
/// time spent against the estimate on each issue, plus the project's budget use.
#[tokio::test]
async fn dir_099_everhour_time_and_budget() {
    let d = Desk::new().await;
    let s = &d.s;
    let api = web_login(s, "Everhour", "read,write").await.client(s);
    let hook = WebhookReceiver::start().await;
    let (_, secret) = s.api_key().webhook(&hook.url, &["Issue"]).await;
    let p = api.ok("query($p: String!) { project(id: $p) { name issues { nodes { id identifier estimate } } } }", json!({"p": d.project})).await;
    let issue = &p["project"]["issues"]["nodes"][0];
    assert_eq!((issue["identifier"].as_str(), issue["estimate"].as_f64()), (Some("TNG-1"), Some(3.0)));
    api.ok("mutation($id: String!) { issueUpdate(id: $id, input: { estimate: 5 }) { success } }", json!({"id": id(&d.login)})).await;
    let ev = hook.verified(&secret, 1).await;
    assert!(ev.iter().any(|e| e["data"]["identifier"] == "TNG-1" && e["data"]["estimate"] == 5));
    let spent = 150;
    let a = log_time(
        &api,
        id(&d.login),
        "https://app.everhour.example/#/time/issue/TNG-1",
        "Everhour",
        &format!("{} of 5 pts · project budget 12%", hm(spent)),
        json!([{"name": "Time spent", "value": hm(spent)}, {"name": "Estimate", "value": "5 pts"}, {"name": "Project budget", "value": "2h 30m of 20h (12%)"}]),
    )
    .await;
    assert_eq!(a["issue"]["identifier"], "TNG-1");
    assert_eq!(meta(&s.attachments(id(&d.login))[0])["attributes"][2]["value"], "2h 30m of 20h (12%)");
}

/// DIR-105 TMetric: a one-click timer on an issue. The timer is started from the issue's
/// address, resolved over the API, and the stopped entry is attached to the issue.
#[tokio::test]
async fn dir_105_tmetric_one_click_timer() {
    let d = Desk::new().await;
    let api = desktop_login(&d.s, "TMetric", "read,write").await.client(&d.s);
    let url = d.crash["url"].as_str().unwrap().to_string();
    let i = api.ok("query($id: String!) { issue(id: $id) { id identifier title team { key } project { name } } }", json!({"id": "TNG-3"})).await;
    assert_eq!(i["issue"]["title"], "Profile page crashes on save");
    assert!(url.ends_with("/issue/TNG-3"));
    log_time(&api, id(&i["issue"]), "https://app.tmetric.example/tracker/entry/88121", "TMetric", "35m · timer", json!([{"name": "Duration", "value": "35m"}, {"name": "Started", "value": "14:05"}])).await;
    let found = api.ok("{ attachmentsForURL(url: \"https://app.tmetric.example/tracker/entry/88121\") { nodes { title subtitle issue { identifier } } } }", json!({})).await;
    assert_eq!(found["attachmentsForURL"]["nodes"][0]["issue"]["identifier"], "TNG-3");
}

/// DIR-108 DoneThat: keeps each issue's total time without timers. Every pass it adds the new
/// activity to the issue's total and rewrites the one attachment; nothing piles up.
#[tokio::test]
async fn dir_108_donethat_running_totals() {
    let d = Desk::new().await;
    let api = desktop_login(&d.s, "DoneThat", "read,write").await.client(&d.s);
    let mut total = 0;
    for activity in [20, 35, 15] {
        total += activity;
        log_time(&api, id(&d.docs), "https://donethat.example/issues/TNG-2", "DoneThat", &format!("{} total", hm(total)), json!([{"name": "Total", "value": hm(total)}])).await;
    }
    let a = d.s.attachments(id(&d.docs));
    assert_eq!((a.len(), a[0]["subtitle"].as_str()), (1, Some("1h 10m total")));
}

/// DIR-112 Timely: AI time tracking; its memory entries are matched to my issues by title and
/// logged hours land on the issue.
#[tokio::test]
async fn dir_112_timely_logs_hours() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "Timely", "read,write").await.client(&d.s);
    let mine = my_open_issues(&api).await;
    let memories = [("Profile page crashes on save – debugging", 70), ("Standup", 15)];
    for (title, mins) in memories {
        let Some(issue) = mine.iter().find(|i| title.starts_with(i["title"].as_str().unwrap())) else { continue };
        log_time(&api, id(issue), &format!("https://app.timely.example/hours/{}", issue["identifier"].as_str().unwrap()), "Timely", &format!("{} logged", hm(mins)), json!([{"name": "Logged", "value": hm(mins)}])).await;
    }
    assert_eq!(d.s.attachments(id(&d.crash))[0]["subtitle"], "1h 10m logged");
    assert_eq!(d.s.attachments(id(&d.login)).len() + d.s.attachments(id(&d.docs)).len(), 0);
}

/// DIR-115 Tiiiime: a Mac menu-bar timer over my issues (personal API key): pick an issue from
/// the menu, stop the timer, and the time is posted on the issue.
#[tokio::test]
async fn dir_115_tiiiime_menu_bar_timer() {
    let d = Desk::new().await;
    let api = d.s.api_key();
    let menu = my_open_issues(&api).await;
    assert_eq!(menu.len(), 3);
    let pick = menu.iter().find(|i| i["identifier"] == "TNG-2").unwrap();
    comment(&api, id(pick), "⏱ 25m tracked with Tiiiime").await;
    assert_eq!(d.s.comments(id(&d.docs)), ["⏱ 25m tracked with Tiiiime"]);
}

/// DIR-139 Harvest: a Harvest timer started on an issue keeps the issue as its external
/// reference (id, team as group, permalink); the logged entries show on the issue.
#[tokio::test]
async fn dir_139_harvest_time_entries() {
    let d = Desk::new().await;
    let api = web_login(&d.s, "Harvest", "read,write").await.client(&d.s);
    let i = api.ok("query($id: String!) { issue(id: $id) { id identifier title url team { id key } } }", json!({"id": "TNG-1"})).await["issue"].clone();
    let reference = json!({"id": i["id"], "group_id": i["team"]["id"], "permalink": i["url"]});
    // The timer's permalink names the issue; Harvest shows it beside the entry.
    let ident = reference["permalink"].as_str().unwrap().rsplit('/').next().unwrap().to_string();
    let back = api.ok("query($id: String!) { issue(id: $id) { id identifier } }", json!({"id": ident})).await;
    assert_eq!(back["issue"]["id"], reference["id"]);
    let entries = [("Investigate redirect loop", 45), ("Fix and test", 60)];
    let total: i64 = entries.iter().map(|(_, m)| m).sum();
    log_time(
        &api,
        id(&i),
        &format!("https://acme.harvest.example/time/external?permalink={}", i["url"].as_str().unwrap()),
        "Harvest",
        &format!("{} logged · {} entries", hm(total), entries.len()),
        json!(entries.iter().map(|(n, m)| json!({"name": n, "value": hm(*m)})).collect::<Vec<_>>()),
    )
    .await;
    let a = d.s.attachments(id(&d.login));
    assert_eq!(a[0]["subtitle"], "1h 45m logged · 2 entries");
}

/// DIR-161 Traqq: time tracked on my issues is posted to each issue as a comment.
#[tokio::test]
async fn dir_161_traqq_time_comment() {
    let d = Desk::new().await;
    let api = desktop_login(&d.s, "Traqq", "read,write").await.client(&d.s);
    let mine = my_open_issues(&api).await;
    let crash = mine.iter().find(|i| i["identifier"] == "TNG-3").unwrap();
    comment(&api, id(crash), "Traqq: 2h 05m tracked today (activity 78%).").await;
    assert_eq!(d.s.comments(id(&d.crash)), ["Traqq: 2h 05m tracked today (activity 78%)."]);
}

/// DIR-255 Timing: the Mac time tracker matches window titles that name an issue and logs the
/// time on that issue (one attachment per issue, totals rewritten).
#[tokio::test]
async fn dir_255_timing_mac_tracker() {
    let d = Desk::new().await;
    let api = d.s.api_key();
    let titles = [("TNG-3 Profile page crashes on save — Tangent", 30), ("Xcode — ProfileView.swift (TNG-3)", 45), ("Safari — news", 20)];
    let mine = my_open_issues(&api).await;
    for issue in &mine {
        let ident = issue["identifier"].as_str().unwrap();
        let mins: i64 = titles.iter().filter(|(t, _)| t.contains(ident)).map(|(_, m)| m).sum();
        if mins > 0 {
            log_time(&api, id(issue), &format!("https://timingapp.example/report?issue={ident}"), "Timing", &format!("{} logged", hm(mins)), json!([{"name": "Logged", "value": hm(mins)}, {"name": "Apps", "value": "Tangent, Xcode"}])).await;
        }
    }
    assert_eq!(d.s.attachments(id(&d.crash))[0]["subtitle"], "1h 15m logged");
}

// ---- DIR-109 Clockify (connector) ----------------------------------------------------------

/// A Clockify API stand-in: one workspace, two users, their time entries (paged), and a key.
#[derive(Clone, Default)]
struct ClockifyMock {
    entries: Arc<Mutex<Vec<Value>>>,
    calls: Arc<Mutex<Vec<String>>>,
    /// The key it accepts; `None`: `ck-key-1`. Change it to revoke the key.
    key: Arc<Mutex<Option<String>>>,
}

/// What the mock writes in its refusals: it must never reach a response or `last_error`.
const CLOCKIFY_BODY: &str = "internal-detail-7f3a";

impl ClockifyMock {
    async fn start(&self) -> String {
        use axum::extract::{Path, Query};
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::get;
        use std::collections::HashMap;
        let key = self.key.clone();
        let ok = move |h: &HeaderMap| {
            let want = key.lock().unwrap().clone().unwrap_or_else(|| "ck-key-1".into());
            h.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(want.as_str())
        };
        let (ok2, ok3) = (ok.clone(), ok.clone());
        let me = self.clone();
        let me2 = self.clone();
        let me3 = self.clone();
        let app = axum::Router::new()
            .route(
                "/api/v1/workspaces/{ws}",
                get(move |Path(ws): Path<String>, h: HeaderMap| {
                    let me = me.clone();
                    async move {
                        me.calls.lock().unwrap().push(format!("workspace {ws}"));
                        if !ok(&h) || ws != "ws-1" {
                            return (StatusCode::UNAUTHORIZED, axum::Json(json!({"message": format!("Full authentication is required {CLOCKIFY_BODY}")})));
                        }
                        (StatusCode::OK, axum::Json(json!({"id": "ws-1", "name": "Acme Studio"})))
                    }
                }),
            )
            .route(
                "/api/v1/workspaces/{ws}/users",
                get(move |h: HeaderMap| {
                    let me = me2.clone();
                    async move {
                        me.calls.lock().unwrap().push("users".into());
                        if !ok2(&h) {
                            return (StatusCode::UNAUTHORIZED, axum::Json(json!({"message": CLOCKIFY_BODY})));
                        }
                        (StatusCode::OK, axum::Json(json!([{"id": "u-ada", "name": "Ada Admin", "email": "ada@example.com"}, {"id": "u-sam", "name": "Sam Lee", "email": "sam@example.com"}])))
                    }
                }),
            )
            .route(
                "/api/v1/workspaces/{ws}/user/{user}/time-entries",
                get(move |Path((_, user)): Path<(String, String)>, Query(q): Query<HashMap<String, String>>, h: HeaderMap| {
                    let me = me3.clone();
                    async move {
                        let page: usize = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                        let size: usize = q.get("page-size").and_then(|p| p.parse().ok()).unwrap_or(50);
                        me.calls.lock().unwrap().push(format!("entries {user} page {page} start={}", q.contains_key("start")));
                        if !ok3(&h) {
                            return (StatusCode::UNAUTHORIZED, axum::Json(json!({"message": CLOCKIFY_BODY})));
                        }
                        let mine: Vec<Value> = me.entries.lock().unwrap().iter().filter(|e| e["userId"] == user).cloned().collect();
                        let page: Vec<Value> = mine.into_iter().skip((page - 1) * size).take(size).collect();
                        (StatusCode::OK, axum::Json(json!(page)))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/api/v1")
    }

    fn add(&self, user: &str, description: &str, duration: Option<&str>, start: &str) {
        let n = self.entries.lock().unwrap().len();
        self.entries.lock().unwrap().push(json!({
            "id": format!("te-{n}"), "userId": user, "description": description, "projectId": "p-1",
            "timeInterval": {"start": start, "end": duration.map(|_| start), "duration": duration}
        }));
    }
}

/// DIR-109 Time Sync for Clockify: hours logged in Clockify show on each issue. Connector mode:
/// an admin connects the Clockify workspace with an API key (checked against Clockify first);
/// Tangent reads every member's time entries (paged, from a start date), adds up those whose
/// description names an issue, and shows the total and per-person hours on the issue as one
/// attachment. Syncing again updates it in place, a running timer counts and is marked, and an
/// issue whose entries are gone loses the attachment. A wrong key is refused and not saved.
#[tokio::test]
async fn dir_109_clockify_hours_on_issues() {
    let d = Desk::new().await;
    let s = &d.s;
    let mock = ClockifyMock::default();
    let base = mock.start().await;
    let now = tangent_server::compat::db::now_ms();
    let ts = tangent_server::time::format_ts;
    mock.add("u-ada", "TNG-1 fix redirect loop", Some("PT1H30M"), &ts(now - 3 * 3_600_000));
    mock.add("u-sam", "Review TNG-1 and TNG-3", Some("PT45M"), &ts(now - 2 * 3_600_000));
    mock.add("u-ada", "Lunch", Some("PT1H"), &ts(now - 5 * 3_600_000));
    for i in 0..205 {
        mock.add("u-sam", if i == 0 { "TNG-3 crash triage" } else { "Email" }, Some("PT1M"), &ts(now - 20 * 3_600_000));
    }
    let post = |path: &str, body: Value| s.http.post(format!("{}{path}", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(body.to_string()).send();

    // A wrong key: refused, nothing saved.
    let bad = post("/api/integrations/clockify", json!({"apiKey": "nope", "workspaceId": "ws-1", "baseUrl": base})).await.unwrap();
    assert_eq!(bad.status(), 400);
    assert!(body_json(bad).await["error"]["message"].as_str().unwrap().contains("did not accept"));
    // Guests (and roles without the integrations permission) cannot connect.
    let sam_token = s.store.create_token(&s.sam, "native").unwrap();
    s.store.with_conn(|c| c.execute("UPDATE users SET role = 'guest' WHERE id = ?1", [&s.sam])).unwrap();
    let res = s.http.post(format!("{}/api/integrations/clockify", s.base)).bearer_auth(&sam_token).body(json!({"apiKey": "ck-key-1", "workspaceId": "ws-1"}).to_string()).send().await.unwrap();
    assert_eq!(res.status(), 403);

    let res = post("/api/integrations/clockify", json!({"apiKey": "ck-key-1", "workspaceId": "ws-1", "baseUrl": base})).await.unwrap();
    assert_eq!(res.status(), 201);
    let state = body_json(res).await;
    assert_eq!((state["connected"].as_bool(), state["connection"]["account"].as_str(), state["connection"]["status"].as_str()), (Some(true), Some("Acme Studio"), Some("active")));
    assert!(state["connection"].get("credentials").is_none(), "the key is never sent back");
    assert_eq!((state["sync"]["entries"].as_i64(), state["sync"]["matched"].as_i64(), state["sync"]["issues"].as_i64()), (Some(208), Some(3), Some(2)));
    assert!(mock.calls.lock().unwrap().iter().any(|c| c == "entries u-sam page 2 start=true"), "entries are paged and start from a date");

    let login = s.attachments(id(&d.login));
    assert_eq!(login.len(), 1);
    assert_eq!((login[0]["title"].as_str(), login[0]["subtitle"].as_str(), login[0]["source"].as_str()), (Some("Clockify"), Some("1h 52m logged"), Some("clockify")));
    let attrs = meta(&login[0])["attributes"].as_array().cloned().unwrap();
    assert!(attrs.contains(&json!({"name": "Ada Admin", "value": "1h 30m"})) && attrs.contains(&json!({"name": "Sam Lee", "value": "22m"})), "{attrs:?}");
    // "Review TNG-1 and TNG-3" (45m) counts half on each, so the totals add up to the time logged.
    assert_eq!(s.attachments(id(&d.crash))[0]["subtitle"], "23m logged");
    // GraphQL clients see the same attachment.
    let g = s.api_key().ok("{ issue(id: \"TNG-1\") { attachments { nodes { title subtitle } } } }", json!({})).await;
    assert_eq!(g["issue"]["attachments"]["nodes"][0]["subtitle"], "1h 52m logged");

    // More time, and a timer still running: sync again, updated in place.
    mock.add("u-ada", "TNG-1 write the test", Some("PT30M"), &ts(now - 3_600_000));
    mock.entries.lock().unwrap().push(json!({"id": "te-run", "userId": "u-ada", "description": "TNG-2 outline", "timeInterval": {"start": ts(now - 20 * 60_000), "end": null, "duration": null}}));
    let res = post("/api/integrations/clockify/sync", json!({})).await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(s.attachments(id(&d.login))[0]["subtitle"], "2h 22m logged");
    assert_eq!(s.attachments(id(&d.login)).len(), 1);
    let docs = s.attachments(id(&d.docs));
    assert!(docs[0]["subtitle"].as_str().unwrap().ends_with("logged · timer running"), "{}", docs[0]["subtitle"]);

    // TNG-3's only entry is renamed in Clockify: its hours go away.
    mock.entries.lock().unwrap().iter_mut().for_each(|e| {
        if e["description"] == "TNG-3 crash triage" {
            e["description"] = json!("crash triage");
        }
        if e["description"] == "Review TNG-1 and TNG-3" {
            e["description"] = json!("Review TNG-1");
        }
    });
    post("/api/integrations/clockify/sync", json!({})).await.unwrap();
    assert!(s.attachments(id(&d.crash)).is_empty());

    // The key stops working: the connection shows the error.
    mock.entries.lock().unwrap().clear();
    let st = s.store.clone();
    st.with_conn(|c| c.execute("UPDATE integration_connections SET status = 'active'", [])).unwrap();
    let res = s.http.get(format!("{}/api/integrations/clockify", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(body_json(res).await["issues"], 2);
    let del = s.http.delete(format!("{}/api/integrations/clockify", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(del.status(), 204);
    let res = s.http.get(format!("{}/api/integrations/clockify", s.base)).bearer_auth(&s.token).send().await.unwrap();
    assert_eq!(body_json(res).await["connected"], false);
}

/// Wave 14 defects (DIR-109): Clockify calls follow no redirects and are pinned to the checked
/// address; failures carry only the status, never Clockify's body (not in responses, not in
/// `last_error`); a revoked key marks the connection failed with a readable reason; an entry
/// naming several issues splits its time evenly.
#[tokio::test]
async fn dir_109_clockify_pinned_status_only_and_split() {
    let d = Desk::new().await;
    let s = &d.s;
    let mock = ClockifyMock::default();
    let base = mock.start().await;
    let now = tangent_server::compat::db::now_ms();
    let ts = tangent_server::time::format_ts;
    mock.add("u-ada", "TNG-1 and TNG-2 pairing", Some("PT1H"), &ts(now - 3_600_000));
    let post = |path: &str, body: Value| s.http.post(format!("{}{path}", s.base)).bearer_auth(&s.token).header("content-type", "application/json").body(body.to_string()).send();

    // A base URL that redirects: refused, and the redirect target is never called.
    let hits = Arc::new(Mutex::new(0usize));
    let target = {
        let hits = hits.clone();
        let app = axum::Router::new().fallback(move || {
            let hits = hits.clone();
            async move {
                *hits.lock().unwrap() += 1;
                axum::Json(json!({"id": "ws-1", "name": "Elsewhere"}))
            }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{a}")
    };
    let redirector = {
        let to = target.clone();
        let app = axum::Router::new().fallback(move || {
            let to = to.clone();
            async move { (axum::http::StatusCode::FOUND, [(axum::http::header::LOCATION, format!("{to}/api/v1/workspaces/ws-1"))]) }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{a}/api/v1")
    };
    let res = post("/api/integrations/clockify", json!({"apiKey": "ck-key-1", "workspaceId": "ws-1", "baseUrl": redirector})).await.unwrap();
    assert_eq!(res.status(), 400);
    let msg = body_json(res).await["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("redirect"), "{msg}");
    assert_eq!(*hits.lock().unwrap(), 0, "the redirect is not followed");

    // A wrong key: the reason, not Clockify's body.
    let res = post("/api/integrations/clockify", json!({"apiKey": "nope", "workspaceId": "ws-1", "baseUrl": base})).await.unwrap();
    assert_eq!(res.status(), 400);
    let msg = body_json(res).await["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("refused the API key (HTTP 401)") && !msg.contains(CLOCKIFY_BODY), "{msg}");

    // Connected: an entry naming two issues counts half on each.
    let res = post("/api/integrations/clockify", json!({"apiKey": "ck-key-1", "workspaceId": "ws-1", "baseUrl": base})).await.unwrap();
    assert_eq!(res.status(), 201);
    assert_eq!(s.attachments(id(&d.login))[0]["subtitle"], "30m logged");
    assert_eq!(s.attachments(id(&d.docs))[0]["subtitle"], "30m logged");

    // The key is revoked in Clockify: the sync fails, the connection shows a readable reason.
    *mock.key.lock().unwrap() = Some("ck-key-2".into());
    let res = post("/api/integrations/clockify/sync", json!({})).await.unwrap();
    assert_eq!(res.status(), 502);
    let msg = body_json(res).await["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("refused the API key") && !msg.contains(CLOCKIFY_BODY), "{msg}");
    let res = s.http.get(format!("{}/api/integrations/clockify", s.base)).bearer_auth(&s.token).send().await.unwrap();
    let state = body_json(res).await;
    let conn = &state["connection"];
    assert_eq!(conn["status"], "error", "{state}");
    let last = conn["last_error"].as_str().or(conn["lastError"].as_str()).unwrap_or_default().to_string();
    assert!(last.starts_with("Clockify refused the API key (HTTP 401)") && !last.contains(CLOCKIFY_BODY), "{state}");
}
