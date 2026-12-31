//! Shortcut source (IMP-18), through an API token: stories with their workflow states (by name,
//! falling back to the state's type), epics (projects), story types and labels (labels),
//! estimates, deadlines (due dates), owners, requesters, comments and blocking links.

use super::http::{Http, base, text};
use super::model::{self, Bundle, Comment, Issue, Person, Project, Relation};
use serde_json::{Map, Value as Json, json};

const API: &str = "https://api.app.shortcut.com/api/v3";

pub async fn fetch(store: &crate::Store, input: &Map<String, Json>) -> Result<Bundle, String> {
    let api = base(input, API);
    let Some(token) = text(input, "token") else { return Err("enter a Shortcut API token".into()) };
    let http = Http::new(store, vec![("shortcut-token".into(), token.to_string())]);
    let mut b = Bundle { source: "shortcut".into(), ..Default::default() };

    let members = http.get(&format!("{api}/members")).await?;
    for m in members.as_array().into_iter().flatten() {
        let p = &m["profile"];
        b.add_person(Person {
            role: None,
            inactive: false,
            id: m["id"].as_str().unwrap_or_default().to_string(),
            name: p["name"].as_str().unwrap_or("Someone").to_string(),
            email: p["email_address"].as_str().map(str::to_string),
            handle: p["mention_name"].as_str().map(str::to_string),
        });
    }
    // Workflow state id -> (name, type).
    let mut states = std::collections::HashMap::new();
    let workflows = http.get(&format!("{api}/workflows")).await?;
    for w in workflows.as_array().into_iter().flatten() {
        if b.team_name.is_none() {
            b.team_name = w["name"].as_str().map(str::to_string);
        }
        for s in w["states"].as_array().into_iter().flatten() {
            let ty = match s["type"].as_str() {
                Some("done") => "completed",
                Some("started") => "started",
                Some("backlog") => "backlog",
                _ => "unstarted",
            };
            states.insert(s["id"].as_i64().unwrap_or_default(), (s["name"].as_str().unwrap_or_default().to_string(), ty));
        }
    }
    let epics = http.get(&format!("{api}/epics")).await?;
    for e in epics.as_array().into_iter().flatten() {
        b.projects.push(Project {
            id: e["id"].as_i64().unwrap_or_default().to_string(),
            name: e["name"].as_str().unwrap_or("Epic").to_string(),
            description: e["description"].as_str().unwrap_or_default().to_string(),
            status: Some(match e["state"].as_str() {
                Some("done") => "completed".into(),
                Some("in progress") => "started".into(),
                _ => "planned".into(),
            }),
            target_date: e["deadline"].as_str().and_then(model::day),
            ..Default::default()
        });
    }
    let include_archived = input.get("include_archived").and_then(Json::as_bool).unwrap_or(true);
    let slim = http.post(&format!("{api}/stories/search"), &json!({ "archived": include_archived })).await?;
    let mut ids: Vec<i64> = slim.as_array().into_iter().flatten().filter_map(|s| s["id"].as_i64()).collect();
    ids.sort();
    for id in ids {
        let s = http.get(&format!("{api}/stories/{id}")).await?;
        let (state_name, state_type) = states.get(&s["workflow_state_id"].as_i64().unwrap_or_default()).cloned().unwrap_or(("".into(), "unstarted"));
        let mut labels: Vec<String> = s["labels"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().map(str::to_string)).collect();
        for l in s["labels"].as_array().into_iter().flatten() {
            if let (Some(n), Some(c)) = (l["name"].as_str(), l["color"].as_str()) {
                b.label_colors.insert(n.to_string(), c.to_string());
            }
        }
        if let Some(t) = s["story_type"].as_str() {
            let mut c = t.chars();
            labels.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
        }
        let comments = s["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["deleted"].as_bool() != Some(true))
            .map(|c| Comment {
                id: c["id"].as_i64().unwrap_or_default().to_string(),
                author: c["author_id"].as_str().map(str::to_string),
                body: c["text"].as_str().unwrap_or_default().to_string(),
                created_at: c["created_at"].as_str().and_then(model::ts),
                parent: c["parent_id"].as_i64().map(|p| p.to_string()),
            })
            .collect();
        for l in s["story_links"].as_array().into_iter().flatten() {
            // Each link appears on both stories; keep it once, from its subject.
            if l["subject_id"].as_i64() != Some(id) {
                continue;
            }
            let kind = match l["verb"].as_str() {
                Some("blocks") => "blocks",
                Some("duplicates") => "duplicate",
                _ => "related",
            };
            b.relations.push(Relation { from: id.to_string(), to: l["object_id"].as_i64().unwrap_or_default().to_string(), kind: kind.into() });
        }
        b.issues.push(Issue {
            id: id.to_string(),
            key: Some(format!("sc-{id}")),
            number: Some(id),
            title: s["name"].as_str().unwrap_or_default().to_string(),
            description: s["description"].as_str().unwrap_or_default().to_string(),
            state: Some(state_name).filter(|n| !n.is_empty()),
            state_type: state_type.into(),
            estimate: s["estimate"].as_f64(),
            due_date: s["deadline"].as_str().and_then(model::day),
            labels,
            assignee: s["owner_ids"].as_array().and_then(|o| o.first()).and_then(Json::as_str).map(str::to_string),
            creator: s["requested_by_id"].as_str().map(str::to_string),
            created_at: s["created_at"].as_str().and_then(model::ts),
            updated_at: s["updated_at"].as_str().and_then(model::ts),
            archived: s["archived"].as_bool() == Some(true),
            project: s["epic_id"].as_i64().map(|e| e.to_string()),
            comments,
            url: s["app_url"].as_str().map(str::to_string),
            ..Default::default()
        });
    }
    let me = http.get(&format!("{api}/member")).await.unwrap_or(Json::Null);
    let workspace = me["workspace2"]["url_slug"].as_str().unwrap_or("workspace");
    b.scope = format!("shortcut:{workspace}");
    Ok(b)
}
