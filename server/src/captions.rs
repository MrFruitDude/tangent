//! Video captions (EDIT-26): captions for a video uploaded into an issue's description or one
//! of its comments, made on the uploader's Mac (Apple's Speech framework, on-device) and kept
//! on the server as a WebVTT sidecar file next to the video, with the spoken text synced so
//! search finds the issue by what is said in its videos.
//!
//! - `PUT /api/files/{video}/captions {issue_id, language, vtt}`: anyone who can see (and isn't
//!   a guest of) the issue whose description or comments embed `/api/files/{video}`. The video
//!   must be a video upload. The VTT is checked (header, cue times, at most 5,000 cues and
//!   256 KB), stored as its own file (`text/vtt`), and the synced `media_captions` row of that
//!   video in that issue (one row per video and issue, so each follows its own issue's
//!   visibility) gets the language, the cues and their text. Sending again replaces it and
//!   removes the replaced sidecar file.
//! - `DELETE /api/files/{video}/captions[?issue_id=]`: the same people remove it (every issue's
//!   captions of the video they may change, when no issue is named), sidecar included.
//! - Search (`search.rs`, and the apps' local index) reads `media_captions.text` like comments.
//! - The row is the server's own: sync writes to it are refused (`store::apply_one`).

use crate::Store;
use crate::access::{Access, Resolver};
use crate::auth::{error, internal, reply};
use crate::schema::{self, Entity, Field, Kind};
use crate::store::{read_row, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::put;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

const fn ro(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: false, required: false }
}

pub static MEDIA_CAPTIONS: Entity = Entity {
    name: "media_captions",
    fields: &[
        ro("issue_id", Kind::Text),
        ro("file_id", Kind::Text),
        ro("vtt_file_id", Kind::Text),
        ro("language", Kind::Text),
        // `[{start, end, text}]`, seconds.
        ro("cues", Kind::Json),
        ro("text", Kind::Text),
        ro("created_by", Kind::Text),
        ro("created_at", Kind::Text),
        ro("updated_at", Kind::Text),
    ],
};

pub const MAX_VTT: usize = 256 * 1024;
pub const MAX_CUES: usize = 5_000;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS media_captions (
           id TEXT PRIMARY KEY,
           issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
           file_id TEXT NOT NULL,
           vtt_file_id TEXT,
           language TEXT NOT NULL,
           cues TEXT NOT NULL DEFAULT '[]',
           text TEXT NOT NULL DEFAULT '',
           created_by TEXT,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS media_captions_issue ON media_captions(issue_id);
         CREATE UNIQUE INDEX IF NOT EXISTS media_captions_file_issue ON media_captions(file_id, issue_id);",
    )
}

/// Remove a sidecar file nothing else points at (its row; the blob when no file shares it).
fn drop_sidecar(store: &Store, id: &str) {
    let blob: Option<String> = store
        .with_conn(|c| -> rusqlite::Result<Option<String>> {
            let sha: Option<String> = c.query_row("SELECT sha256 FROM files WHERE id = ?1 AND content_type = 'text/vtt'", [id], |r| r.get(0)).optional()?;
            let Some(sha) = sha else { return Ok(None) };
            let used: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM media_captions WHERE vtt_file_id = ?1) OR EXISTS(SELECT 1 FROM attachments WHERE file_id = ?1)", [id], |r| r.get(0))?;
            if used {
                return Ok(None);
            }
            c.execute("DELETE FROM files WHERE id = ?1", [id])?;
            let shared: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM files WHERE sha256 = ?1)", [&sha], |r| r.get(0))?;
            Ok((!shared).then_some(sha))
        })
        .ok()
        .flatten();
    if let (Some(sha), Some(dir)) = (blob, store.files_dir()) {
        crate::files::remove_blobs(&dir, &[sha], store.file_key());
    }
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new().route("/api/files/{id}/captions", put(put_captions).delete(delete_captions)).with_state(store)
}

