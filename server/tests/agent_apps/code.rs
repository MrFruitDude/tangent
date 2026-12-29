//! Work on code: the same start for everyone, whose commit is whose, a pull request that contains
//! everyone's part, and checks that count only for the commit that was submitted.
use super::mcp_people::tool;
use super::*;

const SHOP: &str = "https://github.com/example/shop/pull/3";

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

fn done(more: Value) -> Value {
    let mut body = json!({"action":"submit","round":0,"summary":"Done","evidence":"Log"});
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    body
}

impl Crew {
    /// Agent 0 leads, agent 1 helps, and the result is a pull request.
    async fn on_code() -> Self {
        let mut c = Crew::new(3).await;
        let issue = c.seen().await["issue_id"].clone();
        c.own(json!({"action":"cancel"})).await;
        let task = json!({"issue_id":issue,"brief":"Ship it","worker":c.id(0),"peers":[c.id(1)],"reviewer":c.id(2),"together":true,"require_pr":true});
        for (repository, base, commit) in [
            ("example", "main", sha('a')),
            ("-x/shop", "main", sha('a')),
            ("example/shop;id", "main", sha('a')),
            ("example/shop", "--upload-pack=x", sha('a')),
            ("example/shop", "a..b", sha('a')),
            ("example/shop", "a b", sha('a')),
            ("example/shop", "main", "main".into()),
            ("example/shop", "main", "abc123".into()),
        ] {
            let mut wrong = task.clone();
            wrong["code"] = json!({"repository":repository,"base":base,"commit":commit});
            assert_eq!(c.a.call(Some(&c.owner), "POST", WORK, Some(wrong)).await.0, StatusCode::BAD_REQUEST, "{repository} {base} {commit}");
        }
        let mut task = task;
        task["code"] = json!({"repository":"example/shop","base":"release/2.0","commit":sha('A')});
        let made = c.a.call(Some(&c.owner), "POST", WORK, Some(task)).await;
        assert_eq!(made.0, StatusCode::OK, "{made:?}");
        c.path = format!("{WORK}/{}", made.1["id"].as_str().unwrap());
        c.begin(1..2, None).await;
        c
    }
    async fn part(&self, i: usize) -> Value {
        self.a.call(Some(&self.agents[i].0), "GET", WORK, None).await.1[0].clone()
    }
    /// What GitHub reported, as the webhooks keep it.
    fn github(&self, private: bool, data: Value) {
        self.a
            .store
            .with_conn(|c| {
                c.execute(
                    "INSERT OR REPLACE INTO github_pull_requests(key,host,repo,number,private,data,updated_at) VALUES('github.com/example/shop#3','github.com','example/shop',3,?,?,'2026-12-01T00:00:00.000Z')",
                    rusqlite::params![private, data.to_string()],
                )
            })
            .unwrap();
    }
    async fn checks(&self) -> Value {
        self.seen().await["pull_request_state"].clone()
    }
}

fn of<'v>(item: &'v Value, id: &str) -> &'v Value {
    item["team"].as_array().unwrap().iter().find(|m| m["id"] == *id).unwrap()
}

