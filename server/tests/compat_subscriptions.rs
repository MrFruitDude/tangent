//! Real-time subscriptions over the `/graphql` WebSocket (API-38): live change events with
//! Linear's filters, checked against the caller's access on every event.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tangent_server::auth;
use tangent_server::compat::{self, Config};
use tangent_server::store::Mutation;
use tangent_server::{Store, router_with, seed};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Olga owns the workspace, Mia is a member of TNG, Pia a member of the private team SEC.
struct App {
    router: Router,
    store: Arc<Store>,
    addr: std::net::SocketAddr,
    owner: String,
    mia: String,
    pia: String,
    tng: String,
    sec: String,
    pia_in_sec: String,
    keys: std::collections::HashMap<String, String>,
}

async fn app() -> App {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Olga Owner", Some("olga@example.com"), "#111").unwrap();
    auth::set_role(&store, &owner, "owner").unwrap();
    let mia = store.create_user("Mia Member", Some("mia@example.com"), "#333").unwrap();
    auth::set_role(&store, &mia, "member").unwrap();
    let pia = store.create_user("Pia Private", Some("pia@example.com"), "#555").unwrap();
    auth::set_role(&store, &pia, "member").unwrap();
    let (tng, _) = seed::create_team(&store, &owner, "TNG", "Tangent", "#000").unwrap();
    let (sec, _) = seed::create_team(&store, &owner, "SEC", "Secret", "#000").unwrap();
    store.mutate(&owner, None, &[m("teams", &sec, "update", json!({"private": true}))]).unwrap();
    store.mutate(&owner, None, &[m("team_members", &uid(), "create", json!({"team_id": tng, "user_id": mia}))]).unwrap();
    let pia_in_sec = uid();
    store.mutate(&owner, None, &[m("team_members", &pia_in_sec, "create", json!({"team_id": sec, "user_id": pia}))]).unwrap();
    let mut keys = std::collections::HashMap::new();
    for u in [&owner, &mia, &pia] {
        keys.insert(u.clone(), compat::create_personal_key(&store, u, "test").unwrap());
    }
    let store = Arc::new(store);
    let router = router_with(store.clone(), Config::new("http://tangent.test"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, router.clone()).into_future());
    App { router, store, addr, owner, mia, pia, tng, sec, pia_in_sec, keys }
}

impl App {
    async fn ok(&self, user: &str, query: &str, variables: Value) -> Value {
        let req = Request::post("/graphql")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, self.keys[user].clone())
            .body(Body::from(json!({ "query": query, "variables": variables }).to_string()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert!(v.get("errors").is_none(), "{query}: {v}");
        v["data"].clone()
    }

    async fn issue(&self, user: &str, team: &str, title: &str) -> String {
        let v = self.ok(user, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id } } }", json!({"i": {"teamId": team, "title": title}})).await;
        v["issueCreate"]["issue"]["id"].as_str().unwrap().to_string()
    }

    /// Open a `graphql-transport-ws` socket; `init` is the `connection_init` payload.
    async fn socket(&self, init: Value) -> Ws {
        let mut req = format!("ws://{}/graphql", self.addr).into_client_request().unwrap();
        req.headers_mut().insert("Sec-WebSocket-Protocol", "graphql-transport-ws".parse().unwrap());
        let (mut ws, res) = tokio_tungstenite::connect_async(req).await.unwrap();
        assert_eq!(res.headers()["sec-websocket-protocol"], "graphql-transport-ws");
        send(&mut ws, json!({"type": "connection_init", "payload": init})).await;
        ws
    }

    async fn connect(&self, user: &str) -> Ws {
        let mut ws = self.socket(json!({"Authorization": self.keys[user]})).await;
        assert_eq!(recv(&mut ws).await["type"], "connection_ack");
        ws
    }
}

async fn send(ws: &mut Ws, msg: Value) {
    ws.send(Message::Text(msg.to_string().into())).await.unwrap();
}

async fn subscribe(ws: &mut Ws, id: &str, query: &str) {
    send(ws, json!({"type": "subscribe", "id": id, "payload": {"query": query}})).await;
}

/// The next protocol message (pings answered and skipped). `Value::Null` when the socket closed.
async fn recv(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "ping" {
                        send(ws, json!({"type": "pong"})).await;
                        continue;
                    }
                    return v;
                }
                Some(Ok(Message::Close(frame))) => return json!({"closed": frame.map(|f| u16::from(f.code))}),
                None | Some(Err(_)) => return Value::Null,
                _ => {}
            }
        }
    })
    .await
    .expect("a message within 5 seconds")
}