/// One cue of a WebVTT file.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// `hh:mm:ss.ttt` or `mm:ss.ttt` in seconds.
fn timestamp(s: &str) -> Option<f64> {
    let (clock, millis) = s.trim().split_once('.')?;
    if millis.len() != 3 || !millis.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<f64> = parts.iter().map(|p| p.parse().unwrap_or(0.0)).collect();
    let (h, m, sec) = if n.len() == 3 { (n[0], n[1], n[2]) } else { (0.0, n[0], n[1]) };
    if m >= 60.0 || sec >= 60.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + sec + millis.parse::<f64>().ok()? / 1000.0)
}

/// The cues of a WebVTT file, or why it isn't one.
pub fn parse_vtt(vtt: &str) -> Result<Vec<Cue>, String> {
    let vtt = vtt.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut blocks = vtt.split("\n\n");
    let header = blocks.next().unwrap_or_default();
    if !(header == "WEBVTT" || header.starts_with("WEBVTT ") || header.starts_with("WEBVTT\n") || header.starts_with("WEBVTT\t")) {
        return Err("captions must be a WebVTT file (starting with WEBVTT)".into());
    }
    let mut cues = vec![];
    for block in blocks {
        let lines: Vec<&str> = block.lines().filter(|l| !l.trim().is_empty()).collect();
        let Some(at) = lines.iter().position(|l| l.contains("-->")) else {
            if lines.first().is_some_and(|l| l.starts_with("NOTE") || l.starts_with("STYLE") || l.starts_with("REGION")) || lines.is_empty() {
                continue;
            }
            return Err("a caption block has no timing line (start --> end)".into());
        };
        let (a, b) = lines[at].split_once("-->").unwrap_or_default();
        let end_part = b.split_whitespace().next().unwrap_or_default();
        let (Some(start), Some(end)) = (timestamp(a), timestamp(end_part)) else { return Err(format!("unreadable cue time: {}", lines[at].trim())) };
        if end < start {
            return Err(format!("a cue ends before it starts: {}", lines[at].trim()));
        }
        let text = lines[at + 1..].join("\n").trim().to_string();
        if !text.is_empty() {
            cues.push(Cue { start, end, text });
        }
        if cues.len() > MAX_CUES {
            return Err(format!("at most {MAX_CUES} cues"));
        }
    }
    Ok(cues)
}

/// Strip the WebVTT voice and style tags (`<v Ada>`, `<i>`) from cue text.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

fn is_video(content_type: &str, filename: &str) -> bool {
    content_type.starts_with("video/")
        || ["mp4", "mov", "m4v", "webm"].contains(&filename.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str())
}

/// Whether `user` may add captions to the issue: they see it and aren't a guest.
fn may_caption(c: &Connection, user: &str, issue: &Json) -> rusqlite::Result<bool> {
    if crate::auth::role_of(c, user)?.is_none_or(|r| r == "guest") {
        return Ok(false);
    }
    let access = Access::for_user(c, user)?;
    Ok(access.sees(&Resolver::new(c).scope("issues", issue)?))
}

/// Whether the issue's description or one of its comments embeds the file.
fn embeds(c: &Connection, issue: &Json, file: &str) -> rusqlite::Result<bool> {
    let needle = format!("/api/files/{file}");
    if issue["description"].as_str().unwrap_or_default().contains(&needle) {
        return Ok(true);
    }
    let pattern = format!("%{needle}%");
    c.query_row("SELECT COUNT(*) > 0 FROM comments WHERE issue_id = ?1 AND body LIKE ?2", params![issue["id"].as_str().unwrap_or_default(), pattern], |r| r.get(0))
}

type Check = Result<(String, Json, String), Response>;

