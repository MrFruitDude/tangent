//! A workspace owner can bootstrap a private GitHub App without handling keys.
//! Registration and personal authorization are distinct, single-use browser flows.
use super::*;
use crate::auth::pages::{escape, page_with_script};
use axum::http::{HeaderValue, header};

fn is_admin(c: &Connection, user: &str) -> bool {
    crate::auth::role_of(c, user).ok().flatten().is_some_and(|r| crate::access::is_admin_role(&r))
}

fn can_register(st: &AuthState, user: &str) -> bool {
    st.config.github_oauth.is_none()
        && st.store.with_conn(|c| is_admin(c, user))
        && matches!(crate::github_app::host_by_domain(&st.store, "github.com"), Ok(None))
}

fn local(base: &str) -> Option<bool> {
    let url = reqwest::Url::parse(base).ok()?;
    if url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let loopback = matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]");
    match url.scheme() {
        "https" => Some(loopback),
        "http" if loopback => Some(true),
        _ => None,
    }
}

pub(crate) fn for_connector(store: &crate::Store, base: &str, user: &str, connector: &str) -> Result<String, String> {
    if !store.with_conn(|c| is_admin(c, user)) {
        return Err("A workspace admin needs to set up GitHub in Settings → Integrations first.".into());
    }
    if local(base).is_none() || !matches!(crate::github_app::host_by_domain(store, "github.com"), Ok(None)) {
        return Err("Check your server URL and GitHub App OAuth settings.".into());
    }
    let id = uuid::Uuid::parse_str(connector).map_err(|_| "Unknown connector")?;
    ticket_url(store, base.trim_end_matches('/'), user, true, Some(id)).map_err(|_| "Couldn’t start GitHub setup.".into())
}

pub async fn begin(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers).and_then(|_| crate::auth::admin(&st.store, &headers)) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !can_register(&st, &user) {
        return error(StatusCode::CONFLICT, "A GitHub App already exists. Check its OAuth settings under Manual setup.");
    }
    if local(&st.config.trusted_base()).is_none() {
        return error(StatusCode::BAD_REQUEST, "Set an HTTPS server URL or use a local loopback server.");
    }
    issue_ticket(&st, &user, true)
}

fn manifest(base: &str, loopback: bool) -> Json {
    let mut manifest = json!({
        "name": format!("Tangent {}", &crate::auth::secret("")[..12]),
        "url": base,
        "public": false,
        "redirect_url": format!("{base}{LINK_COOKIE_PATH}/registered"),
        "callback_urls": [format!("{base}{LINK_COOKIE_PATH}/callback"), crate::agent::connectors::redirect_uri(base)],
        "default_permissions": {"metadata":"read", "issues":"read", "pull_requests":"read", "checks":"read"},
        "hook_attributes": {"active":false,"url":"https://tangent.invalid/disabled"},
    });
    if !loopback {
        manifest["hook_attributes"] = json!({"active": true, "url":format!("{base}/api/github/webhook")});
        manifest["default_events"] = json!(["issues", "issue_comment", "pull_request", "pull_request_review", "check_suite", "check_run"]);
    }
    manifest
}

