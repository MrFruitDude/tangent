//! Linear source (IMP-19), through its public GraphQL API and an API key: one team, several
//! (`team: "PLT, WEB"`) or every team (`team: "all"`) per run, each with its issues (archived
//! included) and their history, comments, labels, estimates, due dates, sub-issues and blocking /
//! related / duplicate relations (kept between the teams of one run), cycles with their issues,
//! projects with their milestones, updates (and their comments) and discussion, the team's issue, form, project and document templates and custom
//! views; initiatives over those projects with their updates (and comments) and discussion;
//! documents of those projects, initiatives, issues, teams and of the workspace with their
//! nesting, earlier versions and comments; every label and label group, used or not; people
//! with their workspace role; and uploaded files referenced from descriptions, comments and
//! documents (copied into Tangent's storage). Archived projects, initiatives and documents come
//! too. What stays in Linear is counted by kind and reason (`coverage.rs`).

use super::http::{Http, base, text};
use super::coverage::leave;
use super::model::{self, Bundle, Comment, Cycle, FileRef, Initiative, Issue, Person, Project, ProjectUpdate, Relation, View};
use serde_json::{Map, Value as Json, json};

const API: &str = "https://api.linear.app";

pub(super) mod cycles;
mod display;
mod documents;
pub(super) mod hierarchy;
mod history;
mod labels;
mod pages;
pub(super) mod project_views;
pub(super) mod tabs;
mod templates;
pub mod workflow;

const DOCUMENT_HISTORY: &str = "query ImportDocumentHistory($id: String!) {
    documentContentHistory(id: $id) { history { id documentContentId contentDataSnapshotAt actorIds } }
}";

async fn gql(http: &Http<'_>, url: &str, query: &str, variables: Json) -> Result<Json, String> {
    let res = http.post(url, &json!({ "query": query, "variables": variables })).await?;
    if let Some(e) = res["errors"].as_array().and_then(|e| e.first()) {
        return Err(format!("Linear refused the request: {}", e["message"].as_str().unwrap_or("unknown error")));
    }
    Ok(res["data"].clone())
}