#[tokio::test]
async fn everyone_starts_from_one_commit_and_the_pull_request_comes_last() {
    let c = Crew::on_code().await;
    let id = c.path.rsplit('/').next().unwrap();
    let lead = c.part(0).await;
    assert_eq!((&lead["shared"]["code"]["commit"], &lead["shared"]["code"]["base"]), (&json!(sha('a')), &json!("release/2.0")));
    assert_eq!(of(&lead, c.id(0))["branch"], format!("tangent/{id}"));
    let theirs = of(&lead, c.id(1))["branch"].as_str().unwrap().to_owned();
    assert!(theirs.starts_with(&format!("tangent/{id}-")) && theirs.len() == 8 + 36 + 9, "{theirs}");
    let peer = c.part(1).await;
    assert_eq!(of(&peer, c.id(1))["branch"], theirs);
    assert_ne!(peer["shared"]["code"]["how"], lead["shared"]["code"]["how"]);
    let read = tool(&c.a, &c.agents[1].0, "get_agent_work", json!({"id":id})).await.unwrap();
    assert!(read["code"]["how"].as_str().unwrap().contains("your own branch"), "{read}");

    // Too early, in the wrong repository, without a real commit.
    let mine = done(json!({"pull_request":SHOP,"commit":sha('b')}));
    let early = c.act(0, mine.clone()).await;
    assert_eq!(early.0, StatusCode::CONFLICT);
    assert!(early.1["error"]["message"].as_str().unwrap().contains("have not finished"), "{early:?}");
    let elsewhere = done(json!({"pull_request":"https://github.com/example/shop-old/pull/3"}));
    assert_eq!(c.act(0, elsewhere).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(c.act(1, done(json!({"commit":"b123"}))).await.0, StatusCode::BAD_REQUEST);

    // The lead waits and hears when its teammate is done.
    let (heard, _) = tokio::join!(c.to(0, "wait", json!({"seconds":30})), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(c.act(1, done(json!({"commit":sha('c')}))).await.0, StatusCode::OK);
    });
    assert_eq!(heard.1["reason"], "nobody_to_answer");
    // Called back, its old commit counts no more.
    assert_eq!(of(&c.part(0).await, c.id(1))["commit"], sha('c'));
    c.act(0, json!({"action":"reopen","worker":c.id(1),"note":"Rebase"})).await;
    assert_eq!(of(&c.part(0).await, c.id(1))["commit"], Value::Null);
    c.act(1, json!({"action":"claim"})).await;
    c.act(1, done(json!({"commit":sha('d')}))).await;
    assert_eq!(c.act(0, mine.clone()).await.0, StatusCode::OK);
    assert_eq!(c.act(0, mine).await.0, StatusCode::OK, "asked again after a lost answer");
    assert_eq!(c.act(0, done(json!({"pull_request":SHOP,"commit":sha('e')}))).await.0, StatusCode::CONFLICT, "another commit is not the same answer");
    let other = done(json!({"pull_request":SHOP.replace("/3", "/4"),"commit":sha('b')}));
    assert_eq!(c.act(0, other).await.0, StatusCode::CONFLICT, "nor is another pull request");

    // The reviewer gets the commit to look at, and no branch to work on.
    let check = c.part(2).await;
    assert_eq!((&of(&check, c.id(0))["commit"], &of(&check, c.id(2))["branch"]), (&json!(sha('b')), &Value::Null));
    assert!(check["shared"]["code"]["how"].as_str().unwrap().contains("compare"));
    c.act(2, json!({"action":"claim"})).await;
    c.act(2, json!({"action":"reopen","note":"Tests are missing"})).await;
    assert_eq!(of(&c.seen().await, c.id(0))["commit"], Value::Null, "sent back");
    c.act(0, json!({"action":"claim"})).await;
    c.act(0, done(json!({"pull_request":SHOP,"commit":sha('f')}))).await;
    c.act(2, json!({"action":"claim"})).await;
    assert_eq!(c.act(2, done(json!({}))).await.1["status"], "review");

    // Changes start everyone over, from the same commit. The round keeps what was submitted.
    let version = c.seen().await["version"].clone();
    let item = c.own(json!({"action":"changes","version":version,"feedback":"Smaller"})).await.1;
    assert_eq!((&item["shared"]["code"]["commit"], &item["shared"]["commit"], &item["pull_request_state"]), (&json!(sha('a')), &Value::Null, &Value::Null));
    let kept = c.a.call(Some(&c.owner), "GET", &format!("{}/rounds", c.path), None).await.1;
    let commits: Vec<_> = kept[0]["agents"].as_array().unwrap().iter().map(|a| a["commit"].clone()).collect();
    assert_eq!(commits, [json!(sha('f')), json!(sha('d')), Value::Null]);
}

#[tokio::test]
async fn a_teammate_that_is_gone_does_not_hold_up_the_pull_request() {
    let c = Crew::on_code().await;
    let mine = done(json!({"pull_request":SHOP}));
    assert_eq!(c.act(0, mine.clone()).await.0, StatusCode::CONFLICT);
    // Both wait for each other: the lead hears it, and a word from it lets the teammate finish.
    let (peer, lead) = tokio::join!(c.to(1, "wait", json!({"seconds":20})), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let lead = c.to(0, "wait", json!({"seconds":20})).await.1;
        c.to(0, "messages", json!({"to":"Agent 1","kind":"note","body":"I am done, finish yours"})).await;
        lead
    });
    assert_eq!((&lead["reason"], &peer.1["reason"]), (&json!("teammate_waiting"), &json!("message")));
    // Its owner pauses it for good.
    let app: String = c.a.store.with_conn(|db| db.query_row("SELECT client_id FROM oauth_apps WHERE actor_user_id=?", [c.id(1)], |r| r.get(0))).unwrap();
    c.a.store.with_conn(|db| db.execute("DELETE FROM app_installs WHERE client_id=?", [&app])).unwrap();
    assert_eq!(c.act(0, mine).await.0, StatusCode::OK);
    // It named no commit, so green checks may be for something else.
    c.github(false, json!({"title":"T","state":"open","head_sha":sha('b'),"checks":{"state":"success","failing":[],"total":2,"sha":sha('b')}}));
    let seen = c.checks().await;
    assert_eq!((&seen["checks"]["state"], seen["note"].is_string()), (&json!("unknown"), true), "{seen}");
}