#[tokio::test]
async fn issue_and_comment_events_arrive_live_with_filters_and_access() {
    let a = app().await;
    let mut ws = a.connect(&a.mia).await;
    subscribe(&mut ws, "created", &format!(r#"subscription {{ issueCreated(filter: {{ teamId: {{ eq: "{}" }} }}) {{ id title team {{ key }} }} }}"#, a.tng)).await;
    subscribe(&mut ws, "updated", "subscription { issueUpdated { id title } }").await;
    subscribe(&mut ws, "archived", "subscription { issueArchived { id archivedAt } }").await;
    subscribe(&mut ws, "comment", "subscription { commentCreated { id body issue { identifier } user { name } } }").await;
    subscribe(&mut ws, "gone", "subscription { commentDeleted { id body } }").await;
    // Give the server a moment to register the subscriptions.
    tokio::time::sleep(Duration::from_millis(200)).await;

    // An issue in the private team comes first; Mia must never see it. Then one in TNG through
    // the API, which she must see.
    a.issue(&a.owner, &a.sec, "Secret plan").await;
    let id = a.issue(&a.owner, &a.tng, "Public plan").await;
    let ev = recv(&mut ws).await;
    assert_eq!(ev["type"], "next", "{ev}");
    assert_eq!(ev["id"], "created");
    assert_eq!(ev["payload"]["data"]["issueCreated"], json!({"id": id, "title": "Public plan", "team": {"key": "TNG"}}));

    // An update from a native client (not the Linear API) reaches the subscription too.
    a.store.mutate(&a.owner, None, &[m("issues", &id, "update", json!({"title": "Public plan, revised"}))]).unwrap();
    let ev = recv(&mut ws).await;
    assert_eq!((ev["id"].as_str(), &ev["payload"]["data"]["issueUpdated"]["title"]), (Some("updated"), &json!("Public plan, revised")), "{ev}");

    let comment = uid();
    a.store.mutate(&a.owner, None, &[m("comments", &comment, "create", json!({"issue_id": id, "body": "Looks good"}))]).unwrap();
    let ev = recv(&mut ws).await;
    assert_eq!(ev["id"], "comment", "{ev}");
    assert_eq!(ev["payload"]["data"]["commentCreated"]["body"], "Looks good");
    assert_eq!(ev["payload"]["data"]["commentCreated"]["issue"]["identifier"], "TNG-1");
    assert_eq!(ev["payload"]["data"]["commentCreated"]["user"]["name"], "Olga Owner");

    a.store.mutate(&a.owner, None, &[m("comments", &comment, "delete", json!({}))]).unwrap();
    let ev = recv(&mut ws).await;
    assert_eq!(ev["id"], "gone", "{ev}");
    assert_eq!(ev["payload"]["data"]["commentDeleted"], json!({"id": comment, "body": "Looks good"}), "a delete carries the record as it was");

    a.ok(&a.owner, "mutation($id: String!) { issueArchive(id: $id) { success } }", json!({"id": id})).await;
    let ev = recv(&mut ws).await;
    assert_eq!(ev["id"], "archived", "{ev}");
    assert!(ev["payload"]["data"]["issueArchived"]["archivedAt"].is_string());

    // An issue in TNG that fails the filter's other conditions is not sent: filter on the
    // assignee instead.
    send(&mut ws, json!({"type": "complete", "id": "created"})).await;
    assert_eq!(recv(&mut ws).await, json!({"type": "complete", "id": "created"}));
    subscribe(&mut ws, "mine", &format!(r#"subscription {{ issueCreated(filter: {{ assigneeId: {{ eq: "{}" }} }}) {{ title assignee {{ name }} }} }}"#, a.mia)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    a.issue(&a.owner, &a.tng, "Someone else's").await;
    let mine = a.ok(&a.owner, "mutation($i: IssueCreateInput!) { issueCreate(input: $i) { issue { id } } }", json!({"i": {"teamId": a.tng, "title": "Mia's", "assigneeId": a.mia}})).await;
    assert!(mine["issueCreate"]["issue"]["id"].is_string());
    let ev = recv(&mut ws).await;
    assert_eq!(ev["id"], "mine", "{ev}");
    assert_eq!(ev["payload"]["data"]["issueCreated"], json!({"title": "Mia's", "assignee": {"name": "Mia Member"}}));
}

#[tokio::test]
async fn losing_access_stops_events_at_once() {
    let a = app().await;
    let mut ws = a.connect(&a.pia).await;
    subscribe(&mut ws, "s", "subscription { issueCreated { title team { key } } }").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    a.issue(&a.owner, &a.sec, "Before").await;
    let ev = recv(&mut ws).await;
    assert_eq!(ev["payload"]["data"]["issueCreated"], json!({"title": "Before", "team": {"key": "SEC"}}), "{ev}");

    // Pia leaves the private team: its next issue must not reach her; a public one still does.
    a.store.mutate(&a.owner, None, &[m("team_members", &a.pia_in_sec, "delete", json!({}))]).unwrap();
    a.issue(&a.owner, &a.sec, "After").await;
    a.issue(&a.owner, &a.tng, "Public").await;
    let ev = recv(&mut ws).await;
    assert_eq!(ev["payload"]["data"]["issueCreated"], json!({"title": "Public", "team": {"key": "TNG"}}), "{ev}");
}

#[tokio::test]
async fn sockets_need_credentials_and_unknown_records_fail_at_once() {
    let a = app().await;
    let mut ws = a.socket(json!({})).await;
    let ev = recv(&mut ws).await;
    assert!(ev["type"] != "connection_ack", "no key, no connection: {ev}");

    let mut ws = a.socket(json!({"Authorization": "tangent_api_not_a_key"})).await;
    assert!(recv(&mut ws).await["type"] != "connection_ack");

    let mut ws = a.connect(&a.mia).await;
    subscribe(&mut ws, "d", "subscription { documentCreated { id } }").await;
    // A resolver error arrives as the subscription's only result, then it completes.
    let ev = recv(&mut ws).await;
    assert_eq!(ev["id"], "d", "{ev}");
    assert_eq!(ev["payload"]["errors"][0]["extensions"]["type"], "feature not accessible", "{ev}");
    assert_eq!(recv(&mut ws).await, json!({"type": "complete", "id": "d"}));

    subscribe(&mut ws, "f", r#"subscription { issueCreated(filter: { labelIds: { eq: "x" } }) { id } }"#).await;
    let ev = recv(&mut ws).await;
    assert!(ev["payload"]["errors"][0]["message"].as_str().unwrap().contains("unknown field \"labelIds\""), "the filter type has no such field: {ev}");

    // The schema advertises the subscription type.
    let v = a.ok(&a.mia, "{ __schema { subscriptionType { name fields { name } } } }", json!({})).await;
    let fields: Vec<&str> = v["__schema"]["subscriptionType"]["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert!(fields.contains(&"issueCreated") && fields.contains(&"commentCreated"), "{fields:?}");
}

/// Every subscription Tangent answers (API-38), one per kind and event, each fed by a real write
/// to that kind through sync, and each event carrying the record it is about. Archive events
/// exist for the records Tangent archives (issues, projects, cycles, notifications); archive
/// subscriptions for the rest fail at once instead of staying silent.
#[tokio::test]
async fn every_kind_and_event_arrives() {
    let a = app().await;
    let o = a.owner.clone();
    let mut ws = a.connect(&o).await;
    let fields = [
        "commentCreated", "commentUpdated", "commentDeleted",
        "cycleCreated", "cycleUpdated", "cycleArchived",
        "favoriteCreated", "favoriteUpdated", "favoriteDeleted",
        "issueCreated", "issueUpdated", "issueArchived", "issueUnarchived",
        "issueLabelCreated", "issueLabelUpdated", "issueLabelDeleted",
        "issueRelationCreated", "issueRelationDeleted",
        "notificationCreated", "notificationUpdated", "notificationArchived", "notificationUnarchived", "notificationDeleted",
        "projectCreated", "projectUpdated", "projectArchived", "projectUnarchived",
        "projectLabelCreated", "projectLabelUpdated", "projectLabelDeleted",
        "teamCreated", "teamUpdated", "teamDeleted",
        "teamMembershipCreated", "teamMembershipDeleted",
        "userCreated", "userUpdated",
        "workflowStateCreated", "workflowStateUpdated",
    ];
    for f in fields {
        subscribe(&mut ws, f, &format!("subscription {{ {f} {{ id }} }}")).await;
    }
    // Tangent never edits a relation (a new type is a new relation) or a membership (it has
    // nothing to edit), so these two must stay silent through everything below.
    for f in ["issueRelationUpdated", "teamMembershipUpdated"] {
        subscribe(&mut ws, f, &format!("subscription {{ {f} {{ id }} }}")).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mutate = |entity: &str, id: &str, kind: &str, data: Value| {
        a.store.mutate(&o, None, &[m(entity, id, kind, data)]).unwrap_or_else(|e| panic!("{entity} {kind}: {}", e.message));
    };
    let mut expect: Vec<(&str, String)> = vec![];
    // Teams and their states, labels and cycles.
    let team = uid();
    mutate("teams", &team, "create", json!({"key": "TMP", "name": "Temporary", "color": "#000"}));
    mutate("teams", &team, "update", json!({"name": "Temporary team"}));
    let state = uid();
    mutate("workflow_states", &state, "create", json!({"team_id": a.tng, "name": "Review", "type": "started", "position": 9}));
    mutate("workflow_states", &state, "update", json!({"name": "In review"}));
    let label = uid();
    mutate("labels", &label, "create", json!({"team_id": a.tng, "name": "Ops", "color": "#123456"}));
    mutate("labels", &label, "update", json!({"name": "Operations"}));
    mutate("labels", &label, "delete", json!({}));
    let cycle = uid();
    mutate("cycles", &cycle, "create", json!({"team_id": a.tng, "starts_at": "2030-01-01T00:00:00Z", "ends_at": "2030-01-15T00:00:00Z"}));
    mutate("cycles", &cycle, "update", json!({"name": "Winter"}));
    mutate("cycles", &cycle, "update", json!({"archived_at":"2030-01-20T00:00:00Z"}));
    let membership = uid();
    mutate("team_members", &membership, "create", json!({"team_id": team, "user_id": a.mia}));
    mutate("team_members", &membership, "delete", json!({}));
    mutate("teams", &team, "delete", json!({}));
    expect.extend([
        ("teamCreated", team.clone()), ("teamUpdated", team.clone()), ("teamDeleted", team.clone()),
        ("workflowStateCreated", state.clone()), ("workflowStateUpdated", state.clone()),
        ("issueLabelCreated", label.clone()), ("issueLabelUpdated", label.clone()), ("issueLabelDeleted", label.clone()),
        ("cycleCreated", cycle.clone()), ("cycleUpdated", cycle.clone()), ("cycleArchived", cycle.clone()),
        ("teamMembershipCreated", membership.clone()), ("teamMembershipDeleted", membership.clone()),
    ]);
    // People.
    let user = a.store.create_user("Nia New", Some("nia@example.com"), "#777").unwrap();
    mutate("users", &o, "update", json!({"name": "Olga O."}));
    expect.extend([("userCreated", user), ("userUpdated", o.clone())]);
    // Projects and project labels.
    let project = uid();
    mutate("projects", &project, "create", json!({"name": "Live", "team_ids": [a.tng]}));
    mutate("projects", &project, "update", json!({"name": "Live events"}));
    mutate("projects", &project, "update", json!({"deleted_at": "2027-01-01T00:00:00Z"}));
    mutate("projects", &project, "update", json!({"deleted_at": null}));
    let plabel = uid();
    mutate("project_labels", &plabel, "create", json!({"name": "Infra", "color": "#123456"}));
    mutate("project_labels", &plabel, "update", json!({"name": "Infrastructure"}));
    mutate("project_labels", &plabel, "delete", json!({}));
    expect.extend([
        ("projectCreated", project.clone()), ("projectUpdated", project.clone()), ("projectArchived", project.clone()), ("projectUnarchived", project.clone()),
        ("projectLabelCreated", plabel.clone()), ("projectLabelUpdated", plabel.clone()), ("projectLabelDeleted", plabel.clone()),
    ]);
    // Issues, comments, relations, favorites.
    let (i1, i2) = (uid(), uid());
    mutate("issues", &i1, "create", json!({"team_id": a.tng, "title": "One"}));
    mutate("issues", &i2, "create", json!({"team_id": a.tng, "title": "Two"}));
    mutate("issues", &i1, "update", json!({"title": "One, edited"}));
    mutate("issues", &i1, "update", json!({"archived_at": "2027-01-01T00:00:00Z"}));
    mutate("issues", &i1, "update", json!({"archived_at": null}));
    let comment = uid();
    mutate("comments", &comment, "create", json!({"issue_id": i1, "body": "Hello"}));
    mutate("comments", &comment, "update", json!({"body": "Hello again"}));
    mutate("comments", &comment, "delete", json!({}));
    let rel = uid();
    mutate("issue_relations", &rel, "create", json!({"issue_id": i1, "related_issue_id": i2, "type": "related"}));
    // Relations are never edited in place (a new type is a new relation), so there is no
    // issueRelationUpdated event to feed.
    mutate("issue_relations", &rel, "delete", json!({}));
    let fav = uid();
    mutate("favorites", &fav, "create", json!({"kind": "issue", "target_id": i1}));
    mutate("favorites", &fav, "update", json!({"sort_order": 3}));
    mutate("favorites", &fav, "delete", json!({}));
    expect.extend([
        ("issueCreated", i1.clone()), ("issueUpdated", i1.clone()), ("issueArchived", i1.clone()), ("issueUnarchived", i1.clone()),
        ("commentCreated", comment.clone()), ("commentUpdated", comment.clone()), ("commentDeleted", comment.clone()),
        ("issueRelationCreated", rel.clone()), ("issueRelationDeleted", rel.clone()),
        ("favoriteCreated", fav.clone()), ("favoriteUpdated", fav.clone()), ("favoriteDeleted", fav.clone()),
    ]);
    // Notifications: Mia assigns Olga an issue; Olga reads, archives, restores and deletes it.
    a.store.mutate(&a.mia, None, &[m("issues", &uid(), "create", json!({"team_id": a.tng, "title": "For Olga", "assignee_id": o}))]).unwrap();
    let note: String = a.store.with_conn(|c| c.query_row("SELECT id FROM notifications WHERE user_id = ?1", [&o], |r| r.get(0))).unwrap();
    mutate("notifications", &note, "update", json!({"read_at": "2027-01-01T00:00:00Z"}));
    mutate("notifications", &note, "update", json!({"deleted_at": "2027-01-01T00:00:00Z"}));
    mutate("notifications", &note, "update", json!({"deleted_at": null}));
    mutate("notifications", &note, "delete", json!({}));
    expect.extend([
        ("notificationCreated", note.clone()), ("notificationUpdated", note.clone()), ("notificationArchived", note.clone()),
        ("notificationUnarchived", note.clone()), ("notificationDeleted", note.clone()),
    ]);
    assert_eq!(expect.len(), fields.len(), "every subscription has a write that feeds it");

    // Collect events until each subscription has delivered the record it is about.
    let mut got: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let missing = |got: &std::collections::HashMap<String, Vec<String>>| -> Vec<String> {
        expect.iter().filter(|(f, id)| !got.get(*f).is_some_and(|ids| ids.contains(id))).map(|(f, _)| f.to_string()).collect()
    };
    while !missing(&got).is_empty() {
        let Some(ev) = recv_quietly(&mut ws).await else { break };
        assert!(ev["payload"]["errors"].is_null(), "{ev}");
        let sub = ev["id"].as_str().unwrap_or_default().to_string();
        if let Some(id) = ev["payload"]["data"][&sub]["id"].as_str() {
            got.entry(sub).or_default().push(id.to_string());
        }
    }
    assert!(missing(&got).is_empty(), "no event for {:?}", missing(&got));
    while let Some(ev) = recv_quietly(&mut ws).await {
        let sub = ev["id"].as_str().unwrap_or_default().to_string();
        got.entry(sub).or_default().push(ev.to_string());
    }
    for f in ["issueRelationUpdated", "teamMembershipUpdated"] {
        assert!(!got.contains_key(f), "{f} stays silent: {:?}", got.get(f));
    }

    // Archive subscriptions for records Tangent never archives fail at once.
    for f in ["commentArchived", "workflowStateArchived"] {
        subscribe(&mut ws, f, &format!("subscription {{ {f} {{ id }} }}")).await;
        let ev = recv(&mut ws).await;
        assert_eq!(ev["id"], f, "{ev}");
        assert_eq!(ev["payload"]["errors"][0]["extensions"]["type"], "feature not accessible", "{ev}");
        assert_eq!(recv(&mut ws).await, json!({"type": "complete", "id": f}));
    }
}

/// The next data message, or `None` when nothing arrives within two seconds.
async fn recv_quietly(ws: &mut Ws) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "ping" {
                        send(ws, json!({"type": "pong"})).await;
                        continue;
                    }
                    return Some(v);
                }
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return None,
                _ => {}
            }
        }
    })
    .await
    .ok()
    .flatten()
}
