//! Issue text search for the server's own readers (the MCP `search_issues` tool and the
//! `searchIssues` query), following the apps' rules
//! (`TangentKit/Search.swift`, `Workspace+Search.swift`):
//!
//! - The text splits into words (runs of letters and digits, lower-cased). Unquoted words drop
//!   English filler words, unless that leaves nothing. Each word matches a word in the issue's
//!   title, description or comments that starts with it ("boot" finds "Bootstrap"). Every word
//!   must match somewhere in the issue.
//! - Quoted words ("board view") match only those exact words, together and in that order,
//!   within one field. An unclosed quote still counts.
//! - An identifier finds its issue first, typed loosely: `TNG-12`, `tng12`, `Tng 12`, or a
//!   team's former key. Identifiers that start with what was typed follow ("tng1" lists TNG-10,
//!   TNG-11, …), as do issue ids and links.
//! - Results stay within what the caller may see (`access::rows_for`), best first: the exact
//!   identifier, then issues matching every part in the title, then some in the title, then the
//!   rest; most recently changed first within each.
//!
//! The apps also stem words ("crashing" finds "crashes"), fold accents, match label names and
//! fall back to letters-in-order; this server search does not.

use crate::access::Access;
use crate::schema;
use rusqlite::Connection;
use serde_json::Value as Json;
use std::collections::HashMap;

/// English filler words, as the apps drop them (`StopWords.english`).
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "nor", "of", "to", "in", "on", "at", "by", "for", "with", "from", "into", "onto", "about", "as", "is", "are", "was", "were", "be",
    "been", "being", "am", "it", "its", "this", "that", "these", "those", "there", "then", "than", "so", "if", "do", "does", "did", "has", "have", "had", "not", "no", "i",
    "me", "my", "we", "our", "you", "your", "he", "she", "him", "her", "they", "them", "their", "what", "which", "who", "whom", "when", "where", "why", "how", "all", "any",
    "can", "will", "would", "should", "could", "just", "very", "too", "also", "up", "out", "over", "under", "again", "via", "per",
];

/// Letters and digits make words; everything else separates them.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// A parsed search text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    /// Unquoted words; each matches words that start with it.
    pub terms: Vec<String>,
    /// Quoted phrases, as words; each matches those words in that order.
    pub phrases: Vec<Vec<String>>,
}

impl Query {
    pub fn parse(raw: &str) -> Self {
        let (mut outside, mut inside, mut quoted) = (String::new(), String::new(), false);
        let mut phrases = vec![];
        for ch in raw.chars() {
            if matches!(ch, '"' | '\u{201C}' | '\u{201D}') {
                if quoted {
                    let w = words(&inside);
                    if !w.is_empty() {
                        phrases.push(w);
                    }
                    inside.clear();
                }
                quoted = !quoted;
                outside.push(' ');
            } else if quoted {
                inside.push(ch);
            } else {
                outside.push(ch);
            }
        }
        if quoted {
            let w = words(&inside);
            if !w.is_empty() {
                phrases.push(w);
            }
        }
        let unquoted = words(&outside);
        let kept: Vec<String> = unquoted.iter().filter(|w| !STOP_WORDS.contains(&w.as_str())).cloned().collect();
        let terms = if kept.is_empty() && phrases.is_empty() { unquoted } else { kept };
        Query { terms, phrases }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.phrases.is_empty()
    }
}

/// How well an issue matched, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Identifier,
    Title,
    PartTitle,
    Content,
}

/// What to look in besides title and description.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub comments: bool,
}

/// One field's words, and the same words joined with single spaces and padded (for phrases).
struct Field {
    words: Vec<String>,
    norm: String,
}

impl Field {
    fn new(text: &str) -> Self {
        let words = words(text);
        let norm = format!(" {} ", words.join(" "));
        Field { words, norm }
    }
    fn has_term(&self, term: &str) -> bool {
        self.words.iter().any(|w| w.starts_with(term))
    }
    fn has_phrase(&self, phrase: &[String]) -> bool {
        self.norm.contains(&format!(" {} ", phrase.join(" ")))
    }
}

