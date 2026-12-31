//! Asana source (IMP-17): an organisation's (workspace's) projects and their tasks, through a
//! personal access token. Tags become labels, projects become projects, comments (stories of
//! type `comment`), subtasks (sub-issues) and dependencies (blocking links) come over. Sections
//! named like a status (In progress, Done) set the status; completed tasks are done.

use super::http::{Http, base, text};
use super::model::{self, Bundle, Comment, Issue, Person, Project, Relation};
use serde_json::{Map, Value as Json};

const API: &str = "https://app.asana.com/api/1.0";
const TASK_FIELDS: &str = "name,notes,completed,completed_at,created_at,modified_at,due_on,assignee.name,assignee.email,created_by.name,created_by.email,tags.name,tags.color,memberships.section.name,memberships.project.gid,dependencies.gid,num_subtasks,parent.gid,permalink_url";

/// Every page of an Asana list (`next_page.offset`).
async fn all(http: &Http<'_>, url: &str) -> Result<Vec<Json>, String> {
    let mut out = vec![];
    let mut offset: Option<String> = None;
    loop {
        let sep = if url.contains('?') { '&' } else { '?' };
        let page_url = match &offset {
            Some(o) => format!("{url}{sep}limit=100&offset={o}"),
            None => format!("{url}{sep}limit=100"),
        };
        let page = http.get(&page_url).await?;
        out.extend(page["data"].as_array().cloned().unwrap_or_default());
        offset = page["next_page"]["offset"].as_str().map(str::to_string);
        if offset.is_none() || out.len() > 50_000 {
            return Ok(out);
        }
    }
}

pub async fn fetch(store: &crate::Store, input: &Map<String, Json>) -> Result<Bundle, String> {
    let api = base(input, API);
    let Some(token) = text(input, "token") else { return Err("enter an Asana personal access token".into()) };
    let http = Http::new(store, vec![("authorization".into(), format!("Bearer {token}"))]);
    let workspace = match text(input, "workspace") {
        Some(w) => w.to_string(),
        None => {
            let ws = http.get(&format!("{api}/workspaces")).await?;
            ws["data"][0]["gid"].as_str().ok_or("this Asana account has no workspace")?.to_string()
        }
    };
    let wanted: Vec<String> = input.get("projects").and_then(Json::as_array).map(|p| p.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let projects = all(&http, &format!("{api}/projects?workspace={workspace}&opt_fields=name,notes,archived,due_on,start_on")).await?;
    let mut b = Bundle { source: "asana".into(), scope: format!("asana:{workspace}"), ..Default::default() };
    let person = |b: &mut Bundle, u: &Json| -> Option<String> {
        let gid = u["gid"].as_str()?.to_string();
        b.add_person(Person { role: None, inactive: false, id: gid.clone(), name: u["name"].as_str().unwrap_or(&gid).to_string(), email: u["email"].as_str().map(str::to_string), handle: None });
        Some(gid)
    };
    let mut seen = std::collections::HashSet::new();
    for p in projects.iter().filter(|p| wanted.is_empty() || p["gid"].as_str().is_some_and(|g| wanted.iter().any(|w| w == g))) {
        let pid = p["gid"].as_str().unwrap_or_default().to_string();
        b.projects.push(Project {
            id: pid.clone(),
            name: p["name"].as_str().unwrap_or("Project").to_string(),
            description: p["notes"].as_str().unwrap_or_default().to_string(),
            status: Some(if p["archived"].as_bool() == Some(true) { "completed".into() } else { "started".into() }),
            start_date: p["start_on"].as_str().and_then(model::day),
            target_date: p["due_on"].as_str().and_then(model::day),
            ..Default::default()
        });
        let mut queue = all(&http, &format!("{api}/projects/{pid}/tasks?opt_fields={TASK_FIELDS}")).await?;
        while let Some(t) = queue.pop() {
            let gid = t["gid"].as_str().unwrap_or_default().to_string();
            if gid.is_empty() || !seen.insert(gid.clone()) {
                continue;
            }
            if t["num_subtasks"].as_i64().unwrap_or(0) > 0 {
                queue.extend(all(&http, &format!("{api}/tasks/{gid}/subtasks?opt_fields={TASK_FIELDS}")).await?);
            }
            let section = t["memberships"].as_array().into_iter().flatten().find_map(|m| m["section"]["name"].as_str().map(str::to_string));
            let state_type = if t["completed"].as_bool() == Some(true) {
                "completed".to_string()
            } else {
                match section.as_deref().map(model::state_type_from_name) {
                    Some("started") => "started".into(),
                    Some("backlog") => "backlog".into(),
                    _ => "unstarted".into(),
                }
            };
            let mut labels = vec![];
            for tag in t["tags"].as_array().into_iter().flatten() {
                if let Some(n) = tag["name"].as_str() {
                    labels.push(n.to_string());
                }
            }
            let assignee = person(&mut b, &t["assignee"]);
            let creator = person(&mut b, &t["created_by"]);
            let mut comments = vec![];
            for s in all(&http, &format!("{api}/tasks/{gid}/stories?opt_fields=type,text,created_at,created_by.name,created_by.email")).await? {
                if s["type"].as_str() != Some("comment") {
                    continue;
                }
                let author = person(&mut b, &s["created_by"]);
                comments.push(Comment { id: s["gid"].as_str().unwrap_or_default().to_string(), author, body: s["text"].as_str().unwrap_or_default().to_string(), created_at: s["created_at"].as_str().and_then(model::ts), parent: None });
            }
            for d in t["dependencies"].as_array().into_iter().flatten() {
                if let Some(dep) = d["gid"].as_str() {
                    // This task depends on `dep`: `dep` blocks it.
                    b.relations.push(Relation { from: dep.to_string(), to: gid.clone(), kind: "blocks".into() });
                }
            }
            let parent = t["parent"]["gid"].as_str().map(str::to_string);
            b.issues.push(Issue {
                id: gid,
                title: t["name"].as_str().unwrap_or_default().to_string(),
                description: t["notes"].as_str().unwrap_or_default().to_string(),
                state: section,
                state_type,
                due_date: t["due_on"].as_str().and_then(model::day),
                labels,
                assignee,
                creator,
                created_at: t["created_at"].as_str().and_then(model::ts),
                updated_at: t["modified_at"].as_str().and_then(model::ts),
                project: if parent.is_some() { None } else { Some(pid.clone()) },
                parent,
                comments,
                url: t["permalink_url"].as_str().map(str::to_string),
                ..Default::default()
            });
        }
    }
    // Sub-tasks stay in their parent's project.
    let project_of: std::collections::HashMap<String, Option<String>> = b.issues.iter().map(|i| (i.id.clone(), i.project.clone())).collect();
    for i in &mut b.issues {
        if i.project.is_none()
            && let Some(p) = i.parent.as_ref().and_then(|p| project_of.get(p)).cloned().flatten()
        {
            i.project = Some(p);
        }
    }
    b.issues.sort_by(|a, c| a.created_at.cmp(&c.created_at).then(a.id.cmp(&c.id)));
    if b.projects.len() == 1 {
        b.team_name = Some(b.projects[0].name.clone());
    }
    Ok(b)
}
