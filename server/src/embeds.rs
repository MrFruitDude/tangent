//! Rich link embeds: Figma snapshots (INT-70), Doop canvases and frames (DIR-375, `doop.rs`)
//! and video posters and players for Loom (DIR-223), YouTube (DIR-353), Descript (DIR-222) and
//! Tella (DIR-355); and, so that every preview the editor offers comes from here (EDIT-17), Vimeo
//! videos, live Miro boards and CodePen pens (oEmbed, `kind: "frame"`: the provider's own frame
//! opens in place on click) and GitHub and Google Docs pages (the page's own card, `og:` tags,
//! `kind: "link"`; a page with no card, such as a private document, is kept as `no_preview` and
//! drawn as a plain link card).
//!
//! A supported link on a line of its own in a description, comment or document is drawn by the
//! apps as an embed. The apps never contact the vendor to draw it: they ask this server, which
//! fetches once and keeps a snapshot (connector mode). So opening an issue does not tell other
//! sites who looked at it (EDIT-17), and a Figma file is read with the workspace's connection,
//! not the viewer's.
//!
//! - `GET /api/embeds?url=<link>`: the embed for a link: provider, title, subtitle, a snapshot
//!   image (`/api/embeds/images/<id>`), its size, the player address for videos, when it was
//!   taken. The first request takes the snapshot; later ones return it unchanged, so
//!   a preview stays as it was when the link was added. Guests read existing snapshots only.
//! - `POST /api/embeds/refresh` `{"url"}`: take the snapshot again (the refresh button).
//! - `GET /api/embeds/images/<id>`: a snapshot image, for any signed-in person.
//! - `GET|PUT /api/embeds/settings`: per-provider endpoint overrides (an oEmbed proxy, or a test
//!   double), for people who manage integrations.
//!
//! Figma: the workspace connection with provider `figma` (`connections.rs`, made through
//! `POST /api/integrations/connections`) holds `{"token", "kind": "personal"|"oauth",
//! "api_base"?}`. A frame link (`?node-id=1-2`) renders that node with the REST images API
//! (`GET /v1/images/:key?ids=1:2&format=png&scale=2`) and names it from
//! `GET /v1/files/:key/nodes?ids=1:2&depth=1`; a file link uses the file's own thumbnail
//! (`GET /v1/files/:key?depth=1`). Videos: each provider's published oEmbed endpoint
//! (oembed.com/providers.json; Descript's `api.descript.com/v2/oembed`), whose `thumbnail_url`
//! becomes the poster and whose iframe `src` (on the provider's own host) the player.
//!
//! Doop: a link to a canvas (`/c/<id>`, `?page=<id>`) or a frame (`?frame=<id>`) on one of the
//! workspace's Doop servers (`doop.rs`, host patterns). A frame shows Doop's public render of it
//! (`GET /i/<frame>.png`); a canvas shows the image its page's `og:image` names (on the same
//! server). The canvas page's `og:title` names it when the page carries a canvas card. A canvas
//! whose page has no image (Doop's private canvases serve only the app's own page) is kept as
//! the error `no_preview`, and the apps draw a plain link card with the Doop name.
//!
//! External ids are checked against strict patterns before they go into a vendor URL, and are
//! added with the URL builder (percent-encoded). Every call goes through `outbound::guard` and a
//! pinned client without redirects; a failure is kept as its status only.
//!
//! Who sees what (wave 25 fixes):
//! - A snapshot is answered, and taken, only for someone who can see an issue description, a
//!   comment, a document or a project update that holds the link (in any spelling that comes to
//!   the same canonical link). Anyone else gets 404, as if there were none, so a private team's
//!   Figma frame does not leak to guests or people outside the team. Snapshot images follow
//!   their link's rule.
//! - Each person may make the server contact vendors [`FETCHES_PER_WINDOW`] times per ten
//!   minutes (new snapshots and refreshes; reading a kept one is free).
//! - Snapshot images are capped at [`STORAGE_MAX_BYTES`] in total (workspace setting
//!   `embeds_storage_max_bytes`); past it, the least recently viewed snapshots are dropped.
//! - [`sweep`] (hourly) drops snapshots whose link no longer appears anywhere.

use crate::Store;
use crate::compat::CompatState;
use axum::Json as AxumJson;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::time::Duration;

/// Connection provider id of the Figma connector.
pub const FIGMA: &str = "figma";
/// Workspace setting with endpoint overrides (`{"loom": "https://…"}`).
const SETTING: &str = "embeds_endpoints";
const TIMEOUT: Duration = Duration::from_secs(10);
/// Largest vendor JSON answer and snapshot image read.
const JSON_MAX: usize = 1 << 20;
const IMAGE_MAX: usize = 8 << 20;
/// A failed snapshot is tried again after this long (or at once on refresh).
const RETRY_FAILED_MS: i64 = 5 * 60_000;
/// Vendor fetches one person may cause per window (workspace setting `embeds_fetches_per_window`).
pub const FETCHES_PER_WINDOW: i64 = 60;
const FETCH_WINDOW_MS: i64 = 10 * 60_000;
/// Total snapshot image storage (workspace setting `embeds_storage_max_bytes`).
pub const STORAGE_MAX_BYTES: i64 = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Figma,
    Loom,
    Youtube,
    Descript,
    Tella,
    Doop,
    Vimeo,
    Miro,
    Codepen,
    Github,
    GoogleDocs,
}

impl Provider {
    pub const ALL: [Provider; 11] = [
        Provider::Figma,
        Provider::Loom,
        Provider::Youtube,
        Provider::Descript,
        Provider::Tella,
        Provider::Doop,
        Provider::Vimeo,
        Provider::Miro,
        Provider::Codepen,
        Provider::Github,
        Provider::GoogleDocs,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Provider::Figma => "figma",
            Provider::Loom => "loom",
            Provider::Youtube => "youtube",
            Provider::Descript => "descript",
            Provider::Tella => "tella",
            Provider::Doop => "doop",
            Provider::Vimeo => "vimeo",
            Provider::Miro => "miro",
            Provider::Codepen => "codepen",
            Provider::Github => "github",
            Provider::GoogleDocs => "google_docs",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Provider::Figma => "Figma",
            Provider::Loom => "Loom",
            Provider::Youtube => "YouTube",
            Provider::Descript => "Descript",
            Provider::Tella => "Tella",
            Provider::Doop => "Doop",
            Provider::Vimeo => "Vimeo",
            Provider::Miro => "Miro",
            Provider::Codepen => "CodePen",
            Provider::Github => "GitHub",
            Provider::GoogleDocs => "Google Docs",
        }
    }

    /// How the apps draw it: `design` (a still image, opened in the vendor's app), `video` (a
    /// poster that plays in place), `frame` (a poster whose live frame opens in place) or `link`
    /// (the page's own card, opened in the browser).
    pub fn kind(self) -> &'static str {
        match self {
            Provider::Figma | Provider::Doop => "design",
            Provider::Miro | Provider::Codepen => "frame",
            Provider::Github | Provider::GoogleDocs => "link",
            _ => "video",
        }
    }

    /// Whether the embed is a design (a still image, opened in the vendor's app when clicked)
    /// rather than a video.
    pub fn is_design(self) -> bool {
        matches!(self, Provider::Figma | Provider::Doop)
    }

    /// The vendor's own endpoint: Figma's REST API base, else the oEmbed endpoint. Doop has
    /// none: each link names its own server (an override points every Doop link at one).
    pub fn default_endpoint(self) -> &'static str {
        match self {
            Provider::Figma => "https://api.figma.com",
            Provider::Loom => "https://www.loom.com/v1/oembed",
            Provider::Youtube => "https://www.youtube.com/oembed",
            Provider::Descript => "https://api.descript.com/v2/oembed",
            Provider::Tella => "https://www.tella.tv/api/oembed",
            Provider::Doop => "",
            Provider::Vimeo => "https://vimeo.com/api/oembed.json",
            Provider::Miro => "https://miro.com/api/v1/oembed",
            Provider::Codepen => "https://codepen.io/api/oembed",
            // Page providers: the site the page is on (an override replaces it).
            Provider::Github => "https://github.com",
            Provider::GoogleDocs => "https://docs.google.com",
        }
    }

    fn of_id(id: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Hosts a player address may be on (a video's iframe `src`).
    fn player_hosts(self) -> &'static [&'static str] {
        match self {
            Provider::Figma | Provider::Doop | Provider::Github | Provider::GoogleDocs => &[],
            Provider::Vimeo => &["player.vimeo.com"],
            Provider::Miro => &["miro.com"],
            Provider::Codepen => &["codepen.io"],
            Provider::Loom => &["loom.com", "www.loom.com"],
            Provider::Youtube => &["www.youtube.com", "youtube.com", "www.youtube-nocookie.com"],
            Provider::Descript => &["share.descript.com", "descript.com", "www.descript.com"],
            Provider::Tella => &["www.tella.tv", "tella.tv", "www.tella.com", "tella.com"],
        }
    }
}

