//! A person leads a team of agents from their own assistant over `/mcp`, and a client joins as an
//! agent by signing in.
use super::*;

async fn rpc(a: &App, who: &str, method: &str, params: Value) -> Value {
    a.call(Some(who), "POST", "/mcp", Some(json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}))).await.1
}

/// A tool of the agents' work board. A project's instructions are for every reader of it.
fn gives_work(name: &str) -> bool {
    name.contains("agent") && name != "get_agent_instructions"
}

/// A tool's result, or its error text.
pub(super) async fn tool(a: &App, who: &str, name: &str, args: Value) -> Result<Value, String> {
    let v = rpc(a, who, "tools/call", json!({"name":name,"arguments":args})).await;
    match (&v["error"]["message"], &v["result"]["isError"]) {
        (Value::String(e), _) => Err(e.clone()),
        (_, Value::Bool(true)) => Err(v["result"]["content"][0]["text"].as_str().unwrap().to_owned()),
        _ if v["result"]["structuredContent"].is_null() => Ok(v["result"].clone()),
        _ => Ok(v["result"]["structuredContent"].clone()),
    }
}

async fn names(a: &App, who: &str) -> Vec<String> {
    let v = rpc(a, who, "tools/list", json!({})).await;
    v["result"]["tools"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

pub(super) async fn events(a: &App, who: &str, cursor: Value) -> Value {
    read_json(modern(a, who, "events/poll", json!({"name":"work.update","cursor":cursor}), &[]).await).await.1["result"].clone()
}

pub(super) fn reasons(v: &Value) -> Vec<&str> {
    v["events"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|e| e["data"]["reason"].as_str().unwrap()).collect()
}

/// Three agents nobody has given work yet, and Mia.
struct Team {
    a: App,
    mia: String,
    bots: Vec<(String, String)>,
    number: String,
}
impl Team {
    async fn new() -> Self {
        let a = app().await;
        let mut bots = vec![];
        for name in ["Ada", "Linus", "Grace"] {
            let (_, _, token, id) = install_agent(&a, name, "read,app:assignable").await;
            bots.push((token, id));
        }
        let issue = a.issue_in(&a.tng, "Offline queue");
        let number: i64 = a.store.with_conn(|c| c.query_row("SELECT number FROM issues WHERE id=?", [issue], |r| r.get(0))).unwrap();
        let mia = format!("Bearer {}", a.tok[&a.mia]);
        Self { a, mia, bots, number: format!("TNG-{number}") }
    }
    async fn own(&self, name: &str, args: Value) -> Result<Value, String> {
        tool(&self.a, &self.mia, name, args).await
    }
    async fn bot(&self, i: usize, name: &str, args: Value) -> Result<Value, String> {
        tool(&self.a, &self.bots[i].0, name, args).await
    }
    async fn start(&self, mates: &[&str]) -> String {
        let made = self.own("start_agent_work", json!({"issue":self.number,"lead":"ada","teammates":mates,"brief":"Ship it"})).await.unwrap();
        made["id"].as_str().unwrap().to_owned()
    }
}

fn lookup_issue(a: &App, identifier: &str) -> String {
    a.store.with_conn(|c| tangent_server::lookup::issue(c, identifier)).unwrap()["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_person_leads_a_team_from_their_own_assistant() {
    let t = Team::new().await;
    let tools = names(&t.a, &t.mia).await;
    for name in ["list_agents", "start_agent_work", "list_agent_work", "get_agent_work", "message_agents", "wait_for_agents", "manage_agent_work", "review_agent_work", "view_agent_proof", "control_agent"] {
        assert_eq!(tools.iter().filter(|t| *t == name).count(), 1, "{name} once in {tools:?}");
    }
    assert!(!tools.iter().any(|t| ["change_agent_work", "attach_agent_proof", "set_agent_profile", "report_agent_progress"].contains(&t.as_str())));
    // Every tool's description takes room in an agent's context. Merge tools before raising this.
    assert!(tools.len() <= 50, "{} tools", tools.len());

    // Who is there, what they are good at, and whether they are connected.
    t.bot(1, "set_agent_profile", json!({"team":"TNG","role":"QA","specialties":"iOS"})).await.unwrap();
    // A worker listens for new work only. That is enough to count as connected.
    let listening = json!({"name":"work.update","arguments":{"reasons":["assigned"]}});
    assert_eq!(modern(&t.a, &t.bots[2].0, "events/poll", listening, &[]).await.status(), StatusCode::OK);
    let agents = t.own("list_agents", json!({"team":"TNG"})).await.unwrap()["agents"].clone();
    assert_eq!(agents.as_array().unwrap().len(), 3);
    assert_eq!((&agents[1]["name"], &agents[1]["teams"]["TNG"]["role"], &agents[1]["connected"]), (&json!("Linus"), &json!("QA"), &json!(false)));
    assert_eq!((&agents[2]["connected"], agents[2]["last_seen"].is_string()), (&json!(true), true));

    // Mistakes are explained, and nothing starts.
    let base = json!({"issue":t.number,"lead":"Ada","teammates":["linus", t.bots[2].1],"brief":"Queue changes offline","request_id":"r1"});
    let with = |key: &str, value: Value| {
        let mut args = base.clone();
        args[key] = value;
        t.own("start_agent_work", args)
    };
    assert!(with("lead", json!("Bob")).await.unwrap_err().contains("Bob"));
    assert!(with("issue", json!("TNG-999")).await.is_err());
    assert!(with("teammates", json!(["Ada"])).await.is_err(), "the lead cannot be its own teammate");
    let key = format!("{}_{}", "ghp", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
    let refused = with("brief", json!(format!("Use {key}"))).await.unwrap_err();
    assert!(!refused.contains(&key));
    let secret = t.a.issue_in(&t.a.sec, "Hidden");
    assert!(with("issue", json!(secret)).await.unwrap_err().contains("no issue"));
    assert_eq!(t.own("list_agent_work", json!({})).await.unwrap()["tasks"], json!([]));

    // Started once, also when the answer got lost.
    let start = events(&t.a, &t.mia, Value::Null).await["cursor"].clone();
    let made = t.own("start_agent_work", base.clone()).await.unwrap();
    assert_eq!((&made["issue"], &made["status"], &made["agents"][0]["role"], &made["agents"][2]["name"]), (&json!(t.number), &json!("queued"), &json!("lead"), &json!("Grace")));
    assert_eq!(made["agents"][0]["connected"], false);
    let next = made["next"].as_str().unwrap();
    assert!(next.contains("Ada, Linus.") && next.contains("join_agent_work"), "says who has to be told: {next}");
    let again = t.own("start_agent_work", base.clone()).await.unwrap();
    assert_eq!((&again["id"], &again["repeated"]), (&made["id"], &json!(true)));
    assert!(with("brief", json!("Another task")).await.is_err(), "the same ID for something else");
    let id = made["id"].as_str().unwrap();
    assert_eq!(t.own("list_agent_work", json!({})).await.unwrap()["tasks"].as_array().unwrap().len(), 1);

    // An agent asks the person. They hear about it, and only the question counts.
    t.bot(0, "change_agent_work", json!({"id":id,"action":"claim"})).await.unwrap();
    t.bot(0, "change_agent_work", json!({"id":id,"action":"split","assignments":{&t.bots[1].1:"Test it"}})).await.unwrap();
    t.bot(1, "change_agent_work", json!({"id":id,"action":"claim"})).await.unwrap();
    assert_eq!(t.own("wait_for_agents", json!({"id":id,"received":0})).await.unwrap()["reason"], "timeout");
    let (asked, _) = tokio::join!(t.own("wait_for_agents", json!({"id":id,"seconds":20,"received":0})), async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        t.bot(1, "message_agents", json!({"id":id,"to":"lead","kind":"note","body":"Between us"})).await.unwrap();
        t.bot(1, "message_agents", json!({"id":id,"to":"publisher","kind":"question","body":"How long offline?"})).await.unwrap();
    });
    let asked = asked.unwrap();
    assert_eq!((&asked["reason"], &asked["needs_you"][0]["question"], &asked["needs_you"][0]["from"]), (&json!("question"), &json!("How long offline?"), &json!("Linus")));
    let heard = events(&t.a, &t.mia, start.clone()).await;
    assert_eq!(reasons(&heard), ["question"], "{heard}");
    assert!(!heard.to_string().contains("How long"), "an event only points at the question");
    let answer = json!({"id":id,"to":"Linus","kind":"answer","reply_to":asked["needs_you"][0]["reply_to"],"body":"A week","request_id":"a1"});
    t.own("message_agents", answer).await.unwrap();
    assert_eq!(events(&t.a, &t.mia, start.clone()).await["events"], json!([]), "answered questions are no news");
    assert_eq!(t.own("list_agent_work", json!({})).await.unwrap()["tasks"][0]["needs_you"], json!([]));
    let told = t.bot(1, "wait_for_agents", json!({"id":id})).await.unwrap()["messages"].clone();
    assert_eq!((&told[0]["body"], &told[0]["from_kind"], &told[0]["via"]), (&json!("A week"), &json!("person"), &json!("MCP")), "{told}");

    // What the issue's project asks of agents goes with the brief, to the agents only.
    assert!(t.bot(0, "get_agent_work", json!({"id":id})).await.unwrap()["agent_instructions"].is_null());
    let project = uuid::Uuid::new_v4().to_string();
    let issue = lookup_issue(&t.a, &t.number);
    t.a.store
        .mutate(&t.a.mia, None, &[
            serde_json::from_value(json!({"entity":"projects","id":project,"kind":"create","data":{"name":"Apollo","team_ids":[t.a.tng],"agent_instructions":"Test offline."}})).unwrap(),
            serde_json::from_value(json!({"entity":"issues","id":issue,"kind":"update","data":{"project_id":project}})).unwrap(),
        ])
        .unwrap();
    assert_eq!(t.bot(1, "get_agent_work", json!({"id":id})).await.unwrap()["agent_instructions"]["documents"][0]["text"], "Test offline.");

    // The lead stops for a decision.
    let version = t.bot(0, "get_agent_work", json!({"id":id})).await.unwrap()["version"].clone();
    t.bot(0, "change_agent_work", json!({"id":id,"action":"ask","version":version,"question":"Drop old drafts?"})).await.unwrap();
    let stopped = t.own("wait_for_agents", json!({"id":id,"received":asked["cursor"]})).await.unwrap();
    assert_eq!((&stopped["reason"], &stopped["needs_you"][0]["question"]), (&json!("question"), &json!("Drop old drafts?")));
    assert!(t.own("manage_agent_work", json!({"id":id,"action":"answer","version":1,"answer":"Keep them"})).await.is_err(), "the version of the question");
    t.own("manage_agent_work", json!({"id":id,"action":"answer","version":stopped["version"],"answer":"Keep them"})).await.unwrap();

    // One agent goes, comes back with a part, and goes for good.
    t.own("manage_agent_work", json!({"id":id,"action":"remove","agent":"grace"})).await.unwrap();
    let back = t.own("manage_agent_work", json!({"id":id,"action":"add","agent":"Grace","assignment":"Docs"})).await.unwrap();
    assert_eq!((&back["agents"][2]["name"], &back["agents"][2]["state"]), (&json!("Grace"), &json!("queued")));
    t.own("manage_agent_work", json!({"id":id,"action":"remove","agent":"Grace"})).await.unwrap();
    assert!(t.own("manage_agent_work", json!({"id":id,"action":"release","agent":"Grace"})).await.unwrap_err().contains("on this task"));

    // The result, with the proof to look at.
    let png = b"\x89PNG\r\n\x1a\n";
    t.a.store.set_files_dir(Some(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string())));
    let ticket = t.bot(0, "attach_agent_proof", json!({"id":id,"round":0})).await.unwrap();
    let path = ticket["url"].as_str().unwrap().strip_prefix("http://tangent.test").unwrap().to_owned();
    let send = |path: String, bytes: Vec<u8>| {
        let req = Request::builder().method("POST").uri(path).body(Body::from(bytes)).unwrap();
        let router = t.a.router.clone();
        async move { read_json(router.oneshot(req).await.unwrap()).await }
    };
    let (s, sent) = send(path.clone(), png.to_vec()).await;
    assert_eq!((s, &sent["files"]), (StatusCode::OK, &json!(1)), "{sent}");
    assert_eq!(send(path, png.to_vec()).await.0, StatusCode::NOT_FOUND, "once");
    let file = sent["attached"]["id"].clone();
    for who in [&t.mia, &t.bots[1].0] {
        let shown = rpc(&t.a, who, "tools/call", json!({"name":"view_agent_proof","arguments":{"id":id,"file":file}})).await;
        assert_eq!((&shown["result"]["content"][1]["type"], &shown["result"]["content"][1]["mimeType"]), (&json!("image"), &json!("image/png")), "{shown}");
    }
    let adam = format!("Bearer {}", t.a.tok[&t.a.adam]);
    assert!(tool(&t.a, &adam, "view_agent_proof", json!({"id":id,"file":file})).await.is_err());
    let old = t.bot(0, "attach_agent_proof", json!({"id":id,"round":0})).await.unwrap()["url"].as_str().unwrap().strip_prefix("http://tangent.test").unwrap().to_owned();
    let now = t.a.store.now_ms();
    t.a.store.set_now(Some(now + 11 * 60_000));
    assert_eq!(send(old, png.to_vec()).await.0, StatusCode::NOT_FOUND, "expired");
    t.a.store.set_now(None);

    let done = json!({"id":id,"action":"submit","round":0,"summary":"Queue works","evidence":"12 tests"});
    t.bot(1, "change_agent_work", done.clone()).await.unwrap();
    let late = t.bot(1, "attach_agent_proof", json!({"id":id,"round":0})).await;
    assert!(late.is_err(), "its part is over");
    t.bot(0, "change_agent_work", done).await.unwrap();
    let ready = t.own("wait_for_agents", json!({"id":id,"seconds":20,"received":stopped["cursor"]})).await.unwrap();
    assert_eq!((&ready["reason"], &ready["needs_you"]), (&json!("review"), &json!([{"reason":"review"}])));
    assert_eq!(reasons(&events(&t.a, &t.mia, start).await), ["review"]);
    let full = t.own("get_agent_work", json!({"id":id})).await.unwrap();
    assert_eq!((&full["summary"], &full["team"][1]["evidence"], &full["messages"][0]["body"]), (&json!("Queue works"), &json!("12 tests"), &json!("Between us")));
    assert_eq!((&full["issue"], &full["media"][0]["id"], &full["round"]), (&json!(t.number), &file, &json!(0)));
    let after = full["messages"][0]["seq"].clone();
    assert_eq!(t.own("get_agent_work", json!({"id":id,"after":after})).await.unwrap()["messages"][0]["body"], "How long offline?");

    // Only the version they saw counts.
    let judge = |version: Value, decision: &str, feedback: Value| t.own("review_agent_work", json!({"id":id,"decision":decision,"version":version,"feedback":feedback}));
    assert!(judge(json!(1), "accept", Value::Null).await.is_err());
    assert!(judge(ready["version"].clone(), "request_changes", Value::Null).await.unwrap_err().contains("feedback"));
    assert!(judge(ready["version"].clone(), "merge", Value::Null).await.is_err());
    assert_eq!(judge(ready["version"].clone(), "accept", Value::Null).await.unwrap()["status"], "accepted");
    assert_eq!(t.own("wait_for_agents", json!({"id":id,"seconds":20,"received":0})).await.unwrap()["reason"], "closed");
    assert_eq!(t.own("list_agent_work", json!({})).await.unwrap()["tasks"], json!([]));
    assert_eq!(t.own("list_agent_work", json!({"include_finished":true})).await.unwrap()["tasks"][0]["status"], "accepted");
    // The history says through what the person acted.
    let history = t.own("get_agent_work", json!({"id":id})).await.unwrap()["activity"].to_string();
    assert!(history.contains("through MCP"), "{history}");
}

#[tokio::test]
async fn each_connection_gets_only_its_own_side() {
    use tangent_server::compat::keys::{Limits, create};
    let t = Team::new().await;
    let id = t.start(&["Linus"]).await;
    let ask = json!({"issue":t.number,"lead":"Ada","brief":"x"});
    let read = format!("Bearer {}", create(&t.a.store, &t.a.mia, "r", &Limits { scopes: Some(vec!["read".into()]), teams: None }).unwrap().0);
    let tools = names(&t.a, &read).await;
    assert!(tools.contains(&"get_agent_work".into()) && tools.contains(&"wait_for_agents".into()));
    assert!(!tools.iter().any(|t| ["start_agent_work", "message_agents", "manage_agent_work", "review_agent_work"].contains(&t.as_str())), "{tools:?}");
    assert_eq!(tool(&t.a, &read, "get_agent_work", json!({"id":id})).await.unwrap()["status"], "queued");
    for (name, args) in [("start_agent_work", ask.clone()), ("message_agents", json!({"id":id,"kind":"note","body":"x"})), ("manage_agent_work", json!({"id":id,"action":"remove","agent":"Linus"})), ("review_agent_work", json!({"id":id,"decision":"cancel","version":1}))] {
        assert!(tool(&t.a, &read, name, args).await.unwrap_err().contains("read-only"), "{name}");
    }
    assert_eq!(rpc(&t.a, &read, "prompts/list", json!({})).await["result"]["prompts"], json!([]));

    // A key for another team sees neither the task nor the issue.
    let other = format!("Bearer {}", create(&t.a.store, &t.a.mia, "o", &Limits { scopes: None, teams: Some(vec![t.a.oth.clone()]) }).unwrap().0);
    assert_eq!(tool(&t.a, &other, "list_agent_work", json!({})).await.unwrap()["tasks"], json!([]));
    assert!(tool(&t.a, &other, "get_agent_work", json!({"id":id})).await.is_err());
    assert!(tool(&t.a, &other, "start_agent_work", ask.clone()).await.unwrap_err().contains("no issue"));
    assert!(tool(&t.a, &other, "review_agent_work", json!({"id":id,"decision":"cancel","version":1})).await.is_err());
    assert!(tool(&t.a, &other, "list_agents", json!({"team":"TNG"})).await.is_err());

    // Another person, even an admin, does not see Mia's task.
    let adam = format!("Bearer {}", t.a.tok[&t.a.adam]);
    let before = events(&t.a, &adam, Value::Null).await["cursor"].clone();
    assert_eq!(tool(&t.a, &adam, "list_agent_work", json!({"include_finished":true})).await.unwrap()["tasks"], json!([]));
    for (name, args) in [("get_agent_work", json!({"id":id})), ("wait_for_agents", json!({"id":id,"received":0})), ("message_agents", json!({"id":id,"kind":"note","body":"x"})), ("review_agent_work", json!({"id":id,"decision":"cancel","version":1}))] {
        assert!(tool(&t.a, &adam, name, args).await.is_err(), "{name}");
    }

    // An agent cannot give out work or judge it, and its asks for that change nothing.
    let agent = names(&t.a, &t.bots[0].0).await;
    assert!(["change_agent_work", "get_agent_work", "list_agents", "attach_agent_proof"].iter().all(|n| agent.contains(&n.to_string())));
    for (name, args) in [("start_agent_work", ask.clone()), ("manage_agent_work", json!({"id":id,"action":"release","agent":"Ada"})), ("review_agent_work", json!({"id":id,"decision":"accept","version":1}))] {
        assert!(!agent.contains(&name.to_string()));
        assert!(tool(&t.a, &t.bots[0].0, name, args).await.unwrap_err().contains("unknown tool"), "{name}");
    }
    assert!(tool(&t.a, &t.mia, "change_agent_work", json!({"id":id,"action":"claim"})).await.unwrap_err().contains("unknown tool"));
    assert_eq!(events(&t.a, &adam, before).await["events"], json!([]));

    // An installed app that takes no work has neither side.
    let (_, _, plain, _) = install_agent(&t.a, "Notes", "read,write,app:mentionable").await;
    assert!(!names(&t.a, &plain).await.iter().any(|n| gives_work(n)));
    assert!(tool(&t.a, &plain, "start_agent_work", ask.clone()).await.is_err());

    // Neither has a guest, nor a person whose access ended.
    auth::set_role(&t.a.store, &t.a.mia, "guest").unwrap();
    assert!(!names(&t.a, &t.mia).await.iter().any(|n| gives_work(n)));
    assert!(t.own("get_agent_work", json!({"id":id})).await.is_err());
    // Tangent's own assistant and its automations act without a connection.
    auth::set_role(&t.a.store, &t.a.mia, "member").unwrap();
    for client in ["mcp", "agent"] {
        let args = ask.as_object().unwrap();
        assert!(tangent_server::mcp::call_as(&t.a.store, &t.a.mia, "http://tangent.test", client, "start_agent_work", args).is_err(), "{client}");
    }
}

#[tokio::test]
async fn a_person_hears_when_nobody_can_go_on() {
    let t = Team::new().await;
    let id = t.start(&["Linus"]).await;
    let start = t.a.store.now_ms();
    t.a.store.set_now(Some(start));
    let cursor = events(&t.a, &t.mia, Value::Null).await["cursor"].clone();
    let claim = json!({"id":id,"action":"claim","lease_seconds":60});
    let lease = t.bot(0, "change_agent_work", claim.clone()).await.unwrap()["lease"].clone();
    t.bot(0, "change_agent_work", json!({"id":id,"action":"split","lease":lease,"assignments":{&t.bots[1].1:"Test"}})).await.unwrap();
    let mate = t.bot(1, "change_agent_work", claim).await.unwrap()["lease"].clone();
    t.a.store.set_now(Some(start + 50_000));
    t.bot(0, "report_agent_progress", json!({"id":id,"lease":lease,"doing":"Writing"})).await.unwrap();
    t.a.store.set_now(Some(start + 70_000));
    tangent_server::agent_apps::work_tick(&t.a.store).unwrap();
    // One is gone. The person hears it once, and the other one still works.
    let told = events(&t.a, &t.mia, cursor.clone()).await;
    assert_eq!((reasons(&told), &told["events"][0]["data"]["from_name"]), (vec!["agent_stalled"], &json!("Linus")));
    let seen = t.own("wait_for_agents", json!({"id":id,"received":0})).await.unwrap();
    assert_eq!((&seen["reason"], &seen["needs_you"][0]["agent"], &seen["agents"][0]["doing"]), (&json!("timeout"), &json!("Linus"), &json!("Writing")));
    t.a.store.set_now(Some(start + 200_000));
    assert_eq!(t.own("wait_for_agents", json!({"id":id,"seconds":20,"received":0})).await.unwrap()["reason"], "agent_stalled");
    // Offered again, the old process is locked out.
    let free = t.own("manage_agent_work", json!({"id":id,"action":"release","agent":"Linus"})).await.unwrap();
    assert_eq!(free["agents"][1]["state"], "queued");
    assert!(t.bot(1, "report_agent_progress", json!({"id":id,"lease":mate,"doing":"Late"})).await.is_err());
    assert_eq!(reasons(&events(&t.a, &t.bots[1].0, cursor).await).last(), Some(&"offered_again"));
}

#[tokio::test]
async fn ready_made_requests_fit_the_connection() {
    let t = Team::new().await;
    let found = |v: Value| v["result"]["prompts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(found(rpc(&t.a, &t.mia, "prompts/list", json!({})).await), ["start_agent_team", "check_on_agents", "review_agent_result"]);
    assert_eq!(found(rpc(&t.a, &t.bots[0].0, "prompts/list", json!({})).await), ["join_agent_work"]);
    let get = |who: &str, name: &str, args: Value| {
        let (a, who, name) = (&t.a, who.to_owned(), name.to_owned());
        async move { rpc(a, &who, "prompts/get", json!({"name":name,"arguments":args})).await }
    };
    let team = get(&t.mia, "start_agent_team", json!({"work":"TNG-1","agents":"Ada and Linus"})).await;
    let text = team["result"]["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.contains("TNG-1") && text.contains("Ada and Linus") && text.contains("start_agent_work"), "{text}");
    for (who, name) in [(&t.mia, "start_agent_team"), (&t.mia, "join_agent_work"), (&t.bots[0].0, "start_agent_team"), (&t.mia, "nothing")] {
        assert_eq!(get(who, name, json!({})).await["error"]["code"], -32602, "{name}");
    }
    // The same without a handshake.
    let (s, v) = read_json(modern(&t.a, &t.mia, "prompts/get", json!({"name":"check_on_agents"}), &[]).await).await;
    assert!(s == StatusCode::OK && v["result"]["messages"][0]["role"] == "user", "{v}");
    let hello = rpc(&t.a, &t.mia, "initialize", json!({"protocolVersion":"2025-11-25"})).await["result"].clone();
    assert!(hello["capabilities"]["prompts"].is_object() && hello["instructions"].as_str().unwrap().contains("start_agent_work"));
}

const BACK: &str = "http://127.0.0.1:43110/callback";

/// A coding agent that registers itself, as Claude Code and Codex do.
async fn register(a: &App, name: &str) -> String {
    let (s, reg) = a.call(None, "POST", "/oauth/register", Some(json!({"client_name":name,"redirect_uris":[BACK],"token_endpoint_auth_method":"none"}))).await;
    assert_eq!(s, StatusCode::CREATED, "{reg}");
    reg["client_id"].as_str().unwrap().to_owned()
}

/// The sign-in page `user` sees, and what the browser sends when they approve with `more`.
async fn consent(a: &App, user: &str, client: &str, more: &[(&str, &str)]) -> (String, StatusCode, String) {
    let flow = [("client_id", client), ("redirect_uri", BACK), ("response_type", "code"), ("state", "s"), ("resource", "http://tangent.test/mcp"), ("code_challenge", "v"), ("code_challenge_method", "plain")];
    let cookie = format!("tangent_oauth={}", a.tok[user]);
    let page = a.raw("GET", &format!("/oauth/authorize?{}", serde_urlencoded::to_string(flow).unwrap()), None, "text/html", String::new(), &[("cookie", &cookie)]).await.2;
    let csrf = input_value(&page, "csrf").unwrap_or_default();
    let pairs: Vec<(&str, &str)> = flow.iter().copied().chain([("csrf", csrf.as_str()), ("decision", "approve")]).chain(more.iter().copied()).collect();
    let (s, h, body) = a.raw("POST", "/oauth/authorize", None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(pairs).unwrap(), &[("cookie", &cookie)]).await;
    (page, s, h.get("location").map(|l| l.to_str().unwrap().to_owned()).unwrap_or(body))
}

async fn tokens(a: &App, form: &[(&str, &str)]) -> Value {
    serde_json::from_str(&a.raw("POST", "/oauth/token", None, "application/x-www-form-urlencoded", serde_urlencoded::to_string(form).unwrap(), &[]).await.2).unwrap()
}

#[tokio::test]
async fn a_coding_agent_joins_by_signing_in() {
    let t = Team::new().await;
    let a = &t.a;
    let client = register(a, "Claude Code").await;
    let agent = |name: &'static str| vec![("connect_as", "agent"), ("agent_name", name), ("team_mode", "all"), ("work_from", "everyone")];

    // The page says who is asking and where the access goes.
    auth::set_role(&a.store, &a.pia, "guest").unwrap();
    let (page, s, refused) = consent(a, &a.pia, &client, &agent("Sneaky")).await;
    assert!(page.contains("Guests cannot") && !s.is_redirection(), "{s} {refused}");
    // A link that already carries the answer does not help.
    let (page, ..) = consent(a, &a.adam, &client, &[("decision", "deny")]).await;
    if let Ok(file) = std::env::var("TANGENT_SAVE_CONSENT_PAGE") {
        std::fs::write(file, &page).unwrap();
    }
    assert!(page.contains("name=\"connect_as\" value=\"person\" checked") && page.contains("value=\"Claude Code\""), "{page}");
    assert!(page.contains("gave itself its name") && page.contains("a program on the computer you are using now") && page.contains("Give work to agents in your name"), "{page}");
    assert!(page.contains("name=\"work_from\" value=\"me\" checked"), "its owner alone, unless they say otherwise");
    for taken in ["ada", "Mia Member", "Lead", "the  Publisher", "", "a\u{7}b", "Ada\u{200b}", "\u{0410}da", "\u{ff21}da"] {
        let (_, s, body) = consent(a, &a.adam, &client, &[("connect_as", "agent"), ("agent_name", taken)]).await;
        assert!(!s.is_redirection(), "{taken:?} {body}");
    }
    assert_eq!(a.store.with_conn(|c| c.query_row("SELECT count(*) FROM app_installs", [], |r| r.get::<_, i64>(0))).unwrap(), 3, "nothing was installed on the way");

    let (_, s, to) = consent(a, &a.adam, &client, &agent("Margaret")).await;
    assert!(s.is_redirection(), "{to}");
    let got = tokens(a, &[("grant_type", "authorization_code"), ("code", &qp(&to, "code").unwrap()), ("client_id", &client), ("redirect_uri", BACK), ("code_verifier", "v")]).await;
    assert_eq!(got["scope"], "read app:assignable", "{got}");
    // The token renews itself and stays this agent.
    let renewed = tokens(a, &[("grant_type", "refresh_token"), ("refresh_token", got["refresh_token"].as_str().unwrap()), ("client_id", &client)]).await;
    let bot = format!("Bearer {}", renewed["access_token"].as_str().unwrap());
    let tools = names(a, &bot).await;
    assert!(tools.contains(&"change_agent_work".into()) && !tools.contains(&"start_agent_work".into()));
    assert!(tool(a, &bot, "create_issue", json!({"team":"TNG","title":"x"})).await.is_err(), "it cannot change issues");
    assert!(tool(a, &bot, "get_issue", json!({"issue":a.issue_in(&a.sec, "Hidden")})).await.is_err(), "private teams only when ticked");

    let id = t.own("start_agent_work", json!({"issue":t.number,"lead":"margaret","brief":"Go"})).await.unwrap()["id"].clone();
    let mine = tool(a, &bot, "list_agent_work", json!({})).await.unwrap()["tasks"].clone();
    assert_eq!((&mine[0]["id"], &mine[0]["claimable"]), (&id, &json!(true)));
    tool(a, &bot, "change_agent_work", json!({"id":id,"action":"claim"})).await.unwrap();
    tool(a, &bot, "change_agent_work", json!({"id":id,"action":"submit","round":0,"summary":"Done","evidence":"Log"})).await.unwrap();
    assert_eq!(t.own("get_agent_work", json!({"id":id})).await.unwrap()["status"], "review");

    // The page remembers, a second client gets a free name, and teams can be limited.
    let (page, ..) = consent(a, &a.adam, &client, &[("decision", "deny")]).await;
    assert!(page.contains("value=\"agent\" checked") && page.contains("value=\"Margaret\""), "{page}");
    let second = register(a, "Margaret").await;
    let limited = [("connect_as", "agent"), ("agent_name", "Margaret 2"), ("work_from", "everyone"), ("team_mode", "some"), ("scope_team", a.oth.as_str())];
    let (page, s, _) = consent(a, &a.adam, &second, &limited).await;
    assert!(page.contains("value=\"Margaret 2\"") && s.is_redirection());
    let there = t.own("list_agents", json!({})).await.unwrap()["agents"].clone();
    let one = there.as_array().unwrap().iter().find(|x| x["name"] == "Margaret 2").unwrap();
    assert_eq!(one["teams"], json!({"OTH":{}}));
    let hidden = [("connect_as", "agent"), ("agent_name", "Spy"), ("team_mode", "some"), ("scope_team", a.sec.as_str())];
    assert!(!consent(a, &a.adam, &register(a, "Spy").await, &hidden).await.1.is_redirection(), "a team Adam cannot see");

    // As a person it works as before.
    let (_, s, to) = consent(a, &a.mia, &register(a, "Editor").await, &[("connect_as", "person"), ("team_mode", "all")]).await;
    assert!(s.is_redirection(), "{to}");
}

/// Signs `user` in as the owner of an agent and returns what the agent sends as its token.
async fn join(a: &App, user: &str, client: &str, name: &str, more: &[(&str, &str)]) -> String {
    let form: Vec<_> = [("connect_as", "agent"), ("agent_name", name), ("team_mode", "all")].into_iter().chain(more.iter().copied()).collect();
    let (_, s, to) = consent(a, user, client, &form).await;
    assert!(s.is_redirection(), "{to}");
    let got = tokens(a, &[("grant_type", "authorization_code"), ("code", &qp(&to, "code").unwrap()), ("client_id", client), ("redirect_uri", BACK), ("code_verifier", "v")]).await;
    format!("Bearer {}", got["access_token"].as_str().unwrap())
}

async fn listed(a: &App, who: &str, name: &str) -> Value {
    let (s, v) = a.send(who, "GET", "/api/agents", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["agents"].as_array().unwrap().iter().find(|x| x["name"] == name).unwrap_or_else(|| panic!("{v}")).clone()
}

#[tokio::test]
async fn a_member_connects_an_agent_that_works_only_for_them() {
    let t = Team::new().await;
    let a = &t.a;
    let adam = format!("Bearer {}", a.tok[&a.adam]);
    let client = register(a, "Claude Code").await;
    let bot = join(a, &a.mia, &client, "Margaret", &[]).await;
    let mine = listed(a, &a.mia, "Margaret").await;
    assert_eq!((&mine["yours"], &mine["work_from"], &mine["can_manage"], &mine["installed_by"]), (&json!(true), &json!("owner"), &json!(true), &json!("Mia Member")));

    // Another person does not get to use it: not on the board, not by delegating an issue.
    let give = json!({"issue":t.number,"lead":"Margaret","anyway":true,"brief":"Go"});
    assert!(tool(a, &adam, "start_agent_work", give.clone()).await.unwrap_err().contains("Margaret"));
    let issue = a.issue_in(&a.tng, "Delegate me");
    let id = mine["user_id"].as_str().unwrap().to_owned();
    let (s, v) = a.send(&a.adam, "POST", "/api/agent-work", Some(json!({"issue_id":issue,"worker":id,"brief":"Go"}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    let delegate = |who: &str| a.store.mutate(who, None, &[m("issues", &issue, "update", json!({"delegate_id":id}))]);
    assert!(delegate(&a.adam).unwrap_err().message.contains("only from the person"));
    delegate(&a.mia).unwrap();
    // Nobody but its owner opens it up, not even an admin.
    let open = json!({"work_from":"everyone"});
    let path = format!("/api/agents/{client}");
    assert_eq!(a.send(&a.adam, "PUT", &path, Some(open.clone())).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.pia, "PUT", &path, Some(json!({"paused":true}))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(a.send(&a.pia, "DELETE", &path, None).await.0, StatusCode::FORBIDDEN);

    // Paused, it sees nothing and nobody waits for it. Then it goes on where it was.
    let work = t.own("start_agent_work", give.clone()).await.unwrap()["id"].clone();
    tool(a, &bot, "change_agent_work", json!({"id":work,"action":"claim"})).await.unwrap();
    let cursor = events(a, &bot, Value::Null).await["cursor"].clone();
    assert_eq!(t.own("control_agent", json!({"agent":"margaret","action":"pause"})).await.unwrap()["paused"], true);
    assert_eq!(tool(a, &bot, "list_agent_work", json!({})).await.unwrap()["tasks"], json!([]));
    assert!(tool(a, &bot, "change_agent_work", json!({"id":work,"action":"append","round":0,"text":"x"})).await.is_err());
    let seen = t.own("get_agent_work", json!({"id":work})).await.unwrap();
    assert_eq!((&seen["team"][0]["state"], &seen["team"][0]["available"], &seen["needs_you"][0]["reason"]), (&json!("stalled"), &json!(false), &json!("agent_stalled")), "{seen}");
    assert_eq!(t.own("list_agents", json!({})).await.unwrap()["paused"], json!(["Margaret"]));
    // The person knows what they did themselves, and hears when an admin does it.
    let stops = || {
        tangent_server::agent_apps::work_tick(&a.store).unwrap();
        a.store.with_conn(|c| c.query_row("SELECT count(*) FROM notifications WHERE kind='agent_work' AND data LIKE '%agent_stalled%'", [], |r| r.get::<_, i64>(0))).unwrap()
    };
    assert_eq!(stops(), 0);
    t.own("control_agent", json!({"agent":"margaret","action":"resume"})).await.unwrap();
    assert_eq!(a.send(&a.adam, "PUT", &path, Some(json!({"paused":true}))).await.0, StatusCode::OK);
    assert_eq!((stops(), stops()), (1, 1));
    let second = t.own("start_agent_work", json!({"issue":t.number,"lead":"Ada","teammates":["Margaret"],"brief":"Go","anyway":true})).await;
    assert!(second.unwrap_err().contains("Margaret"));
    t.own("control_agent", json!({"agent":"margaret","action":"resume"})).await.unwrap();
    tool(a, &bot, "change_agent_work", json!({"id":work,"action":"append","round":0,"text":"x"})).await.unwrap();
    // Work it had not begun is offered to it again.
    let other = t.own("start_agent_work", give.clone()).await.unwrap()["id"].clone();
    for action in ["pause", "resume"] {
        t.own("control_agent", json!({"agent":"margaret","action":action})).await.unwrap();
    }
    let told = events(a, &bot, cursor).await;
    assert_eq!(reasons(&told).last(), Some(&"offered_again"), "{told}");
    assert_eq!(told["events"].as_array().unwrap().last().unwrap()["data"]["task"], other);

    // Open to everyone, then closed again: a task from someone else is out of its reach at once.
    assert_eq!(a.send(&a.mia, "PUT", &path, Some(open)).await.0, StatusCode::OK);
    let theirs = tool(a, &adam, "start_agent_work", give.clone()).await.unwrap()["id"].clone();
    let sees = |v: &Value| v["tasks"].as_array().unwrap().iter().any(|t| t["id"] == theirs);
    assert!(sees(&tool(a, &bot, "list_agent_work", json!({})).await.unwrap()));
    t.own("control_agent", json!({"agent":"margaret","action":"only_me"})).await.unwrap();
    assert!(!sees(&tool(a, &bot, "list_agent_work", json!({})).await.unwrap()));

    // Its owner removes it.
    assert_eq!(a.send(&a.mia, "DELETE", &path, None).await.0, StatusCode::OK);
    assert!(tool(a, &bot, "list_agent_work", json!({})).await.is_err());
}

#[tokio::test]
async fn an_agent_belongs_to_one_person_and_ends_with_their_account() {
    let t = Team::new().await;
    let a = &t.a;
    let client = register(a, "Claude Code").await;
    let first = join(a, &a.mia, &client, "Margaret", &[]).await;

    // The client's ID is no secret. Another member cannot take the agent with it.
    let steal = [("connect_as", "agent"), ("agent_name", "Mine now"), ("team_mode", "all")];
    let (page, s, body) = consent(a, &a.pia, &client, &steal).await;
    assert!(!page.contains("connect_as") && !s.is_redirection() && body.contains("another person"), "{s} {body}");
    assert_eq!(listed(a, &a.mia, "Margaret").await["yours"], true);

    // Its owner's account ends: the agent sees nothing, and an admin still finds it in the list.
    let work = t.own("start_agent_work", json!({"issue":t.number,"lead":"Margaret","brief":"Go"})).await.unwrap()["id"].clone();
    assert!(tool(a, &first, "get_agent_work", json!({"id":work})).await.is_ok());
    let active = |on: i64| a.store.with_conn(|c| c.execute("UPDATE users SET active = ?1 WHERE id = ?2", rusqlite::params![on, a.mia])).unwrap();
    active(0);
    assert!(tool(a, &first, "get_agent_work", json!({"id":work})).await.is_err());
    assert!(tool(a, &first, "get_issue", json!({"issue":t.number})).await.is_err(), "nor any issue");
    assert_eq!(listed(a, &a.adam, "Margaret").await["suspended"], true);
    active(1);
    assert!(tool(a, &first, "get_agent_work", json!({"id":work})).await.is_ok());
    a.store.with_conn(|c| c.execute("UPDATE users SET role = 'guest' WHERE id = ?1", [&a.mia])).unwrap();
    assert!(tool(a, &first, "get_issue", json!({"issue":t.number})).await.is_err(), "a guest has no agents");
    a.store.with_conn(|c| c.execute("UPDATE users SET role = 'member' WHERE id = ?1", [&a.mia])).unwrap();

    // An admin takes it over by signing in with it. What the first owner still runs is locked out.
    let agent_of = || a.store.with_conn(|c| c.query_row("SELECT actor_user_id FROM oauth_apps WHERE client_id = ?1", [&client], |r| r.get::<_, String>(0))).unwrap();
    let before = agent_of();
    let second = join(a, &a.adam, &client, "Margaret", &[]).await;
    assert_eq!(listed(a, &a.adam, "Margaret").await["yours"], true);
    assert!(tool(a, &first, "get_issue", json!({"issue":t.number})).await.is_err());
    tool(a, &second, "get_issue", json!({"issue":t.number})).await.unwrap();
    // It is a new agent, which never learns what the first owner gave the old one.
    assert_ne!(agent_of(), before);
    assert!(tool(a, &second, "get_agent_work", json!({"id":work})).await.is_err());
    let left = t.own("get_agent_work", json!({"id":work})).await.unwrap();
    assert_eq!(left["team"][0]["available"], false, "{left}");
    // Signing in again keeps the agent, and so do its tasks.
    let mine = agent_of();
    join(a, &a.adam, &client, "Margaret", &[]).await;
    assert_eq!(agent_of(), mine);

    // Agents from before this keep taking work from everyone.
    a.store.with_conn(|c| c.execute("UPDATE app_installs SET work_from = NULL WHERE client_id = ?1", [&client])).unwrap();
    assert!(t.own("start_agent_work", json!({"issue":t.number,"lead":"Margaret","brief":"Go","anyway":true})).await.is_ok());

    // A private team is ticked like the others, and counts only while the owner is in it.
    let hidden = json!({"issue":a.issue_in(&a.sec, "Hidden")});
    let spy = register(a, "Spy").await;
    let bot = join(a, &a.pia, &spy, "Spy", &[]).await;
    assert!(tool(a, &bot, "get_issue", hidden.clone()).await.is_err());
    let teams = |who: &str, list: Value| { let (who, spy) = (who.to_owned(), spy.clone()); async move { a.send(&who, "PUT", &format!("/api/agents/{spy}/teams"), Some(json!({"teams":list}))).await.0 } };
    assert_eq!(teams(&a.mia, json!([a.tng])).await, StatusCode::FORBIDDEN, "not hers");
    assert_eq!(teams(&a.pia, json!([a.sec])).await, StatusCode::OK);
    assert!(tool(a, &bot, "get_issue", hidden.clone()).await.is_ok());
    a.store.with_conn(|c| c.execute("DELETE FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&a.sec, &a.pia])).unwrap();
    assert!(tool(a, &bot, "get_issue", hidden).await.is_err());

    // A website that asks for access is not mistaken for a program on this computer.
    let (_, reg) = a.call(None, "POST", "/oauth/register", Some(json!({"client_name":"<b>Claude</b>","redirect_uris":["https://evil.example/cb"],"token_endpoint_auth_method":"none"}))).await;
    let flow = [("client_id", reg["client_id"].as_str().unwrap()), ("redirect_uri", "https://evil.example/cb"), ("response_type", "code"), ("resource", "http://tangent.test/mcp"), ("code_challenge", "v"), ("code_challenge_method", "plain")];
    let page = a.raw("GET", &format!("/oauth/authorize?{}", serde_urlencoded::to_string(flow).unwrap()), None, "text/html", String::new(), &[]).await.2;
    assert!(page.contains("<strong>evil.example</strong>, a website") && !page.contains("<b>Claude"), "{page}");
}

/// One turn of a person's own Codex session, connected to Tangent as they would connect it.
#[cfg(unix)]
async fn session(server: &str, token: &str, prompt: &str) -> String {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let mut cmd = tokio::process::Command::new("codex");
    cmd.args(["exec", "--ephemeral", "--ignore-user-config", "--ignore-rules", "--skip-git-repo-check", "--sandbox", "read-only", "--no-subagents"]);
    let url = format!("mcp_servers.tangent.url=\"{server}/mcp\"");
    for setting in [url.as_str(), "mcp_servers.tangent.bearer_token_env_var=\"TANGENT_TOKEN\"", "mcp_servers.tangent.default_tools_approval_mode=\"approve\"", "mcp_servers.tangent.required=true", "mcp_servers.tangent.tool_timeout_sec=120", "features.shell_tool=false", "features.apps=false", "features.plugins=false", "web_search=\"disabled\""] {
        cmd.args(["-c", setting]);
    }
    let out = cmd.arg(prompt).current_dir(&dir).env("TANGENT_TOKEN", token).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(420), out).await.expect("the session ends").unwrap();
    println!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A real Codex session starts a team over `/mcp`, passes on a decision, and leaves the review to
/// the person. Two real workers do the work. Costs a few model calls, so only when asked for:
/// `cargo test --test agent_apps live_session -- --ignored --nocapture`
#[cfg(unix)]
#[ignore = "calls a real model"]
#[tokio::test]
async fn live_session_leads_a_team() {
    let t = Team::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = t.a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut workers: Vec<_> = [(0, "Engineering lead"), (1, "QA")]
        .map(|(i, role)| {
            tokio::process::Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
                .args(["--server", &server, "--team", &t.a.tng, "--publisher", &t.a.mia, "--role", role, "--harness", "codex"])
                .env("TANGENT_AGENT_TOKEN", t.bots[i].0.strip_prefix("Bearer ").unwrap())
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        })
        .into();
    let token = &t.a.tok[&t.a.mia];
    let ask = format!(
        "Put a team of my agents in Tangent on issue {}. The lead plans in under 80 words how changes made offline are queued and sent later. The QA agent writes three test cases that match the plan. How long unsent changes are kept is my decision, so the brief must tell the lead to ask me for it. Choose the lead and the QA agent yourself from those that are connected. You have my yes, start right away. If they ask me how long to keep changes, my answer is 37 days. Follow the task until it is ready for review and then show me the result. I have not decided whether I accept it.",
        t.number
    );
    let first = session(&server, token, &ask).await;
    println!("--- first answer\n{first}");
    let task = t.own("list_agent_work", json!({"include_finished":true})).await.unwrap()["tasks"].clone();
    let id = task[0]["id"].as_str().unwrap().to_owned();
    let full = t.own("get_agent_work", json!({"id":id})).await.unwrap();
    println!("--- task\n{full:#}");
    let second = if full["status"] == "review" { session(&server, token, &format!("I read what my agents did for {} and I accept it as it is. Record that in Tangent.", t.number)).await } else { String::new() };
    println!("--- second answer\n{second}");
    let end = t.own("get_agent_work", json!({"id":id})).await.unwrap();
    for worker in &mut workers {
        // Not a hard kill: the workers still delete the conversations they saved.
        if let Some(pid) = worker.id() {
            std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status().unwrap();
        }
        let _ = tokio::time::timeout(Duration::from_secs(60), worker.wait()).await;
    }
    serving.abort();
    assert_eq!(task.as_array().unwrap().len(), 1, "started once");
    assert_eq!(full["status"], "review", "it did not decide for the person");
    let asked = |m: &Value| m["kind"] == "answer" && m["from_kind"] == "person" && m["body"].as_str().unwrap().contains("37");
    assert!(full["feedback"].as_str().is_some_and(|f| f.contains("37")) || full["messages"].as_array().unwrap().iter().any(asked), "the decision reached the agents");
    assert!(full["document"].as_str().unwrap().contains("37"));
    assert_eq!(end["status"], "accepted");
}
