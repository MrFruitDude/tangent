//! Document tools for `/mcp`: read, create and edit pages (`documents.rs`). A child module of
//! `mcp.rs`, so it uses the same visibility checks (`Cx::rows`, which filters through
//! `access.rs`: private pages, team-scoped connections) and writes like the other tools.
//! A new text names the revision it was made from, so what someone else wrote meanwhile stays.

use super::{Cx, Names, ToolResult, schema_of, str_of};
use crate::documents::DOCUMENTS;
use crate::lookup;
use crate::schema;
use crate::store::Mutation;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

/// Tool definitions, appended to `tools/list`.
pub fn tools() -> Vec<Json> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    vec![
        json!({
            "name": "list_documents",
            "description": "List documents (pages) you can see, most recently changed first. Filter by words, or by where they live: a team, project, initiative or issue (sub-pages count as their top page's place).",
            "inputSchema": schema_of(json!({
                "query": s("Words that must all appear in the title or text."),
                "team": s("Team key, name or id."),
                "project": s("Project name or id."),
                "initiative": s("Initiative name, identifier (e.g. I-3) or id."),
                "issue": s("Issue identifier such as TNG-12, or its id."),
                "creator": s("Email, name, 'me' or user id of the person who created it."),
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Most results to return (default 50)." },
            }), &[]),
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "get_document",
            "description": "Get one document with its full Markdown content, its revision (update_document needs it), where it lives and its sub-pages.",
            "inputSchema": schema_of(json!({ "document": s("Document id (from list_documents), or its exact title.") }), &["document"]),
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "create_document",
            "description": "Create a document (page) for something others will look up again, such as a plan, a decision, a guide or a finding. Say where it lives with exactly one of team, project, initiative, issue, parent or workspace. Look with list_documents first: update a page that already covers it.",
            "inputSchema": schema_of(json!({
                "title": s("Short title."),
                "content": s("The page's text in Markdown, without the title."),
                "icon": s("One emoji shown beside the title."),
                "team": s("The team it belongs to: key, name or id."),
                "project": s("The project it belongs to: name or id."),
                "initiative": s("The initiative it belongs to: name, identifier (e.g. I-3) or id."),
                "issue": s("The issue it belongs to: identifier such as TNG-12, or id."),
                "parent": s("The page it is a sub-page of: its id."),
                "workspace": { "type": "boolean", "description": "true for a page of the whole workspace." },
            }), &["title"]),
        }),
        json!({
            "name": "update_document",
            "description": "Change a document's title, text or icon. Only the fields you pass change. New content replaces the whole text, so read it with get_document first, keep what others wrote, and pass the revision you read: what someone else changed meanwhile is then kept too.",
            "inputSchema": schema_of(json!({
                "document": s("Document id, or its exact title."),
                "title": s("New title."),
                "content": s("The whole new text in Markdown."),
                "revision": { "type": "integer", "description": "The revision get_document returned with the text you changed. Needed with content." },
                "icon": { "type": ["string", "null"], "description": "One emoji, or null for none." },
            }), &["document"]),
        }),
    ]
}

