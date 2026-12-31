//! Connect GitHub with a sign-in the person already has: the GitHub CLI's on their Mac, or a token
//! they paste. One request, no GitHub App, no browser and no webhook, so it works on a server
//! GitHub can't reach. T3 Code signs in the same way (`GitHubCredentials.ts`, MIT License,
//! Copyright (c) 2026 T3 Tools Inc.).
//!
//! The token is checked with GitHub, then sealed with the server's key (`connections.rs`). It is
//! never logged, never put in the audit log and never sent back.
use super::*;
use crate::pr_detail::call_full;

const VIA: &[&str] = &["gh", "token"];

/// `POST /api/account/identities/github/token` `{token, via: gh|token}`: `{identities, login}`.
pub async fn connect(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| crate::auth::role_of(c, &user)) {
        Ok(Some(role)) if role != "guest" => {}
        Ok(_) => return error(StatusCode::FORBIDDEN, "Only workspace members can connect GitHub."),
        Err(e) => return internal(e),
    }
    let input = match json_body(&body, "send a JSON object with the `token`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let token = input.get("token").and_then(Json::as_str).map(str::trim).unwrap_or_default();
    let via = input.get("via").and_then(Json::as_str).filter(|v| VIA.contains(v)).unwrap_or("token");
    if token.is_empty() || token.len() > 512 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return error(StatusCode::BAD_REQUEST, "That isn’t a GitHub token. Copy it again from GitHub.");
    }
    let Some(host) = crate::pr_detail::person_host(&st.store, "github.com") else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "GitHub credentials can’t be read on this server. Ask whoever runs it to check its key file.");
    };
    let (me, answer) = match call_full(&st.store, None, token, reqwest::Method::GET, &format!("{}/user", host.api_url), "application/vnd.github+json", None).await {
        Ok(v) => v,
        Err(e) => {
            return match e.status {
                Some(401) if via == "gh" => error(StatusCode::BAD_REQUEST, "GitHub doesn’t accept this Mac’s sign-in any more. Run “gh auth login” in Terminal, then connect again."),
                Some(401) => error(StatusCode::BAD_REQUEST, "GitHub doesn’t accept this token. Create a new one and paste it again."),
                Some(403 | 429) => error(StatusCode::TOO_MANY_REQUESTS, "GitHub is limiting requests. Try again in a few minutes."),
                _ => error(StatusCode::BAD_GATEWAY, "Your Tangent server couldn’t reach GitHub. Check its internet connection, then try again."),
            };
        }
    };
    // Classic and CLI tokens list what they may do; fine-grained ones don't.
    if let Some(scopes) = answer.get("x-oauth-scopes").and_then(|v| v.to_str().ok()).filter(|s| !s.trim().is_empty())
        && !scopes.split(',').any(|s| matches!(s.trim(), "repo" | "public_repo"))
    {
        let fix = if via == "gh" { "Run “gh auth refresh -s repo” in Terminal, then connect again." } else { "Create one with the “repo” permission." };
        return error(StatusCode::BAD_REQUEST, format!("This sign-in can’t read pull requests. {fix}"));
    }
    let (Some(external), Some(login)) = (me["id"].as_i64().map(|n| n.to_string()), me["login"].as_str().filter(|l| !l.is_empty())) else {
        return error(StatusCode::BAD_GATEWAY, "GitHub didn’t say whose sign-in this is. Try again in a moment.");
    };
    let saved = save_identity(&st, &headers, &user, &Linked { external: &external, login, token: &json!({ "access_token": token }), domain: "github.com", via });
    match saved {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::CONFLICT, format!("@{login} is already connected to someone else in this workspace. They can disconnect it in their settings.")),
        Err(e) => {
            tracing::warn!("could not save a GitHub sign-in: {e}");
            return error(StatusCode::INTERNAL_SERVER_ERROR, "Tangent couldn’t save your GitHub sign-in. Ask whoever runs the server to check its key file, then try again.");
        }
    }
    match st.store.with_conn(|c| identities_json(c, &user)) {
        Ok(list) => reply(StatusCode::OK, json!({ "identities": list, "login": login })),
        Err(e) => internal(e),
    }
}
