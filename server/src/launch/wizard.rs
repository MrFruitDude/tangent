//! The wizard at `/launch`: six server-rendered screens, after the canvas "Launch a team
//! server · onboarding sketch" (Doop), in Tangent's own palette and type.
//!
//! 1. Team: `GET /launch`, `POST /launch`
//! 2. Where it runs: `/launch/{id}/host`
//! 3. Address: `/launch/{id}/address`
//! 4. Sign-in and invites: `/launch/{id}/signin`, then `POST /launch/{id}/start`
//! 5. Launching and 6. Ready: `GET /launch/{id}`
//!
//! The design rules: few words and no fine print; a small step bar with no labels; titles of
//! four words or fewer; one centred column with the actions at the bottom right; badges for
//! facts (cost, time); copy about the person, not the system; "Email me instead" rather than an
//! explanation of how long it takes.
//!
//! The person signs in with Google first (`/launch/google/start`); the session is an HttpOnly,
//! SameSite=Lax cookie scoped to `/launch`, and every form carries a token derived from it.
//! Pages work without script; a nonce-tagged script only copies values and submits the region.

use super::LaunchHost;
use super::store::{self, Address, Launch, SignIn, company_domain, slugify, steps_for, valid_hostname};
use super::targets::{self, Action};
use crate::auth::pages::escape;
use crate::store::hash_token;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const SESSION_COOKIE: &str = "tangent_launch";
const LOGIN_COOKIE: &str = "tangent_launch_login";
const SESSION_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
const LOGIN_TTL_MS: i64 = 10 * 60 * 1000;

// ---- the page frame -------------------------------------------------------------------------------

