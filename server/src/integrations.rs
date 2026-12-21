//! The integration directory (INT-83) and the connections API.
//!
//! - `GET /api/integrations/directory`: the checked-in catalog (`docs/integrations/catalog.json`,
//!   built into the server) with each listing's health on this server. Everyone but guests.
//!   Health is counts and states only: no team names, addresses, URLs or credentials.
//! - `GET|POST /api/integrations/connections`, `DELETE /api/integrations/connections/{id}`:
//!   connector credentials (`connections.rs`). Workspace connections need the
//!   `manage_integrations` permission; anyone but a guest may link their own account.
//!
//! How listings are submitted, updated and removed: docs/integrations/submit.md. `validate` is
//! the catalog's schema; `server/tests/integrations.rs` runs it on every entry, together with
//! the checks that need the repository (docs exist, DIR rows are `have`).

use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::{Value as Json, json};

/// The catalog as checked in.
pub const CATALOG: &str = include_str!("../../docs/integrations/catalog.json");

pub const PARTIES: &[&str] = &["first", "third"];
pub const MODES: &[&str] = &["connector", "client"];
pub const VIA: &[&str] = &["github-app", "mcp", "api-key", "oauth", "webhook", "inbound", "email", "links", "oembed"];
/// In-app setup places (`install.kind: "settings"`), each a section of Settings › Integrations.
pub const SETTINGS_TARGETS: &[&str] = &["github", "gitlab", "origin", "inbound", "mcp", "slack", "gong", "google-sheets", "airbyte", "doop", "monitoring"];
/// What a listing's health is read from.
/// `links`: the listing only builds links that open Tangent (no API calls, nothing to set up).
/// `connectors`: an outside MCP server the agent calls (agent/connectors.rs); its health is
/// whether the workspace added it and people connected their accounts.
pub const HEALTH_KEYS: &[&str] = &["github", "gitlab", "origin", "mcp", "inbound", "email", "api", "webhooks", "slack", "previews", "links", "gong", "google-sheets", "airbyte", "connectors", "figma", "embeds", "doop", "allquiet", "betterstack", "spike"];

/// Listings with `health: connectors`, and the connector catalog keys (agent/connectors.rs
/// `CATALOG`) that are theirs.
pub const CONNECTOR_LISTINGS: &[(&str, &[&str])] = &[("mixpanel-mcp", &["mixpanel", "mixpanel-eu", "mixpanel-in"]), ("myeline", &["myeline"]), ("segwise", &["segwise"]), ("appdeploy", &["appdeploy"]), ("paper", &["paper"])];
pub const SUMMARY_MAX: usize = 160;

pub fn catalog() -> Json {
    serde_json::from_str(CATALOG).unwrap_or_else(|_| json!({ "categories": [], "entries": [] }))
}

/// The directory manifest as checked in (`docs/integrations/directory.json`).
pub const DIRECTORY: &str = include_str!("../../docs/integrations/directory.json");

/// The DIR rows whose app works as an agent (`via: agent-app…`): their listings read as set up
/// only when their own OAuth app is registered and installed or authorized here, never because
/// some other app exists.
fn agent_app_rows() -> std::collections::HashSet<String> {
    let d: Json = serde_json::from_str(DIRECTORY).unwrap_or_default();
    d["rows"].as_array().into_iter().flatten().filter(|r| r["via"].as_str().is_some_and(|v| v.starts_with("agent-app"))).filter_map(|r| r["id"].as_str().map(str::to_string)).collect()
}

/// One registered OAuth app, as the directory matches it to listings.
struct AppSeen {
    name: String,
    /// The app's own user: what it writes (and the webhooks it registers) are by this user.
    actor: Option<String>,
    developer: Option<String>,
    redirects: Vec<String>,
    installed: bool,
    people: i64,
}

