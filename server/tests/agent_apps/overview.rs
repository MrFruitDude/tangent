//! What reaches the person who started a task, what their teammates see, and what earlier rounds keep.
use super::mcp_people::tool;
use super::*;

/// The inbox entries about agents' work: whose, the reason and the text.
fn inbox(a: &App) -> Vec<(String, String, Value)> {
    tangent_server::agent_apps::work_tick(&a.store).unwrap();
    a.store
        .with_conn(|c| {
            let mut q = c.prepare("SELECT user_id,data FROM notifications WHERE kind='agent_work' ORDER BY rowid")?;
            let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .into_iter()
        .map(|(who, data)| {
            let data: Value = serde_json::from_str(&data).unwrap();
            (who, data["reason"].as_str().unwrap().to_owned(), data["text"].clone())
        })
        .collect()
}

#[tokio::test]
async fn questions_and_results_reach_the_inbox_once() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    let mia = p.a.mia.clone();
    p.act(&p.lead, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"split","assignment":"Test"})).await;
    p.act(&p.peer, json!({"action":"claim","lease_seconds":60})).await;
    assert_eq!(inbox(&p.a), [], "nothing needs the person yet");

    // A question as a message, and the lead's own question.
    let lease = p.a.store.with_conn(|c| c.query_row("SELECT lease FROM agent_work_presence WHERE lease IS NOT NULL", [], |r| r.get::<_, String>(0))).unwrap();
    assert!(!lease.is_empty());
    p.to(&p.lead, "messages", json!({"to":"publisher","kind":"question","body":"Which region?"})).await;
    p.to(&p.lead, "messages", json!({"to":"publisher","kind":"note","body":"All fine"})).await;
    p.to(&p.lead, "messages", json!({"to":"QA","kind":"question","body":"Between us"})).await;
    let asked = |text: &str| (mia.clone(), "question".to_owned(), json!(text));
    assert_eq!(inbox(&p.a), [asked("Which region?")]);
    let version = p.item(&p.lead).await["version"].clone();
    p.act(&p.lead, json!({"action":"ask","version":version,"question":"Ship today?"})).await;
    assert_eq!(inbox(&p.a), [asked("Which region?"), asked("Ship today?")], "each once");
    let item = p.item(&p.owner).await;
    let needs: Vec<_> = item["needs_you"].as_array().unwrap().iter().map(|n| n["question"].as_str().unwrap()).collect();
    assert_eq!(needs, ["Ship today?", "Which region?"]);

    // Answered before anybody looked: no news any more.
    let answered = p.act(&p.owner, json!({"action":"answer","version":item["version"],"feedback":"Yes"})).await;
    assert_eq!(answered.0, StatusCode::OK);
    let version = p.item(&p.lead).await["version"].clone();
    let again = p.act(&p.lead, json!({"action":"ask","version":version,"question":"Really?"})).await.1;
    p.act(&p.owner, json!({"action":"answer","version":again["version"],"feedback":"Yes"})).await;
    assert_eq!(inbox(&p.a).len(), 2);

    // The teammate's computer goes away.
    p.a.store.set_now(Some(start + 90_000));
    tangent_server::agent_apps::work_tick(&p.a.store).unwrap();
    assert_eq!(inbox(&p.a)[2], (mia.clone(), "agent_stalled".into(), Value::Null));
    p.act(&p.owner, json!({"action":"remove","worker":p.peer_id})).await;
    let done = json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"});
    p.act(&p.lead, done).await;
    assert_eq!(inbox(&p.a)[3], (mia, "review".into(), Value::Null));
    assert_eq!(inbox(&p.a).len(), 4);
}

#[tokio::test]
async fn the_inbox_tries_again_but_not_forever() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    p.act(&p.lead, json!({"action":"claim"})).await;
    let broken = |on: bool| {
        let sql = if on { "CREATE TRIGGER broken BEFORE INSERT ON notifications BEGIN SELECT RAISE(ABORT,'broken'); END" } else { "DROP TRIGGER broken" };
        p.a.store.with_conn(|c| c.execute_batch(sql)).unwrap()
    };
    let ask = async |text: &str| p.to(&p.lead, "messages", json!({"to":"publisher","kind":"question","body":text})).await;
    let texts = || inbox(&p.a).into_iter().map(|(_, _, text)| text).collect::<Vec<_>>();
    broken(true);
    ask("First?").await;
    assert_eq!(texts(), Vec::<Value>::new());
    broken(false);
    assert_eq!(texts(), ["First?"], "late, but there");
    broken(true);
    ask("Second?").await;
    texts();
    p.a.store.set_now(Some(start + 11 * 60_000));
    ask("Third?").await;
    texts();
    broken(false);
    assert_eq!(texts(), ["First?", "Third?"], "one that never works does not hold up the rest");
}

