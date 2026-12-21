//! `links` on `create_issue` and `update_issue` (`/mcp`): link attachments, `[{url, title}]`.
//! AI app builders (v0, Lovable, Figma Make) hand the preview or
//! deployment URL back this way, and assistants link the chat or design an issue came from.
//! Each becomes an `attachments` row of kind `link` in the same `Store::mutate` call as the
//! issue change, so it syncs with it. A URL the issue already links is left alone (its title is
//! updated when a new one is given).
//!
//! `blocks`, `blocked_by` and `related_to` add issue relations the same way (`issue_relations`),
//! for assistants that file work with its dependencies in one go. Relations that exist already
//! are left alone. Two issues never block each other: asking for the reverse of an existing
//! `blocks` (or both directions in one call) is refused. A child module of `mcp.rs`.

use super::{Cx, Names};
use crate::store::Mutation;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value as Json, json};

/// Links one call may add.
const MAX_LINKS: usize = 20;

/// The `links` property for the issue tools' input schema.
pub fn schema() -> Json {
    json!({
        "type": "array",
        "description": "Links to attach, such as a preview URL, a pull request or a design: [{url, title}]. Links the issue already has are kept.",
        "items": { "type": "object", "properties": { "url": { "type": "string", "description": "An http(s) URL." }, "title": { "type": "string" } }, "required": ["url"] },
    })
}