/// Copy every Linear upload referenced in `text` and point the text at the copies.
async fn copy_uploads(http: &Http<'_>, uploads: &str, text: &str, actor: &str, files: &mut Vec<FileRef>) -> String {
    let re = regex::Regex::new(&format!(r#"{}/[^\s)"'\]]+"#, regex::escape(uploads))).expect("regex");
    let mut out = text.to_string();
    let urls: Vec<String> = re.find_iter(text).map(|m| m.as_str().to_string()).collect();
    for url in urls {
        let name = url.rsplit('/').next().unwrap_or("file").to_string();
        if let Some(id) = http.copy_file(&url, &name, actor).await {
            out = out.replace(&url, &crate::files::url(&id));
            files.push(FileRef { name, url, file_id: Some(id) });
        }
    }
    out
}

/// Comments of a connection (`{nodes: [{id, body, createdAt, user, parent}]}`), uploads copied.
async fn comments_of(http: &Http<'_>, uploads: &str, conn: &Json, actor: &str, files: &mut Vec<FileRef>) -> Vec<Comment> {
    let mut out = vec![];
    for c in conn["nodes"].as_array().into_iter().flatten() {
        out.push(Comment {
            id: c["id"].as_str().unwrap_or_default().to_string(),
            author: c["user"]["id"].as_str().map(str::to_string),
            body: copy_uploads(http, uploads, c["body"].as_str().unwrap_or(""), actor, files).await,
            created_at: c["createdAt"].as_str().and_then(model::ts),
            parent: c["parent"]["id"].as_str().map(str::to_string),
        });
    }
    out
}

fn health(h: Option<&str>) -> Option<String> {
    h.map(|h| match h {
        "atRisk" => "at_risk".to_string(),
        "offTrack" => "off_track".to_string(),
        _ => "on_track".to_string(),
    })
}

/// Status reports of a project or initiative, uploads copied. Archiving an update is how Linear
/// removes one, so those stay behind, unless they were archived together with their host.
async fn updates_of(http: &Http<'_>, uploads: &str, conn: &Json, host_archived: Option<&str>, actor: &str, files: &mut Vec<FileRef>) -> Vec<ProjectUpdate> {
    let mut updates = vec![];
    for u in conn["nodes"].as_array().into_iter().flatten() {
        if let Some(at) = u["archivedAt"].as_str().and_then(model::ts)
            && host_archived.is_none_or(|host| at.as_str() < host)
        {
            continue;
        }
        updates.push(ProjectUpdate {
            id: u["id"].as_str().unwrap_or_default().to_string(),
            body: copy_uploads(http, uploads, u["body"].as_str().unwrap_or_default(), actor, files).await,
            health: health(u["health"].as_str()),
            author: u["user"]["id"].as_str().map(str::to_string),
            created_at: u["createdAt"].as_str().and_then(model::ts),
            comments: comments_of(http, uploads, &u["comments"], actor, files).await,
        });
    }
    updates
}

/// The full text and, when Linear has both, the one line under the name.
async fn overview(http: &Http<'_>, uploads: &str, row: &Json, actor: &str, files: &mut Vec<FileRef>) -> (String, Option<String>) {
    let line = row["description"].as_str().unwrap_or_default();
    let text = row["content"].as_str().filter(|t| !t.trim().is_empty());
    let summary = text.and(Some(line.trim())).filter(|l| !l.is_empty()).map(str::to_owned);
    (copy_uploads(http, uploads, text.unwrap_or(line), actor, files).await, summary)
}

/// Markdown for a stored page version (Linear keeps versions as a ProseMirror document).
pub fn prosemirror_markdown(doc: &Json) -> String {
    fn inline(n: &Json, out: &mut String) {
        match n["type"].as_str() {
            Some("text") => {
                let mut t = n["text"].as_str().unwrap_or("").to_string();
                for m in n["marks"].as_array().into_iter().flatten() {
                    t = match m["type"].as_str() {
                        Some("bold" | "strong") => format!("**{t}**"),
                        Some("italic" | "em") => format!("*{t}*"),
                        Some("code") => format!("`{t}`"),
                        Some("link") => format!("[{t}]({})", m["attrs"]["href"].as_str().unwrap_or("")),
                        _ => t,
                    };
                }
                out.push_str(&t);
            }
            Some("hardBreak") => out.push('\n'),
            _ => {
                for c in n["content"].as_array().into_iter().flatten() {
                    inline(c, out);
                }
            }
        }
    }
    fn block(n: &Json, prefix: &str, out: &mut Vec<String>) {
        let mut text = String::new();
        match n["type"].as_str() {
            Some("doc") => {
                for c in n["content"].as_array().into_iter().flatten() {
                    block(c, prefix, out);
                }
                return;
            }
            Some("heading") => {
                inline(n, &mut text);
                let level = n["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6) as usize;
                out.push(format!("{prefix}{} {text}", "#".repeat(level)));
            }
            Some("bulletList" | "orderedList") => {
                let ordered = n["type"] == "orderedList";
                for (i, item) in n["content"].as_array().into_iter().flatten().enumerate() {
                    let mut parts = vec![];
                    for c in item["content"].as_array().into_iter().flatten() {
                        block(c, "", &mut parts);
                    }
                    let mark = if ordered { format!("{}. ", i + 1) } else { "- ".to_string() };
                    out.push(format!("{prefix}{mark}{}", parts.join("\n  ")));
                }
            }
            Some("blockquote") => {
                let mut parts = vec![];
                for c in n["content"].as_array().into_iter().flatten() {
                    block(c, "", &mut parts);
                }
                out.push(parts.iter().map(|p| format!("{prefix}> {p}")).collect::<Vec<_>>().join("\n>\n"));
            }
            Some("codeBlock") => {
                inline(n, &mut text);
                out.push(format!("{prefix}```\n{text}\n```"));
            }
            Some("horizontalRule") => out.push(format!("{prefix}---")),
            _ => {
                inline(n, &mut text);
                out.push(format!("{prefix}{text}"));
            }
        }
    }
    let mut out = vec![];
    block(doc, "", &mut out);
    out.join("\n\n")
}

/// One team's issues, cycles, projects and shared views.
async fn fetch_team(http: &Http<'_>, url: &str, uploads: &str, api: &str, team: &Json, actor: &str, workspace_labels: &[model::Label], names: &mut super::linear_views::Names) -> Result<Bundle, String> {
    let team_id = team["id"].as_str().unwrap_or_default().to_string();
    let mut b = Bundle {
        source: "linear".into(),
        scope: format!("linear:{api}/{team_id}"),
        team_name: team["name"].as_str().map(str::to_string),
        team_key: team["key"].as_str().map(str::to_string),
        ..Default::default()
    };
    workflow::load(http, url, team, &mut b, names).await?;
    let groups = labels::team(http, url, &team_id, workspace_labels, &mut b, names).await?;
    for n in pages::ISSUES.fetch(http, url, Some(&team_id)).await? {
        let id = n["id"].as_str().unwrap_or_default().to_string();
        let mut files = vec![];
        let description = copy_uploads(http, uploads, n["description"].as_str().unwrap_or(""), actor, &mut files).await;
        let comments = comments_of(http, uploads, &n["comments"], actor, &mut files).await;
        for a in n["attachments"]["nodes"].as_array().into_iter().flatten() {
            if let Some(u) = a["url"].as_str() {
                files.push(FileRef { name: a["title"].as_str().unwrap_or(u).to_string(), url: u.to_string(), file_id: None });
            }
        }
        for r in n["relations"]["nodes"].as_array().into_iter().flatten() {
            let kind = match r["type"].as_str() {
                Some("blocks") => "blocks",
                Some("duplicate") => "duplicate",
                _ => "related",
            };
            if let Some(other) = r["relatedIssue"]["id"].as_str() {
                b.relations.push(Relation { from: id.clone(), to: other.to_string(), kind: kind.into() });
            }
        }
        let mut labels = vec![];
        for l in n["labels"]["nodes"].as_array().into_iter().flatten() {
            if let Some(name) = l["name"].as_str() {
                if let Some(id) = l["id"].as_str() {
                    names.labels.insert(id.into(), name.into());
                }
                labels.push(name.to_string());
                if let Some(c) = l["color"].as_str() {
                    b.label_colors.insert(name.to_string(), c.to_string());
                }
            }
        }
        let events = &n["history"]["nodes"];
        let history = history::read(events)?;
        let cycle_added_at = n["cycle"]["id"].as_str().and_then(|id| {
            events.as_array()?.iter()
                .filter(|h| h["toCycleId"] == id)
                .filter_map(|h| h["createdAt"].as_str().and_then(model::ts))
                .max()
        });
        if let (Some(id), Some(name)) = (n["state"]["id"].as_str(), n["state"]["name"].as_str()) {
            names.states.entry(id.into()).or_insert_with(|| name.into());
        }
        let state_type = match n["state"]["type"].as_str() {
            Some(t @ ("backlog" | "unstarted" | "started" | "completed" | "canceled")) => t.to_string(),
            Some("triage") => "triage".into(),
            Some("duplicate") => "canceled".into(),
            _ => "unstarted".into(),
        };
        b.issues.push(Issue {
            id,
            key: n["identifier"].as_str().map(str::to_string),
            number: n["number"].as_f64().map(|v| v as i64),
            title: n["title"].as_str().unwrap_or_default().to_string(),
            description,
            state: if n["state"]["type"] == "duplicate" { Some(crate::store::workflow::DUPLICATE_STATE.into()) }
                else { n["state"]["name"].as_str().map(str::to_string) },
            state_type,
            priority: n["priority"].as_f64().unwrap_or(0.0) as i64,
            estimate: n["estimate"].as_f64(),
            due_date: n["dueDate"].as_str().and_then(model::day),
            labels,
            assignee: n["assignee"]["id"].as_str().map(str::to_string),
            creator: n["creator"]["id"].as_str().map(str::to_string),
            created_at: n["createdAt"].as_str().and_then(model::ts),
            updated_at: n["updatedAt"].as_str().and_then(model::ts),
            archived: n["archivedAt"].is_string(),
            parent: n["parent"]["id"].as_str().map(str::to_string),
            project: n["project"]["id"].as_str().map(str::to_string),
            cycle_added_at,
            cycle: n["cycle"]["id"].as_str().map(str::to_string),
            milestone: n["projectMilestone"]["id"].as_str().map(str::to_string),
            comments,
            files,
            url: n["url"].as_str().map(str::to_string),
            history,
        });
    }

    let mut seen_cycles = std::collections::HashSet::new();
    for c in pages::CYCLES.fetch(http, url, Some(&team_id)).await? {
        if seen_cycles.insert(c["id"].as_str().unwrap_or_default().to_owned()) {
            cycles::read(&c, &mut b)?;
        }
    }
    b.cycles.sort_by(|a, c| a.starts_at.cmp(&c.starts_at));
    for p in pages::PROJECTS.fetch(http, url, Some(&team_id)).await? {
        let status = p["status"]["type"].as_str().or_else(|| p["state"].as_str()).map(|s| s.to_lowercase()).filter(|s| crate::schema::PROJECT_STATUSES.contains(&s.as_str()));
        let mut files = vec![];
        let archived_at = p["archivedAt"].as_str().and_then(model::ts);
        if p["trashed"] == true {
            b.binned_projects.push(p["id"].as_str().unwrap_or_default().into());
        }
        let updates = updates_of(http, uploads, &p["projectUpdates"], archived_at.as_deref(), actor, &mut files).await;
        let (description, summary) = overview(http, uploads, &p, actor, &mut files).await;
        b.projects.push(Project {
            id: p["id"].as_str().unwrap_or_default().to_string(),
            name: p["name"].as_str().unwrap_or("Project").to_string(),
            description,
            summary,
            archived_at,
            status,
            lead: p["lead"]["id"].as_str().map(str::to_owned),
            priority: p["priority"].as_u64().filter(|n| *n <= 4).map(|n| n as u8),
            start_date: p["startDate"].as_str().and_then(model::day),
            target_date: p["targetDate"].as_str().and_then(model::day),
            milestones: p["projectMilestones"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| model::Milestone {
                    id: m["id"].as_str().unwrap_or_default().to_string(),
                    name: m["name"].as_str().unwrap_or("Milestone").to_string(),
                    description: m["description"].as_str().map(str::to_string),
                    target_date: m["targetDate"].as_str().and_then(model::day),
                })
                .collect(),
            updates,
            comments: comments_of(http, uploads, &p["comments"], actor, &mut files).await,
        });
    }
    templates::fetch(http, url, uploads, actor, &team_id, &mut b, names, groups).await?;
    Ok(b)
}

fn client<'a>(store: &'a crate::Store, input: &Map<String, Json>) -> Result<Http<'a>, String> {
    let Some(key) = text(input, "token") else { return Err("enter a Linear API key from the source workspace's API settings".into()) };
    // Personal API keys go as they are; OAuth tokens need Bearer.
    let auth = if key.starts_with("lin_oauth") { format!("Bearer {key}") } else { key.to_string() };
    Ok(Http::new(store, vec![("authorization".into(), auth)]))
}

/// Validate discovery and import lists before using team identifiers.
async fn teams(http: &Http<'_>, url: &str) -> Result<Vec<Json>, String> {
    let mut ids = std::collections::HashSet::new();
    let mut keys = std::collections::HashSet::new();
    let mut out = Vec::new();
    for team in pages::TEAMS.fetch(http, url, None).await? {
        let field = |key: &str| team[key].as_str().map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| format!("Linear omitted a team {key}"));
        let (id, name, key) = (field("id")?, field("name")?, field("key")?);
        if !ids.insert(id.to_owned()) || !keys.insert(key.to_uppercase()) {
            return Err("Linear returned duplicate teams. Reload the team list.".into());
        }
        if !matches!(team["visibility"].as_str(), Some("public" | "private" | "restricted")) {
            return Err(format!("Cannot verify visibility for {key}. Reload the Linear team list."));
        }
        // Keep the selected settings on the internal row. Discovery below exposes only
        // the picker fields, independent of which settings the importer needs.
        let identity = [("id", id.to_owned()), ("key", key.to_owned()), ("name", name.to_owned())];
        let mut item = team;
        for (field, value) in identity {
            item[field] = Json::String(value);
        }
        out.push(item);
    }
    Ok(out)
}