fn apps_seen(c: &Connection) -> Vec<AppSeen> {
    let Ok(mut st) = c.prepare(
        "SELECT a.name, a.developer, a.redirect_uris, EXISTS(SELECT 1 FROM app_installs i WHERE i.client_id = a.client_id), \
         (SELECT COUNT(*) FROM oauth_grants g WHERE g.client_id = a.client_id), a.actor_user_id FROM oauth_apps a ORDER BY a.created_at, a.client_id",
    ) else {
        return vec![];
    };
    st.query_map([], |r| {
        Ok(AppSeen {
            name: r.get(0)?,
            developer: r.get(1)?,
            redirects: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
            installed: r.get(3)?,
            people: r.get(4)?,
            actor: r.get(5)?,
        })
    })
    .map(|it| it.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Letters and digits only, lower-cased: how listing and app names are compared.
fn norm(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The registered app that is this listing's, matched as the apps match it (`withApps` in
/// TangentKit): redirect URIs decide first (an app whose sign-in returns to a listing's
/// `clients.redirects` is that listing's and no other's, and a listing with redirects never
/// takes an app whose redirects are elsewhere); otherwise its name is the listing's, or one of
/// the listing's `clients.names` that no listing has as its own name, or its developer is the
/// publisher and its name contains the listing's.
fn own_app<'a>(entries: &[Json], e: &Json, apps: &'a [AppSeen]) -> Option<&'a AppSeen> {
    let redirects = |x: &Json| -> Vec<String> { x["clients"]["redirects"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_lowercase).filter(|r| !r.is_empty()).collect() };
    let owner = |uris: &[String]| -> Option<String> {
        entries.iter().find(|x| uris.iter().any(|u| redirects(x).iter().any(|r| u.to_lowercase().starts_with(r.as_str())))).and_then(|x| x["id"].as_str().map(str::to_string))
    };
    let own_names: std::collections::HashSet<String> = entries.iter().filter_map(|x| x["name"].as_str()).map(norm).collect();
    let name = norm(e["name"].as_str().unwrap_or_default());
    let publisher = norm(e["publisher"].as_str().unwrap_or_default());
    if name.is_empty() {
        return None;
    }
    let aliases: std::collections::HashSet<String> = e["clients"]["names"].as_array().into_iter().flatten().filter_map(Json::as_str).map(norm).filter(|a| !a.is_empty() && !own_names.contains(a)).collect();
    let has_redirects = !redirects(e).is_empty();
    apps.iter().find(|a| {
        if let Some(o) = owner(&a.redirects) {
            return e["id"].as_str() == Some(o.as_str());
        }
        if has_redirects && !a.redirects.is_empty() {
            return false;
        }
        let n = norm(&a.name);
        n == name || aliases.contains(&n) || (norm(a.developer.as_deref().unwrap_or_default()) == publisher && n.contains(&name))
    })
}

/// An agent listing's health from its own app: installed or authorized is set up; registered
/// only, or no app at all, is not.
fn agent_health(app: Option<&AppSeen>) -> Json {
    let people = |p: i64| if p == 1 { "1 person".to_string() } else { format!("{p} people") };
    match app {
        Some(a) if a.installed => health("connected", if a.people > 0 { format!("Installed for the workspace · {} authorized", people(a.people)) } else { "Installed for the workspace".into() }),
        Some(a) if a.people > 0 => health("connected", format!("Authorized by {}", people(a.people))),
        Some(_) => health("available", "App registered, not installed yet"),
        None => health("available", "Not installed yet"),
    }
}

/// A help desk's listing (category `support`) from its own app, as agents' listings are: a
/// webhook some other app registered doesn't make this desk connected. Its own webhooks that
/// failed in the last day need attention.
fn desk_health(c: &Connection, app: Option<&AppSeen>, now_ms: i64) -> Json {
    let mut h = agent_health(app);
    if let Some(actor) = app.filter(|a| a.installed || a.people > 0).and_then(|a| a.actor.as_deref()) {
        let since = crate::time::format_ts(now_ms - 24 * 3_600_000);
        let failing: i64 = c
            .query_row(
                "SELECT COUNT(DISTINCT f.webhook_id) FROM webhook_failures f JOIN webhooks w ON w.id = f.webhook_id WHERE w.creator_id = ?1 AND f.created_at >= ?2",
                [actor, since.as_str()],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if failing > 0 {
            h = health("attention", format!("{} failed in the last 24 hours", n(failing, "of its webhooks", "of its webhooks")));
        }
    }
    h
}

/// An MCP connector listing (`health: connectors`): off with the workspace switch, available
/// until someone adds it, then connected while people's accounts are, attention when sign-ins
/// expired.
fn connector_health(c: &Connection, listing: &str) -> Json {
    use crate::agent::connectors;
    let keys: &[&str] = CONNECTOR_LISTINGS.iter().find(|(id, _)| *id == listing).map(|(_, k)| *k).unwrap_or(&[]);
    let host = |u: &str| reqwest::Url::parse(u).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    let hosts: Vec<String> = connectors::CATALOG.iter().filter(|k| keys.contains(&k.0)).filter_map(|k| host(k.2)).collect();
    if !connectors::policy(c).enabled {
        return health("available", "MCP connectors are off; an admin switches them on in Settings › MCP connectors");
    }
    let ids: Vec<String> = c
        .prepare("SELECT id, catalog_key, url FROM mcp_connectors")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?))).map(|it| it.filter_map(Result::ok).collect::<Vec<_>>()))
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, key, url)| key.as_deref().is_some_and(|k| keys.contains(&k)) || host(url).is_some_and(|h| hosts.contains(&h)))
        .map(|(id, _, _)| id)
        .collect();
    if ids.is_empty() {
        return health("available", "Not added yet: add it from the connector catalog");
    }
    let (mut connected, mut expired) = (0i64, 0i64);
    for id in &ids {
        let (a, b): (i64, i64) = c
            .query_row("SELECT COALESCE(SUM(status = 'connected'), 0), COALESCE(SUM(status = 'expired'), 0) FROM mcp_accounts WHERE connector_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap_or((0, 0));
        connected += a;
        expired += b;
    }
    match (connected, expired) {
        (_, e) if e > 0 => health("attention", format!("{} expired", n(e, "sign-in", "sign-ins"))),
        (0, _) => health("available", "Added; nobody has connected an account yet"),
        (a, _) => health("connected", n(a, "connected account", "connected accounts")),
    }
}