pub async fn page(State(st): State<AuthState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let flow = match claim_ticket(&st, &q, "setup_ticket", "manifest") {
        Ok(flow) => flow,
        Err(r) => return r,
    };
    let base = st.config.trusted_base();
    let Some(loopback) = local(&base).filter(|_| can_register(&st, &flow.user)) else {
        return notice(&st, StatusCode::FORBIDDEN, "Setup unavailable", "Check your workspace and GitHub settings.");
    };
    let detail = if loopback { "Use Refresh in Tangent to update repository access on this Mac." } else { "GitHub will send events to this server." };
    let body = format!(
        r#"<h1>Set up GitHub</h1>
        <p class="lede">Create a private, read-only GitHub App for <strong>{}</strong> on <strong>{}</strong>. Only continue if you administer this workspace and trust this server.</p>
        <form id="setup" method="post" action="https://github.com/settings/apps/new?state={}">
        <input type="hidden" name="manifest" value="{}">
        <label for="org">GitHub organization (optional)</label>
        <input id="org" placeholder="Leave blank for personal repositories" pattern="[a-zA-Z0-9\-]+" maxlength="39" autocomplete="off">
        <p class="note">A private app can access only repositories owned by the account that creates it. You choose which ones on GitHub. {detail}</p>
        <button class="primary" type="submit">Continue to GitHub</button></form>"#,
        escape(&flow.name),
        escape(&base),
        flow.state,
        escape(&manifest(&base, loopback).to_string())
    );
    // The org field stays local. The only form destination is github.com.
    let script = r#"const form = document.getElementById('setup');
        form.addEventListener('submit', () => {
            const org = document.getElementById('org').value;
            const dest = new URL(form.action);
            dest.pathname = (org ? '/organizations/' + encodeURIComponent(org) : '') + '/settings/apps/new';
            form.action = dest.href;
        });"#;
    let mut response = page_with_script(StatusCode::OK, "Set up GitHub", &st.config.server_name, &body, Some(json!({})), script);
    if let Some(csp) = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| HeaderValue::from_str(&s.replace("form-action 'none'", "form-action https://github.com")).ok())
    {
        response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    browser_page(&st, response, &flow.state, &flow.browser)
}

async fn convert(code: &str) -> Option<Json> {
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none()).build().ok()?;
    let res = client
        .post(format!("https://api.github.com/app-manifests/{code}/conversions"))
        .header("user-agent", "tangent-server")
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    serde_json::from_slice(&res.bytes().await.ok()?).ok()
}

pub async fn registered(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let state = q.get("state").map(String::as_str).unwrap_or_default();
    let (user, _) = match consume_state(&st, &headers, state, "manifest") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let result = if !can_register(&st, &user) {
        notice(&st, StatusCode::FORBIDDEN, "Setup unavailable", "Check your workspace permissions and app settings.")
    } else if let Some(code) = q
        .get("code")
        .filter(|v| !q.contains_key("error") && !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    {
        match convert(code).await {
            Some(value) => finish(&st, &headers, &user, &value, state.split_once('.').map(|(_, id)| id)),
            None => notice(
                &st,
                StatusCode::BAD_GATEWAY,
                "Couldn’t register GitHub",
                "Check your GitHub Apps before retrying. If the app was created, use Manual setup.",
            ),
        }
    } else {
        notice(&st, StatusCode::BAD_REQUEST, "Setup cancelled", "Start again in Tangent settings.")
    };
    clear_cookie(&st, state, result)
}

fn finish(st: &AuthState, headers: &HeaderMap, user: &str, value: &Json, connector: Option<&str>) -> Response {
    let Some(host) = crate::github_app::manifest_host(value, local(&st.config.trusted_base()) == Some(true)) else {
        return notice(st, StatusCode::BAD_GATEWAY, "Incomplete registration", "Check the app credentials on GitHub.");
    };
    let now = st.store.now_ms();
    let state = crate::auth::secret("ghs_");
    let browser = format!("{}{}", crate::auth::secret("ghb_"), crate::auth::secret(""));
    let Ok(key) = crate::connections::key(&st.store) else {
        return internal("GitHub credential store unavailable");
    };
    let saved = st.store.with_conn(|c| -> anyhow::Result<(String, Option<String>)> {
        let tx = c.unchecked_transaction()?;
        anyhow::ensure!(is_admin(&tx, user), "admin access required");
        anyhow::ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE provider='github' AND user_id IS NULL AND account='github.com')",
                [],
                |r| r.get::<_, bool>(0)
            )?,
            "GitHub is already configured"
        );
        crate::connections::save_in(
            &tx,
            &key,
            &crate::time::format_ts(now),
            &crate::connections::NewConnection {
                provider: "github",
                user_id: None,
                account: Some("github.com"),
                credentials: &host.credentials(),
                created_by: user,
            },
        )?;
        crate::audit::log(
            &tx,
            &crate::audit::Origin::from_headers(headers),
            now,
            "integration.github_host_saved",
            Some(user),
            None,
            json!({"domain":"github.com", "app_id":host.app_id}),
        )?;
        let who = tx.query_row("SELECT name,email FROM users WHERE id=?1", [user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if connector.is_none() {
            tx.execute(
                "INSERT INTO identity_links (state_hash,user_id,provider,expires_ms,stage,browser_hash) VALUES (?1,?2,'github',?3,'state',?4)",
                params![hash_token(&state), user, now + LINK_TTL_MS, hash_token(&browser)],
            )?;
        }
        tx.commit()?;
        Ok(who)
    });
    if saved.is_ok()
        && let Some(id) = connector
    {
        let base = st.config.trusted_base();
        let Ok(next) = crate::agent::connectors::github_ticket(&st.store, &base, user, id) else {
            return notice(st, StatusCode::CONFLICT, "GitHub App registered", "Return to the GitHub connector to authorize agent access.");
        };
        let body = format!(
            r#"<h1>GitHub App registered</h1>
            <p class="lede">First <a href="{}" target="_blank" rel="noopener noreferrer">choose repositories on GitHub</a>. Then return here to sign in for your agent.</p>
            <a class="primary" href="{}">Authorize GitHub for my agent</a>"#,
            escape(&host.add_org_url().unwrap_or_default()),
            escape(&next)
        );
        return crate::auth::pages::page(StatusCode::OK, "Connect GitHub", &st.config.server_name, &body, None);
    }
    match (saved, github_oauth(st)) {
        (Ok((name, email)), Some(gh)) => oauth_page(st, gh, name, email, state, browser),
        _ => notice(st, StatusCode::CONFLICT, "Couldn’t save the GitHub App", "Check your workspace settings before retrying."),
    }
}

