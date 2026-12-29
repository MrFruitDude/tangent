//! What happens when an answer is lost, a computer sleeps, or somebody never shows up.
use super::mcp_people::{events, reasons, tool};
use super::*;

fn done(round: i64) -> Value {
    json!({"action":"submit","round":round,"summary":"Done","evidence":"Log"})
}

impl Pair {
    fn id(&self) -> &str {
        self.path.rsplit('/').next().unwrap()
    }
    /// Both have started, without a lease.
    async fn started(&self) {
        self.act(&self.lead, json!({"action":"claim"})).await;
        self.act(&self.lead, json!({"action":"split","assignment":"Test"})).await;
        assert_eq!(self.act(&self.peer, json!({"action":"claim"})).await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_second_round_reaches_everyone_in_turn() {
    let p = Pair::new().await;
    p.started().await;
    p.act(&p.peer, done(0)).await;
    let version = p.act(&p.lead, done(0)).await.1["version"].clone();
    let round = p.act(&p.owner, json!({"action":"changes","version":version,"feedback":"Shorter"})).await.1["shared"]["round"].clone();
    let early = p.act(&p.peer, json!({"action":"claim"})).await;
    assert!(early.0 == StatusCode::CONFLICT && early.1.to_string().contains("lead has to start"), "{early:?}");
    let mine = tool(&p.a, &p.peer, "list_agent_work", json!({})).await.unwrap();
    assert_eq!((&mine["tasks"][0]["claimable"], &mine["tasks"][0]["feedback"]), (&json!(false), &json!("Shorter")));

    // The teammate waits for its turn and is let in as soon as the lead starts.
    let (turn, _) = tokio::join!(tool(&p.a, &p.peer, "list_agent_work", json!({"seconds":20})), async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        p.act(&p.lead, json!({"action":"claim"})).await
    });
    assert_eq!(turn.unwrap()["tasks"][0]["claimable"], true);
    assert_eq!(p.act(&p.peer, json!({"action":"claim"})).await.0, StatusCode::OK);
    let round = round.as_i64().unwrap();
    p.act(&p.peer, done(round)).await;
    assert_eq!(p.act(&p.lead, done(round)).await.1["status"], "review");
}

#[tokio::test]
async fn a_lost_answer_costs_no_work() {
    let p = Pair::new().await;
    let claim = |id: &str| json!({"action":"claim","lease_seconds":60,"request_id":id});
    let first = p.act(&p.lead, claim("one")).await.1;
    let again = p.act(&p.lead, claim("one")).await;
    assert_eq!((again.0, &again.1["lease"], &again.1["version"]), (StatusCode::OK, &first["lease"], &first["version"]));
    assert_eq!(p.act(&p.lead, claim("two")).await.0, StatusCode::CONFLICT, "another process");
    let lease = first["lease"].clone();
    p.act(&p.lead, json!({"action":"split","assignment":"Test","lease":lease})).await;

    let with = |mut body: Value| {
        body["lease"] = lease.clone();
        body
    };
    let sent = p.act(&p.lead, with(done(0))).await.1;
    let again = p.act(&p.lead, with(done(0))).await;
    assert_eq!((again.0, &again.1["version"]), (StatusCode::OK, &sent["version"]), "saved once");
    let other = with(json!({"action":"submit","round":0,"summary":"Something else","evidence":"Log"}));
    assert_ne!(p.act(&p.lead, other).await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_agent_that_never_starts_is_noticed_and_can_be_left_out() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    let from = events(&p.a, &p.owner, Value::Null).await["cursor"].clone();
    let tick = |minutes: i64| {
        p.a.store.set_now(Some(start + minutes * 60_000));
        tangent_server::agent_apps::work_tick(&p.a.store).unwrap();
    };
    p.act(&p.lead, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"split","assignment":"Test"})).await;
    assert_eq!(p.act(&p.lead, done(0)).await.1["status"], "working");
    tick(4);
    assert_eq!(events(&p.a, &p.owner, from.clone()).await["events"], json!([]));
    tick(6);
    tick(7);
    let heard = events(&p.a, &p.owner, from.clone()).await;
    assert_eq!((reasons(&heard), &heard["events"][0]["data"]["from_name"]), (vec!["not_started"], &json!("QA")), "once: {heard}");
    let waited = tool(&p.a, &p.owner, "wait_for_agents", json!({"id":p.id(),"received":0})).await.unwrap();
    assert_eq!((&waited["reason"], &waited["needs_you"]), (&json!("not_started"), &json!([{"reason":"not_started","agent":"QA"}])));
    // The lead has submitted and can still go on without it.
    assert_eq!(p.act(&p.lead, json!({"action":"remove","worker":"QA"})).await.1["status"], "review");
    assert_eq!(events(&p.a, &p.owner, from).await["events"].as_array().unwrap().len(), 1, "only the review is news now");
}

#[tokio::test]
async fn a_connected_but_busy_agent_gets_more_time() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    p.act(&p.lead, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"split","assignment":"Test"})).await;
    for (minutes, late) in [(6, Value::Null), (31, json!(true))] {
        p.a.store.set_now(Some(start + minutes * 60_000));
        tool(&p.a, &p.peer, "list_agent_work", json!({})).await.unwrap();
        assert_eq!(p.item(&p.owner).await["team"][1]["late"], late, "{minutes}");
    }
    p.act(&p.peer, json!({"action":"claim"})).await;
    assert_eq!(p.item(&p.owner).await["team"][1]["late"], Value::Null);
}