/// A video service's embeds: how many links the server keeps a poster for, and how many failed.
fn embeds_health(c: &Connection, provider: &str) -> Json {
    match crate::embeds::counts(c, Some(provider).filter(|p| !p.is_empty())) {
        (0, _) => health("available", "No embeds yet; paste a link on its own line"),
        (s, 0) => health("connected", n(s, "embed", "embeds")),
        (s, f) => health("connected", format!("{}, {f} could not be loaded", n(s, "embed", "embeds"))),
    }
}

fn is_https(s: &str) -> bool {
    s.strip_prefix("https://").is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace) && crate::store::external_links::host_of(s).is_some())
}

/// A repository path to a Markdown doc, optionally with `#anchor`.
fn is_doc_path(s: &str) -> bool {
    let path = s.split('#').next().unwrap_or_default();
    path.starts_with("docs/") && path.ends_with(".md") && !path.contains("..") && !path.contains(char::is_whitespace)
}

/// Every problem with the catalog's shape, as "<entry id>: <problem>". Empty when valid.
pub fn validate(catalog: &Json) -> Vec<String> {
    let mut out = vec![];
    let categories: Vec<&str> = catalog["categories"].as_array().into_iter().flatten().filter_map(|c| c["id"].as_str()).collect();
    if categories.is_empty() {
        out.push("catalog: no categories".into());
    }
    let Some(entries) = catalog["entries"].as_array() else {
        out.push("catalog: `entries` must be a list".into());
        return out;
    };
    let mut seen = std::collections::HashSet::new();
    let allowed = ["id", "name", "category", "party", "publisher", "summary", "mode", "via", "install", "docs", "health", "dir", "website", "clients"];
    for e in entries {
        let id = e["id"].as_str().unwrap_or("?").to_string();
        let mut bad = |m: String| out.push(format!("{id}: {m}"));
        let Some(obj) = e.as_object() else {
            bad("an entry must be an object".into());
            continue;
        };
        for k in obj.keys() {
            if !allowed.contains(&k.as_str()) {
                bad(format!("unknown field `{k}`"));
            }
        }
        if !e["id"].as_str().is_some_and(|s| s.len() <= 40 && !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !s.starts_with('-')) {
            bad("`id` must be lower-case letters, digits and dashes, at most 40".into());
        }
        if !seen.insert(id.clone()) {
            bad("duplicate id".into());
        }
        for k in ["name", "publisher", "summary"] {
            if !e[k].as_str().is_some_and(|s| !s.trim().is_empty()) {
                bad(format!("`{k}` is required"));
            }
        }
        if e["summary"].as_str().is_some_and(|s| s.chars().count() > SUMMARY_MAX) {
            bad(format!("`summary` is longer than {SUMMARY_MAX} characters"));
        }
        if !e["category"].as_str().is_some_and(|c| categories.contains(&c)) {
            bad(format!("`category` must be one of {}", categories.join(", ")));
        }
        let party = e["party"].as_str().unwrap_or_default();
        if !PARTIES.contains(&party) {
            bad("`party` must be first or third".into());
        }
        if party == "first" && e["publisher"] != "Tangent" {
            bad("first-party listings are published by Tangent".into());
        }
        if party == "third" && e["publisher"] == "Tangent" {
            bad("a third-party listing names its own publisher".into());
        }
        if party == "third" && !e["dir"].is_string() {
            bad("a third-party listing names the DIR row whose scenario proves it (`dir`)".into());
        }
        if !e["mode"].as_str().is_some_and(|m| MODES.contains(&m)) {
            bad("`mode` must be connector or client".into());
        }
        match e["via"].as_array() {
            Some(v) if !v.is_empty() && v.iter().all(|x| x.as_str().is_some_and(|x| VIA.contains(&x))) => {}
            _ => bad(format!("`via` must list one or more of {}", VIA.join(", "))),
        }
        let (kind, target) = (e["install"]["kind"].as_str().unwrap_or_default(), e["install"]["target"].as_str().unwrap_or_default());
        let install_ok = match kind {
            "settings" => SETTINGS_TARGETS.contains(&target),
            "docs" => is_doc_path(target),
            "url" => is_https(target),
            _ => false,
        };
        if !install_ok || e["install"].as_object().is_none_or(|o| o.len() != 2) {
            bad(format!("`install` must be {{kind, target}}: settings ({}), docs (a docs/… .md path) or url (https)", SETTINGS_TARGETS.join(", ")));
        }
        if !e["docs"].as_str().is_some_and(is_doc_path) {
            bad("`docs` must be a docs/… .md path in this repository".into());
        }
        if !e["health"].as_str().is_some_and(|h| HEALTH_KEYS.contains(&h)) {
            bad(format!("`health` must be one of {}", HEALTH_KEYS.join(", ")));
        }
        if !(e["dir"].is_null() || e["dir"].as_str().is_some_and(|d| d.strip_prefix("DIR-").is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit())))) {
            bad("`dir` must be null or a DIR-nnn row id".into());
        }
        if let Some(w) = e.get("website")
            && !w.as_str().is_some_and(is_https)
        {
            bad("`website` must be an https URL".into());
        }
        if let Some(c) = e.get("clients")
            && let Some(problem) = clients_problem(c)
        {
            bad(problem);
        }
        if e["health"] == "links" && e["via"] != json!(["links"]) {
            bad("health `links` is for listings that only build links (`via: [\"links\"]`)".into());
        }
    }
    out
}

