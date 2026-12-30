//! The Tangent agent on a person's own subscription: Claude Code, Codex or another coding agent
//! that the Mac app runs on their computer. The model runs there and never here; this module only
//! lets that program reach `/mcp` as the person, for a short while.
//!
//! - `POST /api/agent/local-session {provider, model?, effort?, harness?, machine?}` gives a token
//!   and the agent identity it writes as. `DELETE /api/agent/local-session`, sent with that token,
//!   ends it.
//! - The token works on `/mcp` only: not on the sync API, `/graphql` or anything that mints keys.
//!   It lasts [`TTL_MS`], and ends early when the person signs out of the app that asked for it,
//!   is suspended, or may no longer use agents.
//! - Everything written with it is signed by the agent (`agent_identity`), whether or not the model
//!   introduces itself. A person has one such agent per provider, such as "Claude for Sam".

use super::{St, body_json, refusal};
use crate::agent_identity::{self, Writer};
use crate::auth::{error, internal};
use crate::compat::{Caller, Credential};
use crate::store::{Store, hash_token};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

/// How long a token works. The app starts its agent again with a new one before that.
pub const TTL_MS: i64 = 2 * 3600 * 1000;
const PREFIX: &str = "tangent_agent_";
/// Tokens one person can hold at once: one per open chat, with room to spare.
const MAX_LIVE: i64 = 40;

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_local_sessions (
           token_hash TEXT PRIMARY KEY,
           -- The sign-in that asked for it. Signing out ends both.
           parent_hash TEXT NOT NULL,
           user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
           agent_id TEXT NOT NULL REFERENCES agent_identities(id) ON DELETE CASCADE,
           expires_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS agent_local_sessions_user ON agent_local_sessions(user_id);",
    )
}

pub(super) fn routes() -> Router<St> {
    Router::new().route("/api/agent/local-session", post(start).delete(end))
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    Some(raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer "))?.trim())
}

/// Who a local agent's token on `/mcp` works for, and the agent it writes as.
pub fn caller(store: &Store, headers: &HeaderMap) -> Option<(Caller, Writer)> {
    let token = bearer(headers).filter(|t| t.starts_with(PREFIX))?;
    let now = store.now_ms();
    let (user, agent) = store.with_conn(|c| {
        let row: Option<(String, String)> = c
            .query_row(
                "SELECT s.user_id, s.agent_id FROM agent_local_sessions s JOIN users u ON u.id = s.user_id \
                 WHERE s.token_hash = ?1 AND s.expires_ms > ?2 AND u.active = 1 AND u.kind = 'person' \
                 AND EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = s.parent_hash AND t.user_id = s.user_id)",
                params![hash_token(token), now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        row.filter(|(user, _)| refusal(c, user).is_none())
    })?;
    let caller = Caller { user_id: user.clone(), scopes: Some(vec!["read".into(), "write".into()]), credential: Credential::ScopedKey, teams: None };
    Some((caller, Writer { id: agent, owner: user }))
}

/// Names for the agent, best first: "Claude for Sam", then ones nobody else can have.
fn names(provider: &str, person: &str) -> Vec<String> {
    let first = person.split_whitespace().next().unwrap_or_default();
    let mut out = vec![format!("{provider} for {first}"), format!("{provider} for {}", person.trim())];
    out.extend((2..50).map(|n| format!("{provider} for {first} {n}")));
    // A name in another alphabet can't stand beside the provider's.
    out.extend((1..50).map(|n| format!("{provider} in Tangent {n}")));
    out.retain(|n| n.chars().count() <= 60);
    out
}

/// `POST /api/agent/local-session`
async fn start(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match super::agent_user(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let provider = body["provider"].as_str().map(str::trim).unwrap_or_default();
    if provider.is_empty() || provider.chars().count() > 30 || !crate::mcp_auth::readable_name(provider) {
        return error(StatusCode::BAD_REQUEST, "provider must name the agent, such as Claude");
    }
    let Some(parent) = bearer(&headers).map(hash_token) else { return error(StatusCode::UNAUTHORIZED, "sign in first") };
    let person: String = match st.store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [&user], |r| r.get(0))) {
        Ok(n) => n,
        Err(e) => return internal(e),
    };
    let mut args = Map::new();
    // One agent per person and provider, found again by this key.
    args.insert("session".into(), json!(format!("tangent-app:{}", provider.to_lowercase())));
    args.insert("about".into(), json!("Answers in the agent panel"));
    for key in ["model", "effort", "harness", "machine"] {
        if let Some(v) = body[key].as_str() {
            args.insert(key.into(), json!(v));
        }
    }
    let mut made = Err("no name is free for this agent".to_string());
    for name in names(provider, &person) {
        args.insert("name".into(), json!(name));
        made = agent_identity::introduce(&st.store, &user, &args);
        if made.is_ok() {
            break;
        }
    }
    let agent = match made {
        Ok(a) => a,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let token = crate::compat::oauth::random(PREFIX);
    let now = st.store.now_ms();
    let expires = now + TTL_MS;
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM agent_local_sessions WHERE expires_ms <= ?1 OR NOT EXISTS (SELECT 1 FROM tokens t WHERE t.token_hash = parent_hash)", [now])?;
        tx.execute(
            "INSERT INTO agent_local_sessions (token_hash, parent_hash, user_id, agent_id, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![hash_token(&token), parent, user, agent["agent"].as_str(), expires],
        )?;
        tx.execute(
            "DELETE FROM agent_local_sessions WHERE user_id = ?1 AND token_hash NOT IN (SELECT token_hash FROM agent_local_sessions WHERE user_id = ?1 ORDER BY expires_ms DESC, rowid DESC LIMIT ?2)",
            params![user, MAX_LIVE],
        )?;
        tx.commit()
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let out: Value = json!({ "token": token, "agent": agent["agent"], "name": agent["name"], "expires_at": crate::time::format_ts(expires) });
    (StatusCode::CREATED, Json(out)).into_response()
}

/// `DELETE /api/agent/local-session`, with the token itself.
async fn end(State(st): State<St>, headers: HeaderMap) -> Response {
    let Some(token) = bearer(&headers).filter(|t| t.starts_with(PREFIX)) else { return error(StatusCode::UNAUTHORIZED, "send the token to end") };
    match st.store.with_conn(|c| c.execute("DELETE FROM agent_local_sessions WHERE token_hash = ?1", [hash_token(token)])) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}