#[tokio::test]
async fn the_answer_of_the_person_ends_the_wait_of_the_lead() {
    let p = Pair::new().await;
    p.started().await;
    let version = p.item(&p.lead).await["version"].clone();
    let asked = p.act(&p.lead, json!({"action":"ask","version":version,"question":"Which region?"})).await.1;
    let (heard, _) = tokio::join!(tool(&p.a, &p.lead, "wait_for_agents", json!({"id":p.id(),"seconds":20})), async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        tool(&p.a, &p.owner, "manage_agent_work", json!({"id":p.id(),"action":"answer","version":asked["version"],"answer":"Europe"})).await.unwrap()
    });
    let heard = heard.unwrap();
    let message = &heard["messages"][0];
    assert_eq!((&heard["reason"], &message["body"], &message["kind"], &message["via"]), (&json!("message"), &json!("Europe"), &json!("answer"), &json!("MCP")));
}

#[tokio::test]
async fn an_early_agent_is_told_to_stay() {
    let p = Pair::new().await;
    let look = |args: Value| tool(&p.a, &p.peer, "list_agent_work", args);
    let early = look(json!({})).await.unwrap();
    assert_eq!((&early["tasks"], &early["coming"]), (&json!([]), &json!(1)));
    assert!(!early.to_string().contains("duplicate"), "it learns nothing about the task yet");
    p.act(&p.lead, json!({"action":"claim"})).await;
    let (found, _) = tokio::join!(look(json!({"seconds":20})), async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        p.act(&p.lead, json!({"action":"split","assignment":"Test"})).await
    });
    let found = found.unwrap();
    assert_eq!((&found["tasks"][0]["assignment"], &found["tasks"][0]["claimable"], &found["coming"]), (&json!("Test"), &json!(true), &json!(0)));

    // Claiming gives the whole task. Models send null for what they leave out.
    let change = |args: Value| {
        let mut all = json!({"id":p.id()});
        all.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        async { tool(&p.a, &p.peer, "change_agent_work", all).await }
    };
    let task = change(json!({"action":"claim","assignments":null,"version":null})).await.unwrap();
    assert_eq!((&task["brief"], &task["team"][1]["assignment"]), (&json!("Stop duplicate orders"), &json!("Test")));
    let saved = change(json!({"action":"append","round":0,"text":"Two taps"})).await.unwrap();
    assert!(saved["saved"] == true && !saved.to_string().contains("Two taps"), "{saved}");
    let wrong = change(json!({"action":"submit","round":0,"summary":"Done","evidence":"Log","pull_request":"https://github.com/a/b/pull/1"})).await.unwrap_err();
    assert!(wrong.contains("Only the lead"), "{wrong}");
    let sent = change(done(0)).await.unwrap();
    assert_eq!(sent["waiting_for"], json!(["Coder"]));

    p.act(&p.owner, json!({"action":"cancel"})).await;
    for name in ["wait_for_agents", "get_agent_work"] {
        assert!(tool(&p.a, &p.peer, name, json!({"id":p.id()})).await.unwrap_err().contains("This task is over"));
    }
}

