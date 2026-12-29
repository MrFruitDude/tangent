//! The page at the server's own address, which says how to connect, and the two small pages people
//! reach from an email: accept an invite (`/invite/{code}`) and sign in with a link
//! (`/auth/email/{token}`). Each is self-contained HTML. Opening a page changes
//! nothing; its button POSTs to the API, so mail scanners that prefetch links cannot use them
//! up. The result shows the server URL and the new token once, with a `tangent://connect` link.
//!
//! The URL holds a secret, so pages are sent with `Referrer-Policy: no-referrer`, `no-store`
//! and a CSP that allows only this page's nonce-tagged script and same-origin requests.

use super::AuthState;
use super::email::login_by_link;
use super::invites::pending_by_code;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// JSON safe to place inside a `<script type="application/json">` element.
fn script_json(v: &serde_json::Value) -> String {
    v.to_string().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
}

const STYLE: &str = r#"
:root {
  --ground: #f4f5f6; --panel: #ffffff; --ink: #17181b; --muted: #62666d; --line: #e1e2e5;
  --accent: #6e79d6; --accent-ink: #ffffff; --ok: #27a644; --err: #d93f45;
  color-scheme: light dark;
}
@media (prefers-color-scheme: dark) {
  :root { --ground: #101113; --panel: #17181b; --ink: #f7f8f8; --muted: #8a8f98; --line: #2a2c30; --err: #f2777b; }
}
* { box-sizing: border-box; }
body {
  margin: 0; min-height: 100vh; display: grid; place-items: center; padding: 24px 16px;
  background: var(--ground); color: var(--ink);
  font: 15px/1.5 -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI", system-ui, sans-serif;
}
main { width: 100%; max-width: 26rem; background: var(--panel); border: 1px solid var(--line); border-radius: 14px; padding: 28px; }
.mark { display: flex; align-items: center; gap: 10px; color: var(--muted); font-size: 13px; margin: 0 0 22px; }
.mark svg { flex: none; }
h1 { font-size: 22px; line-height: 1.25; letter-spacing: -0.01em; margin: 0 0 8px; font-weight: 650; }
p { margin: 0 0 16px; }
.lede { color: var(--muted); }
.lede strong { color: var(--ink); font-weight: 560; }
label { display: block; font-size: 13px; font-weight: 560; margin: 0 0 6px; }
input {
  width: 100%; font: inherit; color: inherit; background: transparent;
  border: 1px solid var(--line); border-radius: 8px; padding: 9px 11px; margin: 0 0 16px;
}
button, .primary {
  display: inline-flex; justify-content: center; align-items: center; width: 100%;
  font: inherit; font-weight: 560; text-decoration: none; cursor: pointer;
  border: 0; border-radius: 8px; padding: 10px 14px; background: var(--accent); color: var(--accent-ink);
}
button:disabled { opacity: .6; cursor: progress; }
input:focus-visible, button:focus-visible, .primary:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.err { color: var(--err); font-size: 14px; margin: 12px 0 0; }
.done h1 { display: flex; align-items: center; gap: 8px; }
.done h1::before { content: ""; width: 10px; height: 10px; border-radius: 50%; background: var(--ok); }
.key { margin: 20px 0 8px; border: 1px solid var(--line); border-radius: 10px; overflow: hidden; }
.key div { padding: 10px 12px; }
.key div + div { border-top: 1px solid var(--line); }
.key span { display: block; font-size: 12px; color: var(--muted); }
.key code { font: 13px/1.4 ui-monospace, "SF Mono", Menlo, monospace; overflow-wrap: anywhere; user-select: all; }
.note { color: var(--muted); font-size: 13px; margin: 8px 0 0; }
.note a { color: inherit; }
[hidden] { display: none !important; }
"#;

const SCRIPT: &str = r#"
const data = JSON.parse(document.getElementById('data').textContent);
const form = document.getElementById('go');
const err = document.getElementById('err');
form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const button = form.querySelector('button');
  button.disabled = true;
  err.hidden = true;
  const body = data.token ? { token: data.token } : { name: document.getElementById('name').value };
  try {
    const res = await fetch(data.endpoint, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
    const out = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error((out.error && out.error.message) || 'The server did not answer. Try again.');
    document.getElementById('start').hidden = true;
    document.getElementById('done').hidden = false;
    document.getElementById('server').textContent = out.server;
    document.getElementById('token').textContent = out.token;
    document.getElementById('open').href = out.connect_url;
    document.getElementById('open').focus();
  } catch (e) {
    err.textContent = e.message;
    err.hidden = false;
    button.disabled = false;
  }
});
"#;

const MARK: &str = r##"<svg width="20" height="20" viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="9" fill="none" stroke="#6e79d6" stroke-width="2"/><path d="M3 15 L17 5" stroke="#6e79d6" stroke-width="2" stroke-linecap="round"/></svg>"##;

pub(crate) fn page(status: StatusCode, title: &str, server_name: &str, body: &str, data: Option<serde_json::Value>) -> Response {
    page_with_script(status, title, server_name, body, data, SCRIPT)
}

/// `page` with its own script (the workspace invite link's two-step form, workspace.rs).
pub(crate) fn page_with_script(status: StatusCode, title: &str, server_name: &str, body: &str, data: Option<serde_json::Value>, script: &str) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let script = match data {
        Some(d) => format!(r#"<script type="application/json" id="data">{}</script><script nonce="{nonce}">{script}</script>"#, script_json(&d)),
        None => String::new(),
    };
    let html = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex"><title>{title}</title><style nonce="{nonce}">{STYLE}</style></head>
<body><main><p class="mark">{MARK}{server}</p>{body}</main>{script}</body></html>"#,
        title = escape(title),
        server = escape(server_name),
    );
    let csp = format!(
        "default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; connect-src 'self'; img-src 'self' data:; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let mut res = (status, html).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    res
}