/// A recognised embed link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub provider: Provider,
    /// The link as the vendor's oEmbed expects it, and what the snapshot is kept under.
    pub canonical: String,
    /// The vendor's id: a Figma file key, a video id.
    pub id: String,
    /// A Figma node (`1:2`) or a Doop frame, when the link points at a frame; a pen's author.
    pub node: Option<String>,
    /// A Doop canvas page, when the link points at one.
    pub page: Option<String>,
    /// The Doop server the link is on (`https://host[:port]`).
    pub origin: Option<String>,
}

fn all(s: &str, ok: impl Fn(char) -> bool, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.chars().count()) && s.chars().all(ok)
}

fn alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn slug(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// A Figma node id from a link: `1-2`, `1:2` (or `1%3A2`, decoded by the URL parser) → `1:2`.
fn figma_node(raw: &str) -> Option<String> {
    let (a, b) = raw.split_once([':', '-'])?;
    (all(a, |c| c.is_ascii_digit(), 1, 12) && all(b, |c| c.is_ascii_digit(), 1, 12)).then(|| format!("{a}:{b}"))
}

/// Recognise a supported link with the default Doop hosts ([`crate::doop::DEFAULT_HOSTS`]).
pub fn parse(url: &str) -> Option<Link> {
    let defaults: Vec<String> = crate::doop::DEFAULT_HOSTS.iter().map(|s| s.to_string()).collect();
    parse_with(url, &defaults)
}

/// Recognise a supported link with the workspace's Doop hosts.
pub fn parse_in(c: &Connection, url: &str) -> Option<Link> {
    parse_with(url, &crate::doop::hosts(c))
}

/// A Doop canvas or frame link: `/c/<canvas>` (or its prototype `/c/<canvas>/proto`) with an
/// optional `?frame=` or `?page=`. Ids are Doop's (nanoid: letters, digits, `-`, `_`).
fn doop_link(u: &reqwest::Url, segs: &[&str]) -> Option<Link> {
    let canvas = match segs {
        ["c", id] | ["c", id, "proto"] => *id,
        _ => return None,
    };
    if !all(canvas, slug, 4, 64) {
        return None;
    }
    let query = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
    let checked = |v: Option<String>| -> Option<Option<String>> {
        match v {
            Some(v) if all(&v, slug, 1, 64) => Some(Some(v)),
            Some(_) => None,
            None => Some(None),
        }
    };
    let frame = checked(query("frame"))?;
    let page = if frame.is_some() { None } else { checked(query("page"))? };
    let host = u.host_str()?.to_ascii_lowercase();
    let origin = match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    };
    let canonical = match (&frame, &page) {
        (Some(f), _) => format!("{origin}/c/{canvas}?frame={f}"),
        (None, Some(p)) => format!("{origin}/c/{canvas}?page={p}"),
        (None, None) => format!("{origin}/c/{canvas}"),
    };
    Some(Link { provider: Provider::Doop, canonical, id: canvas.to_string(), node: frame, page, origin: Some(origin) })
}

/// Recognise a supported link, or None. Only https links on the vendors' own hosts count, and
/// Doop links on one of `doop_hosts` (http only where a pattern says so).
pub fn parse_with(url: &str, doop_hosts: &[String]) -> Option<Link> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    let segs: Vec<&str> = u.path_segments().map(|s| s.filter(|p| !p.is_empty()).collect()).unwrap_or_default();
    if crate::doop::is_doop(doop_hosts, &u) {
        return doop_link(&u, &segs);
    }
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let query = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
    let link = |provider, canonical: String, id: &str, node| Some(Link { provider, canonical, id: id.to_string(), node, page: None, origin: None });
    match host.as_str() {
        "figma.com" => {
            let (kind, key) = (segs.first()?, segs.get(1)?);
            if !["file", "design", "proto", "board"].contains(kind) || !all(key, alnum, 10, 128) {
                return None;
            }
            let node = match query("node-id") {
                Some(raw) => Some(figma_node(&raw)?),
                None => None,
            };
            let canonical = match &node {
                Some(n) => format!("https://www.figma.com/{kind}/{key}?node-id={}", n.replace(':', "-")),
                None => format!("https://www.figma.com/{kind}/{key}"),
            };
            link(Provider::Figma, canonical, key, node)
        }
        "youtube.com" | "m.youtube.com" => {
            let id = match segs.as_slice() {
                ["watch"] => query("v")?,
                ["shorts" | "embed" | "live", id, ..] => id.to_string(),
                _ => return None,
            };
            all(&id, slug, 6, 20).then_some(())?;
            link(Provider::Youtube, format!("https://www.youtube.com/watch?v={id}"), &id, None)
        }
        "youtu.be" => {
            let id = segs.first()?;
            all(id, slug, 6, 20).then_some(())?;
            link(Provider::Youtube, format!("https://www.youtube.com/watch?v={id}"), id, None)
        }
        "loom.com" => match segs.as_slice() {
            ["share" | "embed", id, ..] if all(id, alnum, 8, 64) => link(Provider::Loom, format!("https://www.loom.com/share/{id}"), id, None),
            _ => None,
        },
        "share.descript.com" => match segs.as_slice() {
            ["view" | "embed", id, ..] if all(id, slug, 4, 64) => link(Provider::Descript, format!("https://share.descript.com/view/{id}"), id, None),
            _ => None,
        },
        "tella.tv" | "tella.com" => match segs.as_slice() {
            ["video", id, ..] if all(id, slug, 1, 200) => link(Provider::Tella, format!("https://www.tella.tv/video/{id}"), id, None),
            _ => None,
        },
        // vimeo.com/<id>, vimeo.com/channels/<c>/<id>, vimeo.com/<id>/<hash> (unlisted).
        "vimeo.com" => {
            let digits = |s: &&str| all(s, |c| c.is_ascii_digit(), 3, 15);
            let (id, hash) = match segs.as_slice() {
                [id] if digits(id) => (*id, None),
                [id, hash] if digits(id) && all(hash, alnum, 4, 20) => (*id, Some(*hash)),
                ["channels" | "groups", _, id] | ["channels" | "groups", _, "videos", id] if digits(id) => (*id, None),
                _ => return None,
            };
            let canonical = match hash {
                Some(h) => format!("https://vimeo.com/{id}/{h}"),
                None => format!("https://vimeo.com/{id}"),
            };
            link(Provider::Vimeo, canonical, id, None)
        }
        "player.vimeo.com" => match segs.as_slice() {
            ["video", id] if all(id, |c| c.is_ascii_digit(), 3, 15) => link(Provider::Vimeo, format!("https://vimeo.com/{id}"), id, None),
            _ => None,
        },
        // Board ids are base64-like (`uXjVN1a2b3c=`).
        "miro.com" => match segs.as_slice() {
            ["app", "board" | "live-embed", id, ..] if all(id, |c| slug(c) || c == '=', 4, 64) => link(Provider::Miro, format!("https://miro.com/app/board/{id}/"), id, None),
            _ => None,
        },
        "codepen.io" => match segs.as_slice() {
            [user, "pen" | "full" | "details" | "embed", id, ..] if all(user, slug, 1, 64) && all(id, alnum, 3, 32) => {
                link(Provider::Codepen, format!("https://codepen.io/{user}/pen/{id}"), id, Some(user.to_string()))
            }
            _ => None,
        },
        // A repository or anything in one (pull requests, issues, files, commits).
        "github.com" => {
            let (owner, repo) = (segs.first()?, segs.get(1)?);
            let reserved = ["settings", "orgs", "marketplace", "login", "sponsors", "notifications", "explore", "topics", "features", "pricing", "about"];
            if !all(owner, slug, 1, 39) || reserved.contains(owner) || !all(repo, |c| slug(c) || c == '.', 1, 100) {
                return None;
            }
            let rest: Vec<&str> = segs.iter().take(6).copied().collect();
            if rest.iter().any(|p| !all(p, |c| slug(c) || c == '.', 1, 200)) {
                return None;
            }
            link(Provider::Github, format!("https://github.com/{}", rest.join("/")), &format!("{owner}/{repo}"), None)
        }
        "docs.google.com" => match segs.as_slice() {
            [kind @ ("document" | "spreadsheets" | "presentation" | "forms"), "d", id, ..] if all(id, slug, 8, 128) => {
                link(Provider::GoogleDocs, format!("https://docs.google.com/{kind}/d/{id}"), id, None)
            }
            _ => None,
        },
        _ => None,
    }
}

