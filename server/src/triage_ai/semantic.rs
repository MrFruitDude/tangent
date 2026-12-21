//! Similarity by meaning (AI-47): an embeddings model turns issue text into vectors, so issues
//! that describe the same problem in different words still come up as likely duplicates or
//! relations.
//!
//! An admin points similarity at one of the workspace's AI connections that speaks the OpenAI
//! embeddings API (`POST {base}/embeddings`; the `openai` and `openai_compatible` kinds, which
//! covers OpenAI, Ollama, vLLM and most self-hosted servers) and names the model
//! (`PUT /api/triage-ai/similarity {provider_id, model, min_similarity?}`, kept in `ai_settings`
//! under `triage_similarity`). Without one, the built-in embedder (`embed.rs`, shared wording)
//! is used, and a failing model falls back to it for that run.
//!
//! Vectors are cached per issue in `triage_ai_embeddings` under the source
//! `model:<connection>:<model>`, keyed by a hash of the text, so a run embeds only the issues
//! that are new or edited since. Only issues the run may compare with (`engine::source_teams`)
//! are ever sent.

use super::embed;
use super::engine::{self, IssueInfo, Similar};
use crate::Store;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

pub const SETTING: &str = "triage_similarity";
/// Below this cosine an issue isn't "similar" by meaning (embedding scores run higher than the
/// wording ones).
pub const DEFAULT_MIN: f32 = 0.55;
const BATCH: usize = 64;
const KINDS: &[&str] = &["openai", "openai_compatible"];

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub provider_id: String,
    pub model: String,
    pub min_similarity: f32,
}

pub fn choice(conn: &Connection) -> rusqlite::Result<Option<Choice>> {
    let Some(raw) = crate::ai::catalog::setting(conn, SETTING)? else { return Ok(None) };
    let v: Json = serde_json::from_str(&raw).unwrap_or(Json::Null);
    let (Some(p), Some(m)) = (v["provider_id"].as_str(), v["model"].as_str()) else { return Ok(None) };
    Ok(Some(Choice { provider_id: p.to_string(), model: m.to_string(), min_similarity: v["min_similarity"].as_f64().map(|x| x as f32).unwrap_or(DEFAULT_MIN) }))
}

/// What `GET /api/triage-ai/similarity` shows (never the key).
pub fn describe(conn: &Connection) -> rusqlite::Result<Json> {
    Ok(match choice(conn)? {
        Some(c) => {
            let name: Option<String> = conn.query_row("SELECT name FROM ai_providers WHERE id = ?1", [&c.provider_id], |r| r.get(0)).optional()?;
            json!({ "mode": "semantic", "provider_id": c.provider_id, "provider": name, "model": c.model, "min_similarity": c.min_similarity, "kinds": KINDS })
        }
        None => json!({ "mode": "wording", "provider_id": null, "provider": null, "model": null, "min_similarity": DEFAULT_MIN, "kinds": KINDS }),
    })
}

