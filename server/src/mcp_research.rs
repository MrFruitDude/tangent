//! `search` and `fetch` for `/mcp`: the two read-only tools ChatGPT deep research and company
//! knowledge (and other research clients) look for by name, in the shape OpenAI documents for
//! them (developers.openai.com/api/docs/mcp):
//!
//! - `search {query}` → `{ "results": [{ "id", "title", "url" }] }`: issues (best match first,
//!   comments included), then projects and documents whose name or text has the words.
//! - `fetch {id}` → `{ "id", "title", "text", "url", "metadata" }`: the whole item as text, with
//!   its fields in `metadata`.
//!
//! Ids are an issue's identifier (`TNG-12`), `project:<id>` or `document:<id>`. URLs are the
//! server's absolute `/issue/…`, `/project/…` and `/document/…` links, so a client can cite
//! them. Everything is read through `Cx::rows` (`access.rs`), so private pages, private teams
//! and team-scoped connections are respected exactly as by the other tools. A child module of
//! `mcp.rs`, so the edit to the shared file is one dispatch line and one `chain`.

use super::{Cx, ToolResult, str_of};
use crate::documents::DOCUMENTS;
use crate::schema;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};

/// Results `search` returns at most.
const MAX_RESULTS: usize = 20;

pub fn tools() -> Vec<Json> {
    let result = json!({ "type": "object", "properties": { "id": { "type": "string" }, "title": { "type": "string" }, "url": { "type": "string" } }, "required": ["id", "title", "url"] });
    vec![
        json!({
            "name": "search",
            "description": "Search the workspace for issues, projects and documents. Use this when you need to find work items or pages about a topic; then call fetch with a result's id to read it in full. Returns ids, titles and links to cite.",
            "inputSchema": { "type": "object", "properties": { "query": { "type": "string", "description": "Words to look for, or an issue identifier such as TNG-12." } }, "required": ["query"], "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": { "results": { "type": "array", "items": result } }, "required": ["results"] },
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "fetch",
            "description": "Read one search result in full: an issue with its description and comments, a project with its issues, or a document's text. Pass the id that search returned.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string", "description": "An id from search: an issue identifier (TNG-12), project:<id> or document:<id>." } }, "required": ["id"], "additionalProperties": false },
            "outputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" }, "title": { "type": "string" }, "text": { "type": "string" }, "url": { "type": "string" }, "metadata": { "type": "object" } },
                "required": ["id", "title", "text", "url"],
            },
            "annotations": { "readOnlyHint": true },
        }),
    ]
}