#[tokio::test]
async fn checks_count_only_for_the_submitted_commit_and_people_who_may_see_them() {
    let c = Crew::on_code().await;
    c.act(1, done(json!({}))).await;
    c.act(0, done(json!({"pull_request":SHOP,"commit":sha('b')}))).await;
    let state = |item: &Value| item["checks"]["state"].as_str().unwrap().to_owned();
    let nothing = c.checks().await;
    assert_eq!((state(&nothing).as_str(), &nothing["submitted"]), ("unknown", &json!(sha('b'))));

    let green = json!({"state":"success","failing":[],"total":2,"sha":sha('b')});
    let red = json!({"state":"failure","failing":["lint"],"total":2,"sha":sha('b')});
    let pr = |head: char, checks: &Value| json!({"title":"T","state":"open","draft":true,"base":"main","branch":"x","head_sha":sha(head),"checks":checks});
    c.github(false, pr('b', &green));
    let good = c.checks().await;
    assert_eq!((state(&good).as_str(), &good["draft"], &good["note"]), ("passed", &json!(true), &Value::Null));
    c.github(false, pr('b', &red));
    let bad = c.checks().await;
    assert_eq!((state(&bad).as_str(), &bad["checks"]["failing"]), ("failed", &json!(["lint"])));
    // Somebody pushed since, or the checks are from another commit.
    c.github(false, pr('c', &json!({"state":"success","failing":[],"total":1,"sha":sha('c')})));
    let moved = c.checks().await;
    assert_eq!((state(&moved).as_str(), moved["note"].is_string()), ("unknown", true));
    c.github(false, pr('b', &json!({"state":"success","failing":[],"total":2})));
    assert_eq!(state(&c.checks().await), "unknown", "kept from before the commit was noted");
    let mut fresh = pr('b', &Value::Null);
    fresh.as_object_mut().unwrap().remove("checks");
    c.github(false, fresh);
    assert_eq!(state(&c.checks().await), "none");
    let mut part = pr('b', &green);
    part["checks_incomplete"] = json!(true);
    c.github(false, part);
    assert_eq!(state(&c.checks().await), "unknown", "not every check could be read");

    // A private repository: only once GitHub confirmed that this person can read it.
    c.github(true, pr('b', &red));
    let hidden = c.checks().await;
    assert_eq!(state(&hidden), "unknown");
    assert!(!hidden.to_string().contains("lint") && hidden["head"].is_null(), "{hidden}");
    let now = "2126-01-01T00:00:00.000Z";
    c.a.store
        .with_conn(|db| {
            db.execute("INSERT INTO user_identities(id,provider,external_id,user_id,login,created_at) VALUES('i7','github','7',?,'mia-gh',?)", [&c.a.mia, &now.to_owned()])?;
            db.execute("INSERT INTO github_repo_access(host,repo,login,allowed,checked_at) VALUES('github.com','example/shop','mia-gh',1,?)", [now])
        })
        .unwrap();
    assert_eq!(state(&c.checks().await), "failed");
    let list = tool(&c.a, &c.owner, "list_agent_work", json!({})).await.unwrap();
    assert_eq!(list["tasks"][0]["checks"]["failing"], json!(["lint"]));

    // Neither the agents nor the rest of the team learn it from here.
    let team = c.a.send(&c.a.adam, "GET", &format!("{WORK}/team"), None).await.1;
    for seen in [c.part(0).await, c.part(2).await, team] {
        assert!(!seen.to_string().contains("lint") && !seen.to_string().contains("pull_request_state"), "{seen}");
    }
}

#[tokio::test]
async fn an_assistant_names_the_whole_start_or_none() {
    let p = Pair::new().await;
    p.act(&p.owner, json!({"action":"cancel"})).await;
    let mut task = json!({"issue":"TNG-1","lead":"Coder","brief":"Ship it","require_pr":true,"repository":"example/shop"});
    let missing = tool(&p.a, &p.owner, "start_agent_work", task.clone()).await.unwrap_err();
    assert!(missing.to_string().contains("together"), "{missing}");
    (task["base"], task["commit"], task["request_id"]) = (json!("main"), json!(sha('a')), json!("r1"));
    let made = tool(&p.a, &p.owner, "start_agent_work", task.clone()).await.unwrap();
    assert_eq!(tool(&p.a, &p.owner, "start_agent_work", task.clone()).await.unwrap()["repeated"], true);
    task["commit"] = json!(sha('b'));
    assert!(tool(&p.a, &p.owner, "start_agent_work", task).await.is_err(), "another start is another task");
    let read = tool(&p.a, &p.owner, "get_agent_work", json!({"id":made["id"]})).await.unwrap();
    assert_eq!((&read["code"]["repository"], &read["code"]["how"]), (&json!("example/shop"), &Value::Null));
}