/// `clients`: how the apps attribute an OAuth app or authorization to this listing when it
/// registers under another name (Attio Agents registers as "Attio"). `names` are the client
/// names it registers with; `redirects` are prefixes of its OAuth redirect URIs (a scheme and
/// host, and a path when one host serves several products, as Notion's does). When a listing
/// gives `redirects` and the app's redirect URIs are known, they decide.
fn clients_problem(c: &Json) -> Option<String> {
    let Some(o) = c.as_object() else { return Some("`clients` must be {names, redirects}".into()) };
    if o.is_empty() || o.keys().any(|k| k != "names" && k != "redirects") {
        return Some("`clients` takes `names` and/or `redirects`".into());
    }
    let list = |k: &str| o.get(k).map(|v| v.as_array().filter(|a| !a.is_empty()).map(|a| a.iter().filter_map(Json::as_str).filter(|s| !s.trim().is_empty()).count() == a.len()).unwrap_or(false));
    if list("names") == Some(false) {
        return Some("`clients.names` must be a list of names".into());
    }
    if list("redirects") == Some(false) || o.get("redirects").and_then(Json::as_array).is_some_and(|a| a.iter().any(|r| !r.as_str().is_some_and(|r| r.split_once("://").is_some_and(|(scheme, _)| !scheme.is_empty() && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b)) && !r.contains(char::is_whitespace))))) {
        return Some("`clients.redirects` must be a list of redirect URI prefixes (scheme://host…)".into());
    }
    None
}

// ---- health ----------------------------------------------------------------------------------

fn health(state: &str, detail: impl Into<String>) -> Json {
    json!({ "state": state, "detail": detail.into() })
}

/// "1 address", "3 addresses".
fn n(count: i64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
}

