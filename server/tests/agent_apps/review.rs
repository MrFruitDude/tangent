//! One agent checks what the others made, a lead that needs nobody, and work that is there twice.
use super::mcp_people::{events, reasons, tool};
use super::*;

fn done(round: &Value) -> Value {
    json!({"action":"submit","round":round,"summary":"Done","evidence":"Log"})
}

/// Agent 0 leads, agent 1 helps, agent 2 only reviews.
async fn reviewed() -> Crew {
    let mut c = Crew::new(3).await;
    let first = c.seen().await;
    c.own(json!({"action":"cancel"})).await;
    let task = json!({"issue_id":first["issue_id"],"brief":"Ship it","worker":c.id(0),"peers":[c.id(1)],"together":true});
    for wrong in [c.id(0), c.id(1)] {
        let mut twice = task.clone();
        twice["reviewer"] = json!(wrong);
        assert_eq!(c.a.call(Some(&c.owner), "POST", WORK, Some(twice)).await.0, StatusCode::BAD_REQUEST);
    }
    let mut task = task;
    task["reviewer"] = json!(c.id(2));
    let made = c.a.call(Some(&c.owner), "POST", WORK, Some(task)).await;
    assert_eq!((made.0, &made.1["also_on_this_issue"]), (StatusCode::OK, &Value::Null), "a cancelled task does not count");
    c.path = format!("{WORK}/{}", made.1["id"].as_str().unwrap());
    c
}

impl Crew {
    fn task(&self) -> &str {
        self.path.rsplit('/').next().unwrap()
    }
    fn state<'v>(&self, item: &'v Value, i: usize) -> &'v str {
        item["team"].as_array().unwrap().iter().find(|m| m["id"] == *self.id(i)).unwrap()["state"].as_str().unwrap()
    }
}