// ---- storage ---------------------------------------------------------------------------------

fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS link_embeds (
           key TEXT PRIMARY KEY,
           provider TEXT NOT NULL,
           title TEXT,
           subtitle TEXT,
           image_id TEXT,
           image_width INTEGER,
           image_height INTEGER,
           player TEXT,
           status TEXT NOT NULL,
           error_code TEXT,
           error TEXT,
           fetched_at INTEGER NOT NULL,
           fetched_by TEXT,
           refreshes INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS link_embed_images (
           id TEXT PRIMARY KEY,
           content_type TEXT NOT NULL,
           bytes BLOB NOT NULL,
           created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS link_embed_fetches (
           user_id TEXT NOT NULL,
           at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS link_embed_fetches_user ON link_embed_fetches (user_id, at);",
    )?;
    // Added after the first wave 25 databases: when a snapshot was last shown (for eviction).
    let has: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('link_embeds') WHERE name = 'last_used_at'", [], |r| r.get(0))?;
    if has == 0 {
        c.execute_batch("ALTER TABLE link_embeds ADD COLUMN last_used_at INTEGER")?;
    }
    Ok(())
}

fn int_setting(c: &Connection, key: &str, default: i64) -> i64 {
    crate::audit::setting(c, key).ok().flatten().and_then(|v| v.trim().parse().ok()).filter(|n: &i64| *n > 0).unwrap_or(default)
}

// ---- who may see a link ------------------------------------------------------------------------

/// Where links live: (entity, text column).
fn sources() -> [(&'static crate::schema::Entity, &'static str); 4] {
    [(&crate::schema::ISSUES, "description"), (&crate::schema::COMMENTS, "body"), (&crate::documents::DOCUMENTS, "body"), (&crate::schema::PROJECT_UPDATES, "body")]
}

/// A LIKE pattern for text containing `id` (`%` and `_` escaped with `\`).
fn containing(id: &str) -> String {
    let escaped: String = id.chars().flat_map(|c| if matches!(c, '%' | '_' | '\\') { vec!['\\', c] } else { vec![c] }).collect();
    format!("%{escaped}%")
}

/// Whether `text` holds a link that comes to `link` (any spelling of it).
fn holds(text: &str, link: &Link, doop_hosts: &[String]) -> bool {
    crate::codehost::urls_in(text).iter().any(|u| parse_with(u, doop_hosts).is_some_and(|l| l.canonical == link.canonical))
}

/// Whether `user` can see some issue, comment, document or project update holding `link`.
/// `None` checks every row (is the link used anywhere at all).
fn seen_by(c: &Connection, user: Option<&str>, link: &Link) -> rusqlite::Result<bool> {
    let access = match user {
        Some(u) => Some(crate::access::Access::for_user(c, u)?),
        None => None,
    };
    let pattern = containing(&link.id);
    let doop_hosts = crate::doop::hosts(c);
    for (entity, column) in sources() {
        let clause = format!("WHERE {column} LIKE ?1 ESCAPE '\\'");
        let rows = match &access {
            Some(a) => crate::access::rows_for(c, a, entity, &clause, [&pattern])?,
            None => crate::compat::db::rows(c, entity, &clause, [&pattern])?,
        };
        if rows.iter().any(|r| r[column].as_str().is_some_and(|t| holds(t, link, &doop_hosts))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Count one vendor fetch for `user`, or `false` when they are over the limit.
fn take_fetch(c: &Connection, user: &str, now: i64) -> rusqlite::Result<bool> {
    let limit = int_setting(c, "embeds_fetches_per_window", FETCHES_PER_WINDOW);
    c.execute("DELETE FROM link_embed_fetches WHERE at < ?1", [now - FETCH_WINDOW_MS])?;
    let used: i64 = c.query_row("SELECT COUNT(*) FROM link_embed_fetches WHERE user_id = ?1", [user], |r| r.get(0))?;
    if used >= limit {
        return Ok(false);
    }
    c.execute("INSERT INTO link_embed_fetches (user_id, at) VALUES (?1, ?2)", params![user, now])?;
    Ok(true)
}

/// Drop one snapshot and its image.
fn drop_embed(c: &Connection, key: &str) -> rusqlite::Result<()> {
    c.execute("DELETE FROM link_embed_images WHERE id = (SELECT image_id FROM link_embeds WHERE key = ?1)", [key])?;
    c.execute("DELETE FROM link_embeds WHERE key = ?1", [key])?;
    Ok(())
}

/// Keep image storage under the cap: drop the least recently viewed snapshots (never `keep`).
fn evict(c: &Connection, keep: &str) -> rusqlite::Result<usize> {
    let cap = int_setting(c, "embeds_storage_max_bytes", STORAGE_MAX_BYTES);
    let mut dropped = 0;
    loop {
        let used: i64 = c.query_row("SELECT COALESCE(SUM(length(bytes)), 0) FROM link_embed_images", [], |r| r.get(0))?;
        if used <= cap {
            return Ok(dropped);
        }
        let oldest: Option<String> = c
            .query_row(
                "SELECT key FROM link_embeds WHERE image_id IS NOT NULL AND key != ?1 ORDER BY COALESCE(last_used_at, fetched_at) ASC, fetched_at ASC LIMIT 1",
                [keep],
                |r| r.get(0),
            )
            .optional()?;
        let Some(key) = oldest else { return Ok(dropped) };
        drop_embed(c, &key)?;
        dropped += 1;
    }
}

/// Drop snapshots whose link no longer appears in any issue, comment, document or project
/// update. Returns how many were dropped.
pub fn sweep(store: &Store) -> usize {
    store
        .with_conn(|c| -> rusqlite::Result<usize> {
            migrate(c)?;
            let keys: Vec<String> = c.prepare("SELECT key FROM link_embeds")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            let mut dropped = 0;
            for key in keys {
                let used = match parse_in(c, &key) {
                    Some(link) => seen_by(c, None, &link)?,
                    None => false,
                };
                if !used {
                    drop_embed(c, &key)?;
                    dropped += 1;
                }
            }
            Ok(dropped)
        })
        .unwrap_or(0)
}

/// Sweep unused snapshots every hour.
pub fn spawn(store: std::sync::Arc<Store>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tick.tick().await;
            let s = store.clone();
            let _ = tokio::task::spawn_blocking(move || sweep(&s)).await;
        }
    });
}

/// What was fetched, before it is kept.
#[derive(Default)]
struct Fetched {
    title: Option<String>,
    subtitle: Option<String>,
    image: Option<(String, Vec<u8>)>,
    size: Option<(i64, i64)>,
    player: Option<String>,
}

/// Why a snapshot could not be taken: a code the apps act on and a sentence they show. Never
/// anything the vendor wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
}

