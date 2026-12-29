//! Document tools for `/mcp` (`list_documents`, `get_document`): pages (`documents.rs`) the
//! caller may see, read-only. A child module of `mcp.rs`, so it uses the same visibility checks
//! (`Cx::rows`, which filters through `access.rs`: private pages, team-scoped connections).

use super::{Cx, Names, ToolResult, schema_of, str_of};
use crate::documents::DOCUMENTS;
use crate::lookup;
use crate::schema;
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
            "description": "Get one document with its full Markdown content, where it lives and its sub-pages.",
            "inputSchema": schema_of(json!({ "document": s("Document id (from list_documents), or its exact title.") }), &["document"]),
            "annotations": { "readOnlyHint": true },
        }),
    ]
}

impl Cx<'_> {
    pub(super) fn document_tool(&self, name: &str, args: &Map<String, Json>) -> Option<ToolResult> {
        Some(match name {
            "list_documents" => self.list_documents(args),
            "get_document" => self.get_document(args),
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
            let doc = match by_id.get(r) {
                Some(d) => d.clone(),
                None => {
                    let named: Vec<&Json> = docs.iter().filter(|d| d["title"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(r))).collect();
                    match named.as_slice() {
                        [one] => (*one).clone(),
                        [] => return Err(format!("no document matches '{r}'")),
                        many => {
                            let ids: Vec<String> = many.iter().map(|d| format!("{} ({})", str_of(d, "title"), str_of(d, "id"))).collect();
                            return Err(format!("several documents are called '{r}': {}; pass an id", ids.join(", ")));
                        }
                    }
                }
            };
            let names = self.names(c)?;
            let places = self.places(c, &[&doc], &by_id).map_err(|e| e.to_string())?;
            let mut out = self.document_summary(&doc, &by_id, &names, &places);
            out["content"] = doc["body"].clone();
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
    fn initiative_id(&self, c: &Connection, r: &str) -> Result<String, String> {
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