#[tokio::test]
async fn everyone_concerned_hears_about_a_paused_agent() {
    let c = Crew::new(4).await;
    let client = |i: usize| c.a.store.with_conn(|x| x.query_row("SELECT client_id FROM oauth_apps WHERE actor_user_id=?", [c.id(i)], |r| r.get::<_, String>(0))).unwrap();
    let pause = async |i: usize, on: bool| {
        let (s, v) = c.a.send(&c.a.owner, "PUT", &format!("/api/agents/{}", client(i)), Some(json!({"paused":on}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
    };
    let mia = c.a.mia.clone();
    let stopped = (mia.clone(), "agent_stalled".to_owned(), Value::Null);
    c.begin(1..3, None).await;
    assert_eq!(inbox(&c.a), []);
    let list = async |i: usize| tool(&c.a, &c.agents[i].0, "list_agent_work", json!({})).await.unwrap();
    assert_eq!(list(3).await["coming"], 1);
    pause(3, true).await;
    assert_eq!(list(3).await["coming"], 0, "a paused agent has nothing to come");
    assert_eq!(inbox(&c.a), [], "it was in the middle of nothing");

    // An admin pauses a teammate at work. The lead's wait ends, and the person hears it once.
    let (heard, _) = tokio::join!(c.to(0, "wait", json!({"seconds":20})), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        c.act(2, json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"})).await;
        pause(1, true).await;
    });
    assert_eq!(heard.1["reason"], "teammate_stalled", "{}", heard.1);
    assert_eq!(inbox(&c.a), [stopped.clone()]);
    assert_eq!(inbox(&c.a).len(), 1);
    let why = |v: &Value| v["needs_you"][0]["why"].as_str().unwrap().to_owned();
    assert!(why(&c.seen().await).contains("remove it"));

    // Without its lead a task cannot go on.
    pause(1, false).await;
    pause(0, true).await;
    assert_eq!(inbox(&c.a), [stopped.clone(), stopped]);
    assert!(why(&c.seen().await).contains("another lead"));
    // Offered to it again while it was paused, it hears that as soon as it may go on.
    let cursor = super::mcp_people::events(&c.a, &c.owner, Value::Null).await["cursor"].clone();
    c.own(json!({"action":"release","worker":c.id(0)})).await;
    pause(0, false).await;
    let told = super::mcp_people::events(&c.a, &c.agents[0].0, cursor).await;
    assert_eq!(told["events"].as_array().unwrap().last().unwrap()["data"]["reason"], "offered_again", "{told}");
}

#[tokio::test]
async fn a_pause_does_not_hide_that_an_agent_stopped() {
    let c = Crew::new(3).await;
    let client = |i: usize| c.a.store.with_conn(|x| x.query_row("SELECT client_id FROM oauth_apps WHERE actor_user_id=?", [c.id(i)], |r| r.get::<_, String>(0))).unwrap();
    let pause = async |on: bool| assert_eq!(c.a.send(&c.a.owner, "PUT", &format!("/api/agents/{}", client(1)), Some(json!({"paused":on}))).await.0, StatusCode::OK);
    let start = c.a.store.now_ms();
    let at = |seconds: i64| c.a.store.set_now(Some(start + seconds * 1000));
    let stops = || inbox(&c.a).iter().filter(|(_, reason, _)| reason == "agent_stalled").count();
    at(0);
    let leases = c.begin(1..2, Some(60)).await;
    let alive = async |i: usize| c.to(i, "presence", json!({"doing":"x","lease":leases[i]})).await.0;
    pause(true).await;
    assert_eq!(stops(), 1);
    pause(false).await;
    pause(true).await;
    assert_eq!(stops(), 2, "paused again is news again");
    // Paused for longer than its lease: that is not said twice.
    for later in [50, 100, 150] {
        at(later);
        assert_eq!(alive(0).await, StatusCode::OK);
        assert_eq!(stops(), 2);
    }
    // It may go on, and has the usual time to do so.
    pause(false).await;
    at(200);
    assert_eq!((alive(0).await, alive(1).await, stops()), (StatusCode::OK, StatusCode::OK, 2));
    pause(true).await;
    pause(false).await;
    assert_eq!(stops(), 2, "over before anybody was told");
    // This time its process is gone.
    at(245);
    assert_eq!(alive(0).await, StatusCode::OK);
    at(265);
    assert_eq!((stops(), stops()), (3, 3));
    assert_eq!(c.seen().await["team"][1]["state"], "stalled");
}

#[tokio::test]
async fn teammates_see_who_works_on_what_and_nothing_else() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"split","assignment":"hidden part"})).await;
    p.act(&p.peer, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"append","round":0,"text":"hidden document"})).await;
    p.to(&p.lead, "messages", json!({"kind":"note","body":"hidden message"})).await;
    p.to(&p.lead, "messages", json!({"to":"publisher","kind":"question","body":"hidden question"})).await;
    p.to(&p.lead, "presence", json!({"doing":"hidden step"})).await;
    p.act(&p.peer, json!({"action":"submit","round":0,"summary":"hidden summary","evidence":"hidden evidence"})).await;
    let pull = "https://github.com/example/shop/pull/3";
    p.act(&p.lead, json!({"action":"submit","round":0,"summary":"hidden summary","evidence":"hidden evidence","pull_request":pull})).await;

    let team = format!("{WORK}/team");
    let adam = p.a.send(&p.a.adam, "GET", &team, None).await.1;
    let task = &adam["tasks"][0];
    let mut fields: Vec<_> = task.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["agents", "issue", "pull_request", "started_at", "started_by", "status", "title"]);
    let mut of_agent: Vec<_> = task["agents"][0].as_object().unwrap().keys().map(String::as_str).collect();
    of_agent.sort();
    assert_eq!(of_agent, ["name", "role", "state"]);
    assert_eq!((&task["status"], &task["started_by"], &task["pull_request"]), (&json!("review"), &json!("Mia Member"), &json!(pull)));
    let adam_auth = format!("Bearer {}", p.a.tok[&p.a.adam]);
    let mcp = tool(&p.a, &adam_auth, "list_team_agent_work", json!({"issue":"TNG-1","agent":"qa"})).await.unwrap();
    for seen in [&adam, &mcp] {
        assert!(!seen.to_string().contains("hidden"), "{seen}");
        assert_eq!(seen["tasks"].as_array().unwrap().len(), 1);
    }
    assert_eq!(tool(&p.a, &p.owner, "list_team_agent_work", json!({})).await.unwrap()["tasks"][0]["yours"], true);

    // Only for people.
    assert_eq!(p.a.call(Some(&p.lead), "GET", &team, None).await.0, StatusCode::FORBIDDEN);
    assert!(tool(&p.a, &p.lead, "list_team_agent_work", json!({})).await.is_err());
    // The rest stays closed to a teammate.
    let task = p.path.rsplit('/').next().unwrap();
    assert!(tool(&p.a, &adam_auth, "get_agent_work", json!({"id":task})).await.is_err());
    assert_eq!(p.a.send(&p.a.adam, "GET", &format!("{}/rounds", p.path), None).await.0, StatusCode::NOT_FOUND);

    let version = p.item(&p.owner).await["version"].clone();
    p.act(&p.owner, json!({"action":"accept","version":version})).await;
    assert_eq!(p.a.send(&p.a.adam, "GET", &team, None).await.1["tasks"], json!([]));
    let used = format!("{team}?include_finished=true&agent={}", p.peer_id);
    assert_eq!(p.a.send(&p.a.adam, "GET", &used, None).await.1["tasks"][0]["status"], "accepted");
    assert_eq!(p.a.send(&p.a.adam, "GET", &format!("{team}?include_finished=true&agent=Nobody"), None).await.1["tasks"], json!([]));

    // And only where they see the issue.
    p.a.store.mutate(&p.a.owner, None, &[m("teams", &p.a.tng, "update", json!({"private":true}))]).unwrap();
    assert_eq!(p.a.send(&p.a.pia, "GET", &used, None).await.1["tasks"], json!([]));
    assert_eq!(p.a.send(&p.a.pia, "GET", &format!("{team}?issue=TNG-1"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(p.a.send(&p.a.adam, "GET", &used, None).await.1["tasks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_earlier_round_stays_readable() {
    let p = Pair::new().await;
    p.act(&p.lead, json!({"action":"claim"})).await;
    p.act(&p.lead, json!({"action":"split","assignment":"Test"})).await;
    p.act(&p.peer, json!({"action":"claim"})).await;
    p.to(&p.lead, "messages", json!({"to":"publisher","kind":"question","body":"Which region?"})).await;
    p.act(&p.lead, json!({"action":"append","round":0,"text":"First plan"})).await;
    p.act(&p.peer, json!({"action":"submit","round":0,"summary":"Two taps","evidence":"Log"})).await;
    let version = p.act(&p.lead, json!({"action":"submit","round":0,"summary":"One order","evidence":"Log"})).await.1["version"].clone();
    let next = p.act(&p.owner, json!({"action":"changes","version":version,"feedback":"Shorter"})).await.1;
    assert_eq!((&next["earlier_rounds"], &next["summary"]), (&json!(1), &Value::Null));

    let kept = p.a.call(Some(&p.owner), "GET", &format!("{}/rounds", p.path), None).await.1;
    let first = &kept[0];
    assert_eq!((&first["round"], &first["asked_for"], &first["document"]), (&json!(0), &json!("Shorter"), &json!("First plan")));
    assert_eq!((&first["agents"][0]["summary"], &first["agents"][1]["summary"], &first["agents"][1]["name"]), (&json!("One order"), &json!("Two taps"), &json!("QA")));
    assert_eq!(first["open_questions"][0]["body"], "Which region?", "what nobody answered");
    let id = p.path.rsplit('/').next().unwrap();
    let short = tool(&p.a, &p.owner, "get_agent_work", json!({"id":id})).await.unwrap();
    assert_eq!((&short["earlier_rounds"][0]["agents"], &short["earlier_rounds"][0]["document"]), (&first["agents"], &Value::Null));
    assert_eq!(tool(&p.a, &p.owner, "get_agent_work", json!({"id":id,"round":0})).await.unwrap()["document"], "First plan");
    assert!(tool(&p.a, &p.lead, "get_agent_work", json!({"id":id,"round":0})).await.is_err());

    // An answer later in the round does not replace what was asked for.
    p.act(&p.lead, json!({"action":"claim"})).await;
    let version = p.item(&p.lead).await["version"].clone();
    let asked = p.act(&p.lead, json!({"action":"ask","version":version,"question":"How short?"})).await.1;
    p.act(&p.owner, json!({"action":"answer","version":asked["version"],"feedback":"One page"})).await;
    let read = tool(&p.a, &p.lead, "get_agent_work", json!({"id":id})).await.unwrap();
    assert_eq!((&read["feedback"], &read["change_request"]), (&json!("One page"), &json!("Shorter")));
}

#[tokio::test]
async fn tasks_are_cards_on_the_board_of_agents() {
    let p = Pair::new().await;
    let start = p.a.store.now_ms();
    p.a.store.set_now(Some(start));
    let (mia, adam) = (p.a.mia.clone(), p.a.adam.clone());
    // For each viewer: the state, what the person has to do, and the words.
    let cards = async |user: &str| -> Vec<(String, Value, Value)> {
        let (status, v) = p.a.send(user, "GET", "/api/agent-board", None).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        v["columns"].as_array().unwrap().iter().flat_map(|c| c["cards"].as_array().unwrap().clone()).filter(|c| c["id"].as_str().unwrap().starts_with("task:")).map(|c| (c["state"].as_str().unwrap().to_owned(), c["need"]["reason"].clone(), c["line"].clone())).collect()
    };
    let card = |state: &str, need: Value, line: Value| (state.to_owned(), need, line);
    // On offer, and nobody has started: not working.
    assert_eq!(cards(&mia).await, [card("idle", Value::Null, Value::Null)]);
    p.act(&p.lead, json!({"action":"claim"})).await;
    assert_eq!(cards(&mia).await, [card("working", Value::Null, Value::Null)]);
    let version = p.item(&p.lead).await["version"].clone();
    p.act(&p.lead, json!({"action":"ask","version":version,"question":"Ship today?"})).await;
    assert_eq!(cards(&mia).await, [card("waiting", json!("question"), json!("Ship today?"))]);
    // A colleague sees that it waits, not what was asked.
    assert_eq!(cards(&adam).await, [card("waiting", json!("question"), Value::Null)]);
    let item = p.item(&p.owner).await;
    p.act(&p.owner, json!({"action":"answer","version":item["version"],"feedback":"Yes"})).await;
    assert_eq!(cards(&mia).await[0].0, "working");
    for step in [json!({"action":"alone","round":0,"reason":"One small fix"}), json!({"action":"submit","round":0,"summary":"One order after two taps","evidence":"Log"})] {
        let (status, body) = p.act(&p.lead, step).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(cards(&mia).await, [card("waiting", json!("review"), json!("One order after two taps"))]);
    let item = p.item(&p.owner).await;
    let done = p.act(&p.owner, json!({"action":"accept","version":item["version"]})).await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    assert_eq!(cards(&mia).await, [card("closed", Value::Null, json!("One order after two taps"))]);
    assert_eq!(cards(&adam).await, [card("closed", Value::Null, Value::Null)]);
}