pub(super) async fn discover(store: &crate::Store, input: &Map<String, Json>) -> Result<Json, String> {
    let http = client(store, input)?;
    let list = teams(&http, &format!("{}/graphql", base(input, API))).await?;
    Ok(json!({"teams": list.iter().map(|t| json!({"name":t["name"],"key":t["key"],"id":t["id"],"visibility":t["visibility"]})).collect::<Vec<_>>()}))
}

pub async fn fetch(store: &crate::Store, input: &Map<String, Json>, actor: &str) -> Result<Bundle, String> {
    let api = base(input, API);
    let url = format!("{api}/graphql");
    // Where the source keeps uploaded files (tests point it at a recorded server).
    let uploads = text(input, "uploads_url").unwrap_or("https://uploads.linear.app").trim_end_matches('/').to_string();
    let http = client(store, input)?;

    // The public history API exposes metadata only. Optional saved bodies
    // are keyed by history entry ID, never by a mutable title or date.
    let archive = match input.get("revision_bodies") {
        None => Map::new(),
        Some(raw) => {
            let bodies: Map<String, Json> = serde_json::from_str(raw.as_str().unwrap_or("")).map_err(|_| "Choose a JSON object keyed by revision ID.")?;
            if bodies.iter().any(|(id, v)| id.trim().is_empty() || !(v.is_string() || (v["type"] == "doc" && v["content"].is_array()))) {
                return Err("Each revision ID needs Markdown text or a ProseMirror document.".into());
            }
            bodies
        }
    };
    let teams = teams(&http, &url).await?;
    // Which teams: one key, several ("PLT, WEB"), or "all".
    let wanted: Vec<String> = text(input, "team").map(|t| t.split([',', ' ']).map(|k| k.trim().to_uppercase()).filter(|k| !k.is_empty()).collect()).unwrap_or_default();
    // The picker pins stable IDs. An "all" selection must still be the same set
    // when we start fetching. Never expand it to teams the admin did not see.
    let all = wanted.iter().any(|k| k == "ALL");
    let chosen: Vec<Json> = if let Some(selection) = input.get("team_ids") {
        let ids = selection.as_array().filter(|ids| !ids.is_empty()).ok_or("Select at least one Linear team.")?;
        let mut seen = std::collections::HashSet::new();
        let by_id: std::collections::HashMap<_, _> = teams.iter().map(|t| (t["id"].as_str().unwrap(), t)).collect();
        let mut selected = Vec::with_capacity(ids.len());
        for value in ids {
            let id = value.as_str().filter(|id| seen.insert(*id)).ok_or("Select distinct Linear teams.")?;
            let team = by_id.get(id).ok_or("A selected team is no longer available. Reload teams and try again.")?;
            selected.push((**team).clone());
        }
        if all && selected.len() != teams.len() {
            return Err("The source teams changed. Reload teams and confirm your selection.".into());
        }
        selected
    } else if all {
        teams.clone()
    } else if wanted.is_empty() {
        if teams.len() == 1 {
            teams.clone()
        } else {
            let keys: Vec<&str> = teams.iter().filter_map(|t| t["key"].as_str()).collect();
            return Err(format!("pick a team to import: {} (or several, or all)", keys.join(", ")));
        }
    } else {
        let mut out = vec![];
        for k in &wanted {
            let t = teams.iter().find(|t| t["key"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(k))).cloned().ok_or_else(|| format!("the source workspace has no team {k}"))?;
            if !out.iter().any(|o: &Json| o["id"] == t["id"]) {
                out.push(t);
            }
        }
        out
    };
    if chosen.is_empty() {
        return Err("the source workspace has no teams".into());
    }
    let mut parts = vec![];
    let mut names = std::collections::HashMap::new();
    let workspace_labels = labels::workspace(&http, &url).await?;
    for t in &chosen {
        let id = t["id"].as_str().ok_or("Linear omitted a team ID")?;
        let mut local = super::linear_views::Names { team: id.to_owned(), ..Default::default() };
        parts.push(fetch_team(&http, &url, &uploads, &api, t, actor, &workspace_labels, &mut local).await?);
        names.insert(id, local);
    }
    hierarchy::prepare(&mut parts, &chosen)?;
    labels::settle(&mut parts);
    let mut b = parts.remove(0);
    b.labels.extend(workspace_labels);

    for u in pages::USERS.fetch(&http, &url, None).await? {
        let role = if u["guest"] == true {
            "guest"
        } else if u["owner"] == true {
            "owner"
        } else if u["admin"] == true {
            "admin"
        } else {
            "member"
        };
        b.add_person(Person {
            id: u["id"].as_str().unwrap_or_default().to_string(),
            name: u["name"].as_str().unwrap_or("Someone").to_string(),
            email: u["email"].as_str().map(str::to_string),
            handle: u["displayName"].as_str().map(str::to_string),
            role: Some(role.into()),
            inactive: u["active"] == false || u["app"] == true,
        });
    }

    let project_ids: std::collections::HashSet<String> = std::iter::once(&b).chain(parts.iter()).flat_map(|p| p.projects.iter().map(|x| x.id.clone())).collect();
    let mut views = std::collections::HashSet::new();
    let mut fetched = vec![];
    // Each personal model has independent consent. Check the response as
    // well as the query predicate, including on every continuation page.
    for (workspace, query, permission) in [
        (false, pages::VIEWS, None),
        (true, pages::WORKSPACE_VIEWS, None),
        (false, pages::PRIVATE_ISSUE_TABS, Some(("private_team_tabs", "Issue"))),
        (false, pages::PRIVATE_PROJECT_TABS, Some(("private_team_tabs", "Project"))),
        (false, pages::PRIVATE_VIEWS, Some(("private_views", "Issue"))),
        (true, pages::PRIVATE_WORKSPACE_VIEWS, Some(("private_views", "Issue"))),
        (false, pages::PRIVATE_TEAM_PROJECT_VIEWS, Some(("private_team_project_views", "Project"))),
        (true, pages::PRIVATE_PROJECT_VIEWS, Some(("private_project_views", "Project"))),
        (true, pages::PRIVATE_INITIATIVE_VIEWS, Some(("private_initiative_views", "Initiative"))),
    ] {
        // Shared views of the whole workspace come only with every team. Count them all the same.
        let count_only = workspace && !all && permission.is_none();
        if (workspace && !all && !count_only) || permission.is_some_and(|(key, _)| input.get(key).and_then(Json::as_bool) != Some(true)) {
            continue;
        }
        let rows = query.fetch(&http, &url, None).await?;
        if count_only {
            for v in rows.iter().filter(|v| v["shared"] == true && v["team"].is_null()) {
                leave(&mut b.left_out, "views", "They belong to the whole workspace. Select all teams to bring them", v["id"].as_str().unwrap_or_default());
            }
            continue;
        }
        let attached = permission.is_some_and(|(key, _)| key == "private_team_tabs");
        fetched.extend(rows.into_iter().map(|v| (workspace, permission.map(|(_, model)| model), attached, v)));
    }
    if input.get("shared_tabs").and_then(Json::as_bool) == Some(true) {
        for (workspace, query) in [(false, pages::TEAM_TABS), (true, pages::PAGE_TABS)] {
            if workspace && !all { continue; }
            let rows = query.fetch(&http, &url, None).await?;
            fetched.extend(rows.into_iter().map(|v| (workspace, None, true, v)));
        }
    }
    // The labels of each group, and the project statuses, for filters that name them by id.
    let mut groups: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for l in std::iter::once(&b).chain(&parts).flat_map(|p| &p.labels) {
        if l.group {
            groups.entry(l.id.clone()).or_default();
        }
        if let Some(parent) = &l.parent {
            groups.entry(parent.clone()).or_default().push(l.id.clone());
        }
    }
    let statuses = if fetched.iter().any(|(_, _, _, v)| v["modelName"] == "Project") { pages::PROJECT_STATUSES.fetch(&http, &url, None).await? } else { vec![] };
    let mut unsupported_private = 0;
    for (workspace, model, tab, v) in fetched {
        if tab && v["modelName"] != "Issue" && v["modelName"] != "Project" {
            continue;
        }
        let private = model.is_some();
        if v["shared"] != !private || model.is_some_and(|expected| v["modelName"] != expected) {
            continue;
        }
        let project_view = v["modelName"] == "Project";
        let initiative_view = workspace && v["modelName"] == "Initiative";
        if !project_view && !initiative_view && v["modelName"] != "Issue" {
            leave(&mut b.left_out, "views", "Tangent has no view of this kind", v["id"].as_str().unwrap_or_default());
            continue;
        }
        let private_owner = if private {
            let Some(id) = v["owner"]["id"].as_str().filter(|s| !s.is_empty()) else { continue };
            Some(id.to_owned())
        } else {
            None
        };
        let owner = if workspace {
            if v.get("team") != Some(&Json::Null) {
                leave(&mut b.left_out, "views", documents::OTHER_TEAM, v["id"].as_str().unwrap_or_default());
                continue;
            }
            None
        } else {
            let Some(local) = v["team"]["id"].as_str().and_then(|id| names.get(id)) else {
                leave(&mut b.left_out, "views", documents::OTHER_TEAM, v["id"].as_str().unwrap_or_default());
                continue;
            };
            Some(local)
        };
        let id = v["id"].as_str().ok_or("Linear omitted a view ID")?;
        if !views.insert(id.to_owned()) {
            continue;
        }
        let name = v["name"].as_str().unwrap_or("View").to_owned();
        let filters = if project_view {
            project_views::translate(&v["projectFilterData"], &statuses)
        } else if initiative_view {
            project_views::translate_initiative(&v["initiativeFilterData"])
        } else {
            super::linear_views::translate(&v["filterData"], super::linear_views::Known { owner, me: private_owner.as_deref(), groups: Some(&groups) })
        };
        let Some(filters) = filters else {
            leave(&mut b.left_out, "views", "Tangent cannot express all of their filters", id);
            if private {
                unsupported_private += 1;
            } else {
                b.warnings.push(format!("Skipped “{name}” because Tangent could not translate all of its filters."));
            }
            continue;
        };
        if super::linear_views::rounds_to_days(&filters) {
            let label = if private { "A private view".into() } else { format!("“{name}”") };
            b.warnings.push(format!("{label} counts whole days in Tangent. Linear counts from the exact time."));
        }
        let (mut display, partial) = if project_view {
            project_views::display(&v)
        } else if initiative_view {
            project_views::initiative_display(&v)
        } else {
            display::translate(&v, private)
        };
        if partial {
            let label = if private { "a private view".into() } else { format!("“{name}”") };
            b.warnings.push(format!("Some display settings for {label} are unavailable. Tangent will use the closest supported options."));
        }
        // A personal tab is a private view with owner-only placement.
        // Never send its name through the shared placement picker or set pinned.
        if tab && private {
            display["personalTeamTab"] = json!(true);
        }
        let view = View { project_view, initiative_view, workspace, display, private_owner, id: id.to_owned(), name, description: v["description"].as_str().map(str::to_string), filters };
        let part = match owner.and_then(|local| chosen.iter().position(|t| t["id"] == local.team)) {
            Some(index) if index > 0 => &mut parts[index - 1],
            _ => &mut b,
        };
        if tab && !private { part.tabs.push(view); } else { part.views.push(view); }
    }
    if unsupported_private > 0 {
        let views = super::count(unsupported_private, "private view", "private views");
        b.warnings.push(format!("Skipped {views} because some filters are unsupported."));
    }
    if std::iter::once(&b).chain(&parts).flat_map(|part| part.views.iter().chain(&part.tabs)).any(|v| v.workspace || v.project_view) {
        for (part, source) in std::iter::once(&mut b).chain(parts.iter_mut()).zip(&chosen) {
            part.view_names = names.remove(source["id"].as_str().unwrap_or_default());
        }
    }
    match pages::INITIATIVES.fetch(&http, &url, None).await {
        Ok(init) => {
            for i in init {
                let projects: Vec<String> =
                    i["projects"]["nodes"].as_array().into_iter().flatten().filter_map(|p| p["id"].as_str().map(str::to_string)).filter(|p| project_ids.contains(p)).collect();
                let id = i["id"].as_str().unwrap_or_default();
                if i["trashed"] == true {
                    leave(&mut b.left_out, "initiatives", "They are in Linear’s trash", id);
                    continue;
                }
                if !all && projects.is_empty() {
                    leave(&mut b.left_out, "initiatives", "None of their projects is part of this import", id);
                    continue;
                }
                let mut public_lead_key = None;
                let private_lead_key = match &i["leadTeam"] {
                    Json::Null if i["visibility"] == "public" => None,
                    lead if lead["visibility"] == "public" && i["visibility"] == "public" => {
                        public_lead_key = chosen.iter().find(|t| t["id"] == lead["id"] && t["visibility"] == "public")
                            .and_then(|t| t["key"].as_str()).map(str::to_owned);
                        if all && public_lead_key.is_none() {
                            b.warnings.push("Skipped an initiative because its lead team was unavailable.".into());
                            leave(&mut b.left_out, "initiatives", "Linear does not show their lead team", id);
                            continue;
                        }
                        None
                    }
                    lead => {
                        let Some(source) = chosen.iter().find(|t| t["id"] == lead["id"] && t["visibility"] != "public") else {
                            b.warnings.push("Skipped an initiative because its private lead team was not imported.".into());
                            leave(&mut b.left_out, "initiatives", "Their private lead team is not part of this import", id);
                            continue;
                        };
                        Some(source["key"].as_str().unwrap().to_owned())
                    }
                };
                let mut files = vec![];
                let archived_at = i["archivedAt"].as_str().and_then(model::ts);
                let updates = updates_of(&http, &uploads, &i["initiativeUpdates"], archived_at.as_deref(), actor, &mut files).await;
                let (description, summary) = overview(&http, &uploads, &i, actor, &mut files).await;
                let comments = pages::DISCUSSION.fetch(&http, &url, i["id"].as_str()).await?;
                let discussion = Json::Object([("nodes".into(), Json::Array(comments))].into_iter().collect());
                b.initiatives.push(Initiative {
                    private_lead_key,
                    public_lead_key,
                    status: i["status"].as_str().and_then(project_views::initiative_status).map(str::to_owned),
                    priority: i["priority"].as_u64().filter(|p| *p <= 4).map(|p| p as u8),
                    owner: i["owner"]["id"].as_str().map(str::to_owned),
                    target_date: i["targetDate"].as_str().filter(|d| crate::time::is_date(d)).map(str::to_owned),
                    target_resolution: i["targetDateResolution"].as_str().map(|r| if r == "halfYear" { "half" } else { r })
                        .filter(|r| crate::schema::DATE_RESOLUTIONS.contains(r)).map(str::to_owned),
                    id: i["id"].as_str().unwrap_or_default().to_string(),
                    name: i["name"].as_str().unwrap_or("Initiative").to_string(),
                    description,
                    summary,
                    archived_at,
                    projects,
                    updates,
                    comments: comments_of(&http, &uploads, &discussion, actor, &mut files).await,
                });
            }
        }
        Err(e) => b.warnings.push(format!("Initiatives could not be read ({e}).")),
    }
    let binned: std::collections::BTreeSet<String> = std::iter::once(&mut b).chain(parts.iter_mut()).flat_map(|p| std::mem::take(&mut p.binned_projects)).collect();
    if !binned.is_empty() {
        let projects = super::count(binned.len() as i64, "project from Linear’s trash goes", "projects from Linear’s trash go");
        b.warnings.push(format!("{projects} to the archive, so issues keep their project."));
    }
    documents::fetch(&http, &url, &uploads, actor, &archive, &mut b, &parts, &chosen).await?;
    // Relations to issues outside the imported teams are dropped (they were not imported); the
    // ones between teams of this run are kept on the first team's bundle.
    for p in &mut parts {
        b.warnings.append(&mut p.warnings);
        b.relations.append(&mut p.relations);
        b.left_out.append(&mut p.left_out);
        for (k, v) in &p.label_colors {
            b.label_colors.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    let ids: std::collections::HashSet<String> = std::iter::once(&b).chain(parts.iter()).flat_map(|p| p.issues.iter().map(|i| i.id.clone())).collect();
    let (kept, outside): (Vec<_>, Vec<_>) = std::mem::take(&mut b.relations).into_iter().partition(|r| ids.contains(&r.from) && ids.contains(&r.to));
    b.relations = kept;
    for r in &outside {
        leave(&mut b.left_out, "relations", "The other issue belongs to a team you are not importing", super::coverage::relation_id(r));
    }
    b.more_teams = parts;
    Ok(b)
}