impl Cx<'_> {
    pub(super) fn document_tool(&self, name: &str, args: &Map<String, Json>) -> Option<ToolResult> {
        Some(match name {
            "list_documents" => self.list_documents(args),
            "get_document" => self.get_document(args),
            "create_document" => self.create_document(args),
            "update_document" => self.update_document(args),
            _ => return None,
        })
    }

    fn visible_documents(&self, c: &Connection) -> Result<Vec<Json>, String> {
        self.rows(c, &DOCUMENTS, "ORDER BY updated_at DESC", []).map_err(|e| e.to_string())
    }

    fn list_documents(&self, args: &Map<String, Json>) -> ToolResult {
        let arg = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty());
        let limit = args.get("limit").and_then(Json::as_i64).unwrap_or(50).clamp(1, 100) as usize;
        self.read(|c| {
            let docs = self.visible_documents(c)?;
            let by_id: HashMap<String, Json> = docs.iter().map(|d| (str_of(d, "id"), d.clone())).collect();
            // Where each filter points, resolved once.
            let team = match arg("team") {
                Some(t) => Some(str_of(&self.seen(c, "teams", lookup::team(c, t)?, "team")?, "id")),
                None => None,
            };
            let project = match arg("project") {
                Some(p) => Some(str_of(&self.seen(c, "projects", lookup::project(c, p)?, "project")?, "id")),
                None => None,
            };
            let initiative = match arg("initiative") {
                Some(i) => Some(self.initiative_id(c, i)?),
                None => None,
            };
            let issue = match arg("issue") {
                Some(i) => Some(str_of(&self.live_issue(c, i)?, "id")),
                None => None,
            };
            let creator = match arg("creator") {
                Some(u) => Some(str_of(&lookup::user(c, u, self.user)?, "id")),
                None => None,
            };
            let words: Vec<String> = arg("query").map(|q| q.to_lowercase().split_whitespace().map(str::to_string).collect()).unwrap_or_default();
            let names = self.names(c)?;
            let picked: Vec<&Json> = docs
                .iter()
                .filter(|d| {
                    let top = top_page(d, &by_id);
                    let place = |col: &str, want: &Option<String>| want.as_ref().is_none_or(|w| top[col].as_str() == Some(w.as_str()));
                    place("team_id", &team)
                        && place("project_id", &project)
                        && place("initiative_id", &initiative)
                        && place("issue_id", &issue)
                        && creator.as_ref().is_none_or(|u| d["creator_id"].as_str() == Some(u.as_str()))
                        && {
                            let hay = format!("{} {}", d["title"].as_str().unwrap_or_default(), d["body"].as_str().unwrap_or_default()).to_lowercase();
                            words.iter().all(|w| hay.contains(w.as_str()))
                        }
                })
                .take(limit)
                .collect();
            let places = self.places(c, &picked, &by_id).map_err(|e| e.to_string())?;
            let found: Vec<Json> = picked.iter().map(|d| self.document_summary(d, &by_id, &names, &places)).collect();
            Ok(json!({ "count": found.len(), "documents": found }))
        })
    }

    fn get_document(&self, args: &Map<String, Json>) -> ToolResult {
        let r = args.get("document").and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).ok_or("document is required (its id, or its exact title)")?;
        self.read(|c| {
            let docs = self.visible_documents(c)?;
            let by_id: HashMap<String, Json> = docs.iter().map(|d| (str_of(d, "id"), d.clone())).collect();
            let doc = one_document(&docs, r)?;
            let names = self.names(c)?;
            let places = self.places(c, &[&doc], &by_id).map_err(|e| e.to_string())?;
            let mut out = self.document_summary(&doc, &by_id, &names, &places);
            out["content"] = doc["body"].clone();
            out["revision"] = doc["revision"].clone();
            out["created_at"] = doc["created_at"].clone();
            out["updated_by"] = names.author(doc["updated_by"].as_str(), doc["updated_by_agent_id"].as_str());
            out["sub_pages"] = json!(docs
                .iter()
                .filter(|d| d["parent_id"].as_str() == Some(str_of(&doc, "id").as_str()))
                .map(|d| json!({ "id": d["id"], "title": d["title"] }))
                .collect::<Vec<_>>());
            Ok(out)
        })
    }

    fn create_document(&self, args: &Map<String, Json>) -> ToolResult {
        self.may_write(None)?;
        let arg = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty());
        let title = arg("title").ok_or("title is required")?;
        let workspace = args.get("workspace").and_then(Json::as_bool) == Some(true);
        let given: Vec<(&str, &str)> = ["team", "project", "initiative", "issue", "parent"].into_iter().filter_map(|k| Some((k, arg(k)?))).collect();
        if given.len() + usize::from(workspace) != 1 {
            return Err("say where the page lives with exactly one of team, project, initiative, issue, parent, or workspace: true".into());
        }
        let mut data = Map::new();
        data.insert("title".into(), json!(title));
        data.insert("body".into(), json!(args.get("content").and_then(Json::as_str).unwrap_or_default()));
        if let Some(icon) = arg("icon") {
            data.insert("icon".into(), json!(icon));
        }
        if workspace {
            data.insert("workspace".into(), json!(true));
        }
        if let Some((place, r)) = given.first() {
            let (column, id) = self.read(|c| {
                Ok(match *place {
                    "team" => ("team_id", str_of(&self.seen(c, "teams", lookup::team_seen(c, &self.access, r)?, "team")?, "id")),
                    "project" => ("project_id", str_of(&self.seen(c, "projects", lookup::project(c, r)?, "project")?, "id")),
                    "initiative" => ("initiative_id", self.initiative_id(c, r)?),
                    "issue" => ("issue_id", str_of(&self.live_issue(c, r)?, "id")),
                    _ => ("parent_id", str_of(&one_document(&self.visible_documents(c)?, r)?, "id")),
                })
            })?;
            data.insert(column.into(), json!(id));
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.write(vec![Mutation { mutation_id: None, entity: "documents".into(), id: id.clone(), kind: "create".into(), data }])?;
        self.saved_document(&id)
    }

    fn update_document(&self, args: &Map<String, Json>) -> ToolResult {
        self.may_write(None)?;
        let r = args.get("document").and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).ok_or("document is required (its id, or its exact title)")?;
        let id = self.read(|c| Ok(str_of(&one_document(&self.visible_documents(c)?, r)?, "id")))?;
        let mut data = Map::new();
        if let Some(title) = args.get("title") {
            data.insert("title".into(), json!(title.as_str().map(str::trim).filter(|t| !t.is_empty()).ok_or("title can't be empty")?));
        }
        if let Some(icon) = args.get("icon") {
            data.insert("icon".into(), json!(icon.as_str().map(str::trim).filter(|i| !i.is_empty())));
        }
        if let Some(content) = args.get("content") {
            let revision = args.get("revision").and_then(Json::as_i64).ok_or("revision is needed with content: read the page with get_document and pass the revision it returns")?;
            data.insert("body".into(), json!(content.as_str().ok_or("content must be text")?));
            data.insert("base_revision".into(), json!(revision));
        }
        if data.is_empty() {
            return Err("nothing to change: pass title, content or icon".into());
        }
        self.write(vec![Mutation { mutation_id: None, entity: "documents".into(), id: id.clone(), kind: "update".into(), data }])?;
        self.saved_document(&id)
    }

    /// A page after a write, without repeating its text.
    fn saved_document(&self, id: &str) -> ToolResult {
        let mut page = Map::new();
        page.insert("document".into(), json!(id));
        let mut out = self.get_document(&page)?;
        if let Some(o) = out.as_object_mut() {
            o.remove("content");
        }
        Ok(out)
    }

    /// The issues (identifiers, only those the caller sees) and initiatives (names) that the
    /// top pages of `docs` live on, each read with one query for all of them.
    fn places(&self, c: &Connection, docs: &[&Json], by_id: &HashMap<String, Json>) -> rusqlite::Result<Places> {
        let tops: Vec<&Json> = docs.iter().map(|d| top_page(d, by_id)).collect();
        let ids = |col: &str| json!(tops.iter().filter_map(|t| t[col].as_str()).collect::<Vec<_>>()).to_string();
        let issues = self
            .rows(c, &schema::ISSUES, "WHERE id IN (SELECT value FROM json_each(?1))", [ids("issue_id")])?
            .into_iter()
            .map(|i| (str_of(&i, "id"), i))
            .collect();
        let mut stmt = c.prepare("SELECT id, name FROM initiatives WHERE id IN (SELECT value FROM json_each(?1))")?;
        let initiatives = stmt.query_map([ids("initiative_id")], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(Places { issues, initiatives })
    }

    fn document_summary(&self, d: &Json, by_id: &HashMap<String, Json>, names: &Names, places: &Places) -> Json {
        let top = top_page(d, by_id);
        let issue = top["issue_id"].as_str().and_then(|i| places.issues.get(i)).map(|i| names.identifier(i));
        let initiative = top["initiative_id"].as_str().and_then(|i| places.initiatives.get(i));
        let id = str_of(d, "id");
        json!({
            "id": id,
            "title": d["title"],
            "icon": d["icon"],
            "location": top["location"],
            "team": top["team_id"].as_str().and_then(|t| names.teams.get(t)),
            "project": top["project_id"].as_str().and_then(|p| names.projects.get(p)),
            "initiative": initiative,
            "issue": issue,
            "parent": d["parent_id"].as_str().and_then(|p| by_id.get(p)).map(|p| json!({ "id": p["id"], "title": p["title"] })),
            "creator": names.author(d["creator_id"].as_str(), d["agent_id"].as_str()),
            "updated_at": d["updated_at"],
            "url": crate::documents::link(&id),
        })
    }

    /// An initiative the caller can see, by id, identifier (I-3) or name.
    pub(super) fn initiative_id(&self, c: &Connection, r: &str) -> Result<String, String> {
        let found = self
            .rows(c, &crate::initiatives::INITIATIVES, "WHERE id = ?1 OR upper(identifier) = upper(?1) OR lower(name) = lower(?1)", [r])
            .map_err(|e| e.to_string())?;
        match found.as_slice() {
            [one] => Ok(str_of(one, "id")),
            [] => Err(format!("no initiative matches '{r}'")),
            _ => Err(format!("several initiatives match '{r}'; pass an id")),
        }
    }
}

/// The page among `docs` that `r` names: its id, or its exact title.
fn one_document(docs: &[Json], r: &str) -> Result<Json, String> {
    if let Some(d) = docs.iter().find(|d| d["id"].as_str() == Some(r)) {
        return Ok(d.clone());
    }
    let named: Vec<&Json> = docs.iter().filter(|d| d["title"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(r))).collect();
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!("no document matches '{r}'")),
        many => {
            let ids: Vec<String> = many.iter().map(|d| format!("{} ({})", str_of(d, "title"), str_of(d, "id"))).collect();
            Err(format!("several documents are called '{r}': {}; pass an id", ids.join(", ")))
        }
    }
}

/// Where a list of pages lives, loaded once for the list (`Cx::places`).
struct Places {
    issues: HashMap<String, Json>,
    initiatives: HashMap<String, String>,
}

/// A page's top page (itself for a top page): sub-pages live where their top page lives.
fn top_page<'a>(d: &'a Json, by_id: &'a HashMap<String, Json>) -> &'a Json {
    let mut at = d;
    for _ in 0..crate::documents::MAX_DEPTH {
        match at["parent_id"].as_str().and_then(|p| by_id.get(p)) {
            Some(p) => at = p,
            None => break,
        }
    }
    at
}