fn like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// Split loosely typed identifier text into (key, digits): "tng12", "TNG-12", "Tng 12".
fn split_key(text: &str) -> Option<(String, String)> {
    let t = text.trim();
    let digits_at = t.char_indices().rev().take_while(|(_, c)| c.is_ascii_digit()).last()?.0;
    let (key, digits) = t.split_at(digits_at);
    let key = key.strip_suffix('-').or_else(|| key.strip_suffix(' ')).unwrap_or(key);
    (!key.is_empty() && key.len() <= 7 && key.chars().all(|c| c.is_ascii_alphanumeric())).then(|| (key.to_ascii_uppercase(), digits.to_string()))
}

/// Issues matching `text`, among the rows `clause` (an SQL condition on `issues`, without
/// WHERE, using `?1`..`?n` for `params`) selects and `access` may see, best first.
pub fn find(conn: &Connection, access: &Access, text: &str, clause: &str, params: &[String], opts: Options) -> rusqlite::Result<Vec<(Json, Tier)>> {
    let q = Query::parse(text);
    let mut params: Vec<String> = params.to_vec();
    let mut tiers: HashMap<String, Tier> = HashMap::new();
    let mut ids: Vec<String> = vec![];

    // The identifier typed, loosely, then identifiers that start with it.
    let exact = match split_key(text).and_then(|(k, n)| Some((k, n.parse::<i64>().ok()?))) {
        Some((key, number)) => crate::lookup::issue_by_number(conn, &key, number).ok().flatten(),
        None => None,
    }
    .or_else(|| crate::lookup::issue(conn, text).ok());
    if let Some(i) = exact.as_ref().and_then(|i| i["id"].as_str()) {
        tiers.insert(i.to_string(), Tier::Identifier);
        ids.push(i.to_string());
    }
    let compact: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
    if compact.chars().next().is_some_and(char::is_alphabetic)
        && let Some((key, digits)) = split_key(&compact)
        && let Ok(Some(team)) = crate::lookup::team_by_key(conn, &key)
    {
        let mut stmt = conn.prepare_cached("SELECT id FROM issues WHERE team_id = ?1 AND CAST(number AS TEXT) LIKE ?2")?;
        for id in stmt.query_map([team["id"].as_str().unwrap_or_default(), &format!("{digits}%")], |r| r.get::<_, String>(0))? {
            let id = id?;
            tiers.entry(id.clone()).or_insert(Tier::Content);
            ids.push(id);
        }
    }

    // Text: a cheap substring filter in SQL (ASCII is case-blind in LIKE; other text is
    // checked below only), then the word rules on what it lets through.
    let mut text_conds: Vec<String> = vec![];
    let patterns = q.terms.iter().map(|t| format!("%{}%", like(t))).chain(q.phrases.iter().map(|p| format!("%{}%", p.iter().map(|w| like(w)).collect::<Vec<_>>().join("%"))));
    for (pattern, ascii) in patterns.zip(q.terms.iter().map(|t| t.is_ascii()).chain(q.phrases.iter().map(|p| p.iter().all(|w| w.is_ascii())))) {
        if !ascii {
            continue;
        }
        params.push(pattern);
        let n = params.len();
        let mut c = format!("issues.title LIKE ?{n} ESCAPE '\\' OR issues.description LIKE ?{n} ESCAPE '\\'");
        if opts.comments {
            c.push_str(&format!(" OR EXISTS (SELECT 1 FROM comments WHERE comments.issue_id = issues.id AND comments.body LIKE ?{n} ESCAPE '\\')"));
            // EDIT-26: what is said in the issue's videos (captions.rs).
            c.push_str(&format!(" OR EXISTS (SELECT 1 FROM media_captions WHERE media_captions.issue_id = issues.id AND media_captions.text LIKE ?{n} ESCAPE '\\')"));
        }
        text_conds.push(format!("({c})"));
    }
    let text_cond = if q.is_empty() {
        "0".to_string()
    } else if text_conds.is_empty() {
        "1".to_string()
    } else {
        text_conds.join(" AND ")
    };
    let mut either = vec![format!("({text_cond})")];
    if !ids.is_empty() {
        let first = params.len() + 1;
        params.extend(ids.iter().cloned());
        either.push(format!("issues.id IN ({})", (first..first + ids.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ")));
    }
    let base = if clause.trim().is_empty() { "1".to_string() } else { format!("({clause})") };
    // Issues in the trash (lifecycle.rs) are found only by restoring them.
    let sql = format!("WHERE {base} AND issues.trashed_at IS NULL AND ({})", either.join(" OR "));
    let rows = crate::access::rows_for(conn, access, &schema::ISSUES, &sql, rusqlite::params_from_iter(params.iter()))?;

    let mut out = vec![];
    for row in rows {
        let id = row["id"].as_str().unwrap_or_default().to_string();
        let tier = match tiers.get(&id) {
            Some(Tier::Identifier) => Some(Tier::Identifier),
            // A text match ranks above being one of the identifiers that start with the text.
            named => text_tier(conn, &q, &row, opts)?.or(named.copied()),
        };
        let Some(tier) = tier else { continue };
        out.push((row, tier));
    }
    out.sort_by(|(a, ta), (b, tb)| {
        ta.cmp(tb)
            .then_with(|| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()))
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    Ok(out)
}

/// How `row` matches the words and phrases of `q`, or `None` when some part matches nowhere.
fn text_tier(conn: &Connection, q: &Query, row: &Json, opts: Options) -> rusqlite::Result<Option<Tier>> {
    if q.is_empty() {
        return Ok(None);
    }
    let title = Field::new(row["title"].as_str().unwrap_or_default());
    let mut fields = vec![Field::new(row["description"].as_str().unwrap_or_default())];
    if opts.comments {
        let mut stmt = conn.prepare_cached("SELECT body FROM comments WHERE issue_id = ?1")?;
        for body in stmt.query_map([row["id"].as_str().unwrap_or_default()], |r| r.get::<_, Option<String>>(0))? {
            fields.push(Field::new(&body?.unwrap_or_default()));
        }
        let mut stmt = conn.prepare_cached("SELECT text FROM media_captions WHERE issue_id = ?1")?;
        for text in stmt.query_map([row["id"].as_str().unwrap_or_default()], |r| r.get::<_, Option<String>>(0))? {
            fields.push(Field::new(&text?.unwrap_or_default()));
        }
    }
    let mut in_title = 0;
    for t in &q.terms {
        if title.has_term(t) {
            in_title += 1;
        } else if !fields.iter().any(|f| f.has_term(t)) {
            return Ok(None);
        }
    }
    for p in &q.phrases {
        if title.has_phrase(p) {
            in_title += 1;
        } else if !fields.iter().any(|f| f.has_phrase(p)) {
            return Ok(None);
        }
    }
    let parts = q.terms.len() + q.phrases.len();
    Ok(Some(if in_title == parts {
        Tier::Title
    } else if in_title > 0 {
        Tier::PartTitle
    } else {
        Tier::Content
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_words_phrases_and_filler() {
        let q = Query::parse("the \"Board  view\" crash in Sync-engine \"unclosed quote");
        assert_eq!(q.terms, vec!["crash", "sync", "engine"]);
        assert_eq!(q.phrases, vec![vec!["board".to_string(), "view".into()], vec!["unclosed".into(), "quote".into()]]);
        assert_eq!(Query::parse("the of").terms, vec!["the", "of"], "only filler words: keep them");
        assert_eq!(split_key("tng12"), Some(("TNG".into(), "12".into())));
        assert_eq!(split_key("Tng 3"), Some(("TNG".into(), "3".into())));
        assert_eq!(split_key("TNG-12"), Some(("TNG".into(), "12".into())));
        assert_eq!(split_key("12"), None);
        assert_eq!(split_key("crash"), None);
    }
}