fn fail(code: &'static str, message: impl Into<String>) -> Failure {
    Failure { code, message: message.into() }
}

fn row_json(c: &Connection, key: &str) -> rusqlite::Result<Option<Json>> {
    c.query_row(
        "SELECT provider, title, subtitle, image_id, image_width, image_height, player, status, error_code, error, fetched_at, refreshes FROM link_embeds WHERE key = ?1",
        [key],
        |r| {
            let provider: String = r.get(0)?;
            let image: Option<String> = r.get(3)?;
            Ok(json!({
                "url": key,
                "provider": provider,
                "providerName": Provider::of_id(&provider).map(Provider::title),
                "kind": Provider::of_id(&provider).map_or("video", Provider::kind),
                "title": r.get::<_, Option<String>>(1)?,
                "subtitle": r.get::<_, Option<String>>(2)?,
                "image": image.map(|i| format!("/api/embeds/images/{i}")),
                "imageWidth": r.get::<_, Option<i64>>(4)?,
                "imageHeight": r.get::<_, Option<i64>>(5)?,
                "player": r.get::<_, Option<String>>(6)?,
                "status": r.get::<_, String>(7)?,
                "error": r.get::<_, Option<String>>(8)?.map(|code| json!({ "code": code, "message": r.get::<_, Option<String>>(9).ok().flatten() })),
                "fetchedAt": crate::time::format_ts(r.get::<_, i64>(10)?),
                "refreshes": r.get::<_, i64>(11)?,
            }))
        },
    )
    .optional()
}

fn keep(store: &Store, link: &Link, user: &str, result: Result<Fetched, Failure>, refresh: bool) -> rusqlite::Result<()> {
    let now = store.now_ms();
    store.with_conn(|c| {
        migrate(c)?;
        let old: Option<Option<String>> = c.query_row("SELECT image_id FROM link_embeds WHERE key = ?1", [&link.canonical], |r| r.get(0)).optional()?;
        let bump = i64::from(refresh && old.is_some());
        match result {
            Ok(f) => {
                let image_id = match f.image {
                    Some((ty, bytes)) => {
                        let id = uuid::Uuid::new_v4().simple().to_string();
                        c.execute("INSERT INTO link_embed_images (id, content_type, bytes, created_at) VALUES (?1, ?2, ?3, ?4)", params![id, ty, bytes, now])?;
                        Some(id)
                    }
                    None => None,
                };
                if let Some(Some(prev)) = &old {
                    c.execute("DELETE FROM link_embed_images WHERE id = ?1", [prev])?;
                }
                c.execute(
                    "INSERT INTO link_embeds (key, provider, title, subtitle, image_id, image_width, image_height, player, status, error_code, error, fetched_at, fetched_by, refreshes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'ok', NULL, NULL, ?9, ?10, 0)
                     ON CONFLICT(key) DO UPDATE SET title = excluded.title, subtitle = excluded.subtitle, image_id = excluded.image_id, image_width = excluded.image_width,
                       image_height = excluded.image_height, player = excluded.player, status = 'ok', error_code = NULL, error = NULL, fetched_at = excluded.fetched_at,
                       fetched_by = excluded.fetched_by, refreshes = refreshes + ?11",
                    params![link.canonical, link.provider.id(), f.title, f.subtitle, image_id, f.size.map(|s| s.0), f.size.map(|s| s.1), f.player, now, user, bump],
                )?;
                evict(c, &link.canonical)?;
            }
            Err(e) => {
                // A failed refresh keeps the snapshot people already saw; only the error is new.
                c.execute(
                    "INSERT INTO link_embeds (key, provider, status, error_code, error, fetched_at, fetched_by) VALUES (?1, ?2, 'error', ?3, ?4, ?5, ?6)
                     ON CONFLICT(key) DO UPDATE SET status = CASE WHEN image_id IS NULL THEN 'error' ELSE 'stale' END, error_code = excluded.error_code, error = excluded.error,
                       fetched_at = CASE WHEN image_id IS NULL THEN excluded.fetched_at ELSE fetched_at END, fetched_by = excluded.fetched_by",
                    params![link.canonical, link.provider.id(), e.code, e.message, now, user],
                )?;
            }
        }
        Ok(())
    })
}