/// The caller, the issue and the video's file name, or the refusal.
fn check(store: &Store, headers: &HeaderMap, file: &str, issue_id: &str) -> Check {
    let user = crate::auth::signed_in(store, headers)?;
    let res = store.with_conn(|c| -> rusqlite::Result<Check> {
        let video: Option<(String, String)> = c.query_row("SELECT content_type, filename FROM files WHERE id = ?1", [file], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((ct, name)) = video else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such file"))) };
        let Some(issue) = read_row(c, &schema::ISSUES, issue_id)? else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such issue"))) };
        if !may_caption(c, &user, &issue)? {
            return Ok(Err(error(StatusCode::NOT_FOUND, "no such issue")));
        }
        if !is_video(&ct, &name) {
            return Ok(Err(error(StatusCode::BAD_REQUEST, "only videos get captions")));
        }
        if !embeds(c, &issue, file)? {
            return Ok(Err(error(StatusCode::BAD_REQUEST, "the video isn't in this issue's description or comments")));
        }
        Ok(Ok((user, issue, name)))
    });
    res.unwrap_or_else(|e| Err(internal(e)))
}

async fn put_captions(State(store): State<Arc<Store>>, headers: HeaderMap, Path(file): Path<String>, bytes: Bytes) -> Response {
    let b: Json = match serde_json::from_slice(&bytes) {
        Ok(v @ Json::Object(_)) => v,
        _ => return error(StatusCode::BAD_REQUEST, "body must be a JSON object {issue_id, language, vtt}"),
    };
    let Some(issue_id) = b["issue_id"].as_str() else { return error(StatusCode::BAD_REQUEST, "issue_id is required") };
    let (user, issue, video_name) = match check(&store, &headers, &file, issue_id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let language = b["language"].as_str().unwrap_or("en").trim().to_string();
    if language.is_empty() || language.len() > 35 || !language.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return error(StatusCode::BAD_REQUEST, "language must be a language tag such as en-US");
    }
    let vtt = b["vtt"].as_str().unwrap_or_default();
    if vtt.len() > MAX_VTT {
        return error(StatusCode::PAYLOAD_TOO_LARGE, format!("captions can be at most {MAX_VTT} bytes"));
    }
    let cues = match parse_vtt(vtt) {
        Ok(c) => c,
        Err(why) => return error(StatusCode::BAD_REQUEST, why),
    };
    // The sidecar: the WebVTT file itself, stored like any upload.
    let stem = video_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&video_name);
    let sidecar = match crate::files::save(&store, vtt.as_bytes(), "text/vtt", &format!("{stem}.vtt"), Some(&user)) {
        Ok(f) => f["id"].as_str().unwrap_or_default().to_string(),
        Err((s, m)) => return error(s, m),
    };
    let text = cues.iter().map(|c| plain(&c.text)).collect::<Vec<_>>().join("\n");
    let cue_json: Vec<Json> = cues.iter().map(|c| json!({ "start": c.start, "end": c.end, "text": plain(&c.text) })).collect();
    let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
    // One row per video and issue: a second issue embedding the same video gets its own
    // captions, each following its own issue's visibility.
    let written = store.write_internal(&user, |tx, ctx| -> rusqlite::Result<(Option<Json>, Option<String>)> {
        let ts = ctx.ts.clone();
        let existing: Option<(String, Option<String>)> =
            tx.query_row("SELECT id, vtt_file_id FROM media_captions WHERE file_id = ?1 AND issue_id = ?2", params![file, issue_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let (id, old_sidecar) = match existing {
            Some((id, old)) => {
                tx.execute(
                    "UPDATE media_captions SET vtt_file_id = ?2, language = ?3, cues = ?4, text = ?5, created_by = ?6, updated_at = ?7 WHERE id = ?1",
                    params![id, sidecar, language, Json::Array(cue_json.clone()).to_string(), text, user, ts],
                )?;
                (id, old.filter(|o| *o != sidecar))
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO media_captions (id, issue_id, file_id, vtt_file_id, language, cues, text, created_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                    params![id, issue_id, file, sidecar, language, Json::Array(cue_json.clone()).to_string(), text, user, ts],
                )?;
                (id, None)
            }
        };
        record(tx, ctx, &MEDIA_CAPTIONS, &id, None)?;
        Ok((read_row(tx, &MEDIA_CAPTIONS, &id)?, old_sidecar))
    });
    match written {
        Ok((Some(row), old)) => {
            if let Some(old) = old {
                drop_sidecar(&store, &old);
            }
            reply(StatusCode::OK, row)
        }
        Ok((None, _)) => internal("the captions disappeared"),
        Err(e) => internal(e),
    }
}

async fn delete_captions(State(store): State<Arc<Store>>, headers: HeaderMap, Path(file): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    // The issues whose captions of this video go: the one named, or every one the caller may
    // change (others' private issues are left alone, and unseen ones look absent).
    let issues: Vec<String> = match q.get("issue_id") {
        Some(i) => vec![i.clone()],
        None => match store.with_conn(|c| c.prepare("SELECT issue_id FROM media_captions WHERE file_id = ?1 ORDER BY issue_id")?.query_map([&file], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()) {
            Ok(v) => v,
            Err(e) => return internal(e),
        },
    };
    let mut allowed: Vec<(String, String)> = vec![];
    let mut first_refusal = None;
    for issue in &issues {
        match check(&store, &headers, &file, issue) {
            Ok((user, _, _)) => allowed.push((user, issue.clone())),
            Err(r) => first_refusal = first_refusal.or(Some(r)),
        }
    }
    let Some(user) = allowed.first().map(|a| a.0.clone()) else {
        return first_refusal.unwrap_or_else(|| error(StatusCode::NOT_FOUND, "this video has no captions"));
    };
    let done = store.write_internal(&user, |tx, ctx| -> rusqlite::Result<(Vec<String>, Vec<String>)> {
        let (mut deleted, mut sidecars) = (vec![], vec![]);
        for (_, issue) in &allowed {
            let row: Option<(String, Option<String>)> =
                tx.query_row("SELECT id, vtt_file_id FROM media_captions WHERE file_id = ?1 AND issue_id = ?2", params![file, issue], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let Some((id, sidecar)) = row else { continue };
            tx.execute("DELETE FROM media_captions WHERE id = ?1", [&id])?;
            // The row's issue never changes, so the delete takes the scope of its last op:
            // exactly the replicas that hold it.
            record(tx, ctx, &MEDIA_CAPTIONS, &id, None)?;
            deleted.push(id);
            sidecars.extend(sidecar);
        }
        Ok((deleted, sidecars))
    });
    match done {
        Ok((deleted, _)) if deleted.is_empty() => error(StatusCode::NOT_FOUND, "this video has no captions"),
        Ok((deleted, sidecars)) => {
            for s in sidecars {
                drop_sidecar(&store, &s);
            }
            reply(StatusCode::OK, json!({ "deleted": deleted }))
        }
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webvtt_cues_are_read_and_bad_files_refused() {
        let cues = parse_vtt("WEBVTT\n\n1\n00:00.000 --> 00:02.500\nThe sync banner <i>flickers</i>\n\nNOTE a note\n\n00:00:02.500 --> 00:00:05.000 align:start\n<v Ada>after the laptop wakes up\n").unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start, 0.0);
        assert_eq!(cues[0].end, 2.5);
        assert_eq!(plain(&cues[1].text), "after the laptop wakes up");
        assert!(parse_vtt("1\n00:00.000 --> 00:01.000\nhi").is_err());
        assert!(parse_vtt("WEBVTT\n\n00:02.000 --> 00:01.000\nbackwards").is_err());
        assert!(parse_vtt("WEBVTT\n\nno timing here").is_err());
        assert!(parse_vtt("WEBVTT\n\n00:61.000 --> 00:62.000\nbad").is_err());
    }
}