/// Health per key: `connected` (set up and working), `attention` (set up, but failing),
/// `available` (nothing set up yet) or `unavailable` (the server is not configured for it).
fn health_by_key(c: &Connection, config: &crate::compat::Config, now_ms: i64) -> std::collections::HashMap<&'static str, Json> {
    let mut out = std::collections::HashMap::new();
    // Gong (gong.rs): its workspace connection decides the health once connected.
    out.insert("gong", health("available", "Not connected"));
    // GitLab and Origin (gitlab.rs, origin.rs): likewise.
    out.insert("gitlab", health("available", "Not connected"));
    out.insert("origin", health("available", "Off"));
    // Google Sheets and Airbyte exports (google_sheets.rs, airbyte.rs).
    out.insert("google-sheets", if config.google.configured() { health("available", "Not connected") } else { health("unavailable", "The server has no Google OAuth client yet") });
    let airbyte = crate::audit::setting(c, "airbyte_key_id").ok().flatten().is_some_and(|id| c.query_row("SELECT COUNT(*) FROM api_keys WHERE id = ?1", [&id], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0);
    out.insert("airbyte", if airbyte { health("connected", "On; the source reads with its key") } else { health("available", "Off") });
    let installs = count(c, "SELECT COUNT(*) FROM github_installations WHERE suspended_at IS NULL");
    let suspended = count(c, "SELECT COUNT(*) FROM github_installations WHERE suspended_at IS NOT NULL");
    out.insert(
        "github",
        if suspended > 0 {
            health("attention", format!("{} suspended on GitHub", n(suspended, "installation", "installations")))
        } else if installs > 0 {
            health("connected", n(installs, "installation", "installations"))
        } else if config.github_webhook_secret.is_none() {
            health("unavailable", "The server has no GitHub webhook secret yet")
        } else {
            health("available", "Not installed")
        },
    );
    // Slack (chat/slack.rs): a workspace connection overrides this once installed.
    out.insert(
        "slack",
        if count(c, "SELECT COUNT(*) FROM chat_installs WHERE provider = 'slack'") > 0 {
            let asks = count(c, "SELECT COUNT(*) FROM chat_asks WHERE provider = 'slack'");
            health("connected", if asks > 0 { format!("Connected; {}", n(asks, "Asks channel", "Asks channels")) } else { "Connected".into() })
        } else if !config.slack.can_install() || config.slack.signing_secret.is_none() {
            health("unavailable", "The server has no Slack app credentials yet")
        } else {
            health("available", "Not connected")
        },
    );
    let addresses = count(c, "SELECT COUNT(*) FROM inbound_tokens t LEFT JOIN inbound_token_settings s ON s.token_id=t.id WHERE s.allquiet_key IS NULL");
    let used = count(c, "SELECT COUNT(*) FROM inbound_tokens t LEFT JOIN inbound_token_settings s ON s.token_id=t.id WHERE s.allquiet_key IS NULL AND t.last_used_at IS NOT NULL");
    out.insert(
        "inbound",
        match (addresses, used) {
            (0, _) => health("available", "No addresses yet"),
            (a, 0) => health("connected", format!("{}, not used yet", n(a, "address", "addresses"))),
            (a, u) => health("connected", format!("{}, {u} in use", n(a, "address", "addresses"))),
        },
    );
    out.insert("spike", health("available", "Not connected"));
    // Match the Mac setup panel's label boundary. Reading AI SRE chats on the Mac
    // doesn't connect a webhook, nor should an unrelated inbound address count.
    let better = "SELECT COUNT(*) FROM inbound_tokens t LEFT JOIN inbound_token_settings s ON s.token_id=t.id
        WHERE s.allquiet_key IS NULL AND (lower(t.label)='better stack' OR lower(t.label) LIKE 'better stack %')";
    let total = count(c, better);
    let active = count(c, &format!("{better} AND t.last_used_at IS NOT NULL"));
    out.insert("betterstack", match (total, active) {
        (0, _) => health("available", "No webhooks yet"),
        (_, 0) => health("connected", "Waiting for the first incident or error"),
        (a, u) => health("connected", format!("{}, {u} in use", n(a, "webhook", "webhooks"))),
    });
    let quiet = count(c, "SELECT COUNT(*) FROM inbound_token_settings WHERE allquiet_key IS NOT NULL");
    let active = count(c, "SELECT COUNT(*) FROM inbound_token_settings s JOIN inbound_tokens t ON t.id=s.token_id WHERE s.allquiet_key IS NOT NULL AND t.last_used_at IS NOT NULL");
    out.insert("allquiet", match (quiet, active) {
        (0, _) => health("available", "Connect an All Quiet team"),
        (_, 0) => health("connected", "Waiting for the first incident"),
        (a, u) => health("connected", format!("{}, {u} in use", n(a, "address", "addresses"))),
    });
    let email = count(c, "SELECT COUNT(*) FROM inbound_token_settings WHERE email_alias IS NOT NULL AND allquiet_key IS NULL");
    out.insert(
        "email",
        if config.inbound_email_domain.is_none() || config.inbound_email_secret.is_none() {
            health("unavailable", "The server has no email intake domain and secret yet")
        } else if email > 0 {
            health("connected", n(email, "email address", "email addresses"))
        } else {
            health("available", "No email addresses yet")
        },
    );
    let keys = count(c, "SELECT COUNT(*) FROM tokens WHERE label LIKE 'api-key:%'");
    let apps = count(c, "SELECT COUNT(*) FROM oauth_apps");
    out.insert(
        "api",
        if keys + apps > 0 { health("connected", format!("{}, {}", n(keys, "API key", "API keys"), n(apps, "OAuth app", "OAuth apps"))) } else { health("available", "No API keys or OAuth apps yet") },
    );
    // Link previews held by apps such as Notion (notion.rs): people and live previews.
    let (people, previews) = crate::notion::live_counts(c);
    out.insert(
        "previews",
        if previews > 0 {
            health("connected", format!("{} for {}", n(previews, "live preview", "live previews"), n(people, "person", "people")))
        } else {
            health("available", "No previews yet; each person connects the first time they paste a link")
        },
    );
    // Rich embeds (embeds.rs): Figma's own connection decides once connected; video embeds
    // count the snapshots the server keeps.
    out.insert("figma", health("available", "Not connected; previews of Figma links need a connection"));
    out.insert("embeds", embeds_health(c, ""));
    // A listing that only builds links to Tangent (test management tools that link results to
    // issue IDs): nothing here can be connected or fail.
    out.insert("links", health("available", "Nothing to connect: its links open Tangent"));
    out.insert("mcp", if keys > 0 { health("connected", format!("Endpoint on; {} can use it", n(keys, "API key", "API keys"))) } else { health("available", "Endpoint on · OAuth or personal token") });
    let hooks = count(c, "SELECT COUNT(*) FROM webhooks WHERE enabled = 1");
    let since = crate::time::format_ts(now_ms - 24 * 3_600_000);
    let failing: i64 = c
        .query_row("SELECT COUNT(DISTINCT webhook_id) FROM webhook_failures WHERE created_at >= ?1", [&since], |r| r.get(0))
        .unwrap_or(0);
    out.insert(
        "webhooks",
        if hooks == 0 {
            health("available", "No webhooks yet")
        } else if failing > 0 {
            health("attention", format!("{failing} of {} failed in the last 24 hours", n(hooks, "webhook", "webhooks")))
        } else {
            health("connected", n(hooks, "webhook", "webhooks"))
        },
    );
    out
}