/// Snapshots held, for the directory's health line: `(providers' embeds, of which failing)`.
pub fn counts(c: &Connection, provider: Option<&str>) -> (i64, i64) {
    if migrate(c).is_err() {
        return (0, 0);
    }
    c.query_row(
        "SELECT COUNT(*), COALESCE(SUM(status = 'error'), 0) FROM link_embeds WHERE ?1 IS NULL OR provider = ?1",
        params![provider],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap_or((0, 0))
}

// ---- fetching --------------------------------------------------------------------------------

fn endpoint(store: &Store, p: Provider, creds: Option<&Json>) -> String {
    let from_creds = creds.and_then(|c| c["api_base"].as_str()).map(str::to_string);
    let from_setting = store.with_conn(|c| crate::audit::setting(c, SETTING)).ok().flatten().and_then(|s| serde_json::from_str::<Json>(&s).ok()).and_then(|j| j[p.id()].as_str().map(str::to_string));
    from_creds.or(from_setting).unwrap_or_else(|| p.default_endpoint().to_string()).trim_end_matches('/').to_string()
}

/// GET one checked URL; returns the body (at most `max` bytes) and its content type.
async fn get_bytes(store: &Store, url: &reqwest::Url, auth: Option<(&str, String)>, connection: Option<&str>, max: usize) -> Result<(Vec<u8>, String), Option<u16>> {
    get_accepting(store, url, auth, connection, max, "application/json, image/*").await
}

async fn get_accepting(store: &Store, url: &reqwest::Url, auth: Option<(&str, String)>, connection: Option<&str>, max: usize, accept: &'static str) -> Result<(Vec<u8>, String), Option<u16>> {
    fetch_checked(store, url, auth, connection, max, accept).await.map_err(|r| r.status)
}

/// Why a fetch failed: the HTTP status (None: unreachable, or refused before sending) and
/// whether the answer was an HTML page. From an endpoint that answers JSON, an HTML 403 is a
/// bot check in front of it, not the provider saying the item is private.
struct Refusal {
    status: Option<u16>,
    html: bool,
}

async fn fetch_checked(store: &Store, url: &reqwest::Url, auth: Option<(&str, String)>, connection: Option<&str>, max: usize, accept: &'static str) -> Result<(Vec<u8>, String), Refusal> {
    let refused = |status| Refusal { status, html: false };
    let (host, addr) = crate::outbound::guard(store, url.as_str()).await.map_err(|_| refused(None))?;
    let client = crate::outbound::pinned_client(&host, addr, TIMEOUT);
    let res = crate::outbound::send(store, connection, &[Duration::from_millis(300)], || {
        let mut b = client.get(url.clone()).header("accept", accept);
        if let Some((name, value)) = &auth {
            b = b.header(*name, value.as_str());
        }
        b
    })
    .await
    .map_err(|e| Refusal { status: e.status, html: e.message.trim_start().starts_with('<') })?;
    let ty = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    if res.content_length().is_some_and(|n| n as usize > max) {
        return Err(refused(Some(413)));
    }
    let bytes = res.bytes().await.map_err(|_| refused(None))?;
    if bytes.len() > max {
        return Err(refused(Some(413)));
    }
    Ok((bytes.to_vec(), ty))
}

async fn get_json(store: &Store, url: &reqwest::Url, auth: Option<(&str, String)>, connection: Option<&str>) -> Result<Json, Option<u16>> {
    let (bytes, _) = get_bytes(store, url, auth, connection, JSON_MAX).await?;
    serde_json::from_slice(&bytes).map_err(|_| Some(502))
}

/// A snapshot image from an address the vendor gave: an https (or, for a test double the
/// operator allowed, http) image, size-capped.
async fn image(store: &Store, raw: &str) -> Option<(String, Vec<u8>)> {
    let url = reqwest::Url::parse(raw).ok().filter(|u| matches!(u.scheme(), "https" | "http"))?;
    image_at(store, &url).await.ok()
}

/// An image at a checked address; Err carries the HTTP status (None: unreachable or not an
/// image). SVG is never kept.
async fn image_at(store: &Store, url: &reqwest::Url) -> Result<(String, Vec<u8>), Option<u16>> {
    let (bytes, ty) = get_accepting(store, url, None, None, IMAGE_MAX, "image/png, image/jpeg, image/*").await?;
    let ty = ty.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let ty = if ty.starts_with("image/") && ty != "image/svg+xml" { ty } else { sniff(&bytes).ok_or(None)?.to_string() };
    Ok((ty, bytes))
}

/// PNG, JPEG, GIF or WebP by their first bytes.
fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG") {
        Some("image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF8") {
        Some("image/gif")
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Width and height of a PNG (from its header), for the apps' layout.
fn png_size(b: &[u8]) -> Option<(i64, i64)> {
    (b.len() >= 24 && b.starts_with(b"\x89PNG")).then(|| (i64::from(u32::from_be_bytes([b[16], b[17], b[18], b[19]])), i64::from(u32::from_be_bytes([b[20], b[21], b[22], b[23]]))))
}

fn figma_failure(status: Option<u16>) -> Failure {
    match status {
        Some(401) => fail("token_refused", "Figma refused the connection's token. Connect Figma again in Settings › Integrations."),
        Some(403) => fail("no_access", "The person who connected Figma can't open this file. Share it with them, then refresh."),
        Some(404) => fail("not_found", "Figma has no file or frame at this link."),
        Some(429) => fail("rate_limited", "Figma is limiting requests right now. Try refreshing in a minute."),
        Some(s) => fail("unavailable", format!("Figma answered HTTP {s}.")),
        None => fail("unavailable", "Figma could not be reached."),
    }
}

/// The workspace's Figma connection: its id and credentials.
fn figma_connection(store: &Store) -> Option<(String, Json)> {
    let id: Option<String> = store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL AND status != 'disconnected' ORDER BY created_at LIMIT 1", [FIGMA], |r| r.get(0)).optional())
        .ok()
        .flatten();
    let id = id?;
    let creds = crate::connections::credentials(store, &id).ok().flatten()?;
    Some((id, creds))
}

async fn fetch_figma(store: &Store, figma: &crate::figma::FigmaConfig, link: &Link) -> Result<Fetched, Failure> {
    let (conn_id, creds) = figma_connection(store).ok_or_else(|| fail("not_connected", "Connect Figma in Settings › Integrations to show previews of Figma links."))?;
    creds["token"].as_str().filter(|t| !t.trim().is_empty()).ok_or_else(|| fail("not_connected", "The Figma connection has no token. Connect Figma again."))?;
    let token = crate::figma::access_token(store, figma, &conn_id, &creds).await.map_err(|_| fail("token_refused", "Figma's sign-in has expired. Connect Figma again in Settings › Integrations."))?.trim().to_string();
    let auth = if creds["kind"] == "oauth" { ("authorization", format!("Bearer {token}")) } else { ("x-figma-token", token) };
    let base = endpoint(store, Provider::Figma, Some(&creds));
    let api = |segments: &[&str], query: &[(&str, &str)]| -> Result<reqwest::Url, Failure> {
        let mut u = reqwest::Url::parse(&base).map_err(|_| fail("unavailable", "The Figma API address is not valid."))?;
        u.path_segments_mut().map_err(|_| fail("unavailable", "The Figma API address is not valid."))?.pop_if_empty().extend(segments);
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        Ok(u)
    };
    let key = link.id.as_str();
    let (title, subtitle, render) = match &link.node {
        Some(node) => {
            let meta = get_json(store, &api(&["v1", "files", key, "nodes"], &[("ids", node), ("depth", "1")])?, Some((auth.0, auth.1.clone())), Some(&conn_id)).await.map_err(figma_failure)?;
            let doc = &meta["nodes"][node.as_str()]["document"];
            if doc.is_null() {
                return Err(fail("not_found", "Figma has no frame at this link any more."));
            }
            let images = get_json(store, &api(&["v1", "images", key], &[("ids", node), ("format", "png"), ("scale", "2")])?, Some((auth.0, auth.1.clone())), Some(&conn_id)).await.map_err(figma_failure)?;
            let url = images["images"][node.as_str()].as_str().map(str::to_string).ok_or_else(|| fail("not_rendered", "Figma could not render this frame (it may be empty or hidden)."))?;
            (doc["name"].as_str().map(str::to_string), meta["name"].as_str().map(str::to_string), url)
        }
        None => {
            let file = get_json(store, &api(&["v1", "files", key], &[("depth", "1")])?, Some((auth.0, auth.1.clone())), Some(&conn_id)).await.map_err(figma_failure)?;
            let url = file["thumbnailUrl"].as_str().map(str::to_string).ok_or_else(|| fail("not_rendered", "Figma has no thumbnail for this file yet."))?;
            (file["name"].as_str().map(str::to_string), Some("Figma file".to_string()), url)
        }
    };
    let image = image(store, &render).await.ok_or_else(|| fail("unavailable", "The snapshot image could not be downloaded from Figma."))?;
    Ok(Fetched { title, subtitle, size: png_size(&image.1), image: Some(image), player: None })
}

/// The `src` of the first iframe in an oEmbed `html`, when it is an https address on one of the
/// provider's own hosts.
fn iframe_src(html: &str, p: Provider) -> Option<String> {
    let at = html.find("src=")?;
    let rest = &html[at + 4..];
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let src: String = rest[1..].chars().take_while(|c| *c != quote).collect();
    let src = src.replace("&amp;", "&");
    let u = reqwest::Url::parse(&src).ok().filter(|u| u.scheme() == "https")?;
    p.player_hosts().contains(&u.host_str()?.to_ascii_lowercase().as_str()).then_some(src)
}

/// A player address made from the video id, for a provider whose oEmbed carries no iframe.
fn default_player(link: &Link) -> Option<String> {
    match link.provider {
        Provider::Youtube => Some(format!("https://www.youtube.com/embed/{}", link.id)),
        Provider::Loom => Some(format!("https://www.loom.com/embed/{}", link.id)),
        Provider::Descript => Some(format!("https://share.descript.com/embed/{}", link.id)),
        Provider::Tella => Some(format!("https://www.tella.tv/video/{}/embed", link.id)),
        Provider::Vimeo => Some(format!("https://player.vimeo.com/video/{}", link.id)),
        Provider::Miro => Some(format!("https://miro.com/app/live-embed/{}/", link.id)),
        Provider::Codepen => Some(format!("https://codepen.io/{}/embed/preview/{}", link.node.as_deref().unwrap_or("anon"), link.id)),
        Provider::Figma | Provider::Doop | Provider::Github | Provider::GoogleDocs => None,
    }
}

async fn fetch_oembed(store: &Store, link: &Link) -> Result<Fetched, Failure> {
    let p = link.provider;
    let mut u = reqwest::Url::parse(&endpoint(store, p, None)).map_err(|_| fail("unavailable", format!("The {} endpoint is not a valid address.", p.title())))?;
    u.query_pairs_mut().append_pair("url", &link.canonical).append_pair("format", "json");
    let what = match p {
        Provider::Miro => "board",
        Provider::Codepen => "pen",
        _ => "video",
    };
    let fetched = fetch_checked(store, &u, None, None, JSON_MAX, "application/json, image/*").await;
    let doc = fetched.and_then(|(bytes, _)| serde_json::from_slice::<Json>(&bytes).map_err(|_| Refusal { status: Some(502), html: false }));
    let doc = doc.map_err(|r| match r.status {
        // A bot-check page in front of the endpoint: the provider never said it is private.
        Some(403) if r.html => fail("blocked", format!("{} would not answer Tangent's server (it asked for a browser check), so there's no preview. Open the link in your browser.", p.title())),
        Some(401 | 403) => fail("private", format!("This {} {what} is private, so it can't be previewed.", p.title())),
        Some(404) => fail("not_found", format!("{} has no {what} at this link.", p.title())),
        Some(s) => fail("unavailable", format!("{} answered HTTP {s}.", p.title())),
        None => fail("unavailable", format!("{} could not be reached.", p.title())),
    })?;
    let text = |k: &str| doc[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(300).collect::<String>());
    let poster = match text("thumbnail_url") {
        Some(t) => image(store, &t).await,
        None => None,
    };
    let size = poster.as_ref().and_then(|(_, b)| png_size(b)).or_else(|| Some((doc["thumbnail_width"].as_i64()?, doc["thumbnail_height"].as_i64()?)));
    let player = doc["html"].as_str().and_then(|h| iframe_src(h, p)).or_else(|| default_player(link));
    Ok(Fetched { title: text("title"), subtitle: text("author_name"), image: poster, size, player })
}

/// A GitHub or Google Docs page's own card: its `og:title` and `og:image`, read once by the
/// server. A page without a card (Google's sign-in page for a private document, a private
/// repository's 404) is `no_preview`: the apps draw a plain link card.
async fn fetch_page(store: &Store, link: &Link) -> Result<Fetched, Failure> {
    let p = link.provider;
    let canonical = reqwest::Url::parse(&link.canonical).map_err(|_| fail("unavailable", "The link is not a valid address."))?;
    let base = endpoint(store, p, None);
    let mut u = reqwest::Url::parse(&base).map_err(|_| fail("unavailable", format!("The {} address is not valid.", p.title())))?;
    {
        let mut segs = u.path_segments_mut().map_err(|_| fail("unavailable", format!("The {} address is not valid.", p.title())))?;
        segs.pop_if_empty();
        segs.extend(canonical.path_segments().into_iter().flatten().filter(|s| !s.is_empty()));
        // Google redirects the bare document address to `/edit` (a form's to `/viewform`), and
        // the pinned client never follows redirects, so ask for that page itself. It serves a
        // shared document's card; a private one redirects to sign in, which is `no_preview`.
        if p == Provider::GoogleDocs {
            segs.push(if canonical.path().starts_with("/forms/") { "viewform" } else { "edit" });
        }
    }
    let no_preview = || fail("no_preview", format!("This {} page is private or has no preview. Open it in your browser.", p.title()));
    let (bytes, _) = get_accepting(store, &u, None, None, JSON_MAX, "text/html").await.map_err(|status| match status {
        // A redirect is a sign-in page (a private document) or a move: either way, no card.
        Some(401 | 403 | 404) | Some(300..=399) => no_preview(),
        Some(429) => fail("rate_limited", format!("{} is limiting requests right now. Try refreshing in a minute.", p.title())),
        Some(s) => fail("unavailable", format!("{} answered HTTP {s}.", p.title())),
        None => fail("unavailable", format!("{} could not be reached.", p.title())),
    })?;
    let og = og_tags(&String::from_utf8_lossy(&bytes));
    let (Some(title), Some(raw)) = (og.title, og.image) else { return Err(no_preview()) };
    let src = u.join(&raw).map_err(|_| no_preview())?;
    let image = image(store, src.as_str()).await.ok_or_else(|| fail("unavailable", format!("The preview image could not be downloaded from {}.", p.title())))?;
    Ok(Fetched { title: Some(title), subtitle: canonical.host_str().map(str::to_string), size: png_size(&image.1), image: Some(image), player: None })
}

/// The `og:` properties of a page (`<meta property="og:title" content="…">`, either order).
#[derive(Default, Debug, PartialEq, Eq)]
struct Og {
    title: Option<String>,
    image: Option<String>,
    site: Option<String>,
}

/// HTML entities in an attribute: the named ones pages use in titles, and numeric ones
/// (`&#183;`, `&#x27;`).
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // Search bytes, not a sliced `str`: byte 12 can fall inside a multibyte character, and
        // `;` is ASCII, so the position it gives is always a character boundary.
        let Some(end) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let decoded = match name {
            "quot" => Some('"'),
            "apos" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "nbsp" => Some(' '),
            n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
            n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn og_tags(html: &str) -> Og {
    let mut og = Og::default();
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("<meta") {
        let start = at + i;
        let Some(len) = lower[start..].find('>') else { break };
        let tag = &html[start..start + len];
        let tag_lower = &lower[start..start + len];
        at = start + len;
        let attr = |name: &str| -> Option<String> {
            let k = tag_lower.find(&format!(" {name}="))? + name.len() + 2;
            let quote = tag[k..].chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let v: String = tag[k + 1..].chars().take_while(|c| *c != quote).collect();
            Some(unescape(v.trim()))
        };
        let Some(prop) = attr("property").or_else(|| attr("name")) else { continue };
        let Some(content) = attr("content").filter(|c| !c.is_empty()).map(|c| c.chars().take(300).collect::<String>()) else { continue };
        let slot = match prop.to_ascii_lowercase().as_str() {
            "og:title" => &mut og.title,
            "og:image" | "og:image:url" | "og:image:secure_url" => &mut og.image,
            "og:site_name" => &mut og.site,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(content);
        }
    }
    og
}

/// `raw` (absolute or relative to `base`) when it is on the same server as `base`.
fn same_server(base: &reqwest::Url, raw: &str) -> Option<reqwest::Url> {
    let u = base.join(raw).ok()?;
    (u.scheme() == base.scheme() && u.host_str() == base.host_str() && u.port_or_known_default() == base.port_or_known_default()).then_some(u)
}

fn doop_failure(status: Option<u16>, frame: bool) -> Failure {
    match status {
        Some(404) if frame => fail("no_preview", "Doop has no public image of this frame: it may be private or deleted. Open it in Doop."),
        Some(404) => fail("no_preview", "This Doop canvas is private or has no preview image. Open it in Doop."),
        Some(429) => fail("rate_limited", "Doop is limiting previews right now. Try refreshing in a minute."),
        Some(503) => fail("busy", "Doop is busy rendering. Try refreshing in a moment."),
        Some(s) => fail("unavailable", format!("Doop answered HTTP {s}.")),
        None => fail("unavailable", "The Doop server could not be reached."),
    }
}

async fn fetch_doop(store: &Store, link: &Link) -> Result<Fetched, Failure> {
    // A test double or proxy for every Doop link, else the link's own server.
    let over = endpoint(store, Provider::Doop, None);
    let base_raw = if over.is_empty() { link.origin.clone().unwrap_or_default() } else { over };
    let base = reqwest::Url::parse(&base_raw).map_err(|_| fail("unavailable", "The Doop server address is not valid."))?;
    let at = |segments: &[&str], query: &[(&str, &str)]| -> Result<reqwest::Url, Failure> {
        let mut u = base.clone();
        u.path_segments_mut().map_err(|_| fail("unavailable", "The Doop server address is not valid."))?.pop_if_empty().extend(segments);
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        Ok(u)
    };
    let server = link.origin.as_deref().and_then(|o| reqwest::Url::parse(o).ok()).and_then(|u| u.host_str().map(str::to_string));
    // The canvas page names the canvas. Only a page with its own card (an `og:image`) speaks
    // for the canvas; Doop's plain app page carries the site's generic tags.
    let mut q: Vec<(&str, &str)> = vec![];
    if let Some(p) = &link.page {
        q.push(("page", p));
    }
    if let Some(f) = &link.node {
        q.push(("frame", f));
    }
    let page = get_accepting(store, &at(&["c", &link.id], &q)?, None, None, JSON_MAX, "text/html").await;
    let og = match &page {
        Ok((bytes, _)) => og_tags(&String::from_utf8_lossy(bytes)),
        Err(_) => Og::default(),
    };
    let card = og.image.is_some();
    let title = if card { og.title.clone() } else { None };
    let subtitle = match (card.then(|| og.site.clone()).flatten(), server) {
        (Some(site), Some(host)) if site != "Doop" => Some(format!("{site} · {host}")),
        (_, host) => host,
    };
    let image = match &link.node {
        Some(frame) => {
            let file = format!("{frame}.png");
            image_at(store, &at(&["i", &file], &[])?).await.map_err(|s| doop_failure(s, true))?
        }
        None => {
            if let Err(status) = &page
                && *status != Some(404)
            {
                return Err(doop_failure(*status, false));
            }
            let Some(src) = og.image.as_deref().and_then(|raw| same_server(&base, raw)) else { return Err(doop_failure(Some(404), false)) };
            image_at(store, &src).await.map_err(|s| doop_failure(s, false))?
        }
    };
    let fallback = if link.node.is_some() { "Doop frame" } else { "Doop canvas" };
    Ok(Fetched { title: title.or_else(|| Some(fallback.to_string())), subtitle, size: png_size(&image.1), image: Some(image), player: None })
}

/// What [`resolve`] found.
#[derive(Debug)]
pub enum Resolved {
    Embed(Json),
    /// Nothing kept, and nothing taken (a guest, or no fetch was needed).
    None,
    /// The person is over their fetch limit and nothing is kept.
    Limited,
}

/// The embed for `link`: the kept snapshot, or a new one when there is none (or `refresh`).
/// The caller has checked that `user` may see the link.
pub async fn resolve(store: &Store, figma: &crate::figma::FigmaConfig, link: &Link, user: &str, refresh: bool, may_fetch: bool) -> anyhow::Result<Resolved> {
    let now = store.now_ms();
    let kept = store.with_conn(|c| -> rusqlite::Result<Option<(String, i64)>> {
        migrate(c)?;
        c.query_row("SELECT status, fetched_at FROM link_embeds WHERE key = ?1", [&link.canonical], |r| Ok((r.get(0)?, r.get(1)?))).optional()
    })?;
    let fresh_enough = match &kept {
        Some((status, at)) => status != "error" || now - at < RETRY_FAILED_MS,
        None => false,
    };
    let mut limited = false;
    if may_fetch && (refresh || !fresh_enough) {
        if store.with_conn(|c| take_fetch(c, user, now))? {
            let result = match link.provider {
                Provider::Figma => fetch_figma(store, figma, link).await,
                Provider::Doop => fetch_doop(store, link).await,
                Provider::Github | Provider::GoogleDocs => fetch_page(store, link).await,
                _ => fetch_oembed(store, link).await,
            };
            keep(store, link, user, result, refresh)?;
        } else {
            limited = true;
        }
    }
    let row = store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        c.execute("UPDATE link_embeds SET last_used_at = ?2 WHERE key = ?1", params![link.canonical, now])?;
        row_json(c, &link.canonical)
    })?;
    Ok(match row {
        // A refresh that was refused says so; a kept snapshot is still shown when only reading.
        Some(_) if limited && refresh => Resolved::Limited,
        Some(j) => Resolved::Embed(j),
        None if limited => Resolved::Limited,
        None => Resolved::None,
    })
}

// ---- HTTP ------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

/// The signed-in person and whether they are a guest.
fn caller(st: &CompatState, headers: &HeaderMap) -> Result<(String, bool), Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let role = st.store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match role.as_deref() {
        Some(r) => Ok((user, r == "guest")),
        None => Err(error(StatusCode::UNAUTHORIZED, "unknown person")),
    }
}