/// The block shown after success, filled in by the script.
pub(crate) const DONE: &str = r##"<section id="done" class="done" hidden>
<h1>You're signed in</h1>
<p class="lede">Open Tangent with the button below, or add this server in the app by hand.</p>
<a id="open" class="primary" href="#">Open in Tangent</a>
<div class="key"><div><span>Server</span><code id="server"></code></div><div><span>Token</span><code id="token"></code></div></div>
<p class="note">This token is shown once and signs you in, so keep it private.</p>
<p class="note">To use Tangent from Claude Code, Codex or another assistant, see <a href="/" target="_blank" rel="noopener">how to connect</a>. Sign in there with the same token or your email.</p>
</section>"##;

fn dead_end(server_name: &str, title: &str, message: &str) -> Response {
    let body = format!("<h1>{}</h1><p class=\"lede\">{}</p>", escape(title), escape(message));
    page(StatusCode::NOT_FOUND, title, server_name, &body, None)
}

/// `GET /`: what this address is and how to connect to it. It says nothing about the workspace.
pub async fn home_page(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    // Assistants sign in at the address the server knows for itself, whatever this page was opened with.
    let (here, base) = (st.config.base_for(&headers), st.config.trusted_base());
    let name = here.split("://").last().unwrap_or_default();
    let local = here == base || ["localhost", "127.0.0.1", "[::1]"].iter().any(|l| name == *l || name.starts_with(&format!("{l}:")));
    let only_there = if local {
        ""
    } else {
        r#"<p class="note">Assistants can connect only on the server's own computer so far. To connect from others, set <code>TANGENT_PUBLIC_URL</code> on the server to the address they use.</p>"#
    };
    let (here, base) = (escape(&here), escape(&base));
    let body = format!(
        r#"<h1>Connect to Tangent</h1>
<p class="lede">This is a Tangent server. You use it from your assistant or the Mac and iPhone app, not in the browser.</p>
<div class="key">
<div><span>Claude Code. Then type /mcp there and sign in</span><code>claude mcp add --transport http tangent {base}/mcp</code></div>
<div><span>Codex. It opens the sign-in page</span><code>codex mcp add tangent --url {base}/mcp</code></div>
<div><span>Another assistant with MCP</span><code>{base}/mcp</code></div>
<div><span>Mac and iPhone app</span><code>{here}</code></div>
</div>{only_there}
<p class="note">When you sign in, choose <strong>You</strong> to give out work and see everything you can see. Choose <strong>Its own agent</strong> to let that assistant take on work.</p>"#
    );
    page(StatusCode::OK, "Connect to Tangent", &st.config.server_name, &body, None)
}

/// `GET /invite/{code}`: who invited you, a name field and an "Accept invite" button.
pub async fn invite_page(State(st): State<AuthState>, Path(code): Path<String>) -> Response {
    let server_name = &st.config.server_name;
    let now = st.store.now_ms();
    let invite = match st.store.with_conn(|c| pending_by_code(c, &code, now)) {
        Ok(Some(i)) => i,
        Ok(None) => {
            return dead_end(server_name, "This invite can't be used", "It has expired, was revoked or was already accepted. Ask an admin of the workspace to invite you again.");
        }
        Err(e) => return super::internal(e),
    };
    let inviter = invite.inviter.as_deref().unwrap_or("A workspace admin");
    let body = format!(
        r#"<section id="start">
<h1>Join {server}</h1>
<p class="lede">{inviter} invited <strong>{email}</strong> to join as {article} {role}.</p>
<form id="go">
<label for="name">Your name</label>
<input id="name" name="name" autocomplete="name" maxlength="100" required>
<button type="submit">Accept invite</button>
<p id="err" class="err" role="alert" hidden></p>
</form>
</section>{DONE}"#,
        server = escape(server_name),
        inviter = escape(inviter),
        email = escape(&invite.email),
        article = if invite.role == "admin" { "an" } else { "a" },
        role = escape(&invite.role),
    );
    // The code matched a stored hash, so it is one the server generated.
    let data = json!({ "endpoint": format!("/api/invites/{code}/accept") });
    page(StatusCode::OK, &format!("Join {server_name}"), server_name, &body, Some(data))
}

/// `GET /auth/email/{token}`: a "Sign in" button for an emailed sign-in link.
pub async fn email_link_page(State(st): State<AuthState>, Path(token): Path<String>) -> Response {
    let server_name = &st.config.server_name;
    match login_by_link(&st.store, &token) {
        Ok(Some(_)) => {}
        Ok(None) => return dead_end(server_name, "This sign-in link can't be used", "It has expired or was already used. Request a new sign-in email from the app."),
        Err(e) => return super::internal(e),
    }
    let body = format!(
        r#"<section id="start">
<h1>Sign in to {server}</h1>
<p class="lede">Press the button to sign in on this device. The link works once.</p>
<form id="go">
<button type="submit">Sign in</button>
<p id="err" class="err" role="alert" hidden></p>
</form>
</section>{DONE}"#,
        server = escape(server_name),
    );
    let data = json!({ "endpoint": "/api/auth/email/link", "token": token });
    page(StatusCode::OK, &format!("Sign in to {server_name}"), server_name, &body, Some(data))
}