impl Cx<'_> {
    pub(super) fn research_tool(&self, name: &str, args: &Map<String, Json>) -> Option<ToolResult> {
        Some(match name {
            "search" => self.research_search(args),
            "fetch" => self.research_fetch(args),
            _ => return None,
        })
    }

    fn research_search(&self, args: &Map<String, Json>) -> ToolResult {
        let query = args.get("query").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
        self.read(|c| {
            let names = self.names(c)?;
            let mut results: Vec<Json> = vec![];
            for issue in self.matching_issues(c, &query)? {
                let identifier = names.identifier(&issue);
                results.push(json!({ "id": identifier, "title": format!("{identifier} {}", str_of(&issue, "title")), "url": self.issue_url(&identifier) }));
            }
            // Projects and pages with at least half of the query's words, most words first.
            let words = words_of(&query);
            let need = words.len().div_ceil(2).max(1);
            let score = |text: String| words.iter().filter(|w| text.contains(w.as_str())).count();
            let mut others: Vec<(usize, Json)> = vec![];
            let projects = self.rows(c, &schema::PROJECTS, "WHERE deleted_at IS NULL ORDER BY updated_at DESC", []).map_err(|e| e.to_string())?;
            for p in &projects {
                let n = score(format!("{} {}", str_of(p, "name"), str_of(p, "description")).to_lowercase());
                if n >= need {
                    others.push((n, json!({ "id": format!("project:{}", str_of(p, "id")), "title": str_of(p, "name"), "url": format!("{}/project/{}", self.public_url, str_of(p, "id")) })));
                }
            }
            let docs = self.rows(c, &DOCUMENTS, "ORDER BY updated_at DESC", []).map_err(|e| e.to_string())?;
            for d in &docs {
                let n = score(format!("{} {}", str_of(d, "title"), str_of(d, "body")).to_lowercase());
                if n >= need {
                    others.push((n, json!({ "id": format!("document:{}", str_of(d, "id")), "title": str_of(d, "title"), "url": format!("{}/document/{}", self.public_url, str_of(d, "id")) })));
                }
            }
            // Stable: equal scores keep projects before pages, most recently changed first.
            others.sort_by(|a, b| b.0.cmp(&a.0));
            // Keep room for them among the issues.
            results.truncate(MAX_RESULTS - others.len().min(MAX_RESULTS / 2));
            results.extend(others.into_iter().map(|(_, r)| r));
            results.truncate(MAX_RESULTS);
            Ok(json!({ "results": results }))
        })
    }

    /// Issues for a query: every word (`search.rs`), or when nothing has them all, those with
    /// most of the words (research clients send whole questions). No query: recently changed.
    fn matching_issues(&self, c: &Connection, query: &str) -> Result<Vec<Json>, String> {
        let live = "archived_at IS NULL AND trashed_at IS NULL";
        let find = |text: &str| -> Result<Vec<Json>, String> {
            Ok(crate::search::find(c, &self.access, text, live, &[], crate::search::Options { comments: true }).map_err(|e| e.to_string())?.into_iter().map(|(row, _)| row).collect())
        };
        if query.is_empty() {
            return self.rows(c, &schema::ISSUES, &format!("WHERE {live} ORDER BY updated_at DESC LIMIT {MAX_RESULTS}"), []).map_err(|e| e.to_string());
        }
        let all = find(query)?;
        if !all.is_empty() {
            return Ok(all);
        }
        let mut scored: Vec<(usize, usize, Json)> = vec![];
        for (rank, w) in words_of(query).iter().enumerate() {
            for row in find(w)? {
                match scored.iter_mut().find(|(_, _, r)| r["id"] == row["id"]) {
                    Some(hit) => hit.0 += 1,
                    None => scored.push((1, rank, row)),
                }
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        Ok(scored.into_iter().map(|(_, _, r)| r).collect())
    }

    fn issue_url(&self, identifier: &str) -> String {
        format!("{}/issue/{identifier}", self.public_url)
    }

    fn research_fetch(&self, args: &Map<String, Json>) -> ToolResult {
        let id = args.get("id").and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).ok_or("id is required (from search)")?;
        if let Some(p) = id.strip_prefix("project:") {
            return self.fetch_project(p);
        }
        if let Some(d) = id.strip_prefix("document:") {
            return self.fetch_document(d);
        }
        self.fetch_issue(id.strip_prefix("issue:").unwrap_or(id))
    }

    fn fetch_issue(&self, r: &str) -> ToolResult {
        let d = self.read(|c| {
            let issue = self.live_issue(c, r)?;
            self.detail(c, &issue)
        })?;
        let identifier = str_of(&d, "identifier");
        let name = |v: &Json| v["name"].as_str().unwrap_or("nobody").to_string();
        let labels: Vec<&str> = d["labels"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        let mut text = format!("# {identifier} {}\n\n", str_of(&d, "title"));
        text.push_str(&format!("Status: {} · Priority: {} · Assignee: {}", str_of(&d, "state"), str_of(&d, "priority_label"), name(&d["assignee"])));
        if let Some(p) = d["project"].as_str() {
            text.push_str(&format!(" · Project: {p}"));
        }
        if !labels.is_empty() {
            text.push_str(&format!(" · Labels: {}", labels.join(", ")));
        }
        text.push_str("\n\n");
        if let Some(desc) = d["description"].as_str().filter(|s| !s.trim().is_empty()) {
            text.push_str(desc.trim());
            text.push_str("\n\n");
        }
        let comments = d["comments"].as_array().cloned().unwrap_or_default();
        if !comments.is_empty() {
            text.push_str("## Comments\n\n");
            for cm in &comments {
                text.push_str(&format!("**{}** ({}): {}\n\n", name(&cm["author"]), str_of(cm, "created_at"), str_of(cm, "body").trim()));
            }
        }
        let links: Vec<Json> = d["attachments"].as_array().into_iter().flatten().filter(|a| a["url"].is_string()).map(|a| json!({ "title": a["title"], "url": a["url"] })).collect();
        Ok(json!({
            "id": identifier,
            "title": format!("{identifier} {}", str_of(&d, "title")),
            "text": text.trim_end(),
            "url": self.issue_url(&identifier),
            "metadata": {
                "type": "issue", "team": d["team"], "state": d["state"], "state_type": d["state_type"], "priority": d["priority_label"],
                "assignee": d["assignee"]["name"], "creator": d["creator"]["name"], "labels": labels, "project": d["project"], "cycle": d["cycle"],
                "due_date": d["due_date"], "created_at": d["created_at"], "updated_at": d["updated_at"], "completed_at": d["completed_at"],
                "comment_count": comments.len(), "links": links,
            },
        }))
    }

    fn fetch_project(&self, id: &str) -> ToolResult {
        self.read(|c| {
            let p = self.rows(c, &schema::PROJECTS, "WHERE id = ?1 AND deleted_at IS NULL", [id]).map_err(|e| e.to_string())?.pop().ok_or("no project matches that")?;
            let names = self.names(c)?;
            let issues = self.rows(c, &schema::ISSUES, "WHERE project_id = ?1 AND archived_at IS NULL AND trashed_at IS NULL ORDER BY number", [id]).map_err(|e| e.to_string())?;
            let lead = names.user(p["lead_id"].as_str());
            let mut text = format!("# {}\n\nStatus: {}", str_of(&p, "name"), p["status"].as_str().unwrap_or("backlog"));
            if let Some(t) = p["target_date"].as_str() {
                text.push_str(&format!(" · Target: {t}"));
            }
            if let Some(l) = lead["name"].as_str() {
                text.push_str(&format!(" · Lead: {l}"));
            }
            text.push_str("\n\n");
            if let Some(desc) = p["description"].as_str().filter(|s| !s.trim().is_empty()) {
                text.push_str(desc.trim());
                text.push_str("\n\n");
            }
            if !issues.is_empty() {
                text.push_str("## Issues\n\n");
                for i in &issues {
                    let s = names.summary(i, self.public_url);
                    text.push_str(&format!("- {} {} ({})\n", s["identifier"].as_str().unwrap_or_default(), str_of(i, "title"), s["state"].as_str().unwrap_or_default()));
                }
            }
            Ok(json!({
                "id": format!("project:{id}"),
                "title": str_of(&p, "name"),
                "text": text.trim_end(),
                "url": format!("{}/project/{id}", self.public_url),
                "metadata": { "type": "project", "status": p["status"], "lead": lead["name"], "start_date": p["start_date"], "target_date": p["target_date"], "issue_count": issues.len(), "updated_at": p["updated_at"] },
            }))
        })
    }

    fn fetch_document(&self, id: &str) -> ToolResult {
        self.read(|c| {
            let d = self.rows(c, &DOCUMENTS, "WHERE id = ?1", [id]).map_err(|e| e.to_string())?.pop().ok_or("no document matches that")?;
            let names = self.names(c)?;
            Ok(json!({
                "id": format!("document:{id}"),
                "title": str_of(&d, "title"),
                "text": d["body"].as_str().unwrap_or_default(),
                "url": format!("{}/document/{id}", self.public_url),
                "metadata": { "type": "document", "location": d["location"], "creator": names.author(d["creator_id"].as_str(), d["agent_id"].as_str())["name"], "updated_at": d["updated_at"] },
            }))
        })
    }
}

/// The lower-cased words of a query worth matching on (three letters or more, minus a few
/// question words), in order.
fn words_of(query: &str) -> Vec<String> {
    const SKIP: &[&str] = &["the", "and", "for", "what", "which", "who", "how", "are", "was", "were", "with", "about", "from", "that", "this", "our", "any", "all", "has", "have", "why", "when", "where", "does"];
    let mut out: Vec<String> = vec![];
    for w in query.split(|ch: char| !ch.is_alphanumeric() && ch != '-').map(str::to_lowercase) {
        if w.chars().count() >= 3 && !SKIP.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}