const STYLE: &str = r#"
@font-face { font-family: "Inter"; font-weight: 400; src: url(/launch/assets/inter-regular.ttf) format("truetype"); font-display: swap; }
@font-face { font-family: "Inter"; font-weight: 500; src: url(/launch/assets/inter-medium.ttf) format("truetype"); font-display: swap; }
@font-face { font-family: "Inter"; font-weight: 600; src: url(/launch/assets/inter-semibold.ttf) format("truetype"); font-display: swap; }
:root {
  --ground: #f4f5f6; --panel: #ffffff; --sub: #f0f0f2; --ink: #1c1c1d; --ink-2: #5a5b5d; --ink-3: #8f8f92;
  --line: #e4e4e6; --line-strong: #d4d4d7; --accent: #6e79d6; --accent-ink: #ffffff; --accent-soft: rgba(110,121,214,.12);
  --ok: #27a644; --ok-soft: rgba(39,166,68,.12); --err: #d93f45; --err-soft: rgba(217,63,69,.1);
  --mono: ui-monospace, "SF Mono", Menlo, monospace;
  color-scheme: light dark;
}
@media (prefers-color-scheme: dark) {
  :root { --ground: #08080a; --panel: #19191b; --sub: #1f1f21; --ink: #ededee; --ink-2: #9e9ea1; --ink-3: #68686c; --line: #232325; --line-strong: #2e2e31; --accent: #7c86e3; --accent-soft: rgba(124,134,227,.16); --err: #f2777b; }
}
* { box-sizing: border-box; margin: 0; }
body { min-height: 100vh; background: var(--ground); color: var(--ink); font: 14px/1.45 "Inter", -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; -webkit-font-smoothing: antialiased; }
header { display: grid; grid-template-columns: 1fr auto 1fr; align-items: center; height: 56px; padding: 0 24px; }
header .mark { display: inline-flex; color: var(--accent); }
header .cancel { justify-self: end; color: var(--ink-2); text-decoration: none; font-size: 13px; font-weight: 500; }
header .cancel:hover { color: var(--ink); }
.steps { display: flex; gap: 4px; list-style: none; padding: 0; }
.steps li { width: 28px; height: 4px; border-radius: 99px; background: var(--line-strong); }
.steps li.done { background: var(--ink); }
.steps li.now { background: var(--accent); }
main { width: 100%; max-width: 520px; margin: 0 auto; padding: 96px 16px 64px; display: flex; flex-direction: column; gap: 20px; }
main.wide { max-width: 760px; }
h1 { font-size: 24px; line-height: 1.25; font-weight: 600; letter-spacing: -0.015em; margin-bottom: 12px; display: flex; justify-content: space-between; align-items: baseline; gap: 16px; }
h2 { font-size: 13.5px; font-weight: 600; margin-bottom: 4px; }
label.field { display: flex; flex-direction: column; gap: 6px; }
.label { font-size: 12.5px; font-weight: 500; }
input[type=text] { height: 40px; width: 100%; font: inherit; color: inherit; background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 0 12px; }
input[type=text].mono { font-family: var(--mono); font-size: 13px; }
input[type=text]:focus { outline: 2px solid var(--accent); outline-offset: -1px; border-color: transparent; }
.well { display: flex; align-items: center; gap: 10px; height: 40px; padding: 0 12px; background: var(--panel); border: 1px solid var(--line); border-radius: 8px; }
.well span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.row { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 40px; }
.row .grow { flex: 1; display: flex; align-items: center; gap: 10px; }
.toggle { appearance: none; -webkit-appearance: none; width: 34px; height: 20px; border-radius: 99px; background: var(--line-strong); position: relative; cursor: pointer; flex: none; transition: background .15s; }
.toggle::after { content: ""; position: absolute; top: 2px; left: 2px; width: 16px; height: 16px; border-radius: 50%; background: #fff; box-shadow: 0 1px 2px rgba(0,0,0,.2); transition: transform .15s; }
.toggle:checked { background: var(--accent); }
.toggle:checked::after { transform: translateX(14px); }
.toggle:focus-visible, button:focus-visible, a:focus-visible, select:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.actions { display: flex; align-items: center; justify-content: flex-end; gap: 8px; margin-top: 8px; flex-wrap: wrap; }
.actions .left { margin-right: auto; display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
button, .button { display: inline-flex; align-items: center; justify-content: center; gap: 6px; height: 34px; padding: 0 12px; font: inherit; font-size: 13px; font-weight: 500; color: var(--ink); background: var(--panel); border: 1px solid var(--line); border-radius: 8px; cursor: pointer; text-decoration: none; white-space: nowrap; }
button:hover, .button:hover { border-color: var(--line-strong); }
button.primary, .button.primary { height: 40px; padding: 0 18px; font-size: 14px; background: var(--accent); color: var(--accent-ink); border-color: transparent; }
button.primary:hover, .button.primary:hover { filter: brightness(1.06); }
button.quiet, .button.quiet { background: transparent; border-color: transparent; color: var(--ink-2); }
button.quiet:hover, .button.quiet:hover { color: var(--ink); }
button:disabled { opacity: .45; cursor: not-allowed; filter: none; }
.tiles { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; }
@media (max-width: 640px) { .tiles { grid-template-columns: 1fr; } main { padding-top: 48px; } }
.tile { all: unset; box-sizing: border-box; display: flex; flex-direction: column; gap: 12px; padding: 18px; border-radius: 12px; background: var(--panel); box-shadow: 0 0 0 1px var(--line); cursor: pointer; color: var(--ink); }
.tile:hover { box-shadow: 0 0 0 1px var(--line-strong); }
.tile.on { box-shadow: 0 0 0 2px var(--accent); }
.tile:disabled { opacity: .45; cursor: not-allowed; }
.tile:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.tile .name { font-size: 15px; font-weight: 500; }
.tile svg { color: var(--ink); }
.badges { display: flex; gap: 6px; flex-wrap: wrap; }
.badge { font-size: 12px; color: var(--ink-2); background: var(--sub); border-radius: 4px; padding: 2px 8px; white-space: nowrap; }
.chip { display: inline-flex; align-items: center; gap: 6px; height: 32px; padding: 0 10px; font-size: 13px; font-weight: 500; background: var(--panel); border-radius: 8px; box-shadow: 0 0 0 1px var(--line); }
select { height: 32px; font: inherit; font-size: 13px; font-weight: 500; color: var(--ink); background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 0 8px; }
.option { display: flex; flex-direction: column; gap: 12px; padding: 16px 18px; border-radius: 12px; background: var(--panel); box-shadow: 0 0 0 1px var(--line); }
.option.on { box-shadow: 0 0 0 2px var(--accent); }
.option label.head { display: flex; align-items: center; gap: 12px; cursor: pointer; }
.option input[type=radio] { appearance: none; -webkit-appearance: none; width: 16px; height: 16px; border-radius: 50%; border: 1.5px solid var(--line-strong); flex: none; margin: 0; }
.option input[type=radio]:checked { border: 5px solid var(--accent); }
.mono { font-family: var(--mono); font-size: 13px; }
.record { display: flex; flex-direction: column; gap: 8px; padding: 12px; border-radius: 8px; background: var(--sub); font-size: 12.5px; color: var(--ink-2); }
.record .links { display: flex; gap: 12px; }
.record a { color: var(--ink-2); text-decoration: none; }
.record a:hover { color: var(--ink); text-decoration: underline; }
.code { display: flex; align-items: center; gap: 8px; padding: 6px 6px 6px 12px; border-radius: 8px; background: var(--panel); box-shadow: 0 0 0 1px var(--line); }
.code code { flex: 1; font: 12.5px/1.5 var(--mono); word-break: break-all; user-select: all; color: var(--ink); }
.segmented { display: flex; padding: 3px; gap: 2px; border-radius: 10px; background: var(--sub); }
.segmented label { flex: 1; }
.segmented input { position: absolute; opacity: 0; pointer-events: none; }
.segmented span { display: flex; justify-content: center; align-items: center; height: 32px; border-radius: 8px; font-size: 13px; color: var(--ink-2); cursor: pointer; }
.segmented input:checked + span { background: var(--panel); color: var(--ink); font-weight: 500; box-shadow: 0 1px 2px rgba(0,0,0,.06), 0 0 0 1px var(--line); }
.segmented input:focus-visible + span { outline: 2px solid var(--accent); }
.check { display: flex; align-items: center; gap: 10px; height: 36px; font-size: 13px; }
.check .dot { width: 16px; height: 16px; border-radius: 50%; flex: none; display: grid; place-items: center; border: 1.5px solid var(--line-strong); }
.check.done .dot { border: 0; background: var(--ok-soft); color: var(--ok); }
.check.running .dot { border-color: var(--accent-soft); border-top-color: var(--accent); animation: spin 1s linear infinite; }
.check.failed .dot { border: 0; background: var(--err-soft); color: var(--err); }
.check.waiting { color: var(--ink-3); }
.check.running .what { font-weight: 500; }
.check .what { flex: 1; }
.check .detail { font: 12px var(--mono); color: var(--ink-3); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 60%; }
@keyframes spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .check.running .dot { animation: none; } }
.problem { display: flex; gap: 8px; color: var(--err); font-size: 13px; }
.ready-url { display: flex; align-items: center; justify-content: space-between; gap: 16px; margin: -8px 0 8px; }
.ready-url span { font: 13.5px var(--mono); color: var(--ink-2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card { display: flex; align-items: center; gap: 14px; height: 64px; padding: 0 12px 0 16px; border-radius: 12px; background: var(--panel); box-shadow: 0 0 0 1px var(--line); }
.card .what { flex: 1; font-size: 13.5px; font-weight: 500; }
.card svg { color: var(--ink-2); flex: none; }
.signin { align-items: center; text-align: center; }
.signin p { color: var(--ink-2); }
"#;

const SCRIPT: &str = r#"
for (const b of document.querySelectorAll('[data-copy]')) {
  b.addEventListener('click', async (e) => {
    e.preventDefault();
    try { await navigator.clipboard.writeText(b.dataset.copy); const t = b.textContent; b.textContent = 'Copied'; setTimeout(() => { b.textContent = t; }, 1500); } catch {}
  });
}
for (const s of document.querySelectorAll('select[data-submit]')) s.addEventListener('change', () => s.form.requestSubmit());
"#;

const MARK: &str = r##"<svg width="22" height="22" viewBox="0 0 20 20" aria-hidden="true"><circle cx="10" cy="10" r="8.5" fill="none" stroke="currentColor" stroke-width="2"/><path d="M2.5 15.5 L17.5 4.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/></svg>"##;

/// Simple line icons (after Lucide, ISC; `apple/Shared/Resources/LICENSE-lucide.txt`).
fn icon(name: &str, size: u32) -> String {
    let paths = match name {
        "computer" => r#"<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M2 20h20"/>"#,
        "server" => r#"<rect x="2" y="3" width="20" height="8" rx="2"/><rect x="2" y="13" width="20" height="8" rx="2"/><path d="M6 7h.01M6 17h.01"/>"#,
        "gcp" => r#"<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/>"#,
        "aws" => r#"<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z"/><path d="m3.3 7 8.7 5 8.7-5M12 22V12"/>"#,
        "cloudflare" => r#"<path d="M2 12h20M2 16h20"/><path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z" opacity=".5"/>"#,
        "railway" => r#"<rect x="4" y="3" width="16" height="13" rx="3"/><path d="M4 11h16M12 3v8M8 19l-2 3M16 19l2 3"/><path d="M8 15h.01M16 15h.01"/>"#,
        "users" => r#"<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75"/>"#,
        "app" => r#"<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/>"#,
        "bot" => r#"<path d="M12 8V4H8"/><rect x="4" y="8" width="16" height="12" rx="2"/><path d="M2 14h2M20 14h2M15 13v2M9 13v2"/>"#,
        "mail" => r#"<rect x="2" y="4" width="20" height="16" rx="2"/><path d="m22 7-10 6L2 7"/>"#,
        "at" => r#"<circle cx="12" cy="12" r="4"/><path d="M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8"/>"#,
        "check" => r#"<path d="M20 6 9 17l-5-5"/>"#,
        "alert" => r#"<circle cx="12" cy="12" r="10"/><path d="M12 8v4M12 16h.01"/>"#,
        _ => "",
    };
    format!(r#"<svg width="{size}" height="{size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{paths}</svg>"#)
}

struct Frame<'a> {
    title: &'a str,
    /// 0..5 for the five draft screens and Launching; `None` hides the bar.
    step: Option<usize>,
    cancel: Option<&'a str>,
    wide: bool,
    refresh: bool,
}

fn render(f: Frame<'_>, body: &str) -> Response {
    let nonce = store::random_code(16);
    let bar = match f.step {
        Some(at) => {
            let items: String = (0..5).map(|i| format!("<li class=\"{}\"></li>", if i < at { "done" } else if i == at { "now" } else { "" })).collect();
            format!("<ol class=\"steps\" aria-label=\"Step {} of 5\">{items}</ol>", at + 1)
        }
        None => "<span></span>".into(),
    };
    let cancel = f.cancel.map(|h| format!("<a class=\"cancel\" href=\"{}\">Cancel</a>", escape(h))).unwrap_or_else(|| "<span></span>".into());
    let refresh = if f.refresh { "<meta http-equiv=\"refresh\" content=\"3\">" } else { "" };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">{refresh}<title>{title} · Tangent</title><style nonce=\"{nonce}\">{STYLE}</style></head>\
         <body><header><a class=\"mark\" href=\"/launch\" aria-label=\"Tangent\">{MARK}</a>{bar}{cancel}</header><main class=\"{wide}\">{body}</main><script nonce=\"{nonce}\">{SCRIPT}</script></body></html>",
        title = escape(f.title),
        wide = if f.wide { "wide" } else { "" },
    );
    let mut res = (StatusCode::OK, html).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    if let Ok(v) = HeaderValue::from_str(&format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; font-src 'self'; img-src 'self'; form-action 'self' https:; base-uri 'none'; frame-ancestors 'none'")) {
        h.insert("content-security-policy", v);
    }
    res
}

/// A one-line page for a problem the person can't fix from here.
pub(crate) fn notice(status: StatusCode, title: &str, message: &str) -> Response {
    let mut res = render(Frame { title, step: None, cancel: None, wide: false, refresh: false }, &format!("<h1>{}</h1><p class=\"problem\">{}</p>", escape(title), escape(message)));
    *res.status_mut() = status;
    res
}

fn see(to: &str) -> Response {
    Redirect::to(to).into_response()
}

// ---- sessions ------------------------------------------------------------------------------------

struct Session {
    id: String,
    email: String,
    name: String,
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|c| c.trim().strip_prefix(&format!("{name}=")).map(str::to_string)).filter(|v| !v.is_empty())
}

fn session(host: &LaunchHost, headers: &HeaderMap) -> Option<Session> {
    let id = cookie(headers, SESSION_COOKIE)?;
    let now = host.store.now_ms();
    let email: String = host.store.with_conn(|c| c.query_row("SELECT email FROM launch_sessions WHERE id_hash = ?1 AND expires_ms > ?2", params![hash_token(&id), now], |r| r.get(0)).optional()).ok().flatten()?;
    let name = host.store.with_conn(|c| store::person(c, &email)).ok().flatten().map(|p| p.name).unwrap_or_default();
    Some(Session { id, email, name })
}

fn csrf(s: &Session) -> String {
    hash_token(&format!("launch-csrf:{}", s.id))
}

fn csrf_field(s: &Session) -> String {
    format!("<input type=\"hidden\" name=\"csrf\" value=\"{}\">", csrf(s))
}

fn secure(host: &LaunchHost) -> &'static str {
    if host.config().public_url.starts_with("https://") { "; Secure" } else { "" }
}

/// The form body, if its token is this session's.
fn form(s: &Session, body: &[u8]) -> Option<HashMap<String, String>> {
    let f: Vec<(String, String)> = serde_urlencoded::from_bytes(body).ok()?;
    let token = f.iter().find(|(k, _)| k == "csrf").map(|(_, v)| v.clone())?;
    (token == csrf(s)).then(|| {
        let mut m: HashMap<String, String> = HashMap::new();
        for (k, v) in f {
            m.entry(k).or_insert(v);
        }
        m
    })
}

/// The person's own launch, or `None` (anyone else's is "not found").
fn own(host: &LaunchHost, s: &Session, id: &str) -> Option<Launch> {
    host.store.with_conn(|c| store::read(c, id)).ok().flatten().filter(|l| l.owner_email == s.email)
}

fn save(host: &LaunchHost, l: &Launch) {
    let now = host.store.now_ms();
    let _ = host.store.with_conn(|c| store::save(c, l, now, None));
}

// ---- Google sign-in (the wizard's, a wider grant, a relayed one) ----------------------------------

/// Sends the browser to Google for `purpose`, remembering a state, nonce and PKCE verifier.
pub(crate) async fn begin_google(host: &LaunchHost, purpose: &str, data: Json, scope: &str, offline: bool, login_hint: Option<&str>) -> Response {
    let Some(g) = host.config().google.clone() else { return notice(StatusCode::NOT_FOUND, "Google isn't set up here", "This launch host has no Google sign-in.") };
    let d = match super::google::discover(host, &g).await {
        Ok(d) => d,
        Err(e) => return notice(StatusCode::BAD_GATEWAY, "Couldn't reach Google", &format!("Google didn't answer ({}). Try again in a minute.", e.status_only())),
    };
    let (state, browser, nonce, verifier) = (store::random_code(24), store::random_code(24), store::random_code(18), store::random_code(48));
    let now = host.store.now_ms();
    let saved = host.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM launch_logins WHERE expires_ms < ?1", [now])?;
        c.execute(
            "INSERT INTO launch_logins (state_hash, purpose, browser_hash, nonce, verifier, data, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![hash_token(&state), purpose, hash_token(&browser), nonce, verifier, data.to_string(), now + LOGIN_TTL_MS],
        )?;
        Ok(())
    });
    if saved.is_err() {
        return notice(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong", "Try again in a minute.");
    }
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let location = super::google::authorize_url(&d, &g, &super::google::redirect_uri(host), scope, &state, &nonce, &challenge, offline, login_hint);
    let mut res = see(&location);
    if let Ok(v) = HeaderValue::from_str(&format!("{LOGIN_COOKIE}={browser}; Path=/launch/google; HttpOnly; SameSite=Lax; Max-Age=600{}", secure(host))) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    res
}