#[derive(serde::Deserialize)]
pub struct UrlQuery {
    url: Option<String>,
}

async fn answer(st: &CompatState, headers: &HeaderMap, url: Option<&str>, refresh: bool) -> Response {
    let (user, guest) = match caller(st, headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(url) = url.filter(|u| !u.trim().is_empty()) else { return error(StatusCode::BAD_REQUEST, "`url` is required") };
    let Some(link) = st.store.with_conn(|c| parse_in(c, url)) else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "not a link Tangent previews: Figma, Doop, Loom, YouTube, Vimeo, Descript, Tella, Miro, CodePen, GitHub or Google Docs (Doop links must be on one of the workspace's Doop servers)");
    };
    // Only for people who can see content holding the link; to anyone else it does not exist.
    match st.store.with_conn(|c| migrate(c).and_then(|_| seen_by(c, Some(&user), &link))) {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::NOT_FOUND, "no preview for this link"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    if refresh && guest {
        return error(StatusCode::FORBIDDEN, "guests cannot refresh previews");
    }
    match resolve(&st.store, &st.config.figma, &link, &user, refresh, !guest).await {
        Ok(Resolved::Embed(j)) => AxumJson(j).into_response(),
        Ok(Resolved::None) => error(StatusCode::NOT_FOUND, "no preview for this link"),
        Ok(Resolved::Limited) => error(StatusCode::TOO_MANY_REQUESTS, "you've loaded many new previews in the last few minutes; try again in a little while"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_embed(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<UrlQuery>) -> Response {
    answer(&st, &headers, q.url.as_deref(), false).await
}

pub async fn refresh_embed(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let input: Json = serde_json::from_slice(&body).unwrap_or(Json::Null);
    answer(&st, &headers, input["url"].as_str(), true).await
}

pub async fn get_image(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match caller(&st, &headers) {
        Ok((u, _)) => u,
        Err(r) => return r,
    };
    if !all(&id, alnum, 1, 64) {
        return error(StatusCode::NOT_FOUND, "no such image");
    }
    // An image is seen by whoever may see its link.
    let row: Option<(String, Vec<u8>)> = st
        .store
        .with_conn(|c| -> rusqlite::Result<Option<(String, Vec<u8>)>> {
            migrate(c)?;
            let key: Option<String> = c.query_row("SELECT key FROM link_embeds WHERE image_id = ?1", [&id], |r| r.get(0)).optional()?;
            let Some(link) = key.as_deref().and_then(|k| parse_in(c, k)) else { return Ok(None) };
            if !seen_by(c, Some(&user), &link)? {
                return Ok(None);
            }
            c.query_row("SELECT content_type, bytes FROM link_embed_images WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()
        })
        .ok()
        .flatten();
    match row {
        Some((ty, bytes)) => ([(header::CONTENT_TYPE, ty), (header::CACHE_CONTROL, "private, max-age=86400".into()), (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into())], bytes).into_response(),
        None => error(StatusCode::NOT_FOUND, "no such image"),
    }
}

fn manages(st: &CompatState, user: &str) -> bool {
    st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", user)).unwrap_or(false)
}

fn settings_json(st: &CompatState) -> Json {
    let saved: Json = st.store.with_conn(|c| crate::audit::setting(c, SETTING)).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| json!({}));
    let figma = figma_connection(&st.store).map(|(id, _)| id);
    let providers: Vec<Json> = Provider::ALL
        .iter()
        .map(|p| {
            let (n, failing) = st.store.with_conn(|c| counts(c, Some(p.id())));
            json!({ "id": p.id(), "name": p.title(), "endpoint": saved[p.id()].as_str().unwrap_or(p.default_endpoint()), "overridden": saved[p.id()].is_string(), "embeds": n, "failing": failing })
        })
        .collect();
    json!({ "providers": providers, "figmaConnection": figma })
}

pub async fn get_settings(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    match caller(&st, &headers) {
        Ok((u, false)) if manages(&st, &u) => AxumJson(settings_json(&st)).into_response(),
        Ok(_) => error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace"),
        Err(r) => r,
    }
}

/// `{"endpoints": {"loom": "https://…" | null}}`: set or clear overrides.
pub async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    match caller(&st, &headers) {
        Ok((u, false)) if manages(&st, &u) => {}
        Ok(_) => return error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace"),
        Err(r) => return r,
    }
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let Some(changes) = input["endpoints"].as_object() else { return error(StatusCode::BAD_REQUEST, "`endpoints` must be an object") };
    let mut saved: serde_json::Map<String, Json> = st.store.with_conn(|c| crate::audit::setting(c, SETTING)).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    for (k, v) in changes {
        if Provider::of_id(k).is_none() {
            return error(StatusCode::BAD_REQUEST, format!("unknown provider `{k}`"));
        }
        match v {
            Json::Null => {
                saved.remove(k);
            }
            Json::String(u) => {
                if let Err(e) = crate::outbound::guard_literal(&st.store, u) {
                    return error(StatusCode::BAD_REQUEST, format!("{k}: {e}"));
                }
                saved.insert(k.clone(), json!(u.trim()));
            }
            _ => return error(StatusCode::BAD_REQUEST, format!("{k}: an address or null")),
        }
    }
    let text = Json::Object(saved).to_string();
    if let Err(e) = st.store.with_conn(|c| crate::audit::set_setting(c, SETTING, Some(&text))) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    AxumJson(settings_json(&st)).into_response()
}

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/embeds", get(get_embed))
        .route("/api/embeds/refresh", post(refresh_embed))
        .route("/api/embeds/images/{id}", get(get_image))
        .route("/api/embeds/settings", get(get_settings).put(put_settings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_recognised_and_ids_checked() {
        let f = parse("https://www.figma.com/design/AbCdEfGhIj1234567890/Checkout?node-id=12-34&t=x").unwrap();
        assert_eq!((f.provider, f.id.as_str(), f.node.as_deref()), (Provider::Figma, "AbCdEfGhIj1234567890", Some("12:34")));
        assert_eq!(f.canonical, "https://www.figma.com/design/AbCdEfGhIj1234567890?node-id=12-34");
        assert_eq!(parse("https://figma.com/file/AbCdEfGhIj1234567890/x?node-id=1%3A2").unwrap().node.as_deref(), Some("1:2"));
        assert_eq!(parse("https://www.figma.com/file/AbCdEfGhIj1234567890").unwrap().node, None);
        assert!(parse("https://www.figma.com/design/../../v1/me").is_none());
        assert!(parse("https://www.figma.com/design/AbCdEfGhIj1234567890?node-id=1-2%2F..").is_none(), "a bad node id is refused, not dropped");
        assert!(parse("http://www.figma.com/design/AbCdEfGhIj1234567890").is_none(), "https only");
        assert!(parse("https://evil.example/design/AbCdEfGhIj1234567890").is_none());
        assert_eq!(parse("https://youtu.be/dQw4w9WgXcQ?t=3").unwrap().canonical, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(parse("https://www.youtube.com/shorts/dQw4w9WgXcQ").unwrap().id, "dQw4w9WgXcQ");
        assert!(parse("https://www.youtube.com/watch?v=a%2Fb").is_none());
        assert_eq!(parse("https://www.loom.com/share/0123456789abcdef0123456789abcdef?sid=1").unwrap().canonical, "https://www.loom.com/share/0123456789abcdef0123456789abcdef");
        assert_eq!(parse("https://share.descript.com/view/aB3_xY9").unwrap().provider, Provider::Descript);
        assert_eq!(parse("https://tella.tv/video/launch-demo-vid-1a2b").unwrap().canonical, "https://www.tella.tv/video/launch-demo-vid-1a2b");
        assert!(parse("https://www.tella.com/video/").is_none());
    }

    #[test]
    fn doop_links_are_recognised_on_the_workspaces_servers() {
        let hosts = vec!["doop.design".to_string(), "*-doop.example.com".to_string()];
        let f = parse_with("https://doop.design/c/EUq6e92D4h?frame=fr_12-ab&element=x", &hosts).unwrap();
        assert_eq!((f.provider, f.id.as_str(), f.node.as_deref(), f.page.as_deref()), (Provider::Doop, "EUq6e92D4h", Some("fr_12-ab"), None));
        assert_eq!(f.canonical, "https://doop.design/c/EUq6e92D4h?frame=fr_12-ab");
        assert_eq!(f.origin.as_deref(), Some("https://doop.design"));
        let p = parse_with("https://acme-doop.example.com/c/EUq6e92D4h?page=pg1", &hosts).unwrap();
        assert_eq!(p.canonical, "https://acme-doop.example.com/c/EUq6e92D4h?page=pg1");
        assert_eq!(parse_with("https://doop.design/c/EUq6e92D4h/proto?frame=f1", &hosts).unwrap().canonical, "https://doop.design/c/EUq6e92D4h?frame=f1");
        assert_eq!(parse_with("https://doop.design/c/EUq6e92D4h", &hosts).unwrap().node, None);
        assert!(parse_with("https://doop.design/c/..%2F..%2Fapi", &hosts).is_none(), "ids are checked");
        assert!(parse_with("https://doop.design/c/EUq6e92D4h?frame=a%2Fb", &hosts).is_none(), "a bad frame id is refused, not dropped");
        assert!(parse_with("https://doop.design/settings", &hosts).is_none());
        assert!(parse_with("https://doop.other.example/c/EUq6e92D4h", &hosts).is_none(), "only the workspace's Doop servers");
        assert!(parse_with("http://doop.design/c/EUq6e92D4h", &hosts).is_none());
        assert!(parse_with("https://doop.design/c/EUq6e92D4h", &[]).is_none(), "no servers, no Doop links");
        assert_eq!(parse("https://doop.design/c/EUq6e92D4h").unwrap().provider, Provider::Doop, "seeded with doop.design");
        let local = vec!["http://127.0.0.1:8123".to_string()];
        assert_eq!(parse_with("http://127.0.0.1:8123/c/AbCd1234?frame=f1", &local).unwrap().canonical, "http://127.0.0.1:8123/c/AbCd1234?frame=f1");
    }

    #[test]
    fn og_tags_are_read_in_either_order() {
        let html = r#"<head><meta property="og:title" content="Checkout &amp; pay"><meta content="/i/fr1.png" property="og:image" /><meta name="og:site_name" content='Acme Doop'><meta property="og:title" content="second"></head>"#;
        assert_eq!(og_tags(html), Og { title: Some("Checkout & pay".into()), image: Some("/i/fr1.png".into()), site: Some("Acme Doop".into()) });
        assert_eq!(og_tags("<title>Doop</title>"), Og::default());
        // Numeric entities, as GitHub writes its titles (EDIT-17).
        assert_eq!(unescape("Fix &#183; PR #7 &#x27;a&#x27; &amp;&nbsp;b &bogus; & c"), "Fix · PR #7 'a' & b &bogus; & c");
        let base = reqwest::Url::parse("https://doop.example.com/c/x").unwrap();
        assert_eq!(same_server(&base, "/i/fr1.png").unwrap().as_str(), "https://doop.example.com/i/fr1.png");
        assert!(same_server(&base, "https://evil.example/i/fr1.png").is_none());
        assert!(same_server(&base, "http://doop.example.com/i/fr1.png").is_none());
    }

    /// Wave 28 fix: an entity followed by multibyte text used to slice inside a character and
    /// panic the request.
    #[test]
    fn entities_before_multibyte_text_do_not_panic() {
        assert_eq!(unescape("Fix &amp;日本語テスト"), "Fix &日本語テスト");
        assert_eq!(unescape("a &日本語テスト;"), "a &日本語テスト;");
        assert_eq!(unescape("&é&é&é&é&é&é"), "&é&é&é&é&é&é");
        let html = r#"<meta property="og:title" content="Fix &amp;日本語テスト"><meta property="og:image" content="/x.png">"#;
        assert_eq!(og_tags(html).title.as_deref(), Some("Fix &日本語テスト"));
    }

    #[test]
    fn players_stay_on_the_providers_hosts() {
        let yt = r#"<iframe width="200" src="https://www.youtube.com/embed/dQw4w9WgXcQ?feature=oembed&amp;x=1" allowfullscreen></iframe>"#;
        assert_eq!(iframe_src(yt, Provider::Youtube).as_deref(), Some("https://www.youtube.com/embed/dQw4w9WgXcQ?feature=oembed&x=1"));
        assert_eq!(iframe_src(r#"<iframe src="https://evil.example/embed/x"></iframe>"#, Provider::Youtube), None);
        assert_eq!(iframe_src(r#"<iframe src="http://www.loom.com/embed/x"></iframe>"#, Provider::Loom), None);
    }
}
