//! Text embeddings for similarity: which existing issues read like this one.
//!
//! The built-in embedder is deterministic and runs on the server with no model or key: words
//! (lower-cased, stop words dropped, a light plural/verb stem) and word pairs are hashed
//! (FNV-1a) into a fixed-size signed vector, then normalised, so cosine similarity measures
//! shared vocabulary weighted towards rarer pairs. The same text always gives the same vector,
//! which is what the tests rely on. Vectors are cached per issue in `triage_ai_embeddings`,
//! keyed by the embedder (`SOURCE`) and a hash of the text, so an edit re-embeds only that issue
//! and a different embedder can sit alongside.

use rusqlite::{Connection, OptionalExtension, params};

pub const DIMS: usize = 256;
pub const SOURCE: &str = "hash-256-v1";

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "can", "do", "does", "for", "from", "has", "have", "i", "if", "in", "into", "is", "it", "its", "me", "my", "no", "not", "of", "on", "or", "our", "so", "that", "the",
    "their", "then", "there", "this", "to", "too", "up", "us", "was", "we", "were", "when", "which", "while", "will", "with", "you", "your",
];

fn stem(w: &str) -> String {
    for suffix in ["ing", "ed", "es", "s"] {
        if w.len() > suffix.len() + 3 && w.ends_with(suffix) {
            return w[..w.len() - suffix.len()].to_string();
        }
    }
    w.to_string()
}

/// The words of `text` that carry meaning, in order.
pub fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 && !STOP.contains(w))
        .map(stem)
        .collect()
}

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn add(v: &mut [f32], feature: &str, weight: f32) {
    let h = fnv1a(feature);
    let i = (h % DIMS as u64) as usize;
    let sign = if h >> 63 == 1 { -1.0 } else { 1.0 };
    v[i] += sign * weight;
}

/// The vector for `text` (all zeros for text without words).
pub fn embed(text: &str) -> Vec<f32> {
    let words = tokens(text);
    let mut v = vec![0f32; DIMS];
    for w in &words {
        add(&mut v, w, 1.0);
    }
    for pair in words.windows(2) {
        add(&mut v, &format!("{} {}", pair[0], pair[1]), 0.7);
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter_mut().for_each(|x| *x /= norm);
    }
    v
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// The text an issue is embedded from.
pub fn issue_text(title: &str, description: Option<&str>) -> String {
    // The title says most; it counts twice so a long description doesn't drown it.
    format!("{title}\n{title}\n{}", description.unwrap_or(""))
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS triage_ai_embeddings (
            issue_id TEXT NOT NULL,
            source TEXT NOT NULL,
            text_hash INTEGER NOT NULL,
            vector BLOB NOT NULL,
            PRIMARY KEY (issue_id, source)
        );",
    )
}

/// The cached vector for an issue, re-embedded when its text changed.
pub fn issue_vector(conn: &Connection, issue_id: &str, title: &str, description: Option<&str>) -> rusqlite::Result<Vec<f32>> {
    let text = issue_text(title, description);
    let hash = (fnv1a(&text) >> 1) as i64;
    let cached: Option<(i64, Vec<u8>)> = conn
        .query_row("SELECT text_hash, vector FROM triage_ai_embeddings WHERE issue_id = ?1 AND source = ?2", params![issue_id, SOURCE], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((h, blob)) = cached
        && h == hash
    {
        return Ok(from_blob(&blob));
    }
    let v = embed(&text);
    conn.execute(
        "INSERT INTO triage_ai_embeddings (issue_id, source, text_hash, vector) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (issue_id, source) DO UPDATE SET text_hash = excluded.text_hash, vector = excluded.vector",
        params![issue_id, SOURCE, hash, to_blob(&v)],
    )?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_text_gives_the_same_vector_and_close_texts_score_higher() {
        let a = embed("Sync drops offline edits after reconnect");
        assert_eq!(a, embed("Sync drops offline edits after reconnect"));
        let b = embed("Offline edits are dropped by sync on reconnect");
        let c = embed("Add dark mode to the settings page");
        assert!(cosine(&a, &b) > 0.4, "{}", cosine(&a, &b));
        assert!(cosine(&a, &c) < 0.15, "{}", cosine(&a, &c));
        assert!((cosine(&a, &a) - 1.0).abs() < 1e-5);
        assert!(embed("the a of").iter().all(|x| *x == 0.0));
    }
}
