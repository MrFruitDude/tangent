//! Live co-editing (DOC-07), version history and rollback (DOC-08) and authorship (DOC-09) of
//! page bodies. See `server/src/doc_collab.rs`.

use serde_json::{Value, json};
use std::sync::Arc;
use tangent_server::doc_collab::{self, merge3};
use tangent_server::store::Mutation;
use tangent_server::{Store, auth, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

struct W {
    store: Arc<Store>,
    olga: String,
    mia: String,
    gus: String,
    doc: String,
}

fn world(body: &str) -> W {
    let store = Store::open_memory().unwrap();
    store.set_now(Some(1_800_000_000_000));
    let user = |name: &str, email: &str, role: &str| {
        let id = store.create_user(name, Some(email), "#111").unwrap();
        auth::set_role(&store, &id, role).unwrap();
        id
    };
    let olga = user("Olga Owner", "olga@example.com", "owner");
    let mia = user("Mia Member", "mia@example.com", "member");
    let gus = user("Gus Guest", "gus@example.com", "guest");
    seed::create_team(&store, &olga, "TNG", "Tangent", "#000").unwrap();
    let doc = uuid::Uuid::new_v4().to_string();
    store.mutate(&olga, Some("olga-mac"), &[m("documents", &doc, "create", json!({"title": "Spec", "body": body, "workspace": true}))]).unwrap();
    W { store: Arc::new(store), olga, mia, gus, doc }
}

impl W {
    /// A body write from `client` based on `base`; returns the stored (body, revision).
    fn write(&self, actor: &str, client: &str, body: &str, base: i64) -> Result<(String, i64), String> {
        self.store.mutate(actor, Some(client), &[m("documents", &self.doc, "update", json!({"body": body, "base_revision": base}))]).map_err(|e| e.message)?;
        Ok(self.state())
    }

    fn state(&self) -> (String, i64) {
        let b = self.store.bootstrap().unwrap();
        let d = b["entities"]["documents"].as_array().unwrap().iter().find(|r| r["id"] == self.doc.as_str()).unwrap().clone();
        (d["body"].as_str().unwrap().to_string(), d["revision"].as_i64().unwrap())
    }

    fn advance(&self, secs: i64) {
        let now = self.store.now_ms();
        self.store.set_now(Some(now + secs * 1000));
    }
}

#[test]
fn concurrent_edits_from_two_clients_merge_instead_of_overwriting() {
    let w = world("The quick fox.\n");
    assert_eq!(w.state(), ("The quick fox.\n".into(), 0));
    // Both start from revision 0 and type at the same time.
    assert_eq!(w.write(&w.mia, "mia-mac", "The quick brown fox.\n", 0).unwrap(), ("The quick brown fox.\n".into(), 1));
    assert_eq!(w.write(&w.olga, "olga-mac", "The quick fox jumps.\n", 0).unwrap(), ("The quick brown fox jumps.\n".into(), 2));
    // Mia keeps typing before her first write came back: her text builds on her own last write.
    assert_eq!(w.write(&w.mia, "mia-mac", "The very quick brown fox.\n", 0).unwrap(), ("The very quick brown fox jumps.\n".into(), 3));
    // Olga saw revision 2 (her answer) and adds more.
    assert_eq!(w.write(&w.olga, "olga-mac", "The quick brown fox jumps high.\n", 2).unwrap(), ("The very quick brown fox jumps high.\n".into(), 4));
    // Every co-editor's replica gets the merged row live.
    for viewer in [&w.mia, &w.olga] {
        let ops = w.store.ops_for(0, 10_000, viewer).unwrap();
        let last = ops.iter().rev().find(|o| o.entity == "documents" && o.id == w.doc).unwrap();
        assert_eq!(last.data.as_ref().unwrap()["body"], "The very quick brown fox jumps high.\n");
        assert_eq!(last.data.as_ref().unwrap()["revision"], 4);
        assert!(last.data.as_ref().unwrap().get("base_revision").is_none());
    }
    // A write naming a revision that does not exist is refused; one without a base replaces.
    assert!(w.write(&w.mia, "mia-mac", "x", 9).unwrap_err().contains("not a revision"));
    w.store.mutate(&w.olga, None, &[m("documents", &w.doc, "update", json!({"body": "Replaced."}))]).unwrap();
    assert_eq!(w.state(), ("Replaced.".into(), 5));
}

#[test]
fn an_edit_hidden_behind_a_pending_write_is_not_lost() {
    // Mia's first write lands before Olga's, but Mia's replica still shows her own pending text
    // when she types again (her base is still 0): Olga's words must survive.
    let w = world("one two three");
    w.write(&w.mia, "mia-mac", "one two three four", 0).unwrap();
    w.write(&w.olga, "olga-mac", "zero one two three", 0).unwrap();
    assert_eq!(w.state().0, "zero one two three four");
    let (body, rev) = w.write(&w.mia, "mia-mac", "one two three four five", 0).unwrap();
    assert_eq!((body.as_str(), rev), ("zero one two three four five", 3));
}

/// One co-editor as the apps behave: the editor's text, the server text it last took in, the
/// revision of that text, and writes waiting for their answer.
struct Client {
    user: String,
    id: &'static str,
    editor: String,
    baseline: String,
    base: i64,
    inflight: std::collections::VecDeque<(String, i64)>,
}

impl Client {
    /// Takes in a server row: the answer to this client's last pending write (`ack`), or a row
    /// that arrived over the socket.
    fn take_in(&mut self, body: &str, rev: i64, ack: bool) {
        if !ack && (rev <= self.base || !self.inflight.is_empty()) {
            return; // stale, or hidden behind this client's own pending write
        }
        self.editor = merge3(&self.baseline, body, &self.editor);
        self.baseline = body.to_string();
        self.base = rev;
    }
}

#[test]
fn interleaved_random_edits_from_two_clients_converge() {
    for seed in 1..=25u64 {
        let start = "Intro. Middle. End.";
        let w = world(start);
        let mut rng = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut next = |n: usize| {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((rng >> 33) as usize) % n.max(1)
        };
        let mk = |user: &str, id: &'static str| Client { user: user.into(), id, editor: start.into(), baseline: start.into(), base: 0, inflight: Default::default() };
        let mut clients = [mk(&w.mia, "a"), mk(&w.olga, "b")];
        let mut tokens = vec![];
        for step in 0..120 {
            let c = &mut clients[next(2)];
            match next(5) {
                0 | 1 => {
                    // Type a unique word at a character boundary outside other words.
                    let chars: Vec<char> = c.editor.chars().collect();
                    let spots: Vec<usize> = (0..=chars.len()).filter(|&i| i == 0 || i == chars.len() || chars[i - 1] == ' ' || chars[i] == ' ').collect();
                    let at = spots[next(spots.len())];
                    let token = format!("<{}{}>", c.id, step);
                    let mut s: String = chars[..at].iter().collect();
                    s += &token;
                    s.extend(&chars[at..]);
                    c.editor = s;
                    tokens.push(token);
                }
                2 => {
                    // Delete one '.' (never part of a typed word).
                    if let Some(i) = c.editor.char_indices().filter(|(_, ch)| *ch == '.').map(|(i, _)| i).nth(next(3)) {
                        c.editor.remove(i);
                    }
                }
                3 => {
                    if c.editor != c.baseline {
                        let sent = c.editor.clone();
                        let r = w.write(&c.user, c.id, &sent, c.base).unwrap();
                        c.inflight.push_back(r);
                        c.baseline = sent;
                    }
                }
                _ => {
                    if let Some((body, rev)) = c.inflight.pop_front() {
                        if c.inflight.is_empty() {
                            c.take_in(&body, rev, true);
                        }
                    } else {
                        let (body, rev) = w.state();
                        c.take_in(&body, rev, false);
                    }
                }
            }
        }
        // Everyone sends what is left and takes in the result until nothing changes.
        for _ in 0..6 {
            for c in clients.iter_mut() {
                while let Some((body, rev)) = c.inflight.pop_front() {
                    if c.inflight.is_empty() {
                        c.take_in(&body, rev, true);
                    }
                }
                if c.editor != c.baseline {
                    let sent = c.editor.clone();
                    let (body, rev) = w.write(&c.user, c.id, &sent, c.base).unwrap();
                    c.baseline = sent;
                    c.take_in(&body, rev, true);
                }
            }
            for c in clients.iter_mut() {
                let (body, rev) = w.state();
                c.take_in(&body, rev, false);
            }
        }
        let (body, _) = w.state();
        for c in &clients {
            assert_eq!(c.editor, body, "seed {seed}: client {} did not converge", c.id);
        }
        for t in &tokens {
            assert_eq!(body.matches(t.as_str()).count(), 1, "seed {seed}: {t} in {body:?}");
        }
    }
}

#[test]
fn revisions_record_who_wrote_them_and_roll_back() {
    let w = world("Draft one.");
    w.advance(60);
    w.write(&w.olga, "olga-mac", "Draft one. More.", 0).unwrap();
    w.advance(30);
    w.write(&w.olga, "olga-mac", "Draft one. More and more.", 1).unwrap();
    // An automation (a system user such as the server's own) and an agent (an installed app's actor).
    let bot = w.store.ensure_system_user("system-tangent", "Tangent", "#888").unwrap();
    w.advance(60);
    w.write(&bot, "server", "Draft one. More and more. [auto-linked]", 2).unwrap();
    let agent = w.store.ensure_system_user("app-writer", "Writer agent", "#888").unwrap();
    w.store.with_conn(|c| c.execute("UPDATE users SET role = 'member' WHERE id = ?1", [&agent])).unwrap();
    w.store
        .with_conn(|c| c.execute("INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, created_at, actor_user_id) VALUES ('writer', 'x', 'Writer agent', '[]', '2027-01-01', ?1)", [&agent]))
        .unwrap();
    // Installed for the workspace (actor=app).
    w.store
        .with_conn(|c| c.execute("INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at) VALUES ('writer', ?1, NULL, 'read write', '[]', '2027-01-01', '2027-01-01')", [&agent]))
        .unwrap();
    w.advance(60);
    w.write(&agent, "agent", "Summary: drafts.\n\nDraft one. More and more. [auto-linked]", 3).unwrap();
    w.advance(60);
    w.write(&w.mia, "mia-mac", "Summary: drafts.\n\nDraft one. More and more. [auto-linked] Mia's note.", 4).unwrap();

    let list = w.store.with_conn(|c| doc_collab::revisions(c, &w.doc, &w.mia)).unwrap();
    let summary: Vec<(i64, &str)> = list.iter().map(|r| (r.revision, r.actor_kind.as_str())).collect();
    // Newest first; Olga's two writes 30 s apart are one version.
    assert_eq!(summary, vec![(5, "person"), (4, "agent"), (3, "automation"), (2, "person"), (0, "person")]);
    assert!(list[0].current && !list[1].current);
    assert_eq!(list[3].first_revision, 1);
    assert_eq!(list[3].body, "Draft one. More and more.");
    // Guests do not see a workspace page, nor its history.
    assert!(w.store.with_conn(|c| doc_collab::revisions(c, &w.doc, &w.gus)).is_err());

    // Roll back to Olga's version: a new revision that names the one it restored.
    w.store.mutate(&w.mia, Some("mia-mac"), &[m("documents", &w.doc, "update", json!({"restore_revision": 2}))]).unwrap();
    assert_eq!(w.state(), ("Draft one. More and more.".into(), 6));
    let list = w.store.with_conn(|c| doc_collab::revisions(c, &w.doc, &w.olga)).unwrap();
    assert_eq!((list[0].revision, list[0].restored_from, list[0].actor_id.as_deref()), (6, Some(2), Some(w.mia.as_str())));
    // The page's followers and replicas see it like any edit.
    let ops = w.store.ops_for(0, 10_000, &w.olga).unwrap();
    let last = ops.iter().rev().find(|o| o.entity == "documents").unwrap();
    assert_eq!(last.data.as_ref().unwrap()["body"], "Draft one. More and more.");
    // Unknown revisions and a restore with a body are refused; a guest cannot roll back.
    let err = |actor: &str, data: Value| w.store.mutate(actor, None, &[m("documents", &w.doc, "update", data)]).unwrap_err().message;
    assert!(err(&w.olga, json!({"restore_revision": 42})).contains("no revision 42"));
    assert!(err(&w.olga, json!({"restore_revision": 1, "body": "x"})).contains("without a body"));
    let g = err(&w.gus, json!({"restore_revision": 1}));
    assert!(g.contains("does not exist") || g.contains("access"), "{g}");
    // A new page cannot carry revision commands.
    let e = w.store.mutate(&w.olga, None, &[m("documents", "new-page", "create", json!({"title": "N", "base_revision": 0}))]).unwrap_err().message;
    assert!(e.contains("no revisions"), "{e}");
}

#[test]
fn authorship_attributes_each_part_to_its_writer() {
    let w = world("Hello");
    w.write(&w.mia, "mia-mac", "Hello world", 0).unwrap();
    w.write(&w.olga, "olga-mac", "Hello big world!", 1).unwrap();
    let spans = w.store.with_conn(|c| doc_collab::authorship(c, &w.doc, &w.mia)).unwrap();
    let got: Vec<(usize, usize, String)> = spans.iter().map(|s| (s.start, s.length, s.actor_id.clone().unwrap())).collect();
    assert_eq!(
        got,
        vec![(0, 5, w.olga.clone()), (5, 1, w.mia.clone()), (6, 4, w.olga.clone()), (10, 5, w.mia.clone()), (15, 1, w.olga.clone())]
    );
    // Offsets are UTF-16, like the editors.
    w.write(&w.mia, "mia-mac", "👋 Hello big world!", 2).unwrap();
    let spans = w.store.with_conn(|c| doc_collab::authorship(c, &w.doc, &w.mia)).unwrap();
    assert_eq!((spans[0].start, spans[0].length, spans[0].actor_id.as_deref()), (0, 3, Some(w.mia.as_str())));
    assert_eq!(spans[1].start, 3);
    // A restore brings back the attribution of the version it restored.
    w.store.mutate(&w.mia, None, &[m("documents", &w.doc, "update", json!({"restore_revision": 1}))]).unwrap();
    let spans = w.store.with_conn(|c| doc_collab::authorship(c, &w.doc, &w.olga)).unwrap();
    let got: Vec<(usize, usize, String)> = spans.iter().map(|s| (s.start, s.length, s.actor_id.clone().unwrap())).collect();
    assert_eq!(got, vec![(0, 5, w.olga.clone()), (5, 6, w.mia.clone())]);
}

/// An installed app acting as itself (an agent) edits a page through the GraphQL API
/// (`documentUpdate`); its revision is listed as an agent's, and the HTTP history and
/// authorship endpoints answer only people who see the page.
#[tokio::test]
async fn an_agent_edits_a_page_through_the_api_and_history_lists_it_as_an_agent() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let w = world("Plan.");
    let olga_token = w.store.create_token(&w.olga, "native").unwrap();
    let gus_token = w.store.create_token(&w.gus, "native").unwrap();
    let (mailer, _) = tangent_server::auth::Mailer::capture();
    let config = tangent_server::auth::AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer);
    let router = tangent_server::router_full(w.store.clone(), tangent_server::compat::Config::new("http://tangent.test"), config);
    let call = |method: &str, path: &str, auth: &str, ct: &str, body: String| {
        let req = Request::builder().method(method).uri(path).header("content-type", ct).header("authorization", auth).body(Body::from(body)).unwrap();
        let router = router.clone();
        async move {
            let res = router.oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let (s, reg) = call("POST", "/api/oauth/apps", &format!("Bearer {olga_token}"), "application/json", json!({"name": "Writer agent", "redirectUris": ["http://localhost/cb"], "clientCredentials": true}).to_string()).await;
    assert_eq!(s, StatusCode::OK, "{reg}");
    let form = serde_urlencoded::to_string([("grant_type", "client_credentials"), ("client_id", reg["clientId"].as_str().unwrap()), ("client_secret", reg["clientSecret"].as_str().unwrap()), ("scope", "read,write")]).unwrap();
    let (s, tok) = call("POST", "/oauth/token", "", "application/x-www-form-urlencoded", form).await;
    assert_eq!(s, StatusCode::OK, "{tok}");
    let agent = format!("Bearer {}", tok["access_token"].as_str().unwrap());
    let q = json!({"query": "mutation($id: String!, $c: String!) { documentUpdate(id: $id, input: {content: $c}) { success document { id title content } } }", "variables": {"id": w.doc, "c": "Plan.\n\nSummary written by the agent."}});
    let (s, out) = call("POST", "/graphql", &agent, "application/json", q.to_string()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(out["data"]["documentUpdate"]["document"]["content"], "Plan.\n\nSummary written by the agent.", "{out}");
    let q = json!({"query": "query($id: String!) { document(id: $id) { title content } }", "variables": {"id": w.doc}});
    let (_, read) = call("POST", "/graphql", &agent, "application/json", q.to_string()).await;
    assert_eq!(read["data"]["document"]["title"], "Spec", "{read}");

    let (s, hist) = call("GET", &format!("/api/documents/{}/revisions", w.doc), &format!("Bearer {olga_token}"), "application/json", String::new()).await;
    assert_eq!(s, StatusCode::OK);
    let kinds: Vec<&str> = hist["revisions"].as_array().unwrap().iter().map(|r| r["actor_kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, vec!["agent", "person"], "{hist}");
    let (s, au) = call("GET", &format!("/api/documents/{}/authorship", w.doc), &format!("Bearer {olga_token}"), "application/json", String::new()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(au["spans"][1]["actor_kind"], "agent", "{au}");
    // A guest does not see the workspace page: no history, no authorship.
    let (s, _) = call("GET", &format!("/api/documents/{}/revisions", w.doc), &format!("Bearer {gus_token}"), "application/json", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call("GET", &format!("/api/documents/{}/authorship", w.doc), &format!("Bearer {gus_token}"), "application/json", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// `documentUpdate` (the GraphQL API) has no base revision: it merges against the
/// revision the caller last read, so a person's typing made after the agent read the page is
/// kept, never overwritten.
#[tokio::test]
async fn api_writes_merge_against_what_the_caller_last_read() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let w = world("Plan.\n");
    let agent_token = w.store.create_token(&w.mia, "native").unwrap();
    let (mailer, _) = tangent_server::auth::Mailer::capture();
    let config = tangent_server::auth::AuthConfig::new(Some("http://tangent.test".into()), "http://tangent.test", mailer);
    let router = tangent_server::router_full(w.store.clone(), tangent_server::compat::Config::new("http://tangent.test"), config);
    let gql = |q: Value| {
        let req = Request::builder().method("POST").uri("/graphql").header("content-type", "application/json").header("authorization", format!("Bearer {agent_token}")).body(Body::from(q.to_string())).unwrap();
        let router = router.clone();
        async move {
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&res.into_body().collect().await.unwrap().to_bytes()).unwrap()
        }
    };
    // The API caller reads the page…
    let read = gql(json!({"query": "query($id: String!) { document(id: $id) { content } }", "variables": {"id": w.doc}})).await;
    assert_eq!(read["data"]["document"]["content"], "Plan.\n");
    // …Olga types in the app meanwhile…
    w.write(&w.olga, "olga-mac", "Plan.\nOlga's line.\n", 0).unwrap();
    // …and the caller writes its edit of what it read: both survive.
    let q = json!({"query": "mutation($id: String!, $c: String!) { documentUpdate(id: $id, input: {content: $c}) { success document { content } } }", "variables": {"id": w.doc, "c": "Plan.\nAgent summary.\n"}});
    let out = gql(q.clone()).await;
    let merged = out["data"]["documentUpdate"]["document"]["content"].as_str().unwrap().to_string();
    assert!(merged.contains("Olga's line.") && merged.contains("Agent summary."), "{merged}");
    assert_eq!(w.state().0, merged);
    // The answer counted as a read: the next write builds on the merged text.
    let q2 = json!({"query": "mutation($id: String!, $c: String!) { documentUpdate(id: $id, input: {content: $c}) { success } }", "variables": {"id": w.doc, "c": format!("{merged}Done.\n")}});
    gql(q2).await;
    assert_eq!(w.state().0, format!("{merged}Done.\n"));
}

/// Old revisions are thinned by the tick: all kept for a day, then the last per writer per 10
/// minutes for 30 days, then per day; the first, the latest and restored ones always stay.
#[test]
fn old_revisions_are_thinned_but_the_latest_is_kept() {
    let w = world("v0");
    let start = w.store.now_ms();
    // Olga types every 30 seconds for 30 minutes: 60 revisions.
    for i in 1..=60 {
        w.advance(30);
        let (_, rev) = w.state();
        w.write(&w.olga, "olga-mac", &format!("v{i}"), rev).unwrap();
    }
    let count = |w: &W| -> i64 { w.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM document_revisions WHERE document_id = ?1", [&w.doc], |r| r.get(0))).unwrap() };
    assert_eq!(count(&w), 61);
    // Within the day: nothing goes.
    w.store.set_now(Some(start + 23 * 3_600_000));
    w.store.tick().unwrap();
    assert_eq!(count(&w), 61);
    // Two days on: one per 10 minutes (3 or 4 buckets) plus revision 0 and the latest.
    w.store.set_now(Some(start + 48 * 3_600_000));
    w.store.tick().unwrap();
    let kept: Vec<i64> = w.store.with_conn(|c| c.prepare("SELECT revision FROM document_revisions WHERE document_id = ?1 ORDER BY revision").unwrap().query_map([&w.doc], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    assert!(kept.len() <= 6 && kept.len() >= 4, "{kept:?}");
    assert_eq!(kept.first(), Some(&0));
    assert_eq!(kept.last(), Some(&60));
    assert_eq!(w.state(), ("v60".to_string(), 60));
    // A restore of a kept revision keeps the restored one; after 40 days, one per day.
    w.store.mutate(&w.olga, Some("olga-mac"), &[m("documents", &w.doc, "update", json!({"restore_revision": kept[1]}))]).unwrap();
    w.store.set_now(Some(start + 40 * 24 * 3_600_000));
    w.store.tick().unwrap();
    let kept2: Vec<i64> = w.store.with_conn(|c| c.prepare("SELECT revision FROM document_revisions WHERE document_id = ?1 ORDER BY revision").unwrap().query_map([&w.doc], |r| r.get(0)).unwrap().map(Result::unwrap).collect());
    // Day one's last revision (60), revision 0, the restored one and the latest (the restore).
    assert_eq!(kept2, vec![0, kept[1], 60, 61], "first, restored, one per day, latest");
    // A client whose base was thinned away still merges, against the closest earlier revision.
    let (body, _) = w.write(&w.mia, "mia-mac", &format!("v{}\nMia", kept[1] + 1), kept[1] + 1).unwrap();
    assert!(body.contains("Mia"), "{body}");
}