/// The catalog with each entry's `health`. A workspace connection for the entry's id (a native
/// connector, `connections.rs`) decides its health when there is one. A connector's last error
/// is the other service's own text (it may name accounts or URLs), so only people who manage
/// integrations (`show_errors`) read it; everyone else sees that a connection is failing.
pub fn directory(c: &Connection, config: &crate::compat::Config, now_ms: i64, show_errors: bool) -> Json {
    let mut cat = catalog();
    if let Some(url) = &config.marketplace_url {
        cat["marketplaceUrl"] = json!(url);
    }
    let by_key = health_by_key(c, config, now_ms);
    let by_provider = crate::connections::provider_health(c).unwrap_or_default();
    let agent_rows = agent_app_rows();
    let apps = apps_seen(c);
    let all: Vec<Json> = cat["entries"].as_array().cloned().unwrap_or_default();
    if let Some(entries) = cat["entries"].as_array_mut() {
        for e in entries {
            let id = e["id"].as_str().unwrap_or_default().to_string();
            let agent = e["party"] == "third" && e["dir"].as_str().is_some_and(|d| agent_rows.contains(d));
            let desk = e["party"] == "third" && e["category"] == "support";
            let h = match by_provider.get(&id) {
                // Doop reads the app registered from one of the workspace's Doop servers,
                // matched by its redirect host (doop.rs), so team servers on a wildcard count.
                _ if e["health"] == "doop" => crate::doop::health(c),
                // An agent's listing reads its own app, not the API's totals.
                _ if agent => agent_health(own_app(&all, e, &apps)),
                // So does a help desk's: another desk's webhook doesn't make this one connected.
                _ if desk => desk_health(c, own_app(&all, e, &apps), now_ms),
                _ if e["health"] == "connectors" => connector_health(c, &id),
                // A video service's listing counts its own embeds (embeds.rs).
                _ if e["health"] == "embeds" => embeds_health(c, &id),
                Some(p) if p["errors"].as_i64().unwrap_or(0) > 0 => {
                    health("attention", p["last_error"].as_str().filter(|_| show_errors).map(|m| format!("Last error: {m}")).unwrap_or_else(|| "A connection is failing".into()))
                }
                Some(p) => health("connected", n(p["connections"].as_i64().unwrap_or(0), "connection", "connections")),
                None => {
                    let key = e["health"].as_str().unwrap_or_default();
                    let mut h = by_key.get(key).cloned().unwrap_or_else(|| health("available", ""));
                    // A listing that shares a connection method says so: an inbound address
                    // makes Tally possible, it does not mean Tally was set up.
                    if key != id && key != "links" && e["party"] == "third" {
                        let method = match key {
                            "inbound" => "inbound addresses",
                            "api" => "the API",
                            "mcp" => "the MCP endpoint",
                            "email" => "email intake",
                            "webhooks" => "webhooks",
                            _ => "GitHub",
                        };
                        h["detail"] = json!(format!("Through {method}: {}", h["detail"].as_str().unwrap_or_default()));
                    }
                    h
                }
            };
            if e["install"]["kind"] == "docs" {
                e["setup"] = setup(e);
                e["install"] = json!({"kind":"setup", "target": format!("/integrations/{id}")});
            }
            e["health"] = json!({ "key": e["health"], "state": h["state"], "detail": h["detail"] });
        }
    }
    cat
}