/// Save (or clear, with `provider_id: null`) the choice. Errors are for the person.
pub fn save(conn: &Connection, body: &Json) -> Result<Option<Choice>, String> {
    let provider = match body.get("provider_id") {
        None | Some(Json::Null) => {
            conn.execute("DELETE FROM ai_settings WHERE key = ?1", [SETTING]).map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Some(Json::String(p)) => p.trim().to_string(),
        Some(_) => return Err("provider_id must be a connection id or null".into()),
    };
    let kind: Option<String> = conn.query_row("SELECT kind FROM ai_providers WHERE id = ?1", [&provider], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
    match kind.as_deref() {
        None => return Err("no such AI connection".into()),
        Some(k) if !KINDS.contains(&k) => return Err("pick an OpenAI or OpenAI-compatible connection: they serve embeddings".into()),
        _ => {}
    }
    let model = body["model"].as_str().map(str::trim).filter(|m| !m.is_empty() && m.len() <= 200).ok_or("name the embeddings model, for example text-embedding-3-small")?.to_string();
    let min = match body.get("min_similarity") {
        None | Some(Json::Null) => DEFAULT_MIN,
        Some(v) => v.as_f64().filter(|x| (0.0..=1.0).contains(x)).ok_or("min_similarity must be between 0 and 1")? as f32,
    };
    let c = Choice { provider_id: provider, model, min_similarity: min };
    crate::ai::catalog::set_setting(conn, SETTING, &json!({ "provider_id": c.provider_id, "model": c.model, "min_similarity": c.min_similarity }).to_string()).map_err(|e| e.to_string())?;
    Ok(Some(c))
}

fn source(c: &Choice) -> String {
    format!("model:{}:{}", c.provider_id, c.model)
}

fn text_hash(text: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h >> 1) as i64
}

fn normalized(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

/// Ask the model for vectors, in order.
async fn embed_texts(store: &Store, cfg: &crate::ai::providers::Config, model: &str, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let url = format!("{}/embeddings", cfg.base()?);
    if cfg.source != "server" {
        crate::outbound::guard(store, &url).await.map_err(|e| format!("the connection's address can't be used: {e}"))?;
    }
    let mut out = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(BATCH) {
        let mut req = crate::ai::providers::client().post(&url).header("content-type", "application/json").body(json!({ "model": model, "input": chunk }).to_string());
        if let Some(k) = cfg.api_key.as_deref().filter(|k| !k.is_empty()) {
            req = req.bearer_auth(k);
        }
        let res = req.send().await.map_err(|_| "the embeddings model didn't answer".to_string())?;
        let status = res.status();
        if !status.is_success() {
            return Err(format!("the embeddings model answered {}", status.as_u16()));
        }
        let bytes = res.bytes().await.map_err(|_| "the embeddings model sent something unreadable".to_string())?;
        let body: Json = serde_json::from_slice(&bytes).map_err(|_| "the embeddings model sent something unreadable".to_string())?;
        let mut data: Vec<(usize, Vec<f32>)> = body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, d)| (d["index"].as_u64().map(|x| x as usize).unwrap_or(i), d["embedding"].as_array().into_iter().flatten().filter_map(|x| x.as_f64().map(|f| f as f32)).collect()))
            .collect();
        data.sort_by_key(|(i, _)| *i);
        if data.len() != chunk.len() || data.iter().any(|(_, v)| v.is_empty()) {
            return Err("the embeddings model sent the wrong number of vectors".into());
        }
        out.extend(data.into_iter().map(|(_, v)| normalized(v)));
    }
    Ok(out)
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Similar issues by meaning for a queued run: `None` when no embeddings model is set up.
pub async fn for_run(store: &Store, run_id: &str) -> Option<Result<(Vec<Similar>, String), String>> {
    let setup = store.with_conn(|c| -> rusqlite::Result<Option<(Choice, IssueInfo, Vec<IssueInfo>)>> {
        let Some(choice) = choice(c)? else { return Ok(None) };
        let issue_id: Option<String> = c.query_row("SELECT issue_id FROM triage_ai_runs WHERE id = ?1", [run_id], |r| r.get(0)).optional()?;
        let Some(issue) = issue_id.map(|i| engine::issue(c, &i)).transpose()?.flatten() else { return Ok(None) };
        let eff = super::settings::effective(c, &issue.team_id)?;
        let teams = engine::source_teams(c, &issue.team_id, &eff.scope)?;
        let pool = engine::pool(c, Some(&issue.id), &teams)?;
        Ok(Some((choice, issue, pool)))
    });
    let (choice, issue, pool) = match setup {
        Ok(Some(x)) => x,
        Ok(None) => return None,
        Err(e) => return Some(Err(e.to_string())),
    };
    Some(similar(store, &choice, &issue, pool).await.map(|s| (s, choice.model.clone())))
}

async fn similar(store: &Store, choice: &Choice, issue: &IssueInfo, pool: Vec<IssueInfo>) -> Result<Vec<Similar>, String> {
    let cfg = crate::ai::providers::config(store, &choice.provider_id).map_err(|e| e.to_string())?.ok_or("the AI connection for similarity is gone")?;
    let src = source(choice);
    let text_of = |i: &IssueInfo| embed::issue_text(&i.title, i.description.as_deref());
    // Cached vectors whose text hasn't changed; the rest are embedded now.
    let mut vectors: std::collections::HashMap<String, Vec<f32>> = std::collections::HashMap::new();
    let mut missing: Vec<(String, String, i64)> = vec![];
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            let mut stmt = c.prepare_cached("SELECT text_hash, vector FROM triage_ai_embeddings WHERE issue_id = ?1 AND source = ?2")?;
            for i in std::iter::once(issue).chain(pool.iter()) {
                let text = text_of(i);
                let h = text_hash(&text);
                let cached: Option<(i64, Vec<u8>)> = stmt.query_row(params![i.id, src], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
                match cached {
                    Some((ch, blob)) if ch == h => {
                        vectors.insert(i.id.clone(), from_blob(&blob));
                    }
                    _ => missing.push((i.id.clone(), text, h)),
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    if !missing.is_empty() {
        let texts: Vec<String> = missing.iter().map(|(_, t, _)| t.clone()).collect();
        let got = embed_texts(store, &cfg, &choice.model, &texts).await?;
        store
            .with_conn(|c| -> rusqlite::Result<()> {
                for ((id, _, h), v) in missing.iter().zip(got.iter()) {
                    c.execute(
                        "INSERT INTO triage_ai_embeddings (issue_id, source, text_hash, vector) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (issue_id, source) DO UPDATE SET text_hash = excluded.text_hash, vector = excluded.vector",
                        params![id, src, h, to_blob(v)],
                    )?;
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        for ((id, _, _), v) in missing.into_iter().zip(got) {
            vectors.insert(id, v);
        }
    }
    let Some(me) = vectors.get(&issue.id).cloned() else { return Ok(vec![]) };
    let mut out: Vec<Similar> = pool
        .into_iter()
        .filter_map(|i| {
            let v = vectors.get(&i.id)?;
            if v.len() != me.len() {
                return None;
            }
            let score = embed::cosine(&me, v).clamp(0.0, 1.0);
            (score >= choice.min_similarity).then_some(Similar { issue: i, score })
        })
        .collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(12);
    Ok(out)
}
