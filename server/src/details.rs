//! Lean sync: the server is the only full copy. A lean client's bootstrap carries what lists,
//! boards, the sidebar and counts need; the heavy parts of one issue or page (its text, comments,
//! reactions, captions and agent activity) are read here when it is opened or about to be, and
//! text search over them runs here too. See "Lean sync" in docs/sync-protocol.md.
//!
//! - `GET /api/bootstrap?lean=true` answers `"lean": true` and leaves the heavy parts out.
//! - `POST /api/details {issues, documents}`: everything left out of up to 64 of them, as of `seq`.
//! - `POST /api/lookup {terms, phrases}` or `{contains}`: which issues and pages have that text.
//!
//! All of it is read under the caller's own access, by the same rules as the bootstrap.
use crate::access::Access;
use crate::api::{Actor, ApiError, AppState};
use crate::schema::{self, Entity};
use crate::store::row_to_json;
use axum::{Json, extract::State, http::StatusCode};
use rusqlite::{Connection, OptionalExtension, Params};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// The most issues and pages one request reads.
const BATCH: usize = 64;
/// A reply stops growing past this; what is left is named in `later`.
const REPLY_BYTES: usize = 2 << 20;
/// How many texts a search copies out of the database at a time.
const PAGE: usize = 200;
/// Snippets are sent for this many of the latest matches.
const SNIPPETS: usize = 200;

/// Comments of issues and pages load with them. The rest (on projects, initiatives and their
/// updates) are few and stay in the bootstrap.
const HEAVY_COMMENT: &str = "(issue_id IS NOT NULL OR document_id IS NOT NULL)";

/// Rows without `skip` and without nulls (a missing field reads as null). `marked` rows say that
/// their text was left out, so no client mistakes it for empty.
fn slim(conn: &Connection, entity: &Entity, skip: &str, clause: &str, params: impl Params) -> rusqlite::Result<Vec<Value>> {
    let all = conn.prepare_cached(&format!("SELECT * FROM {} LIMIT 0", entity.name))?;
    let columns: Vec<String> = all.column_names().filter(|c| *c != skip).map(str::to_string).collect();
    let mut stmt = conn.prepare_cached(&format!("SELECT {} FROM {} {clause}", columns.join(","), entity.name))?;
    let rows = stmt.query_map(params, |r| Ok(row_to_json(entity, &columns, r)))?;
    rows.map(|row| {
        row.map(|mut row| {
            strip(&mut row);
            if !skip.is_empty() {
                row["body_ref"] = Value::Bool(true);
            }
            row
        })
    })
    .collect()
}

fn strip(row: &mut Value) {
    if let Some(map) = row.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }
}

/// An entity's rows in a lean bootstrap, or `None` when it goes out whole.
pub(crate) fn bootstrap(conn: &Connection, entity: &Entity, viewer: Option<&str>) -> rusqlite::Result<Option<Vec<Value>>> {
    Ok(Some(match entity.name {
        "issues" => {
            let mut rows = slim(conn, entity, "description", "WHERE archived_at IS NULL", [])?;
            rows.extend(crate::store::archive::references(conn)?);
            rows
        }
        "documents" => slim(conn, entity, "body", "", [])?,
        "comments" => slim(conn, entity, "", &format!("WHERE NOT {HEAVY_COMMENT}"), [])?,
        "reactions" => slim(conn, entity, "", &format!("WHERE issue_id IS NULL AND (comment_id IS NULL OR comment_id NOT IN (SELECT id FROM comments WHERE {HEAVY_COMMENT}))"), [])?,
        // Private: only the viewer's own.
        "thread_subscriptions" => slim(conn, entity, "", &format!("WHERE (?1 IS NULL OR user_id = ?1) AND comment_id NOT IN (SELECT id FROM comments WHERE {HEAVY_COMMENT})"), [viewer])?,
        "media_captions" => vec![],
        "agent_activities" => slim(conn, entity, "", "WHERE session_id NOT IN (SELECT id FROM agent_sessions WHERE issue_id IS NOT NULL)", [])?,
        _ => return Ok(None),
    }))
}

/// Drops nulls from the rows a lean bootstrap sends whole.
pub(crate) fn strip_all(rows: &mut [Value]) {
    rows.iter_mut().for_each(strip);
}