// ---- HTTP ------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

/// The signed-in person, refused when a guest (or unknown).
fn non_guest(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) if r != "guest" => Ok(user),
        _ => Err(error(StatusCode::FORBIDDEN, "guests cannot see the workspace's integrations")),
    }
}

fn manages(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

pub async fn get_directory(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match non_guest(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let show_errors = manages(&st, &user);
    let mut dir = st.store.with_conn(|c| directory(c, &st.config, now, show_errors));
    dir["published"] = json!(crate::compat::apps::published(&st.store));
    AxumJson(dir).into_response()
}

pub async fn list_connections(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match non_guest(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let workspace = manages(&st, &user);
    match st.store.with_conn(|c| crate::connections::list(c, &user, workspace)) {
        Ok(rows) => AxumJson(json!({ "connections": rows })).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn create_connection(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match non_guest(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let personal = match input["scope"].as_str().unwrap_or("workspace") {
        "workspace" => false,
        "user" => true,
        _ => return error(StatusCode::BAD_REQUEST, "`scope` is workspace or user"),
    };
    if !personal && !manages(&st, &user) {
        return error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace");
    }
    let Some(provider) = input["provider"].as_str() else { return error(StatusCode::BAD_REQUEST, "`provider` is required") };
    let account = input["account"].as_str().map(str::trim).filter(|a| !a.is_empty());
    let new = crate::connections::NewConnection {
        provider,
        user_id: personal.then_some(user.as_str()),
        account,
        credentials: &input["credentials"],
        created_by: &user,
    };
    match crate::connections::save(&st.store, &new) {
        Ok(id) => match st.store.with_conn(|c| crate::connections::public_row(c, &id)) {
            Ok(Some(row)) => (StatusCode::CREATED, AxumJson(row)).into_response(),
            _ => error(StatusCode::INTERNAL_SERVER_ERROR, "saved, but could not be read back"),
        },
        Err(e) => error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn delete_connection(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match non_guest(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = st.store.with_conn(|c| crate::connections::public_row(c, &id)).ok().flatten();
    let Some(row) = row else { return error(StatusCode::NOT_FOUND, "no such connection") };
    let allowed = match row["user_id"].as_str() {
        Some(owner) => owner == user,
        None => manages(&st, &user),
    };
    if !allowed {
        // Someone else's personal connection is not shown to this caller at all.
        return if row["user_id"].is_string() { error(StatusCode::NOT_FOUND, "no such connection") } else { error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace") };
    }
    match crate::connections::delete(&st.store, &id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// A portable setup destination for catalog entries that previously required the repository.
/// Paths stay relative to the member's own server. No credentials or callback guesses.
fn setup(entry: &Json) -> Json {
    let via = |kind: &str| entry["via"].as_array().into_iter().flatten().any(|v| v == kind);
    let (method, instructions) = match entry["health"].as_str().unwrap_or_default() {
        "connectors" => ("connectors", "Ask a workspace admin to enable this MCP connector. Then connect your own account in Agent settings."),
        "figma" => ("figma", "Connect your Figma account to show frame previews when you paste a design link."),
        "links" => ("links", "Add a custom issue tracker in the test tool. Replace TEAM with your team key and leave the issue placeholder intact."),
        "embeds" => ("embed", "Paste a video link on its own line in an issue, comment or document. The preview appears automatically. No account connection is required."),
        "webhooks" if !via("oauth") && !via("api-key") => ("webhooks", "In API settings, create a webhook with the receiver URL. Select events and copy the signing secret to the receiver."),
        _ if via("mcp") => ("mcp", "Add the MCP address as a remote server in the client. Choose OAuth, sign in to Tangent and review the permissions."),
        _ if via("api-key") => ("key", "Create a personal API key with only the permissions and teams this tool needs. Enter the key and GraphQL endpoint in its connection settings."),
        _ => ("oauth", "To connect a new client, register the callback URL supplied by the publisher. Choose the required permissions and enter the credentials in the client’s settings."),
    };
    let mut value = json!({"method":method, "instructions":instructions});
    if via("oauth") && method != "connectors" && method != "mcp" {
        let name = crate::compat::oauth::encode(entry["name"].as_str().unwrap_or_default());
        value["registrationPath"] = json!(format!("/oauth/apps/new?name={name}&scopes=read"));
    }
    value
}

/// A public, shareable setup page. Only public listing information is available here.
/// Neither a pasted URL nor catalog text alone can start an install for an unreviewed app.
pub async fn setup_page(State(st): State<CompatState>, Path(id): Path<String>) -> Response {
    use crate::compat::{apps, oauth::escape};
    let cat = catalog();
    let Some(e) = cat["entries"].as_array().into_iter().flatten().find(|e| e["id"] == id) else {
        return apps::html(StatusCode::NOT_FOUND, "Integration unavailable", "<h1>Integration unavailable</h1>", None);
    };
    let name = e["name"].as_str().unwrap_or_default();
    let mut body = format!("<h1>{}</h1><p class=\"note\">Published by {}</p><p>{}</p>",
        escape(name), escape(e["publisher"].as_str().unwrap_or_default()), escape(e["summary"].as_str().unwrap_or_default()));
    if e["install"]["kind"] == "settings" {
        body.push_str("<p>Open Settings → Integrations in Tangent and choose Set up beside this integration.</p>");
    } else {
        let info = setup(e);
        let published = apps::published(&st.store);
        let clients: Vec<_> = published.iter().filter(|a| a["catalogId"] == id).collect();
        if clients.is_empty() || info["method"] != "oauth" {
            body.push_str(&format!("<p>{}</p>", escape(info["instructions"].as_str().unwrap_or_default())));
        }
        let base = escape(&st.config.public_url);
        match info["method"].as_str() {
            Some("key" | "oauth") => body.push_str(&format!("<p>GraphQL endpoint</p><code>{base}/graphql</code>")),
            Some("mcp") => body.push_str(&format!("<p>MCP address</p><code>{base}/mcp</code>")),
            Some("links") => body.push_str(&format!("<code>{base}/team/TEAM/new</code><code>{base}/issue/$(id)</code>")),
            _ => {}
        }
        for app in clients {
            body.push_str(&format!(r#"<p><a class="install" href="{}">Review {}</a></p>"#,
                escape(app["detailsUrl"].as_str().unwrap_or_default()), escape(app["name"].as_str().unwrap_or_default())));
        }
        if let Some(path) = info["registrationPath"].as_str() {
            body.push_str(&format!(r#"<p><a href="{}">Register a client</a></p>"#, escape(path)));
        }
    }
    if let Some(site) = e["website"].as_str().filter(|s| is_https(s)) {
        body.push_str(&format!(r#"<a href="{}" rel="noreferrer">Publisher website</a>"#, escape(site)));
    }
    apps::html(StatusCode::OK, name, &body, None)
}