/// The relation properties for the issue tools' input schema.
pub fn relation_schema() -> [(&'static str, Json); 3] {
    let list = |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    [
        ("blocks", list("Issues (identifiers or ids) this issue blocks. Added to existing relations.")),
        ("blocked_by", list("Issues (identifiers or ids) that block this issue. Added to existing relations.")),
        ("related_to", list("Related issues (identifiers or ids). Added to existing relations.")),
    ]
}

/// Whether `from` already has a `kind` relation to `to` (`related` counts in either direction).
/// A failed read is an error, not "no relation": guessing would add duplicates or let two issues
/// block each other.
fn relation_exists(c: &Connection, from: &str, to: &str, kind: &str) -> Result<bool, String> {
    c.query_row(
        "SELECT COUNT(*) > 0 FROM issue_relations WHERE type = ?3 AND ((issue_id = ?1 AND related_issue_id = ?2) OR (?3 = 'related' AND issue_id = ?2 AND related_issue_id = ?1))",
        [from, to, kind],
        |row| row.get(0),
    )
    .map_err(|e| format!("couldn't read the issue's relations: {e}"))
}

impl Cx<'_> {
    /// The relation writes for `blocks`, `blocked_by` and `related_to` on issue `issue_id`.
    pub(super) fn relation_mutations(&self, c: &Connection, issue_id: &str, args: &Map<String, Json>) -> Result<Vec<Mutation>, String> {
        let mut out = vec![];
        let mut planned: Vec<(String, String, &str)> = vec![];
        for (arg, kind) in [("blocks", "blocks"), ("blocked_by", "blocks"), ("related_to", "related")] {
            let refs = match args.get(arg) {
                None | Some(Json::Null) => continue,
                Some(Json::Array(l)) => l,
                Some(_) => return Err(format!("{arg} must be a list of issue identifiers")),
            };
            for r in refs {
                let r = r.as_str().ok_or_else(|| format!("{arg} must be a list of issue identifiers"))?;
                let other = super::str_of(&self.live_issue(c, r)?, "id");
                if other == issue_id {
                    return Err("an issue can't be related to itself".into());
                }
                let (from, to) = if arg == "blocked_by" { (other, issue_id.to_string()) } else { (issue_id.to_string(), other) };
                let exists = relation_exists(c, &from, &to, kind)?;
                if exists || planned.iter().any(|(a, b, k)| *a == from && *b == to && *k == kind) {
                    continue;
                }
                // Two issues can't block each other: refused, whether the other direction is
                // stored already or asked for in the same call.
                if kind == "blocks" {
                    let reverse = relation_exists(c, &to, &from, "blocks")?;
                    if reverse || planned.iter().any(|(a, b, k)| *a == to && *b == from && *k == "blocks") {
                        return Err(if arg == "blocked_by" {
                            format!("this issue already blocks {r}, so {r} can't also block it")
                        } else {
                            format!("{r} already blocks this issue, so this issue can't also block {r}")
                        });
                    }
                }
                let mut data = Map::new();
                data.insert("issue_id".into(), json!(from));
                data.insert("related_issue_id".into(), json!(to));
                data.insert("type".into(), json!(kind));
                planned.push((from, to, kind));
                out.push(Mutation { mutation_id: None, entity: "issue_relations".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data });
            }
        }
        Ok(out)
    }

    /// An issue's relations as `get_issue` shows them, from its side: `blocks`, `blocked_by`,
    /// `related`, `duplicate_of` and `duplicated_by`, each a list of identifiers the caller sees.
    pub(super) fn relations_of(&self, c: &Connection, issue_id: &str, names: &Names) -> Result<Json, String> {
        let e = |e: rusqlite::Error| e.to_string();
        let rows = self.rows(c, &crate::schema::ISSUE_RELATIONS, "WHERE issue_id = ?1 OR related_issue_id = ?1 ORDER BY created_at", [issue_id]).map_err(e)?;
        let mut out = json!({ "blocks": [], "blocked_by": [], "related": [], "duplicate_of": [], "duplicated_by": [] });
        for r in &rows {
            let mine = r["issue_id"].as_str() == Some(issue_id);
            let other = if mine { &r["related_issue_id"] } else { &r["issue_id"] };
            let Some(issue) = self.rows(c, &crate::schema::ISSUES, "WHERE id = ?1 AND trashed_at IS NULL", [other.as_str()]).map_err(e)?.pop() else { continue };
            let key = match (r["type"].as_str(), mine) {
                (Some("blocks"), true) => "blocks",
                (Some("blocks"), false) => "blocked_by",
                (Some("duplicate"), true) => "duplicate_of",
                (Some("duplicate"), false) => "duplicated_by",
                _ => "related",
            };
            out[key].as_array_mut().unwrap().push(json!(names.identifier(&issue)));
        }
        Ok(out)
    }

    /// The attachment writes for `args.links` on issue `issue_id` (empty when there are none).
    pub(super) fn link_mutations(&self, c: &Connection, issue_id: &str, args: &Map<String, Json>) -> Result<Vec<Mutation>, String> {
        let list = match args.get("links") {
            None | Some(Json::Null) => return Ok(vec![]),
            Some(Json::Array(l)) => l,
            Some(_) => return Err("links must be a list of {url, title}".into()),
        };
        if list.len() > MAX_LINKS {
            return Err(format!("at most {MAX_LINKS} links at a time"));
        }
        let mut out = vec![];
        let mut seen: Vec<String> = vec![];
        for l in list {
            let url = l["url"].as_str().map(str::trim).filter(|u| u.starts_with("https://") || u.starts_with("http://")).ok_or("each link needs an http(s) url")?;
            if url.len() > 2048 || url.contains(char::is_whitespace) {
                return Err("a link url must be one http(s) URL".into());
            }
            if seen.iter().any(|s| s == url) {
                continue;
            }
            seen.push(url.to_string());
            let title = l["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| t.chars().take(250).collect::<String>());
            let existing: Option<(String, Option<String>)> = c
                .query_row("SELECT id, title FROM attachments WHERE issue_id = ?1 AND url = ?2 ORDER BY created_at LIMIT 1", [issue_id, url], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(|e| e.to_string())?;
            let mut data = Map::new();
            match existing {
                Some((id, old)) => {
                    if let Some(t) = title.filter(|t| old.as_deref() != Some(t.as_str())) {
                        data.insert("title".into(), json!(t));
                        out.push(Mutation { mutation_id: None, entity: "attachments".into(), id, kind: "update".into(), data });
                    }
                }
                None => {
                    data.insert("issue_id".into(), json!(issue_id));
                    data.insert("kind".into(), json!("link"));
                    data.insert("url".into(), json!(url));
                    data.insert("title".into(), json!(title.unwrap_or_else(|| url.to_string())));
                    out.push(Mutation { mutation_id: None, entity: "attachments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data });
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::relation_exists;

    #[test]
    fn a_failed_relation_read_is_an_error() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        assert!(relation_exists(&c, "a", "b", "blocks").is_err(), "no table: an error, not \"no relation\"");
        c.execute_batch("CREATE TABLE issue_relations (issue_id TEXT, related_issue_id TEXT, type TEXT); INSERT INTO issue_relations VALUES ('a', 'b', 'blocks'), ('c', 'd', 'related');").unwrap();
        assert_eq!(relation_exists(&c, "a", "b", "blocks"), Ok(true));
        assert_eq!(relation_exists(&c, "b", "a", "blocks"), Ok(false));
        assert_eq!(relation_exists(&c, "d", "c", "related"), Ok(true), "related counts both ways");
    }
}
