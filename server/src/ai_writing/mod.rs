//! The agent as a writer (wave 32 `ai-writing`): agent-drafted project updates (PROJ-59), AI
//! edits to pages marked in the margin (DOC-10), page import from other tools (DOC-16) and
//! release notes written from a release's issues (RLS-13).
//!
//! Every model call goes through the workspace's own AI connection (`ai::gateway`: sessions,
//! routing, spend limits and usage, each under its own feature id), as the person asking, and
//! follows the agent switches (`agent::enabled`, `agent::guests_blocked`). Workspace text sent
//! to the model is neutralized (`agent::neutralize`) and the model's answer is only ever text a
//! person reviews: a draft in the update composer, a marked edit they accept or reject, or a
//! release note they can edit.
//!
//! Routes:
//! - `POST /api/projects/{id}/update-draft {instruction?, draft?}` → `{body, health, model, since, sources}`
//! - `POST /api/documents/{id}/agent-edit {instruction, selection?, base_revision?}` → `{edit}`
//! - `GET /api/documents/{id}/agent-edits` → `{edits}`; `POST …/agent-edits/{edit}/accept|reject`
//! - `POST /api/documents/import {source?, filename, data (base64) | file_id, destination}` → report
//! - `POST /api/releases/notes/generate {release_id | release_ids | pipeline_id+from+to}` → `{note}`

pub mod doc_edit;
pub mod doc_import;
pub mod html;
pub mod release_notes;
pub mod update_draft;
pub mod zip;

use crate::Store;
use crate::auth::error;
use crate::compat::CompatState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};

/// Exports up to this size are read (base64 in JSON adds a third).
pub const MAX_IMPORT: usize = 40 << 20;

pub fn router(state: CompatState) -> Router {
    Router::new()
        .route("/api/projects/{id}/update-draft", post(update_draft::route))
        .route("/api/documents/{id}/agent-edit", post(doc_edit::edit_route))
        .route("/api/documents/{id}/agent-edits", get(doc_edit::list_route))
        .route("/api/documents/{id}/agent-edits/{edit}/{decision}", post(doc_edit::decide_route))
        .route("/api/documents/import", post(doc_import::route).layer(DefaultBodyLimit::max(MAX_IMPORT * 4 / 3 + 4096)))
        .route("/api/releases/notes/generate", post(release_notes::route))
        .with_state(state)
}

pub(crate) fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    doc_edit::migrate(conn)?;
    release_notes::migrate(conn)
}

/// A model answer.
pub struct Answer {
    pub text: String,
    pub model: String,
}

/// Whether `user` may use the agent at all: it is on, and guests are kept away when the
/// workspace says so. The message is for the person.
pub fn may_use(store: &Store, user: &str) -> Result<(), String> {
    store.with_conn(|c| {
        if !crate::agent::enabled(c) {
            return Err("The agent is switched off for this workspace.".to_string());
        }
        let guest = crate::auth::role_of(c, user).ok().flatten().is_none_or(|r| r == "guest");
        if guest && crate::agent::guests_blocked(c) {
            return Err("Guests can't use the agent in this workspace.".to_string());
        }
        Ok(())
    })
}

/// One model call as `user`, errors as the person should read them.
pub async fn ask_text(store: &Store, user: &str, team: Option<String>, feature: &str, system: String, prompt: String) -> Result<Answer, (StatusCode, String)> {
    may_use(store, user).map_err(|m| (StatusCode::FORBIDDEN, m))?;
    let run = crate::ai::gateway::Run { user_id: user.to_string(), team_id: team, feature: feature.into(), system: Some(system), prompt, ..Default::default() };
    use crate::ai::gateway::RunError;
    match crate::ai::gateway::start(store, run).await {
        Ok(o) => {
            let text = strip_fences(&o.text);
            if text.trim().is_empty() {
                return Err((StatusCode::BAD_GATEWAY, "The model gave no answer.".into()));
            }
            Ok(Answer { text, model: o.model })
        }
        Err(RunError::Blocked { blocked, .. }) => Err((StatusCode::PAYMENT_REQUIRED, blocked.message_for(Some(user)))),
        Err(RunError::Unavailable(m)) => Err((StatusCode::SERVICE_UNAVAILABLE, m)),
        Err(RunError::Provider { message, .. }) => Err((StatusCode::BAD_GATEWAY, message)),
        Err(RunError::Invalid(m)) => Err((StatusCode::BAD_REQUEST, m)),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("{e:?}"))),
    }
}

/// `ask_text` for a route.
pub async fn ask(store: &Store, user: &str, team: Option<String>, feature: &str, system: String, prompt: String) -> Result<Answer, Response> {
    ask_text(store, user, team, feature, system, prompt).await.map_err(|(s, m)| error(s, m))
}

/// A model that wraps its whole answer in a code fence gets it unwrapped.
pub fn strip_fences(text: &str) -> String {
    let t = text.trim();
    if t.starts_with("```") && t.ends_with("```") && t.len() > 6 {
        let inner = &t[3..t.len() - 3];
        let inner = inner.split_once('\n').map(|(first, rest)| if first.trim().chars().all(|c| c.is_ascii_alphanumeric()) { rest } else { inner }).unwrap_or(inner);
        return inner.trim_matches('\n').to_string();
    }
    text.trim_matches('\n').to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn fenced_answers_are_unwrapped() {
        assert_eq!(super::strip_fences("```markdown\n# A\n\nB\n```"), "# A\n\nB");
        assert_eq!(super::strip_fences("Plain `code` answer"), "Plain `code` answer");
    }
}