#[derive(Deserialize, Default)]
pub(crate) struct Want {
    #[serde(default)]
    issues: Vec<String>,
    #[serde(default)]
    documents: Vec<String>,
    /// Comments whose issue or page is wanted: a link names only the comment.
    #[serde(default)]
    comments: Vec<String>,
}

fn size(rows: &[Value]) -> usize {
    rows.iter().filter_map(Value::as_object).map(|m| 400 + m.values().filter_map(Value::as_str).map(str::len).sum::<usize>()).sum()
}

/// Everything a lean bootstrap left out of one issue or page. `None`: gone, or not the caller's.
fn detail(conn: &Connection, access: &Access, actor: &str, entity: &'static Entity, id: &str) -> rusqlite::Result<Option<(Map<String, Value>, usize)>> {
    use crate::compat::db::rows;
    let mut root = access.filter_rows(conn, entity.name, rows(conn, entity, "WHERE id = ?1", [id])?)?;
    if root.is_empty() {
        return Ok(None);
    }
    // An archived issue's text goes through `/api/archive/issues`, as before.
    if entity.name == "issues" {
        root.iter_mut().for_each(crate::store::archive::refer);
    }
    let issue = entity.name == "issues";
    let on = if issue { "issue_id" } else { "document_id" };
    let mut parts: Vec<(&'static str, Vec<Value>)> = vec![(entity.name, root)];
    let mut add = |e: &'static Entity, clause: String| -> rusqlite::Result<()> {
        parts.push((e.name, access.filter_rows(conn, e.name, rows(conn, e, &clause, [id])?)?));
        Ok(())
    };
    add(&schema::COMMENTS, format!("WHERE {on} = ?1"))?;
    add(&schema::REACTIONS, format!("WHERE comment_id IN (SELECT id FROM comments WHERE {on} = ?1)"))?;
    if issue {
        add(&schema::REACTIONS, "WHERE issue_id = ?1".into())?;
        add(&crate::captions::MEDIA_CAPTIONS, "WHERE issue_id = ?1".into())?;
        add(&crate::agent_apps::AGENT_ACTIVITIES, "WHERE session_id IN (SELECT id FROM agent_sessions WHERE issue_id = ?1)".into())?;
    }
    // Private rows, which `access` doesn't look at: the caller's own and nobody else's.
    let follows = rows(conn, &schema::THREAD_SUBSCRIPTIONS, &format!("WHERE user_id = ?2 AND comment_id IN (SELECT id FROM comments WHERE {on} = ?1)"), [id, actor])?;
    parts.push((schema::THREAD_SUBSCRIPTIONS.name, access.filter_rows(conn, schema::THREAD_SUBSCRIPTIONS.name, follows)?));
    let mut out = Map::new();
    let mut bytes = 0;
    for (name, mut rows) in parts {
        strip_all(&mut rows);
        bytes += size(&rows);
        if let Some(Value::Array(have)) = out.get_mut(name) { have.extend(rows) } else { out.insert(name.into(), Value::Array(rows)); }
    }
    Ok(Some((out, bytes)))
}

impl Want {
    fn read(&self, conn: &Connection, actor: &str) -> rusqlite::Result<Value> {
        // One lock, so `seq` and the rows are the same moment.
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))?;
        let access = Access::for_user(conn, actor)?;
        let (mut details, mut missing, mut later, mut bytes) = (vec![], vec![], vec![], 0);
        let mut wanted: Vec<(&'static Entity, String)> = vec![];
        wanted.extend(self.issues.iter().map(|id| (&schema::ISSUES, id.clone())));
        wanted.extend(self.documents.iter().map(|id| (&crate::documents::DOCUMENTS, id.clone())));
        for id in &self.comments {
            let on: Option<(Option<String>, Option<String>)> = conn.prepare_cached("SELECT issue_id, document_id FROM comments WHERE id = ?1")?.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let on = match on {
                Some((Some(issue), _)) => Some((&schema::ISSUES, issue)),
                Some((_, Some(page))) => Some((&crate::documents::DOCUMENTS, page)),
                _ => None,
            };
            match on {
                // Which issue it is on is only for those who see that issue.
                Some((entity, id)) if !access.filter_rows(conn, entity.name, crate::compat::db::rows(conn, entity, "WHERE id = ?1", [&id])?)?.is_empty() => wanted.push((entity, id)),
                _ => missing.push(json!({ "entity": "comments", "id": id })),
            }
        }
        for (entity, id) in &wanted {
            let name = json!({ "entity": entity.name, "id": id });
            if bytes > REPLY_BYTES {
                later.push(name);
                continue;
            }
            match detail(conn, &access, actor, entity, id)? {
                Some((rows, size)) => {
                    bytes += size;
                    details.push(json!({ "entity": entity.name, "id": id, "rows": rows }));
                }
                None => missing.push(name),
            }
        }
        Ok(json!({ "seq": seq, "details": details, "missing": missing, "later": later }))
    }
}

