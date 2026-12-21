//! Asks (ASK-01, 02, 03, 08, 10, 11, 12): requests from people without accounts, filed into a
//! team's triage through an intake channel. See `server/src/asks.rs`.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::inbound::INBOUND_USER_ID;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};
use tower::ServiceExt;

#[path = "shared/agents.rs"]
mod template_agents;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga the owner, Adam an admin (TNG), Mia a member of TNG, Gus a guest of TNG, Pia a member of
/// the private team SEC. TNG and SEC have triage on (the default workflow); OPS has it off.
struct W {
    store: Arc<Store>,
    router: Router,
    olga: String,
    adam: String,
    mia: String,
    gus: String,
    pia: String,
    tng: String,
    sec: String,
    ops: String,
    tok: std::collections::HashMap<String, String>,
}

fn world() -> W {
    let store = Store::open_memory().unwrap();
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let adam = user("Adam Admin", "adam@example.com", "admin");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    let pia = user("Pia Private", "pia@example.com", "member");
    let (tng, _) = seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &olga, "SEC", "Secret", "#000").unwrap();
    let (ops, _) = seed::create_team(&store, &olga, "OPS", "Ops", "#000").unwrap();
    store.mutate(&olga, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&olga, None, &[m("teams", &ops, "update", json!({"triage_enabled": false}))]).unwrap();
    for (team, u) in [(&tng, &mia), (&tng, &gus), (&sec, &pia), (&tng, &adam)] {
        store.mutate(&olga, None, &[m("team_members", &uid(), "create", json!({"team_id": team, "user_id": u}))]).unwrap();
    }
    // Olga made SEC, so she belongs to it; take her out so only Pia is in it.
    let olga_in_sec: String = store.with_conn(|c| c.query_row("SELECT id FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&sec, &olga], |r| r.get(0))).unwrap();
    store.mutate("", None, &[m("team_members", &olga_in_sec, "delete", json!({}))]).unwrap();
    let mut tok = std::collections::HashMap::new();
    for u in [&olga, &adam, &mia, &gus, &pia] {
        tok.insert(u.clone(), store.create_token(u, "native").unwrap());
    }
    let store = Arc::new(store);
    let (mailer, _) = Mailer::capture();
    let router = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    W { store, router, olga, adam, mia, gus, pia, tng, sec, ops, tok }
}

impl W {
    fn one(&self, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<(), String> {
        self.store.mutate(actor, None, &[m(entity, id, kind, data)]).map(|_| ()).map_err(|e| e.message)
    }

    fn rows(&self, viewer: Option<&str>, entity: &str) -> Vec<Value> {
        let b = match viewer {
            Some(v) => self.store.bootstrap_for(v).unwrap(),
            None => self.store.bootstrap().unwrap(),
        };
        b["entities"][entity].as_array().cloned().unwrap_or_default()
    }

    fn row(&self, entity: &str, id: &str) -> Value {
        self.rows(None, entity).into_iter().find(|r| r["id"] == id).unwrap_or(Value::Null)
    }

    fn sees(&self, viewer: &str, entity: &str, id: &str) -> bool {
        self.rows(Some(viewer), entity).iter().any(|r| r["id"] == id)
    }

    async fn send(&self, method: &str, path: &str, as_user: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(u) = as_user {
            req = req.header("authorization", format!("Bearer {}", self.tok[u]));
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let res = self.router.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn enable(&self) {
        self.one(&self.adam, "asks_settings", "asks", "update", json!({"enabled": true})).unwrap();
    }

    fn channel(&self, name: &str, kind: &str, teams: Value) -> String {
        let id = uid();
        self.one(&self.adam, "intake_channels", &id, "create", json!({"name": name, "kind": kind, "teams": teams})).unwrap();
        id
    }

    async fn token(&self, channel: &str) -> String {
        let (status, body) = self.send("POST", &format!("/api/asks/channels/{channel}/token"), Some(&self.adam), Value::Null).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["token"].as_str().unwrap().to_string()
    }

    async fn ask(&self, token: &str, body: Value) -> (StatusCode, Value) {
        self.send("POST", &format!("/api/asks/{token}"), None, body).await
    }

    fn template(&self, team: Option<&str>, name: &str, form: Value) -> String {
        let id = uid();
        let kind = if form.as_array().is_some_and(|a| !a.is_empty()) { "form" } else { "standard" };
        let author = if team == Some(self.sec.as_str()) { self.pia.clone() } else { self.olga.clone() };
        self.one(&author, "templates", &id, "create", json!({"name": name, "team_id": team, "kind": kind, "form": form, "body": "Template body"})).unwrap();
        id
    }

    fn state_type(&self, issue: &Value) -> String {
        let s = issue["state_id"].as_str().unwrap_or_default();
        self.row("workflow_states", s)["type"].as_str().unwrap_or_default().to_string()
    }

    fn issue_count(&self) -> usize {
        self.rows(None, "issues").len()
    }
}

#[tokio::test]
async fn asks_land_in_the_team_triage_with_the_requester() {
    let w = world();
    let ch = w.channel("#help", "slack", json!([{"team_id": w.tng}]));
    let token = w.token(&ch).await;
    assert!(token.starts_with("tangent_ask_"));

    // Off by default: nothing is filed.
    let (status, body) = w.ask(&token, json!({"title": "VPN is down", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    w.enable();

    // Someone with no account at all.
    let req = json!({"title": "VPN is down", "description": "Since this morning.", "external_id": "msg-1",
        "requester": {"name": "Sam Outside", "email": "Sam@Outside.test", "external_id": "U123"}});
    let (status, body) = w.ask(&token, req.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["identifier"], "TNG-1");
    assert_eq!(body["status"], "Triage");
    assert_eq!(body["status_type"], "triage");
    let issue = w.row("issues", body["issue_id"].as_str().unwrap());
    assert_eq!(w.state_type(&issue), "triage");
    assert_eq!(issue["title"], "VPN is down");
    assert_eq!(issue["description"], "Since this morning.");
    assert_eq!(issue["creator_id"], INBOUND_USER_ID);
    assert_eq!(issue["source"], "slack");
    let ask = w.row("asks", body["ask_id"].as_str().unwrap());
    assert_eq!(ask["requester_name"], "Sam Outside");
    assert_eq!(ask["requester_email"], "sam@outside.test");
    assert_eq!(ask["requester_external_id"], "U123");
    assert!(ask["requester_user_id"].is_null(), "no account behind this email");
    assert_eq!(ask["channel_id"], ch);
    assert_eq!(ask["source"], "slack");
    assert_eq!(ask["private"], false);

    // The same message again files nothing new.
    let (status, again) = w.ask(&token, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["identifier"], "TNG-1");

    // A requester with an account is matched by email when the channel vouches for who they
    // are (a token minted with vouches_for_requesters); the Ask is theirs to see.
    let (status, body) = w.ask(&token, json!({"title": "Unverified", "requester": {"email": "mia@example.com"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body["requester_user_id"].is_null(), "{body}");
    let (status, minted) = w.send("POST", &format!("/api/asks/channels/{ch}/tokens"), Some(&w.adam), json!({"name": "Slack app", "vouches_for_requesters": true})).await;
    assert_eq!(status, StatusCode::CREATED, "{minted}");
    let verified = minted["token"].as_str().unwrap().to_string();
    let (status, body) = w.ask(&verified, json!({"title": "New laptop", "requester": {"email": "mia@example.com"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["requester_user_id"], w.mia);

    // Team members see Asks; guests never do, even in the team.
    let ask_id = body["ask_id"].as_str().unwrap();
    assert!(w.sees(&w.adam, "asks", ask_id));
    assert!(!w.sees(&w.gus, "asks", ask_id));

    // Nobody writes Asks directly.
    let err = w.one(&w.adam, "asks", &uid(), "create", json!({"team_id": w.tng, "issue_id": body["issue_id"], "source": "api"})).unwrap_err();
    assert!(err.contains("intake channel"), "{err}");
    let err = w.one(&w.adam, "asks", ask_id, "update", json!({"requester_name": "Someone else"})).unwrap_err();
    assert!(err.contains("cannot change"), "{err}");

    // Bad requests.
    assert_eq!(w.ask(&token, json!({"title": "x"})).await.0, StatusCode::BAD_REQUEST, "a requester is needed");
    assert_eq!(w.ask(&token, json!({"requester": {"email": "a@b.test"}})).await.0, StatusCode::BAD_REQUEST, "a title is needed");
    assert_eq!(w.ask(&token, json!({"title": "x", "requester": {"email": "a@b.test"}, "team": "SEC"})).await.0, StatusCode::BAD_REQUEST, "SEC is not connected");
    assert_eq!(w.ask("tangent_ask_nope", json!({"title": "x"})).await.0, StatusCode::NOT_FOUND);

    // Deleting the issue takes its Ask with it.
    w.one(&w.olga, "issues", issue["id"].as_str().unwrap(), "delete", json!({})).unwrap();
    assert!(w.rows(None, "asks").iter().all(|a| a["issue_id"] != issue["id"]));
}

#[tokio::test]
async fn private_asks_stay_between_the_requester_and_the_owning_team() {
    let w = world();
    w.enable();
    // One Private Asks channel exists from the start, and it cannot be removed or duplicated.
    let private = w.row("intake_channels", "private-asks");
    assert_eq!(private["kind"], "private");
    let err = w.one(&w.adam, "intake_channels", "private-asks", "delete", json!({})).unwrap_err();
    assert!(err.contains("cannot be deleted"), "{err}");
    let err = w.one(&w.adam, "intake_channels", &uid(), "create", json!({"name": "DMs", "kind": "private"})).unwrap_err();
    assert!(err.contains("one Private Asks channel"), "{err}");

    // Private Asks file into private teams only.
    let err = w.one(&w.olga, "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.tng}]})).unwrap_err();
    assert!(err.contains("private teams only"), "{err}");
    // An admin who cannot see SEC cannot connect it either.
    let err = w.one(&w.adam, "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]})).unwrap_err();
    assert!(err.contains("does not exist"), "{err}");
    w.one(&w.pia, "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]})).unwrap_err(); // members cannot manage (admins only by default)
    w.one(&w.olga, "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]})).unwrap_err(); // Olga left SEC
    w.one("", "intake_channels", "private-asks", "update", json!({"teams": [{"team_id": w.sec}]})).unwrap();

    // Only someone who manages Asks and sees SEC mints its tokens (ASK-08): Adam can't.
    let (status, _) = w.send("POST", "/api/asks/channels/private-asks/token", Some(&w.adam), Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    w.send("PUT", "/api/workspace/permissions", Some(&w.adam), json!({"manage_asks": "member"})).await;
    let (status, body) = w.send("POST", "/api/asks/channels/private-asks/tokens", Some(&w.pia), json!({"name": "Slack DMs", "vouches_for_requesters": true})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let token = body["token"].as_str().unwrap().to_string();
    // Mia (not in SEC) asks in a direct message.
    let (status, body) = w.ask(&token, json!({"title": "Payroll question", "requester": {"name": "Mia", "email": "mia@example.com"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["private"], true);
    assert_eq!(body["identifier"], "SEC-1");
    let (ask, issue) = (body["ask_id"].as_str().unwrap().to_string(), body["issue_id"].as_str().unwrap().to_string());
    assert_eq!(w.row("asks", &ask)["private"], true);

    // The owning team sees both; the requester sees her Ask; nobody else sees either.
    assert!(w.sees(&w.pia, "asks", &ask) && w.sees(&w.pia, "issues", &issue));
    assert!(w.sees(&w.mia, "asks", &ask), "the requester sees her own Ask");
    for outsider in [&w.adam, &w.olga, &w.gus] {
        assert!(!w.sees(outsider, "asks", &ask), "{outsider} must not see the private Ask");
        assert!(!w.sees(outsider, "issues", &issue), "{outsider} must not see the private Ask's issue");
    }
    // The op log carries the same rule.
    let ops = w.store.ops_for(0, 10_000, &w.adam).unwrap();
    assert!(!ops.iter().any(|o| o.id == ask || o.id == issue));
    let ops = w.store.ops_for(0, 10_000, &w.mia).unwrap();
    assert!(ops.iter().any(|o| o.id == ask) && !ops.iter().any(|o| o.id == issue));

    // The requester follows it through the channel or, signed in, through her own list.
    let (status, list) = w.send("GET", &format!("/api/asks/{token}/requests?email=MIA@example.com"), None, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["asks"][0]["title"], "Payroll question");
    assert_eq!(list["asks"][0]["status"], "Triage");
    assert_eq!(list["asks"][0]["private"], true);
    let (_, other) = w.send("GET", &format!("/api/asks/{token}/requests?email=someone@else.test"), None, Value::Null).await;
    assert_eq!(other["asks"], json!([]));
    let (status, mine) = w.send("GET", "/api/asks/mine", Some(&w.mia), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mine["asks"].as_array().unwrap().len(), 1);
    let (_, theirs) = w.send("GET", "/api/asks/mine", Some(&w.adam), Value::Null).await;
    assert_eq!(theirs["asks"], json!([]));

    // A team made public afterwards takes no more private Asks.
    w.one("", "teams", &w.sec, "update", json!({"private": false})).unwrap();
    let (status, body) = w.ask(&token, json!({"title": "Another", "requester": {"email": "mia@example.com"}})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

#[tokio::test]
async fn form_templates_check_required_inputs_and_fill_issue_fields() {
    let w = world();
    w.enable();
    w.one(&w.olga, "labels", "lbl-hw", "create", json!({"team_id": w.tng, "name": "Hardware"})).unwrap();
    let form = json!([
        {"id": "intro", "label": "Tell us what you need.", "type": "instructions"},
        {"id": "what", "label": "What do you need?", "type": "text", "required": true, "maps_to": "title"},
        {"id": "details", "label": "Details", "type": "textarea", "maps_to": "description"},
        {"id": "urgency", "label": "Urgency", "type": "dropdown", "options": ["Urgent", "Low"], "maps_to": "priority"},
        {"id": "area", "label": "Area", "type": "checkboxes", "options": ["Hardware"], "maps_to": "label_ids"},
        {"id": "office", "label": "Office", "type": "dropdown", "options": ["Berlin", "Zurich"], "required": true},
        {"id": "extras", "label": "Extras", "type": "checkboxes", "options": ["Mouse", "Dock"]},
        {"id": "when", "label": "Needed by", "type": "date", "maps_to": "due_date"},
        {"id": "photo", "label": "Photo", "type": "upload"}
    ]);
    let tpl = w.template(Some(&w.tng), "Equipment request", form);
    // An upload is an answer of files; it fills no issue field.
    let err = w
        .one(&w.olga, "templates", &uid(), "create", json!({"name": "Bad", "team_id": w.tng, "kind": "form", "form": [{"id": "p", "label": "P", "type": "upload", "maps_to": "title"}]}))
        .unwrap_err();
    assert!(err.contains("cannot fill"), "{err}");

    let ch = w.channel("#it", "slack", json!([{"team_id": w.tng, "template_ids": [tpl]}]));
    let token = w.token(&ch).await;
    let before = w.issue_count();
    let (status, body) = w.ask(&token, json!({"template": "Equipment request", "requester": {"email": "sam@outside.test"}, "fields": {"details": "Mine broke"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["missing"], json!(["What do you need?", "Office"]));
    assert_eq!(w.issue_count(), before, "nothing is filed while required inputs are empty");

    let (status, body) = w
        .ask(&token, json!({"template": tpl, "requester": {"email": "sam@outside.test"}, "fields": {
            "what": "A new keyboard", "details": "Mine broke", "urgency": "Urgent", "area": ["Hardware"], "office": "Zurich",
            "extras": ["Mouse", "Dock"], "when": "2027-01-15", "photo": ["https://files.example.test/keyboard.jpg"]}}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["template_id"], tpl);
    let issue = w.row("issues", body["issue_id"].as_str().unwrap());
    assert_eq!(issue["title"], "A new keyboard");
    assert_eq!(issue["description"], "Mine broke\n\n**Office**\nZurich\n\n**Extras**\n- Mouse\n- Dock");
    assert_eq!(issue["priority"], 1);
    assert_eq!(issue["label_ids"], json!(["lbl-hw"]));
    assert_eq!(issue["due_date"], "2027-01-15");
    assert_eq!(issue["template_id"], tpl);
    assert_eq!(w.state_type(&issue), "triage");
    let attachments: Vec<Value> = w.rows(None, "attachments").into_iter().filter(|a| a["issue_id"] == issue["id"]).collect();
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0]["url"], "https://files.example.test/keyboard.jpg");
    assert_eq!(w.row("asks", body["ask_id"].as_str().unwrap())["template_id"], tpl);

    // An uploaded file must exist.
    let (status, body) = w.ask(&token, json!({"template": tpl, "requester": {"email": "s@o.test"}, "fields": {"what": "x", "office": "Berlin", "photo": ["no-such-file"]}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// Wave 27 fix: an Ask filed with a template whose agent was uninstalled still lands in triage,
/// without the agent, and the answer lists the agent under `ignored`.
#[tokio::test]
async fn asks_skip_a_template_agent_that_was_uninstalled() {
    let w = world();
    w.enable();
    let coder = template_agents::install(&w.store, &w.olga, "Coder");
    let tpl = uid();
    w.one(&w.olga, "templates", &tpl, "create", json!({"name": "Agent fix", "team_id": w.tng, "kind": "standard", "body": "x", "fields": {"priority": 2, "delegate_id": coder}})).unwrap();
    let ch = w.channel("#agents", "slack", json!([{"team_id": w.tng, "template_ids": [tpl]}]));
    let token = w.token(&ch).await;
    template_agents::uninstall(&w.store, &w.olga, "Coder");
    let (status, body) = w.ask(&token, json!({"template": tpl, "title": "Please fix", "requester": {"email": "sam@outside.test"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["ignored"]["agent"], "skipped the template's agent Coder: it is no longer installed");
    let issue = w.row("issues", body["issue_id"].as_str().unwrap());
    assert_eq!(issue["priority"], 2);
    assert!(issue["delegate_id"].is_null(), "{issue}");
    assert_eq!(w.state_type(&issue), "triage");
}

#[tokio::test]
async fn the_default_template_is_skipped_when_required_values_are_missing() {
    let w = world();
    w.enable();
    let strict = w.template(Some(&w.tng), "Bug", json!([{"id": "steps", "label": "Steps", "type": "textarea", "required": true}]));
    let loose = w.template(Some(&w.tng), "Question", json!([]));
    let ch = w.channel("#support", "slack", json!([{"team_id": w.tng, "template_ids": [strict, loose]}]));
    w.one(&w.adam, "intake_channels", &ch, "update", json!({"default_template_id": strict})).unwrap();
    let token = w.token(&ch).await;
    let before = w.issue_count();

    // Created automatically (an emoji on a message): the default applies, and with its required
    // value missing no Ask is made.
    let (status, body) = w.ask(&token, json!({"auto": true, "title": "Login loops", "description": "It loops", "requester": {"external_id": "U9"}})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["missing"], json!(["Steps"]));
    assert!(body["skipped"].is_string());
    assert_eq!(w.issue_count(), before);

    // With the value, the default template files it; the message replaces its description.
    let (status, body) = w.ask(&token, json!({"auto": true, "title": "Login loops", "description": "It loops", "requester": {"external_id": "U9"}, "fields": {"steps": "Sign in twice"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let issue = w.row("issues", body["issue_id"].as_str().unwrap());
    assert_eq!(issue["template_id"], strict);
    assert_eq!(issue["description"], "It loops\n\n**Steps**\nSign in twice");

    // A standard default template: the message replaces the template's body.
    w.one(&w.adam, "intake_channels", &ch, "update", json!({"default_template_id": loose})).unwrap();
    let (status, body) = w.ask(&token, json!({"auto": true, "title": "Where is the wiki?", "description": "Can't find it", "requester": {"external_id": "U9"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let issue = w.row("issues", body["issue_id"].as_str().unwrap());
    assert_eq!((issue["template_id"].as_str(), issue["description"].as_str()), (Some(loose.as_str()), Some("Can't find it")));

    // Not automatic and no template: a template-free Ask that only sets the team.
    let (status, body) = w.ask(&token, json!({"title": "Plain", "requester": {"external_id": "U9"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(w.row("issues", body["issue_id"].as_str().unwrap())["template_id"].is_null());

    // Template-free Asks turned off: a template is required, and an automatic Ask without a
    // default template is skipped.
    w.one(&w.adam, "intake_channels", &ch, "update", json!({"allow_no_template": false, "default_template_id": null})).unwrap();
    let (status, body) = w.ask(&token, json!({"title": "Plain", "requester": {"external_id": "U9"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = w.ask(&token, json!({"auto": true, "title": "Plain", "requester": {"external_id": "U9"}})).await;
    assert_eq!((status, body["skipped"].is_string()), (StatusCode::OK, true), "{body}");
}

#[tokio::test]
async fn channels_enable_team_templates_only() {
    let w = world();
    w.enable();
    let workspace_tpl = w.template(None, "Everywhere", json!([]));
    let tng_tpl = w.template(Some(&w.tng), "TNG request", json!([]));
    let sec_tpl = w.template(Some(&w.sec), "SEC request", json!([]));
    let id = uid();
    let mk = |teams: Value| w.one(&w.adam, "intake_channels", &id, "create", json!({"name": "#help", "kind": "slack", "teams": teams}));
    assert!(mk(json!([{"team_id": w.tng, "template_ids": [workspace_tpl]}])).unwrap_err().contains("only team templates"));
    assert!(mk(json!([{"team_id": w.tng, "template_ids": [sec_tpl]}])).unwrap_err().contains("must be one of TNG's templates"));
    // A team without triage can be connected; its Asks start in its default status.
    w.one(&w.adam, "intake_channels", &uid(), "create", json!({"name": "#ops", "kind": "slack", "teams": [{"team_id": w.ops}]})).unwrap();
    assert!(mk(json!([{"team_id": w.tng}, {"team_id": w.tng}])).unwrap_err().contains("only once"));
    mk(json!([{"team_id": w.tng, "template_ids": [tng_tpl]}])).unwrap();
    // The default must be enabled here; turning its template off clears it.
    let err = w.one(&w.adam, "intake_channels", &id, "update", json!({"default_template_id": workspace_tpl})).unwrap_err();
    assert!(err.contains("enabled in this channel"), "{err}");
    w.one(&w.adam, "intake_channels", &id, "update", json!({"default_template_id": tng_tpl, "default_team_id": w.tng})).unwrap();
    w.one(&w.adam, "intake_channels", &id, "update", json!({"teams": [{"team_id": w.tng, "template_ids": []}]})).unwrap();
    let row = w.row("intake_channels", &id);
    assert!(row["default_template_id"].is_null());
    assert_eq!(row["default_team_id"], w.tng);
    // At intake, only enabled templates can be picked.
    let token = w.token(&id).await;
    let (status, body) = w.ask(&token, json!({"template": "TNG request", "title": "x", "requester": {"email": "a@b.test"}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"].as_str().unwrap().contains("not enabled"));
    // Channels are workspace configuration: members see them, guests do not.
    assert!(w.sees(&w.mia, "intake_channels", &id));
    assert!(!w.sees(&w.gus, "intake_channels", &id));
}

#[tokio::test]
async fn admins_decide_who_manages_asks() {
    let w = world();
    // Admins only by default.
    let err = w.one(&w.mia, "intake_channels", &uid(), "create", json!({"name": "#mia", "kind": "slack"})).unwrap_err();
    assert!(err.contains("only admins"), "{err}");
    let (status, _) = w.send("POST", "/api/asks/channels/private-asks/token", Some(&w.mia), Value::Null).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, perms) = w.send("GET", "/api/workspace/permissions", Some(&w.mia), Value::Null).await;
    assert_eq!(perms["permissions"]["manage_asks"], "admin", "{perms}");

    // Members may not open it up; admins may.
    let (status, _) = w.send("PUT", "/api/workspace/permissions", Some(&w.mia), json!({"manage_asks": "member"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = w.send("PUT", "/api/workspace/permissions", Some(&w.adam), json!({"manage_asks": "member"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = uid();
    w.one(&w.mia, "intake_channels", &id, "create", json!({"name": "#mia", "kind": "slack", "teams": [{"team_id": w.tng}]})).unwrap();
    let (status, _) = w.send("POST", &format!("/api/asks/channels/{id}/token"), Some(&w.mia), Value::Null).await;
    assert_eq!(status, StatusCode::CREATED);
    // Guests never manage Asks; the feature level stays with admins.
    assert!(w.one(&w.gus, "intake_channels", &id, "update", json!({"name": "#gus"})).is_err());
    let err = w.one(&w.mia, "asks_settings", "asks", "update", json!({"level": "advanced"})).unwrap_err();
    assert!(err.contains("only admins"), "{err}");

    // Back to admins only.
    w.send("PUT", "/api/workspace/permissions", Some(&w.adam), json!({"manage_asks": "admin"})).await;
    assert!(w.one(&w.mia, "intake_channels", &id, "update", json!({"name": "#mia2"})).unwrap_err().contains("only admins"));
}

#[tokio::test]
async fn the_advanced_level_unlocks_web_forms_and_slack_auto_create() {
    let w = world();
    w.enable();
    let settings = w.row("asks_settings", "asks");
    assert_eq!((settings["level"].as_str(), settings["web_forms"].as_bool()), (Some("basic"), Some(false)));
    // Basic: no portal forms, no per-message auto-create.
    let err = w.one(&w.adam, "intake_channels", &uid(), "create", json!({"name": "Help center", "kind": "portal", "teams": [{"team_id": w.tng}]})).unwrap_err();
    assert!(err.contains("advanced"), "{err}");
    let err = w.one(&w.adam, "asks_settings", "asks", "update", json!({"web_forms": true})).unwrap_err();
    assert!(err.contains("advanced level"), "{err}");
    let slack = w.channel("#bugs", "slack", json!([{"team_id": w.tng}]));
    let err = w.one(&w.adam, "intake_channels", &slack, "update", json!({"auto_create": true})).unwrap_err();
    assert!(err.contains("advanced"), "{err}");
    let token = w.token(&slack).await;
    let (status, body) = w.ask(&token, json!({"trigger": "message", "auto": true, "title": "x", "requester": {"external_id": "U1"}})).await;
    assert_eq!((status, body["skipped"].is_string()), (StatusCode::OK, true), "{body}");

    // Advanced, with both switches.
    w.one(&w.adam, "asks_settings", "asks", "update", json!({"level": "advanced", "web_forms": true, "slack_advanced": true})).unwrap();
    let portal = w.channel("Help center", "portal", json!([{"team_id": w.tng}]));
    let ptoken = w.token(&portal).await;
    let (status, body) = w.ask(&ptoken, json!({"title": "From the portal", "requester": {"email": "p@outside.test"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(w.row("issues", body["issue_id"].as_str().unwrap())["source"], "form");
    w.one(&w.adam, "intake_channels", &slack, "update", json!({"auto_create": true})).unwrap();
    let (status, body) = w.ask(&token, json!({"trigger": "message", "auto": true, "title": "Every message", "requester": {"external_id": "U1"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Back to basic: the switches go off and the advanced features stop.
    w.one(&w.adam, "asks_settings", "asks", "update", json!({"level": "basic"})).unwrap();
    let s = w.row("asks_settings", "asks");
    assert_eq!((s["web_forms"].as_bool(), s["slack_advanced"].as_bool()), (Some(false), Some(false)));
    assert_eq!(w.ask(&ptoken, json!({"title": "x", "requester": {"email": "p@outside.test"}})).await.0, StatusCode::FORBIDDEN);
    let (status, body) = w.ask(&token, json!({"trigger": "message", "auto": true, "title": "y", "requester": {"external_id": "U1"}})).await;
    assert_eq!((status, body["skipped"].is_string()), (StatusCode::OK, true), "{body}");
    // Members and guests never change the level.
    assert!(w.one(&w.mia, "asks_settings", "asks", "update", json!({"level": "advanced"})).is_err());
    let _ = (&w.olga, &w.pia);
}

#[tokio::test]
async fn a_customer_field_records_the_request_on_that_customer() {
    let w = world();
    w.enable();
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"enabled": true})).unwrap();
    w.one(&w.mia, "customers", "acme", "create", json!({"name": "Acme Corp", "domains": ["acme.test"]})).unwrap();
    let form = json!([
        {"id": "what", "label": "What happened?", "type": "textarea", "required": true, "maps_to": "description"},
        {"id": "company", "label": "Company", "type": "text", "maps_to": "customer"}
    ]);
    let tpl = w.template(Some(&w.tng), "Customer issue", form);
    // A customer field takes text or a dropdown, nothing else.
    let err = w
        .one(&w.olga, "templates", &uid(), "create", json!({"name": "Bad", "team_id": w.tng, "kind": "form", "form": [{"id": "d", "label": "D", "type": "date", "maps_to": "customer"}]}))
        .unwrap_err();
    assert!(err.contains("cannot fill customer"), "{err}");
    let ch = w.channel("#cs", "slack", json!([{"team_id": w.tng, "template_ids": [tpl]}]));
    let token = w.token(&ch).await;
    let (status, body) = w
        .ask(&token, json!({"template": tpl, "title": "Exports fail", "requester": {"name": "Dana", "email": "dana@acme.test"}, "fields": {"what": "CSV is empty", "company": "acme.test"}}))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let issue = body["issue_id"].as_str().unwrap();
    let req = w.rows(None, "customer_requests").into_iter().find(|r| r["issue_id"] == issue).expect("a customer request");
    assert_eq!(req["customer_id"], "acme");
    assert_eq!(req["requester_email"], "dana@acme.test");
    assert_eq!(req["body"], "CSV is empty");
    // An unknown customer files the Ask and says what it ignored.
    let (status, body) = w.ask(&token, json!({"template": tpl, "title": "x", "requester": {"email": "z@z.test"}, "fields": {"what": "y", "company": "Nobody Inc"}})).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["ignored"]["customer"], "Nobody Inc");
}

#[tokio::test]
async fn cust15_verified_intake_matches_the_requester_and_can_be_paused() {
    let w = world();
    w.enable();
    w.one(&w.adam, "customer_settings", "customers", "update", json!({"enabled":true})).unwrap();
    let ch = w.channel("Portal bridge", "api", json!([{"team_id": w.tng}]));
    let unverified = w.token(&ch).await;
    let (_, minted) = w.send("POST", &format!("/api/asks/channels/{ch}/tokens"), Some(&w.adam), json!({"name":"Portal", "vouches_for_requesters":true})).await;
    let token = minted["token"].as_str().unwrap();
    let post = |id: &str| json!({"external_id":id, "title":"Sync stalls", "description":"After sleep", "requester":{"email":"pat@outside.test","name":"Pat"}});
    assert_eq!(w.ask(&unverified, post("one")).await.0, StatusCode::CREATED);
    assert!(w.rows(None,"customers").is_empty());
    let (status, body) = w.ask(token, post("two")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let reqs = w.rows(None,"customer_requests");
    assert_eq!(reqs.len(),1);
    assert_eq!(reqs[0]["issue_id"],body["issue_id"]);
    assert_eq!(reqs[0]["body"],"After sleep");
    w.one(&w.adam, "customer_settings","customers","update",json!({"disabled_sources":["asks"]})).unwrap();
    assert_eq!(w.ask(token,post("three")).await.0,StatusCode::CREATED);
    assert_eq!(w.rows(None,"customer_requests").len(),1);
}