/// `GET /launch/google/start`: the wizard's sign-in.
async fn google_start(State(host): State<LaunchHost>) -> Response {
    begin_google(&host, "wizard", json!({}), "openid email profile", false, None).await
}

/// `GET /launch/google/callback`
async fn google_callback(State(host): State<LaunchHost>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(g) = host.config().google.clone() else { return notice(StatusCode::NOT_FOUND, "Google isn't set up here", "This launch host has no Google sign-in.") };
    let browser = cookie(&headers, LOGIN_COOKIE).map(|b| hash_token(&b)).unwrap_or_default();
    let now = host.store.now_ms();
    let state = q.get("state").cloned().unwrap_or_default();
    let login: Option<(String, String, String, String)> = host
        .store
        .with_conn(|c| {
            c.query_row(
                "DELETE FROM launch_logins WHERE state_hash = ?1 AND browser_hash = ?2 AND expires_ms > ?3 RETURNING purpose, nonce, verifier, data",
                params![hash_token(&state), browser, now],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((purpose, nonce, verifier, data)) = login else {
        return notice(StatusCode::BAD_REQUEST, "This sign-in can't finish", "It expired, was used already, or started in another browser. Start again.");
    };
    let data: Json = serde_json::from_str(&data).unwrap_or_else(|_| json!({}));
    let back = data["back"].as_str().unwrap_or("/launch").to_string();
    if q.contains_key("error") {
        return see(&back);
    }
    let d = match super::google::discover(&host, &g).await {
        Ok(d) => d,
        Err(e) => return notice(StatusCode::BAD_GATEWAY, "Couldn't reach Google", &format!("Google didn't answer ({}). Try again in a minute.", e.status_only())),
    };
    let tokens = match super::google::exchange(&host, &g, &d, q.get("code").map(String::as_str).unwrap_or(""), &verifier, &nonce).await {
        Ok(t) => t,
        Err(e) => {
            tracing::info!("launch Google sign-in refused: {e}");
            return notice(StatusCode::UNAUTHORIZED, "Couldn't sign in with Google", "Google didn't confirm this sign-in. Start again.");
        }
    };
    let email = tokens.claims["email"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
    let name = tokens.claims["name"].as_str().unwrap_or_default().to_string();
    let sub = tokens.claims["sub"].as_str().unwrap_or(&email).to_string();
    match purpose.as_str() {
        "relay" => super::relay::finish(&host, &data, &email, &name, &sub),
        "cloud" | "gmail" => {
            // The grant belongs to the person who launches; the Google account may be another.
            let owner = data["owner"].as_str().unwrap_or_default().to_string();
            if super::google::remember(&host, &owner, "", &tokens).is_err() {
                return notice(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong", "Try again in a minute.");
            }
            if purpose == "cloud"
                && let Some(id) = data["launch"].as_str()
                && let Some(mut l) = host.store.with_conn(|c| store::read(c, id)).ok().flatten().filter(|l| l.owner_email == owner)
            {
                l.target_account = Some(email);
                save(&host, &l);
            }
            see(&back)
        }
        _ => {
            let id = store::random_code(32);
            let ok = super::google::remember(&host, &email, &name, &super::google::Tokens { claims: json!({}), access_token: None, refresh_token: None, expires_in: None, scope: None }).is_ok()
                && host
                    .store
                    .with_conn(|c| c.execute("INSERT INTO launch_sessions (id_hash, email, expires_ms) VALUES (?1, ?2, ?3)", params![hash_token(&id), email, now + SESSION_TTL_MS]))
                    .is_ok();
            if !ok {
                return notice(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong", "Try again in a minute.");
            }
            let mut res = see(&back);
            if let Ok(v) = HeaderValue::from_str(&format!("{SESSION_COOKIE}={id}; Path=/launch; HttpOnly; SameSite=Lax; Max-Age={}{}", SESSION_TTL_MS / 1000, secure(&host))) {
                res.headers_mut().append(header::SET_COOKIE, v);
            }
            res
        }
    }
}

// ---- 1 · Team ------------------------------------------------------------------------------------

fn sign_in_screen() -> Response {
    render(
        Frame { title: "Your team's own server", step: None, cancel: None, wide: false, refresh: false },
        "<h1>Start with Google</h1><div class=\"actions\"><a class=\"button primary\" href=\"/launch/google/start\">Continue with Google</a></div>",
    )
}

/// `GET /launch`
async fn team_page(State(host): State<LaunchHost>, headers: HeaderMap) -> Response {
    if !host.config().enabled() {
        return notice(StatusCode::SERVICE_UNAVAILABLE, "Not set up here", "This server doesn't launch team servers.");
    }
    let Some(s) = session(&host, &headers) else { return sign_in_screen() };
    team_screen(&s, "", None)
}

fn team_screen(s: &Session, name: &str, problem: Option<&str>) -> Response {
    let domain = company_domain(&s.email);
    let join = domain
        .map(|d| format!("<label class=\"row\"><span>Anyone at {} can join</span><input class=\"toggle\" type=\"checkbox\" name=\"join\" value=\"on\" checked></label>", escape(&d)))
        .unwrap_or_default();
    let problem = problem.map(|p| format!("<p class=\"problem\" role=\"alert\">{}{}</p>", icon("alert", 16), escape(p))).unwrap_or_default();
    render(
        Frame { title: "Name your team", step: Some(0), cancel: Some("/"), wide: false, refresh: false },
        &format!(
            "<h1>Name your team</h1><form method=\"post\" action=\"/launch\">{csrf}<div style=\"display:flex;flex-direction:column;gap:20px\">\
             <label class=\"field\"><span class=\"label\">Team name</span><input type=\"text\" name=\"team_name\" value=\"{name}\" maxlength=\"60\" placeholder=\"Northwind\" autofocus required></label>\
             <div class=\"field\"><span class=\"label\">Admin</span><div class=\"well\">{at}<span>{email}</span></div></div>{join}{problem}\
             <div class=\"actions\"><button class=\"primary\" type=\"submit\">Continue</button></div></div></form>",
            csrf = csrf_field(s),
            name = escape(name),
            at = icon("at", 16),
            email = escape(&s.email),
        ),
    )
}

/// A free label for a team name: its own, else with a number after it.
fn free_slug(host: &LaunchHost, name: &str, except: Option<&str>) -> String {
    let base = Some(slugify(name)).filter(|s| !s.is_empty()).unwrap_or_else(|| "team".into());
    for n in 1..50 {
        let candidate = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        if !host.store.with_conn(|c| store::slug_taken(c, &candidate, except)).unwrap_or(true) {
            return candidate;
        }
    }
    format!("{base}-{}", super::targets::gcp::random_suffix())
}

/// `POST /launch`
async fn create(State(host): State<LaunchHost>, headers: HeaderMap, body: Bytes) -> Response {
    if !host.config().enabled() {
        return notice(StatusCode::SERVICE_UNAVAILABLE, "Not set up here", "This server doesn't launch team servers.");
    }
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(f) = form(&s, &body) else { return see("/launch") };
    let name: String = f.get("team_name").map(|n| n.trim().chars().take(60).collect()).unwrap_or_default();
    if name.is_empty() {
        return team_screen(&s, "", Some("Name the team."));
    }
    let now = host.store.now_ms();
    let l = Launch {
        id: store::random_code(9),
        owner_email: s.email.clone(),
        owner_name: s.name.clone(),
        team_name: name.clone(),
        slug: free_slug(&host, &name, None),
        join_domain: if f.get("join").is_some() { company_domain(&s.email) } else { None },
        target: None,
        region: None,
        target_account: None,
        target_token: None,
        target_state: json!({}),
        address: Address::Shared,
        sign_in: SignIn { google: true, email: true },
        invites: "us".into(),
        status: "draft".into(),
        steps: steps_for(None),
        code_hash: None,
        pending_code: None,
        claimed_ms: None,
        tunnel_id: None,
        custom_hostname_id: None,
        relay_client_id: None,
        relay_secret_hash: None,
        join_code: None,
        notify: false,
        error: None,
        created_ms: now,
        updated_ms: now,
        ready_ms: None,
    };
    if host.store.with_conn(|c| store::insert(c, &l)).is_err() {
        return team_screen(&s, &name, Some("Something went wrong. Try again."));
    }
    let _ = host.store.with_conn(|c| crate::audit::log(c, &crate::audit::Origin::from_headers(&headers), now, "launch.created", None, Some(("launch", &l.id)), json!({ "team": name, "owner": s.email })));
    see(&format!("/launch/{}/host", l.id))
}

// ---- 2 · Where it runs -------------------------------------------------------------------------------

/// The account the target's sign-in belongs to, when it has one.
async fn account(host: &LaunchHost, l: &mut Launch) -> Option<String> {
    match l.target.as_deref() {
        Some("gcp") => {
            if super::google::token_for(host, &l.owner_email, super::google::CLOUD_SCOPE).await.is_some() {
                Some(l.target_account.clone().unwrap_or_else(|| l.owner_email.clone()))
            } else {
                None
            }
        }
        Some("railway") => l.target_token.as_ref().and(l.target_account.clone().or(Some("Railway".into()))),
        _ => None,
    }
}

async fn host_page(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(mut l) = own(&host, &s, &id) else { return notice(StatusCode::NOT_FOUND, "Launch not found", "Start a new one at /launch.") };
    if l.status != "draft" {
        return see(&format!("/launch/{id}"));
    }
    let account = account(&host, &mut l).await;
    let info = l.target.as_deref().and_then(|t| targets::info(&host, t));
    let tiles: String = targets::all(&host)
        .iter()
        .map(|t| {
            let on = l.target.as_deref() == Some(t.id);
            let facts = [t.cost, if t.unavailable.is_some() { "Soon" } else { t.time }].iter().map(|f| format!("<span class=\"badge\">{}</span>", escape(f))).collect::<String>();
            format!(
                "<button class=\"tile{on}\" type=\"submit\" name=\"target\" value=\"{id}\" aria-pressed=\"{pressed}\"{disabled}{title}>{icon}<span class=\"name\">{name}</span><span class=\"badges\">{facts}</span></button>",
                on = if on { " on" } else { "" },
                id = t.id,
                pressed = on,
                disabled = if t.unavailable.is_some() { " disabled" } else { "" },
                title = t.unavailable.map(|w| format!(" title=\"{}\"", escape(w))).unwrap_or_default(),
                icon = icon(t.id, 28),
                name = escape(t.name),
            )
        })
        .collect();
    let needs_sign_in = info.as_ref().is_some_and(|i| matches!(i.access, "google" | "railway"));
    let mut left = String::new();
    if let Some(i) = &info {
        if needs_sign_in {
            left.push_str(&match &account {
                Some(a) => format!("<span class=\"chip\">{}{}</span>", icon(i.id, 14), escape(a)),
                None => format!("<a class=\"button\" href=\"/launch/{id}/connect\">{}</a>", if i.access == "google" { "Sign in to Google Cloud" } else { "Sign in to Railway" }),
            });
        }
        if !i.regions.is_empty() {
            let opts: String = i.regions.iter().map(|(rid, label)| format!("<option value=\"{rid}\"{}>{}</option>", if l.region.as_deref() == Some(rid) { " selected" } else { "" }, escape(label))).collect();
            left.push_str(&format!("<select name=\"region\" aria-label=\"Region\" data-submit>{opts}</select>"));
        }
    }
    let ready = info.is_some() && (!needs_sign_in || account.is_some());
    render(
        Frame { title: "Where should it run?", step: Some(1), cancel: Some("/launch"), wide: true, refresh: false },
        &format!(
            "<h1>Where should it run?</h1><form method=\"post\" action=\"/launch/{id}/host\">{csrf}<div class=\"tiles\">{tiles}</div>\
             <div class=\"actions\" style=\"margin-top:24px\"><span class=\"left\">{left}</span><a class=\"button quiet\" href=\"/launch\">Back</a>\
             <button class=\"primary\" type=\"submit\" name=\"go\" value=\"next\"{disabled}>Continue</button></div></form>",
            csrf = csrf_field(&s),
            disabled = if ready { "" } else { " disabled" },
        ),
    )
}

async fn host_post(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(mut l) = own(&host, &s, &id).filter(|l| l.status == "draft") else { return see(&format!("/launch/{id}")) };
    let Some(f) = form(&s, &body) else { return see(&format!("/launch/{id}/host")) };
    if let Some(t) = f.get("target").filter(|t| l.target.as_deref() != Some(t.as_str()))
        && let Some(info) = targets::info(&host, t).filter(|i| i.unavailable.is_none())
    {
        l.target = Some(info.id.to_string());
        l.region = info.regions.first().map(|r| r.0.to_string());
        l.target_account = None;
        l.target_token = None;
        l.target_state = json!({});
        l.steps = steps_for(Some(info.id));
    } else if let (Some(r), Some(info)) = (f.get("region"), l.target.as_deref().and_then(|t| targets::info(&host, t)))
        && info.regions.iter().any(|(rid, _)| rid == r)
    {
        l.region = Some(r.clone());
    }
    save(&host, &l);
    if f.get("go").map(String::as_str) == Some("next") && f.get("target").is_none() && l.target.is_some() {
        return see(&format!("/launch/{id}/address"));
    }
    see(&format!("/launch/{id}/host"))
}

/// `GET /launch/{id}/connect`: the target's own sign-in.
async fn connect(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(mut l) = own(&host, &s, &id) else { return see("/launch") };
    match l.target.as_deref() {
        Some("gcp") => begin_google(&host, "cloud", json!({ "owner": s.email, "launch": id, "back": format!("/launch/{id}/host") }), &format!("openid email {}", super::google::CLOUD_SCOPE), true, None).await,
        Some("railway") => {
            let verifier = store::random_code(32);
            let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            let state = format!("{id}.{}", store::random_code(12));
            l.target_state = json!({ "oauth": { "state": state, "verifier": verifier } });
            save(&host, &l);
            match targets::railway::authorize_url(&host, &state, &format!("{}/launch/railway/callback", host.config().public_url), &challenge) {
                Some(u) => see(&u),
                None => see(&format!("/launch/{id}/host")),
            }
        }
        _ => see(&format!("/launch/{id}/host")),
    }
}

/// `GET /launch/railway/callback`
async fn railway_callback(State(host): State<LaunchHost>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let state = q.get("state").cloned().unwrap_or_default();
    let id = state.split('.').next().unwrap_or_default().to_string();
    let Some(mut l) = own(&host, &s, &id) else { return notice(StatusCode::BAD_REQUEST, "This sign-in isn't this launch's", "Go back to the launch and try again.") };
    let saved = l.target_state["oauth"].clone();
    if saved["state"].as_str() != Some(state.as_str()) || l.target.as_deref() != Some("railway") {
        return notice(StatusCode::BAD_REQUEST, "This sign-in isn't this launch's", "Go back to the launch and try again.");
    }
    let Some(code) = q.get("code") else { return see(&format!("/launch/{id}/host")) };
    match targets::railway::exchange(&host, code, saved["verifier"].as_str().unwrap_or_default(), &format!("{}/launch/railway/callback", host.config().public_url)).await {
        Ok((token, label)) => {
            l.target_token = super::orchestrator::seal_for(&host, &l.id, &token);
            l.target_account = label;
            l.target_state = json!({});
            save(&host, &l);
            see(&format!("/launch/{id}/host"))
        }
        Err(e) => notice(StatusCode::BAD_GATEWAY, "Railway didn't sign in", &e),
    }
}

// ---- 3 · Address ------------------------------------------------------------------------------------

async fn address_page(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(l) = own(&host, &s, &id) else { return notice(StatusCode::NOT_FOUND, "Launch not found", "Start a new one at /launch.") };
    if l.status != "draft" {
        return see(&format!("/launch/{id}"));
    }
    address_screen(&host, &s, &l, None)
}

fn address_screen(host: &LaunchHost, s: &Session, l: &Launch, problem: Option<&str>) -> Response {
    let shared = host.config().shared_host(&l.slug);
    let (custom, hostname) = match &l.address {
        Address::Custom { hostname } => (true, hostname.clone()),
        Address::Shared => (false, String::new()),
    };
    let label = hostname.split('.').next().filter(|h| !h.is_empty()).unwrap_or("tangent");
    let placeholder = format!("tangent.{}", company_domain(&l.owner_email).unwrap_or_else(|| "example.com".into()));
    let record = format!(
        "<div class=\"record\"><span>Add this record where your domain's DNS lives:</span><div class=\"code\"><code>{label}  CNAME  {shared}</code></div>\
         <span class=\"links\"><a href=\"https://dash.cloudflare.com/\" target=\"_blank\" rel=\"noreferrer\">Cloudflare</a><a href=\"https://console.aws.amazon.com/route53/v2/hostedzones\" target=\"_blank\" rel=\"noreferrer\">Route 53</a><a href=\"https://console.cloud.google.com/net-services/dns/zones\" target=\"_blank\" rel=\"noreferrer\">Cloud DNS</a></span></div>",
        label = escape(label),
        shared = escape(&shared),
    );
    let problem = problem.map(|p| format!("<p class=\"problem\" role=\"alert\">{}{}</p>", icon("alert", 16), escape(p))).unwrap_or_default();
    render(
        Frame { title: "Pick an address", step: Some(2), cancel: Some("/launch"), wide: false, refresh: false },
        &format!(
            "<h1>Pick an address</h1><form method=\"post\" action=\"/launch/{id}/address\">{csrf}<div style=\"display:flex;flex-direction:column;gap:10px\">\
             <div class=\"option{shared_on}\"><label class=\"head\"><input type=\"radio\" name=\"kind\" value=\"shared\"{shared_checked}><span class=\"mono\">{shared}</span></label></div>\
             <div class=\"option{custom_on}\"><label class=\"head\"><input type=\"radio\" name=\"kind\" value=\"custom\"{custom_checked}><span>Your own domain</span></label>\
             <input type=\"text\" class=\"mono\" name=\"hostname\" value=\"{hostname}\" placeholder=\"{placeholder}\" aria-label=\"Your domain\">{record}</div>{problem}\
             <div class=\"actions\"><a class=\"button quiet\" href=\"/launch/{id}/host\">Back</a><button class=\"primary\" type=\"submit\">Continue</button></div></div></form>",
            id = l.id,
            csrf = csrf_field(s),
            shared_on = if custom { "" } else { " on" },
            shared_checked = if custom { "" } else { " checked" },
            custom_on = if custom { " on" } else { "" },
            custom_checked = if custom { " checked" } else { "" },
            shared = escape(&shared),
            hostname = escape(&hostname),
            placeholder = escape(&placeholder),
            record = if custom { record } else { String::new() },
        ),
    )
}

async fn address_post(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(mut l) = own(&host, &s, &id).filter(|l| l.status == "draft") else { return see(&format!("/launch/{id}")) };
    let Some(f) = form(&s, &body) else { return see(&format!("/launch/{id}/address")) };
    if f.get("kind").map(String::as_str) == Some("custom") {
        let raw = f.get("hostname").cloned().unwrap_or_default();
        let domain = host.config().shared_domain.clone();
        match valid_hostname(&raw).filter(|h| !h.ends_with(&format!(".{domain}")) && h != &domain) {
            Some(h) => {
                let first = !matches!(l.address, Address::Custom { .. });
                l.address = Address::Custom { hostname: h };
                save(&host, &l);
                // Picked just now: show the record to add before going on.
                if first {
                    return see(&format!("/launch/{id}/address"));
                }
            }
            None if raw.trim().is_empty() => {
                l.address = Address::Custom { hostname: String::new() };
                return address_screen(&host, &s, &l, None);
            }
            None => {
                l.address = Address::Custom { hostname: raw.trim().to_string() };
                return address_screen(&host, &s, &l, Some("That isn't a domain the team can point here."));
            }
        }
    } else {
        l.address = Address::Shared;
        save(&host, &l);
    }
    see(&format!("/launch/{id}/signin"))
}

// ---- 4 · Sign-in and invites ----------------------------------------------------------------------

async fn signin_page(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(l) = own(&host, &s, &id) else { return notice(StatusCode::NOT_FOUND, "Launch not found", "Start a new one at /launch.") };
    if l.status != "draft" {
        return see(&format!("/launch/{id}"));
    }
    signin_screen(&s, &l, None)
}

fn signin_screen(s: &Session, l: &Launch, problem: Option<&str>) -> Response {
    let toggle = |key: &str, glyph: &str, label: &str, on: bool| {
        format!("<label class=\"row\"><span class=\"grow\">{}{}</span><input class=\"toggle\" type=\"checkbox\" name=\"{key}\" value=\"on\"{}></label>", icon(glyph, 18), label, if on { " checked" } else { "" })
    };
    let seg = |value: &str, label: &str| format!("<label><input type=\"radio\" name=\"invites\" value=\"{value}\"{}><span>{label}</span></label>", if l.invites == value { " checked" } else { "" });
    let problem = problem.map(|p| format!("<p class=\"problem\" role=\"alert\">{}{}</p>", icon("alert", 16), escape(p))).unwrap_or_default();
    render(
        Frame { title: "Sign-in and invites", step: Some(3), cancel: Some("/launch"), wide: false, refresh: false },
        &format!(
            "<h1>Sign-in and invites</h1><form method=\"post\" action=\"/launch/{id}/start\">{csrf}<div style=\"display:flex;flex-direction:column;gap:24px\">\
             <section><h2>People sign in with</h2>{google}{email}</section>\
             <section><h2 style=\"margin-bottom:10px\">Invites are sent</h2><div class=\"segmented\" role=\"radiogroup\" aria-label=\"How invites are sent\">{us}{gmail}{link}</div></section>{problem}\
             <div class=\"actions\"><a class=\"button quiet\" href=\"/launch/{id}/address\">Back</a><button class=\"primary\" type=\"submit\">Launch {team}</button></div></div></form>",
            id = l.id,
            csrf = csrf_field(s),
            google = toggle("google", "at", "Google", l.sign_in.google),
            email = toggle("email", "mail", "Email code", l.sign_in.email),
            us = seg("us", "By us"),
            gmail = seg("google", "From your Google"),
            link = seg("link", "As a link"),
            team = escape(&l.team_name),
        ),
    )
}

/// `POST /launch/{id}/start`: the last screen's choices, then Launch.
async fn start_post(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(mut l) = own(&host, &s, &id) else { return see("/launch") };
    let Some(f) = form(&s, &body) else { return see(&format!("/launch/{id}")) };
    if l.status == "draft" {
        let sign_in = SignIn { google: f.contains_key("google"), email: f.contains_key("email") };
        if !sign_in.google && !sign_in.email {
            l.sign_in = sign_in;
            return signin_screen(&s, &l, Some("Keep at least one way to sign in."));
        }
        l.sign_in = sign_in;
        if let Some(i) = f.get("invites").filter(|i| store::INVITE_MODES.contains(&i.as_str())) {
            l.invites = i.clone();
        }
        save(&host, &l);
    }
    if l.status == "launching" || l.status == "ready" {
        return see(&format!("/launch/{id}"));
    }
    // One more Google consent, then this screen again.
    if l.target.as_deref() == Some("gcp") && super::google::token_for(&host, &l.owner_email, super::google::CLOUD_SCOPE).await.is_none() {
        return begin_google(&host, "cloud", json!({ "owner": s.email, "launch": id, "back": format!("/launch/{id}/signin") }), &format!("openid email {}", super::google::CLOUD_SCOPE), true, None).await;
    }
    if l.invites == "google" && super::google::token_for(&host, &l.owner_email, super::google::GMAIL_SCOPE).await.is_none() {
        return begin_google(&host, "gmail", json!({ "owner": s.email, "back": format!("/launch/{id}/signin") }), &format!("openid email {}", super::google::GMAIL_SCOPE), true, Some(&s.email)).await;
    }
    if l.target.as_deref() == Some("railway") && l.target_token.is_none() {
        return see(&format!("/launch/{id}/host"));
    }
    if l.target.is_none() {
        return see(&format!("/launch/{id}/host"));
    }
    // The deploy can take minutes (a Google Cloud project); Launching follows it.
    let task = host.clone();
    tokio::spawn(async move {
        if let Err(e) = super::orchestrator::start(&task, l).await {
            tracing::info!("a launch did not start: {e}");
        }
    });
    // Give a quick target (the installer, AWS) the moment to show its step.
    for _ in 0..20 {
        let status = host.store.with_conn(|c| store::read(c, &id)).ok().flatten().map(|l| (l.status, l.target_state["action"].is_null()));
        if matches!(status, Some((ref st, _)) if st != "draft") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    see(&format!("/launch/{id}"))
}

// ---- 5 · Launching, 6 · Ready -----------------------------------------------------------------------

fn step_label(id: &str, l: &Launch) -> &'static str {
    match id {
        "server" => match l.target.as_deref() {
            Some("gcp") => "Server in your Google Cloud",
            Some("aws") => "Server in your AWS account",
            Some("railway") => "Server on Railway",
            _ => "Server running",
        },
        "backups" => "Nightly backups",
        "address" => "Your address",
        "signin" => {
            if l.sign_in.google {
                "Google sign-in"
            } else {
                "Email sign-in"
            }
        }
        _ => "You as admin",
    }
}

async fn launch_page(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    let Some(l) = own(&host, &s, &id) else { return notice(StatusCode::NOT_FOUND, "Launch not found", "Start a new one at /launch.") };
    match l.status.as_str() {
        "draft" => see(&format!("/launch/{id}/host")),
        "ready" => ready_screen(&host, &s, &l),
        _ => launching_screen(&s, &l, q.get("os").map(String::as_str) == Some("windows")),
    }
}

fn copy_button(value: &str, label: &str) -> String {
    format!("<button type=\"button\" data-copy=\"{}\">{}</button>", escape(value), escape(label))
}

fn launching_screen(s: &Session, l: &Launch, windows: bool) -> Response {
    let failed = l.status == "failed";
    let action = if l.claimed_ms.is_none() && !failed { Action::from_json(&l.target_state["action"]) } else { None };
    let action_html = match action {
        Some(Action::Command { command, windows: win }) => {
            let shown = if windows { win.clone().unwrap_or(command.clone()) } else { command.clone() };
            let switch = win.map(|_| format!("<a class=\"button quiet\" style=\"align-self:flex-start;padding:0\" href=\"/launch/{}{}\">{}</a>", l.id, if windows { "" } else { "?os=windows" }, if windows { "macOS or Linux instead" } else { "Windows instead" })).unwrap_or_default();
            format!(
                "<div style=\"display:flex;flex-direction:column;gap:8px\"><span>{}</span><div class=\"code\"><code>{}</code>{}</div>{switch}</div>",
                if l.target.as_deref() == Some("computer") { "Run this on this computer:" } else { "Run this on the server:" },
                escape(&shown),
                copy_button(&shown, "Copy"),
            )
        }
        Some(Action::Link { url, label }) => format!("<a class=\"button primary\" style=\"align-self:flex-start\" href=\"{}\" target=\"_blank\" rel=\"noreferrer\">{}</a>", escape(&url), escape(&label)),
        None => String::new(),
    };
    let rows: String = l
        .steps
        .iter()
        .map(|st| {
            let mark = match st.state.as_str() {
                "done" => icon("check", 10),
                "failed" => icon("alert", 10),
                _ => String::new(),
            };
            let detail = st.detail.as_ref().filter(|_| st.state != "failed").map(|d| format!("<span class=\"detail\">{}</span>", escape(d))).unwrap_or_default();
            format!("<div class=\"check {}\"><span class=\"dot\">{mark}</span><span class=\"what\">{}</span>{detail}</div>", st.state, step_label(&st.id, l))
        })
        .collect();
    let problem = if failed { l.error.as_ref().map(|e| format!("<p class=\"problem\" role=\"alert\">{}{}</p>", icon("alert", 16), escape(e))).unwrap_or_default() } else { String::new() };
    let actions = if failed {
        format!("<form method=\"post\" action=\"/launch/{}/retry\">{}<button class=\"primary\" type=\"submit\">Try again</button></form>", l.id, csrf_field(s))
    } else if l.notify {
        format!("<button type=\"button\" disabled>We'll email {}</button>", escape(&l.owner_email))
    } else {
        format!("<form method=\"post\" action=\"/launch/{}/notify\">{}<button type=\"submit\">Email me instead</button></form>", l.id, csrf_field(s))
    };
    let title = if failed { format!("{} didn't launch", l.team_name) } else { format!("Launching {}", l.team_name) };
    render(
        Frame { title: &title, step: Some(4), cancel: None, wide: false, refresh: !failed },
        &format!("<h1>{}</h1>{action_html}<div>{rows}</div>{problem}<div class=\"actions\">{actions}</div>", escape(&title)),
    )
}

fn ready_screen(host: &LaunchHost, s: &Session, l: &Launch) -> Response {
    let url = super::orchestrator::url_of(host, l);
    let join = l.join_code.as_ref().map(|c| format!("{url}/join/{c}"));
    // Adds the server to the Mac app and signs in through this host's Google relay, or the
    // server's email sign-in when Google is off.
    let open_app = format!("tangent://connect?{}", serde_urlencoded::to_string([("server", url.as_str()), ("signin", if l.sign_in.google { "google" } else { "email" })]).unwrap_or_default());
    let _ = s;
    let title = format!("{} is ready", l.team_name);
    render(
        Frame { title: &title, step: None, cancel: None, wide: false, refresh: false },
        &format!(
            "<h1>{title}</h1><div class=\"ready-url\"><span>{host_label}</span><a class=\"button primary\" href=\"{open_app}\">Open in Tangent</a></div>\
             <div class=\"card\">{users}<span class=\"what\">Invite your team</span>{invite}</div>\
             <div class=\"card\">{app}<span class=\"what\">Server address</span>{address}</div>\
             <div class=\"card\">{bot}<span class=\"what\">Connect agents</span>{mcp}</div>",
            title = escape(&title),
            host_label = escape(url.trim_start_matches("https://")),
            open_app = escape(&open_app),
            users = icon("users", 20),
            invite = join.as_deref().map(|j| copy_button(j, "Copy link")).unwrap_or_default(),
            app = icon("app", 20),
            address = copy_button(&url, "Copy"),
            bot = icon("bot", 20),
            mcp = copy_button(&format!("{url}/mcp"), "Copy MCP address"),
        ),
    )
}

async fn notify_post(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    if let (Some(mut l), Some(_)) = (own(&host, &s, &id), form(&s, &body)) {
        l.notify = true;
        save(&host, &l);
    }
    see(&format!("/launch/{id}"))
}

async fn retry_post(State(host): State<LaunchHost>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let Some(s) = session(&host, &headers) else { return see("/launch") };
    if let (Some(l), Some(_)) = (own(&host, &s, &id).filter(|l| l.status == "failed"), form(&s, &body)) {
        let task = host.clone();
        tokio::spawn(async move {
            let _ = super::orchestrator::start(&task, l).await;
        });
        for _ in 0..20 {
            if host.store.with_conn(|c| store::read(c, &id)).ok().flatten().is_some_and(|l| l.status != "failed") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
    see(&format!("/launch/{id}"))
}

// ---- assets -----------------------------------------------------------------------------------------

async fn asset(Path(file): Path<String>) -> Response {
    let bytes: &'static [u8] = match file.as_str() {
        "inter-regular.ttf" => include_bytes!("../../../apple/Shared/Resources/Fonts/Inter-Regular.ttf"),
        "inter-medium.ttf" => include_bytes!("../../../apple/Shared/Resources/Fonts/Inter-Medium.ttf"),
        "inter-semibold.ttf" => include_bytes!("../../../apple/Shared/Resources/Fonts/Inter-SemiBold.ttf"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "font/ttf"), (header::CACHE_CONTROL, "public, max-age=604800, immutable")], bytes).into_response()
}

pub fn routes() -> Router<LaunchHost> {
    Router::new()
        .route("/launch", get(team_page).post(create))
        .route("/launch/", get(team_page))
        .route("/launch/google/start", get(google_start))
        .route("/launch/google/callback", get(google_callback))
        .route("/launch/railway/callback", get(railway_callback))
        .route("/launch/assets/{file}", get(asset))
        .route("/launch/{id}", get(launch_page))
        .route("/launch/{id}/host", get(host_page).post(host_post))
        .route("/launch/{id}/connect", get(connect))
        .route("/launch/{id}/address", get(address_page).post(address_post))
        .route("/launch/{id}/signin", get(signin_page))
        .route("/launch/{id}/start", post(start_post))
        .route("/launch/{id}/notify", post(notify_post))
        .route("/launch/{id}/retry", post(retry_post))
}