pub(crate) async fn read(State(store): State<AppState>, Actor(actor): Actor, Json(want): Json<Want>) -> Result<Json<Value>, ApiError> {
    let ids = || want.issues.iter().chain(&want.documents).chain(&want.comments);
    if ids().count() > BATCH || ids().any(|id| id.is_empty() || id.len() > 64) {
        return Err(ApiError(StatusCode::BAD_REQUEST, json!({ "message": "Ask for at most 64 issues and pages." })));
    }
    run(move || store.with_conn(|conn| want.read(conn, &actor))).await
}

async fn run(f: impl FnOnce() -> rusqlite::Result<Value> + Send + 'static) -> Result<Json<Value>, ApiError> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(Json(v)),
        _ => Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": "Could not read this." }))),
    }
}

// MARK: Text lookup

/// What the client's own search leaves to the server: words (each matches a word that starts with
/// it or shares its stem), exact phrases, or one literal string.
#[derive(Deserialize, Default)]
pub(crate) struct Lookup {
    #[serde(default)]
    terms: Vec<String>,
    #[serde(default)]
    phrases: Vec<Vec<String>>,
    contains: Option<String>,
}

/// Lower case without accents, as `SearchText.fold` in TangentKit does for Latin letters.
fn fold(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    for c in c.to_lowercase() {
        out.push(match c {
            '\u{300}'..='\u{36f}' => continue,
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
            'ď' => 'd',
            'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
            'ĥ' => 'h',
            'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
            'ĵ' => 'j',
            'ķ' => 'k',
            'ĺ' | 'ļ' | 'ľ' => 'l',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
            'ŕ' | 'ŗ' | 'ř' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
            'ţ' | 'ť' | 'ț' => 't',
            'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'ŵ' => 'w',
            'ý' | 'ÿ' | 'ŷ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        });
    }
}

/// `Stemmer.stem` in TangentKit, rule for rule: both sides must agree on what a word matches.
fn stem(word: &str) -> String {
    if word.len() <= 3 || !word.is_ascii() {
        return word.into();
    }
    let mut w = word.to_string();
    let ends = |w: &str, s: &str| w.len() > s.len() && w.ends_with(s);
    let undouble = |w: &mut String| {
        let b = w.as_bytes();
        let n = b.len();
        if n >= 3 && b[n - 1] == b[n - 2] && !b"aeiouylsz".contains(&b[n - 1]) {
            w.pop();
        }
    };
    let cut = |w: &mut String, n: usize| w.truncate(w.len() - n);
    if ends(&w, "sses") {
        cut(&mut w, 2);
    } else if ends(&w, "ies") && w.len() > 4 {
        cut(&mut w, 3);
        w.push('y');
    } else if ["ches", "shes", "xes", "zes"].iter().any(|s| ends(&w, s)) {
        cut(&mut w, 2);
    } else if ends(&w, "s") && !ends(&w, "ss") && !ends(&w, "us") && !ends(&w, "is") {
        cut(&mut w, 1);
    }
    if ends(&w, "ing") && w.len() >= 6 {
        cut(&mut w, 3);
        undouble(&mut w);
    } else if ends(&w, "ed") && !ends(&w, "eed") && w.len() >= 5 {
        cut(&mut w, 2);
        undouble(&mut w);
    } else if ends(&w, "ly") && w.len() >= 6 {
        cut(&mut w, 2);
    }
    if ends(&w, "e") && w.len() >= 5 {
        w.pop();
    }
    if w.ends_with('y') && w.len() > 4 {
        w.pop();
        w.push('i');
    }
    w
}

struct Term {
    word: String,
    stem: String,
    /// What every word with this stem starts with (a stem's last letter can differ from the word's).
    root: String,
}

#[derive(Default)]
struct Hit {
    terms: HashSet<usize>,
    phrases: HashSet<usize>,
    snippet: Option<(&'static str, String)>,
}

impl Lookup {
    fn valid(&self) -> bool {
        let words = || self.terms.iter().chain(self.phrases.iter().flatten());
        match &self.contains {
            Some(text) => words().next().is_none() && (3..=500).contains(&text.len()),
            None => words().next().is_some() && words().count() <= 64 && words().all(|w| (1..=64).contains(&w.len())),
        }
    }

    /// Texts are copied a page at a time and searched without the database: everyone else's reads
    /// and writes wait for one page at most, never for a whole search.
    fn read(&self, store: &crate::Store, actor: &str) -> rusqlite::Result<Value> {
        let mut hits: [HashMap<String, Hit>; 2] = Default::default();
        let terms: Vec<Term> = self.terms.iter().map(|t| {
            let stem = stem(t);
            let root = stem.char_indices().last().filter(|(i, c)| *i > 0 && matches!(c, 'i' | 'y')).map_or(stem.as_str(), |(i, _)| &stem[..i]).to_string();
            Term { word: t.clone(), stem, root }
        }).collect();
        let phrases: Vec<String> = self.phrases.iter().map(|p| format!(" {} ", p.join(" "))).collect();
        // (issue, page, source, text); comments carry whichever they are on.
        let sources: [(&str, &str); 4] = [
            ("description", "SELECT rowid, id, NULL, description FROM issues"),
            ("comment", "SELECT rowid, issue_id, document_id, body FROM comments"),
            ("caption", "SELECT rowid, issue_id, NULL, text FROM media_captions"),
            ("body", "SELECT rowid, NULL, id, body FROM documents"),
        ];
        let mut scan = Scan::default();
        for (source, sql) in sources {
            let sql = format!("{sql} WHERE rowid > ?1 ORDER BY rowid LIMIT {PAGE}");
            let mut last = i64::MIN;
            loop {
                type Text = (i64, Option<String>, Option<String>, Option<String>);
                let page: Vec<Text> = store.with_conn(|conn| {
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let rows = stmt.query_map([last], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
                    rows.collect::<rusqlite::Result<_>>()
                })?;
                let Some(end) = page.last().map(|row| row.0) else { break };
                last = end;
                for (_, issue, document, text) in page {
                    let text = text.unwrap_or_default();
                    let text = text.as_str();
                    let (kind, id) = match (issue, document) {
                        (Some(issue), _) => (0, issue),
                        (_, Some(document)) => (1, document),
                        _ => continue,
                    };
                    let found = match &self.contains {
                        Some(needle) => if text.contains(needle.as_str()) { (vec![], vec![], None) } else { continue },
                        None => {
                            let found = scan.run(text, &terms, &phrases);
                            if found.0.is_empty() && found.1.is_empty() { continue }
                            found
                        }
                    };
                    let hit = hits[kind].entry(id).or_default();
                    hit.terms.extend(found.0);
                    hit.phrases.extend(found.1);
                    if hit.snippet.is_none() && let Some(at) = found.2 {
                        hit.snippet = Some((source, line_around(text, at)));
                    }
                }
            }
        }
        let [issues, documents] = hits;
        store.with_conn(|conn| {
            let access = Access::for_user(conn, actor)?;
            Ok(json!({ "issues": self.answer(conn, &access, &schema::ISSUES, issues)?, "documents": self.answer(conn, &access, &crate::documents::DOCUMENTS, documents)? }))
        })
    }

    /// The matches the caller may see, latest first.
    fn answer(&self, conn: &Connection, access: &Access, entity: &'static Entity, mut hits: HashMap<String, Hit>) -> rusqlite::Result<Vec<Value>> {
        let ids = json!(hits.keys().collect::<Vec<_>>()).to_string();
        let skip = if entity.name == "issues" { "description" } else { "body" };
        let live = if entity.name == "issues" { "AND trashed_at IS NULL" } else { "" };
        let rows = slim(conn, entity, skip, &format!("WHERE id IN (SELECT value FROM json_each(?1)) {live} ORDER BY updated_at DESC, id"), [ids])?;
        let rows = access.filter_rows(conn, entity.name, rows)?;
        Ok(rows.iter().filter_map(|r| r["id"].as_str()).enumerate().filter_map(|(n, id)| {
            let hit = hits.remove(id)?;
            let mut out = json!({ "id": id });
            if self.contains.is_none() {
                out["terms"] = json!(hit.terms);
                out["phrases"] = json!(hit.phrases);
                if n < SNIPPETS && let Some((source, text)) = hit.snippet {
                    out["snippet"] = json!({ "source": source, "text": text });
                }
            }
            Some(out)
        }).collect())
    }
}

/// Words of one text against the query, with its buffers reused from text to text.
#[derive(Default)]
struct Scan {
    word: String,
    norm: String,
}

impl Scan {
    /// Which terms and phrases are in `text`, and where the first match starts.
    fn run(&mut self, text: &str, terms: &[Term], phrases: &[String]) -> (Vec<usize>, Vec<usize>, Option<usize>) {
        let (mut found, mut first) = (vec![], None);
        self.word.clear();
        self.norm.clear();
        self.norm.push(' ');
        let mut start = 0;
        for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
            if c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c) {
                if self.word.is_empty() { start = i }
                fold(c, &mut self.word);
                continue;
            }
            if self.word.is_empty() { continue }
            for (n, t) in terms.iter().enumerate() {
                if !found.contains(&n) && (self.word.starts_with(&t.word) || self.word.starts_with(&t.root) && stem(&self.word) == t.stem) {
                    found.push(n);
                    first.get_or_insert(start);
                }
            }
            if !phrases.is_empty() {
                self.norm.push_str(&self.word);
                self.norm.push(' ');
            }
            self.word.clear();
        }
        let matched: Vec<usize> = phrases.iter().enumerate().filter(|(_, p)| self.norm.contains(p.as_str())).map(|(n, _)| n).collect();
        if first.is_none() && !matched.is_empty() {
            first = Some(0);
        }
        (found, matched, first)
    }
}

/// The line a match is on, cut to what a result row can show.
fn line_around(text: &str, at: usize) -> String {
    let from = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let to = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let mut start = at.saturating_sub(120).max(from);
    while !text.is_char_boundary(start) { start += 1 }
    text[start..to].chars().take(320).collect()
}

pub(crate) async fn lookup(State(store): State<AppState>, Actor(actor): Actor, Json(query): Json<Lookup>) -> Result<Json<Value>, ApiError> {
    if !query.valid() {
        return Err(ApiError(StatusCode::BAD_REQUEST, json!({ "message": "Supply 1–64 words, or a text of 3–500 bytes." })));
    }
    run(move || query.read(&store, &actor)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same pairs as TangentKit's search tests: client and server must agree.
    #[test]
    fn stems_like_the_apps() {
        for (word, want) in [("crashes", "crash"), ("crashing", "crash"), ("caches", "cach"), ("caching", "cach"), ("cached", "cach"), ("running", "run"), ("falling", "fall"), ("retries", "retri"), ("retry", "retri"), ("queries", "queri"), ("status", "status"), ("bus", "bus")] {
            assert_eq!(stem(word), want, "{word}");
        }
    }

    #[test]
    fn scans_words_stems_accents_and_phrases() {
        let term = |w: &str| { let s = stem(w); Term { word: w.into(), root: s.trim_end_matches(['i', 'y']).into(), stem: s } };
        let mut scan = Scan::default();
        let text = "First line\nThe résumé caches are RETRIED by a brown fox.";
        let (terms, phrases, at) = scan.run(text, &[term("resume"), term("caching"), term("retries"), term("absent")], &[" brown fox ".into(), " fox brown ".into()]);
        assert_eq!((terms, phrases), (vec![0, 1, 2], vec![0]));
        assert!(line_around(text, at.unwrap()).starts_with("The résumé"));
    }
}