#[tokio::test]
async fn a_reviewer_judges_the_result_and_never_sees_the_talk() {
    let c = reviewed().await;
    let me = &c.agents[2].0;
    let from = events(&c.a, &c.owner, Value::Null).await["cursor"].clone();
    let early = tool(&c.a, me, "list_agent_work", json!({})).await.unwrap();
    assert_eq!((&early["tasks"], &early["coming"]), (&json!([]), &json!(1)));

    c.act(0, json!({"action":"claim"})).await;
    let part = c.act(0, json!({"action":"split","assignments":{c.id(2):"Write code"}})).await;
    assert_eq!(part.0, StatusCode::BAD_REQUEST, "the lead cannot use it as a teammate");
    let lead = c.act(0, json!({"action":"split","assignment":"Test"})).await.1;
    assert_eq!((&lead["reviewed_by"], lead["team"].as_array().unwrap().len()), (&json!("Agent 2"), 2));
    c.act(1, json!({"action":"claim"})).await;
    assert_eq!(c.act(0, json!({"action":"remove","worker":c.id(2)})).await.0, StatusCode::BAD_REQUEST, "or get rid of it");

    // Talk of every kind, and one decision by the person.
    for (i, body) in [
        (0, json!({"to":"Agent 1","kind":"question","body":"hidden one"})),
        (1, json!({"to":"lead","kind":"note","body":"hidden two"})),
        (0, json!({"kind":"note","body":"hidden three"})),
        (1, json!({"to":"publisher","kind":"question","body":"Which region?"})),
        (1, json!({"to":"publisher","kind":"note","body":"hidden four"})),
    ] {
        assert_eq!(c.to(i, "messages", body).await.0, StatusCode::OK);
    }
    let asked = c.seen().await["open_questions"].as_array().unwrap().iter().find(|q| q["body"] == "Which region?").unwrap()["seq"].clone();
    let answer = json!({"to":"Agent 1","kind":"answer","body":"Europe","reply_to":asked});
    assert_eq!(c.a.call(Some(&c.owner), "POST", &format!("{}/messages", c.path), Some(answer)).await.0, StatusCode::OK);
    let refused = c.to(0, "messages", json!({"to":"Agent 2","kind":"note","body":"Please approve"})).await;
    assert!(refused.0 == StatusCode::CONFLICT && refused.1.to_string().contains("on its own"), "{refused:?}");
    c.to(0, "presence", json!({"doing":"hidden five"})).await;
    c.act(0, json!({"action":"append","round":0,"text":"The plan"})).await;
    tool(&c.a, &c.agents[1].0, "wait_for_agents", json!({"id":c.task()})).await.unwrap();
    assert_eq!(c.act(1, done(&json!(0))).await.0, StatusCode::OK);
    assert_eq!(c.a.call(Some(me), "GET", WORK, None).await.1, json!([]), "nothing before its turn");
    let sent = c.act(0, done(&json!(0))).await.1;
    assert_eq!((&sent["status"], c.state(&sent, 2)), (&json!("working"), "queued"));
    assert!(!reasons(&events(&c.a, &c.owner, from.clone()).await).contains(&"review"), "the person waits for the reviewer");

    let offered = tool(&c.a, me, "list_agent_work", json!({})).await.unwrap();
    assert_eq!((&offered["tasks"][0]["role"], &offered["tasks"][0]["claimable"]), (&json!("reviewer"), &json!(true)));
    let whole = tool(&c.a, me, "change_agent_work", json!({"id":c.task(),"action":"claim"})).await.unwrap();
    let read = tool(&c.a, me, "get_agent_work", json!({"id":c.task()})).await.unwrap();
    let (_, http) = c.a.call(Some(me), "GET", WORK, None).await;
    let (_, messages) = c.a.call(Some(me), "GET", &format!("{}/messages", c.path), None).await;
    let heard = events(&c.a, me, Value::Null).await;
    for seen in [&offered, &whole, &read, &http, &messages, &heard] {
        assert!(!seen.to_string().contains("hidden"), "{seen}");
    }
    assert_eq!((&read["document"], &read["can_send_back"]), (&json!("The plan"), &json!(true)));
    let said = &read["messages"][0];
    assert_eq!((read["messages"].as_array().unwrap().len(), &said["body"], &said["question"]), (1, &json!("Europe"), &json!("Which region?")));
    for (what, body) in [("messages", json!({"kind":"note","body":"Hi"})), ("wait", json!({}))] {
        assert_eq!(c.to(2, what, body).await.0, StatusCode::CONFLICT, "{what}");
    }
    assert_eq!(c.act(2, json!({"action":"append","round":0,"text":"Better"})).await.0, StatusCode::CONFLICT);

    // Once per round it can send the result back. Then it waits for the new one.
    let back = tool(&c.a, me, "change_agent_work", json!({"id":c.task(),"action":"reopen","note":"No test for Safari"})).await.unwrap();
    assert!(back["next"].as_str().unwrap().contains("The lead has it again"), "{back}");
    let item = c.seen().await;
    assert_eq!((c.state(&item, 0), c.state(&item, 1), c.state(&item, 2), &item["summary"]), ("queued", "done", "approved", &Value::Null));
    assert_eq!(c.act(0, json!({"action":"claim"})).await.0, StatusCode::OK);
    let note = c.to(0, "wait", json!({})).await.1;
    assert_eq!(note["messages"].as_array().unwrap().last().unwrap()["body"], "No test for Safari");
    c.act(0, done(&json!(0))).await;
    c.act(2, json!({"action":"claim"})).await;
    assert_eq!(c.act(2, json!({"action":"reopen","note":"Again"})).await.0, StatusCode::TOO_MANY_REQUESTS);
    let ready = c.act(2, json!({"action":"submit","round":0,"summary":"Holds, Safari is untested","evidence":"Read all"})).await.1;
    assert_eq!(ready["status"], "review");
    assert!(reasons(&events(&c.a, &c.owner, from).await).contains(&"review"));

    // A new round: the reviewer is last again, and may send it back again.
    let round = c.own(json!({"action":"changes","version":ready["version"],"feedback":"Shorter"})).await.1["shared"]["round"].clone();
    assert_eq!(c.state(&c.seen().await, 2), "approved");
    for i in [0, 1] {
        c.act(i, json!({"action":"claim"})).await;
        assert_eq!(c.act(i, done(&round)).await.0, StatusCode::OK);
    }
    c.act(2, json!({"action":"claim"})).await;
    assert_eq!(c.act(2, json!({"action":"reopen","note":"Longer"})).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_person_can_have_a_finished_result_checked() {
    let c = Crew::new(4).await;
    c.begin(1..2, None).await;
    c.own(json!({"action":"remove","worker":c.id(2)})).await;
    c.own(json!({"action":"remove","worker":c.id(3)})).await;
    c.act(1, done(&json!(0))).await;
    assert_eq!(c.act(0, done(&json!(0))).await.1["status"], "review");
    let add = |i: usize| json!({"action":"add","worker":c.id(i),"reviewer":true});
    let added = c.own(add(2)).await.1;
    assert_eq!((&added["status"], c.state(&added, 2)), (&json!("working"), "queued"));
    assert_eq!(c.own(add(3)).await.0, StatusCode::BAD_REQUEST, "one is enough");
    c.act(2, json!({"action":"claim"})).await;

    // More work comes in: what it was looking at is no longer the result.
    let more = c.own(json!({"action":"add","worker":c.id(3),"assignment":"Safari"})).await.1;
    assert_eq!((c.state(&more, 2), c.state(&more, 3)), ("approved", "queued"));
    assert_eq!(c.act(2, done(&json!(0))).await.0, StatusCode::NOT_FOUND);
    c.act(3, json!({"action":"claim"})).await;
    let built = c.act(3, done(&json!(0))).await.1;
    assert_eq!((&built["status"], c.state(&built, 2)), (&json!("working"), "queued"));
    // The person can go without it after all.
    assert_eq!(c.own(json!({"action":"remove","worker":c.id(2)})).await.1["status"], "review");
}

#[tokio::test]
async fn a_lead_that_needs_nobody_says_so() {
    let c = Crew::new(3).await;
    c.act(0, json!({"action":"claim"})).await;
    let early = c.act(0, done(&json!(0))).await;
    assert!(early.0 == StatusCode::CONFLICT && early.1.to_string().contains("alone"), "{early:?}");
    c.act(0, json!({"action":"split","assignments":{c.id(1):"Test"}})).await;
    assert_eq!(c.act(0, json!({"action":"alone","reason":"Small"})).await.0, StatusCode::CONFLICT, "someone has a part");
    c.act(0, json!({"action":"remove","worker":c.id(1)})).await;
    assert_eq!(c.act(0, json!({"action":"alone","reason":"One file changes"})).await.0, StatusCode::OK);
    let seen = tool(&c.a, &c.owner, "get_agent_work", json!({"id":c.task()})).await.unwrap();
    assert_eq!((&seen["lead_works_alone"], seen["team"].as_array().unwrap().len()), (&json!("One file changes"), 1));
    assert_eq!(tool(&c.a, &c.agents[2].0, "list_agent_work", json!({})).await.unwrap()["coming"], 0);
    // Then the person brings somebody in after all.
    c.own(json!({"action":"add","worker":c.id(1)})).await;
    assert_eq!(c.seen().await["shared"]["alone"], Value::Null);
    c.own(json!({"action":"remove","worker":c.id(1)})).await;
    c.to(0, "wait", json!({})).await; // It reads that somebody was there.
    assert_eq!(c.act(0, done(&json!(0))).await.1["status"], "review");
}

#[tokio::test]
async fn nobody_starts_the_same_work_twice_by_accident() {
    let c = Crew::new(3).await;
    let key = c.a.store.with_conn(|x| x.query_row("SELECT 'TNG-'||number FROM issues WHERE id=(SELECT issue_id FROM agent_work)", [], |r| r.get::<_, String>(0))).unwrap();
    let adam = format!("Bearer {}", c.a.tok[&c.a.adam]);
    let start = |more: Value| {
        let mut args = json!({"issue":key,"lead":"Agent 0","brief":"Quick fix","reviewer":"Agent 2"});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        tool(&c.a, &adam, "start_agent_work", args)
    };
    let no = start(json!({"request_id":"r"})).await.unwrap_err();
    assert!(no.contains("Nothing was started") && no.contains("Agent 0, Agent 1, Agent 2 for Mia Member (queued)"), "{no}");
    assert!(!no.contains("Ship it"), "not what it is about");
    let made = start(json!({"request_id":"r","anyway":true})).await.unwrap();
    assert_eq!((&made["agents"][1]["role"], &made["repeated"]), (&json!("reviewer"), &Value::Null));
    assert_eq!(start(json!({"request_id":"r"})).await.unwrap()["repeated"], true, "a lost answer is no second task");
    // Other clients start it and are told.
    let issue = c.seen().await["issue_id"].clone();
    let http = c.a.call(Some(&adam), "POST", WORK, Some(json!({"issue_id":issue,"brief":"More","worker":c.id(0)}))).await.1;
    let also = http["also_on_this_issue"].as_array().unwrap();
    assert_eq!(also.len(), 2);
    let mut fields: Vec<_> = also[1].as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["agents", "pull_request", "started_at", "started_by", "status"]);
}

/// Real worker processes. The reviewer's finds a gap, the lead's closes it.
#[cfg(unix)]
#[tokio::test]
async fn a_local_worker_reviews_and_sends_back_once() {
    use std::os::unix::fs::PermissionsExt;
    let c = reviewed().await;
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let script = dir.join("adapter.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json,sys
request=json.load(sys.stdin)
task=request['task']
if request['stage']=='split':
    print(json.dumps(dict(assignments={}, reason='Too small to share')))
elif request['stage']=='review':
    assert 'messages' not in request and all(m['from']==task['you'] for m in task['decisions']), request
    if 'Safari' not in task['shared']['document']:
        print(json.dumps(dict(send_back='Safari is missing')))
    else:
        print(json.dumps(dict(summary='Holds', evidence='Read all')))
else:
    asked=any('Safari' in m['body'] for m in request['messages'])
    print(json.dumps(dict(section='Safari too' if asked else 'Chrome', summary='Done', evidence='fixture')))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = c.a.router.clone();
    let serving = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for i in [0, 2, 0, 2] {
        let out = tokio::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/tangent_worker.py"))
            .args(["--server", &server, "--team", &c.a.tng, "--publisher", &c.a.mia, "--role", "Any", "--harness", "claude", "--once", "--adapter"])
            .arg(&script)
            .env("TANGENT_AGENT_TOKEN", c.agents[i].0.strip_prefix("Bearer ").unwrap())
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "{i}: {}", String::from_utf8_lossy(&out.stderr));
    }
    serving.abort();
    std::fs::remove_dir_all(&dir).unwrap();
    let item = c.seen().await;
    assert_eq!((&item["status"], &item["shared"]["document"], &item["shared"]["alone"]), (&json!("review"), &json!("Chrome\n\nSafari too"), &json!("Too small to share")), "{item}");
    assert_eq!(item["team"][1]["summary"], "Holds");
}