pub(super) fn connected(st: &AuthState, user: &str, login: &str) -> Response {
    if st.store.with_conn(|c| is_admin(c, user))
        && let Some(url) = crate::github_app::host_by_domain(&st.store, "github.com").ok().flatten().and_then(|h| h.add_org_url())
    {
        let body = format!(
            r#"<h1>GitHub connected</h1><p class="lede">Signed in as <strong>@{}</strong>. Choose repositories on GitHub, then click Refresh in Tangent’s GitHub settings.</p><a class="primary" href="{}">Choose repositories</a>"#,
            escape(login),
            escape(&url)
        );
        return crate::auth::pages::page(StatusCode::OK, "GitHub connected", &st.config.server_name, &body, None);
    }
    notice(st, StatusCode::OK, "GitHub connected", &format!("Signed in as @{login}. You can close this window."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::auth::{AuthConfig, Mailer};
    use std::sync::Arc;

    #[test]
    fn conversion_persists_encrypted_app_and_continues_into_oauth() {
        let base = "http://127.0.0.1:17879";
        assert_eq!(local(base), Some(true));
        assert_eq!(local("http://untrusted.example"), None);
        assert_eq!(manifest(base, true)["hook_attributes"]["active"], false);
        let (mailer, _) = Mailer::capture();
        let st = AuthState { store: Arc::new(Store::open_memory().unwrap()), config: Arc::new(AuthConfig::new(None, base, mailer)) };
        let user = st.store.create_user("Test Admin", Some("admin@example.com"), "#123").unwrap();
        crate::auth::set_role(&st.store, &user, "owner").unwrap();
        let key = std::process::Command::new("openssl").args(["genrsa", "2048"]).output().unwrap();
        assert!(key.status.success());
        let value = json!({"id":424242,"slug":"test-app","pem":String::from_utf8(key.stdout).unwrap(),
            "client_id":"test-client","client_secret":"secret-value","webhook_secret":null});
        assert!(crate::github_app::manifest_host(&value, false).is_none());
        assert!(can_register(&st, &user));
        let response = finish(&st, &HeaderMap::new(), &user, &value, None);
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()["set-cookie"].to_str().unwrap().contains("HttpOnly"));
        assert!(!can_register(&st, &user));
        assert_eq!(github_oauth(&st).unwrap().client_id, "test-client");
        let sealed: String =
            st.store.with_conn(|c| c.query_row("SELECT credentials FROM integration_connections WHERE provider='github'", [], |r| r.get(0))).unwrap();
        assert!(!sealed.contains("secret-value") && !sealed.contains("PRIVATE KEY"));
        assert_eq!(finish(&st, &HeaderMap::new(), &user, &value, None).status(), StatusCode::CONFLICT);
    }
}
