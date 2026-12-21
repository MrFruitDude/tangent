//! VIEW-08: the owner of a saved view deletes it. Everyone who held it drops it, favorites of it
//! go, and nobody else can delete it.

use serde_json::{Value, json};
use tangent_server::store::{Mutation, Op};
use tangent_server::{Store, seed};

fn mutation(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{kind}"), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn one(store: &Store, actor: &str, entity: &str, id: &str, kind: &str, data: Value) -> Result<Vec<Op>, String> {
    store.mutate(actor, None, &[mutation(entity, id, kind, data)]).map_err(|e| e.message)
}

fn views_of(store: &Store, user: &str) -> Vec<String> {
    store.bootstrap_for(user).unwrap()["entities"]["views"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_owner_deletes_a_saved_view_and_every_replica_drops_it() {
    let store = Store::open_memory().unwrap();
    let owner = store.create_user("Owner", None, "#000").unwrap();
    let other = store.create_user("Other", None, "#111").unwrap();
    let (team, _) = seed::create_team(&store, &owner, "ENG", "Engineering", "#123").unwrap();
    let filters = json!({"match": "all", "conditions": [{"field": "priority", "op": "in", "values": [1]}]});
    one(&store, &owner, "views", "shared", "create", json!({"name": "Urgent", "team_id": team, "shared": true, "filters": filters})).unwrap();
    one(&store, &owner, "views", "mine", "create", json!({"name": "Scratch", "filters": filters})).unwrap();
    one(&store, &other, "favorites", "fav", "create", json!({"kind": "view", "target_id": "shared"})).unwrap();
    assert_eq!(views_of(&store, &other), vec!["shared"]);

    // Someone else cannot delete it.
    assert!(one(&store, &other, "views", "shared", "delete", json!({})).unwrap_err().contains("owner"));
    let since = store.ops_since(0, 100_000).unwrap().last().unwrap().seq;

    let ops = one(&store, &owner, "views", "shared", "delete", json!({})).unwrap();
    assert!(ops.iter().any(|o| o.entity == "views" && o.id == "shared" && o.kind == "delete"));
    assert!(ops.iter().any(|o| o.entity == "favorites" && o.id == "fav" && o.kind == "delete"), "favorites of it go too");
    // The other person's replica is told; their bootstrap no longer has it.
    let theirs = store.ops_for(since, 1000, &other).unwrap();
    assert!(theirs.iter().any(|o| o.entity == "views" && o.id == "shared" && o.kind == "delete"));
    assert!(views_of(&store, &other).is_empty());
    assert_eq!(views_of(&store, &owner), vec!["mine"]);

    // A private view: the owner deletes it too, and deleting again is harmless.
    one(&store, &owner, "views", "mine", "delete", json!({})).unwrap();
    assert!(views_of(&store, &owner).is_empty());
    assert!(one(&store, &owner, "views", "mine", "delete", json!({})).unwrap().is_empty());
}