#[tokio::test]
async fn a_teammate_calls_a_lead_back_that_finished_first() {
    let p = Pair::new().await;
    let lease = p.act(&p.lead, json!({"action":"claim","lease_seconds":60})).await.1["lease"].clone();
    p.act(&p.lead, json!({"action":"split","assignment":"Test","lease":lease})).await;
    p.act(&p.peer, json!({"action":"claim"})).await;
    let back = || p.act(&p.peer, json!({"action":"reopen","note":"The key is missing"}));
    assert_eq!(back().await.0, StatusCode::CONFLICT, "the lead is still at work");
    let mut finish = done(0);
    finish["lease"] = lease;
    p.act(&p.lead, finish).await;
    for _ in 0..2 {
        let open = back().await;
        assert_eq!((open.0, &open.1["summary"], &open.1["team"][0]["state"]), (StatusCode::OK, &Value::Null, &json!("queued")), "{open:?}");
        assert_eq!(p.act(&p.lead, json!({"action":"claim"})).await.0, StatusCode::OK);
        let news = p.to(&p.lead, "wait", json!({})).await.1;
        assert_eq!(news["messages"][0]["body"], "The key is missing");
        p.act(&p.lead, done(0)).await;
    }
    assert_eq!(back().await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(p.act(&p.peer, done(0)).await.1["status"], "review");
}

/// Two real worker processes, a server that loses answers, and a person who asks for changes.
#[cfg(unix)]
#[tokio::test]
async fn real_workers_get_through_two_rounds_and_lost_answers() {
    use axum::{extract::Request as Incoming, middleware::Next, response::IntoResponse};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};
    let p = Pair::new().await;
    p.act(&p.owner, json!({"action":"cancel"})).await;
    // Every claim and every submit takes effect, but its first answer never arrives.
    let lost = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let seen = lost.clone();
    let flaky = axum::middleware::from_fn(move |req: Incoming, next: Next| {
        let seen = seen.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let who = parts.headers.get("authorization").map(|h| h.to_str().unwrap().to_owned());
            let drop = ["\"claim\"", "\"submit\"", "\"split\""].iter().any(|a| text.contains(a)) && seen.lock().unwrap().insert((who, text));
            let res = next.run(Incoming::from_parts(parts, Body::from(bytes))).await;
            if drop { StatusCode::SERVICE_UNAVAILABLE.into_response() } else { res }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = p.a.router.clone().layer(flaky);
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let adapter = dir.join("adapter");
    std::fs::write(
        &adapter,
        "#!/usr/bin/env python3\nimport json, sys\nc = json.load(sys.stdin)\nt = c['task']\nround = t['shared']['round']\n\
         print(json.dumps({'assignment': 'Test'} if c['stage'] == 'split' else {'section': f\"{t['you']} in {round}\", 'summary': 'Done', 'evidence': 'Log'}))\n",
    )
    .unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut workers: Vec<_> = [&p.lead, &p.peer]
        .map(|token| {
            tokio::process::Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
                .args(["--server", &server, "--team", &p.a.tng, "--publisher", &p.a.mia, "--role", "Agent", "--harness", "codex", "--adapter"])
                .arg(&adapter)
                .env("TANGENT_AGENT_TOKEN", token.strip_prefix("Bearer ").unwrap())
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        })
        .into();
    let task = json!({"issue_id":p.issue,"brief":"Stop duplicate orders","worker":p.lead_id,"peer":p.peer_id,"together":true});
    let path = format!("{WORK}/{}", p.a.send(&p.a.mia, "POST", WORK, Some(task)).await.1["id"].as_str().unwrap());
    let review = |round: i64| {
        let p = &p;
        async move {
            for _ in 0..300 {
                let item = p.item(&p.owner).await;
                if item["status"] == "review" && item["shared"]["round"] == round {
                    return item;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("no result: {:#}", p.item(&p.owner).await);
        }
    };
    let first = review(0).await;
    let changed = p.a.send(&p.a.mia, "POST", &path, Some(json!({"action":"changes","version":first["version"],"feedback":"Again"}))).await.1;
    let round = changed["shared"]["round"].as_i64().unwrap();
    let second = review(round).await;
    let document = second["shared"]["document"].as_str().unwrap();
    for id in [&p.lead_id, &p.peer_id] {
        for round in [0, round] {
            assert_eq!(document.matches(&format!("{id} in {round}")).count(), 1, "{document}");
        }
    }
    assert_eq!(lost.lock().unwrap().len(), 9, "each claim, split and submit was answered only the second time");
    for worker in &mut workers {
        worker.kill().await.unwrap();
    }
    serving.abort();
}
