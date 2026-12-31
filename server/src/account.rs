//! A person's own account (PREF rows, docs/auth.md "Your account"):
//!
//! - `user_settings`: one private row per person with their preferences (default home, how
//!   people are named, week start, emoji conversion, the comment submit key, font size, pointer
//!   and link styles, theme, spell check, and self-assigning). It syncs only to its owner.
//! - The profile fields people edit themselves over sync: `name`, `handle` (unique, lower-case)
//!   and `avatar_url` (an image they uploaded to `/api/files`). `email` is read-only over sync.
//! - Changing the sign-in email: `POST /api/account/email` mails a code to the old and to the
//!   new address; the change applies once both codes are entered (`/api/account/email/confirm`).
//! - Connected accounts: a person links their GitHub account, with the sign-in their Mac already
//!   has or a token (`account/github_token.rs`), or in the browser through the workspace's GitHub
//!   App (OAuth); lists and unlinks it. Linking turns Reviews on and fills it (`reviews/personal.rs`).
//!   Pull requests they open on GitHub are then attributed to them (`github.rs`). The OAuth
//!   `state` is bound to the browser that opened the start page (a short-lived HttpOnly cookie),
//!   so a GitHub consent link sent to someone else cannot attach their account to the sender.

use crate::auth::{AuthState, Email, error, in_person, internal, json_body, normalize_email, reply, signed_in};
use crate::schema::{self, Entity, Field, Kind};
use crate::store::{Ctx, Mutation, MutationError, fail, hash_token, read_row, record};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

const fn w(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: true, required: false }
}
const fn ro(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: false, required: false }
}

/// A person's preferences. Private: only its owner receives it.
pub static USER_SETTINGS: Entity = Entity {
    name: "user_settings",
    fields: &[
        w("user_id", Kind::Text),
        w("default_home", Kind::Text),
        w("name_display", Kind::Text),
        w("week_start", Kind::Int),
        w("emoji_convert", Kind::Bool),
        w("submit_key", Kind::Text),
        w("font_size", Kind::Text),
        w("pointer_cursor", Kind::Bool),
        w("underline_links", Kind::Bool),
        w("theme", Kind::Text),
        w("light_theme", Kind::Text),
        w("dark_theme", Kind::Text),
        w("custom_theme", Kind::Text),
        w("spell_check", Kind::Bool),
        w("assign_on_create", Kind::Bool),
        w("assign_on_start", Kind::Bool),
        // How I merge pull requests in the app (REV-13): squash, merge, rebase or ask.
        w("merge_method", Kind::Text),
        // Code & reviews (wave 19, docs/sync-protocol.md): how pull request attachments are
        // labelled (GIT-21), moving an issue to started on branch copy (GIT-30) and on
        // open-in-tool or copy as prompt (REV-30), where pull requests open (REV-31) and my
        // custom URL tool links (REV-28).
        w("git_attachment_format", Kind::Text),
        w("start_on_branch_copy", Kind::Bool),
        w("start_on_open_in_tool", Kind::Bool),
        w("pr_open_in", Kind::Text),
        w("coding_tools", Kind::Json),
        // Built-in coding tools (ISS-39): the ones I switched on (`cursor`, `claude_code`,
        // `codex`), my standing prompt template, and the terminal the terminal tools open in.
        w("coding_builtin", Kind::Json),
        w("coding_prompt", Kind::Text),
        w("coding_terminal", Kind::Text),
        // Code theme (wave 24 `diff-viewer`, REV-25 / REV-26): syntax themes for light and dark
        // mode, diff text size and line spacing, the theme's own background and diagonal-line
        // markers; and how I read diffs (REV-17 unified or split, REV-19 structural highlighting).
        w("code_light_theme", Kind::Text),
        w("code_dark_theme", Kind::Text),
        w("code_font_size", Kind::Text),
        w("code_line_spacing", Kind::Text),
        w("code_theme_background", Kind::Bool),
        w("code_diagonal_lines", Kind::Bool),
        w("diff_layout", Kind::Text),
        w("diff_structural", Kind::Bool),
        ro("created_at", Kind::Text),
        ro("updated_at", Kind::Text),
    ],
};

pub const LIGHT_THEMES: &[&str] = &["light", "paper", "frost"];
pub const DARK_THEMES: &[&str] = &["dark", "midnight", "graphite"];
pub const FONT_SIZES: &[&str] = &["smaller", "small", "default", "large", "larger"];
/// `agent`: a new agent chat (AI-14).
const PAGES: &[&str] = &["inbox", "mine", "projects", "views", "agent"];
/// Settings that always have a value (the table's defaults fill them in).
const NOT_NULL: &[&str] = &[
    "name_display", "emoji_convert", "submit_key", "font_size", "pointer_cursor", "underline_links", "theme", "light_theme", "dark_theme", "spell_check",
    "assign_on_create", "assign_on_start", "merge_method",
    "git_attachment_format", "start_on_branch_copy", "start_on_open_in_tool", "pr_open_in", "coding_tools", "coding_builtin", "coding_terminal",
    "code_light_theme", "code_dark_theme", "code_font_size", "code_line_spacing", "code_theme_background", "code_diagonal_lines", "diff_layout", "diff_structural",
];
/// Syntax themes for diffs and code (REV-25); each has a light and a dark variant, so any of
/// them can be picked for either mode. `colorblind` avoids red and green (REV-26).
pub const CODE_THEMES: &[&str] = &["tangent", "quartz", "ember", "colorblind"];
pub const CODE_FONT_SIZES: &[&str] = &["small", "default", "large", "larger"];
pub const CODE_LINE_SPACINGS: &[&str] = &["compact", "default", "relaxed"];
pub const DIFF_LAYOUTS: &[&str] = &["unified", "split"];
/// `user_settings.git_attachment_format` (GIT-21): a pull request by its title alone, or by its
/// title and repository.
pub const GIT_ATTACHMENT_FORMATS: &[&str] = &["title", "title_repo"];
/// `user_settings.pr_open_in` (REV-31): Tangent's own pull request view, GitHub or Graphite.
pub const PR_OPEN_IN: &[&str] = &["tangent", "github", "graphite"];
/// Variables a custom tool link may use (REV-28), the same names as the script launcher's.
pub const TOOL_LINK_VARIABLES: &[&str] = &["prompt", "issue.identifier", "issue.title", "issue.url", "issue.branchName", "project.name", "workDir"];
const TOOLS_MAX: usize = 20;
/// Built-in coding tools (ISS-39): Cursor opens through its prompt link; Claude Code and Codex
/// run in a terminal on the Mac.
pub const BUILTIN_TOOLS: &[&str] = &["cursor", "claude_code", "codex"];
/// The terminal Claude Code and Codex open in on the Mac (`default`: the system's handler).
pub const TERMINALS: &[&str] = &["default", "ghostty", "warp", "iterm"];
/// Variables the standing prompt template may use (ISS-39). `{{issue.context}}` is everything
/// about the issue; a template without it gets the context first.
pub const PROMPT_VARIABLES: &[&str] = &["issue.context", "issue.identifier", "issue.title", "issue.url", "issue.description", "issue.branchName", "project.name"];
const PROMPT_MAX: usize = 4000;
/// `user_settings.merge_method`: my default way to merge a pull request, bounded by what each
/// repository allows (`pr_detail.rs`).
pub const MERGE_METHODS: &[&str] = &["squash", "merge", "rebase", "ask"];

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS user_settings (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  default_home TEXT,
  name_display TEXT NOT NULL DEFAULT 'full_name',
  -- 0 Sunday … 6 Saturday; NULL follows the device's calendar.
  week_start INTEGER,
  emoji_convert INTEGER NOT NULL DEFAULT 1,
  submit_key TEXT NOT NULL DEFAULT 'cmd_enter',
  font_size TEXT NOT NULL DEFAULT 'default',
  pointer_cursor INTEGER NOT NULL DEFAULT 0,
  underline_links INTEGER NOT NULL DEFAULT 0,
  theme TEXT NOT NULL DEFAULT 'system',
  light_theme TEXT NOT NULL DEFAULT 'light',
  dark_theme TEXT NOT NULL DEFAULT 'dark',
  custom_theme TEXT,
  spell_check INTEGER NOT NULL DEFAULT 1,
  assign_on_create INTEGER NOT NULL DEFAULT 0,
  assign_on_start INTEGER NOT NULL DEFAULT 0,
  merge_method TEXT NOT NULL DEFAULT 'squash',
  git_attachment_format TEXT NOT NULL DEFAULT 'title_repo',
  start_on_branch_copy INTEGER NOT NULL DEFAULT 1,
  start_on_open_in_tool INTEGER NOT NULL DEFAULT 1,
  pr_open_in TEXT NOT NULL DEFAULT 'tangent',
  coding_tools TEXT NOT NULL DEFAULT '[]',
  coding_builtin TEXT NOT NULL DEFAULT '[]',
  coding_prompt TEXT,
  coding_terminal TEXT NOT NULL DEFAULT 'default',
  code_light_theme TEXT NOT NULL DEFAULT 'tangent',
  code_dark_theme TEXT NOT NULL DEFAULT 'tangent',
  code_font_size TEXT NOT NULL DEFAULT 'default',
  code_line_spacing TEXT NOT NULL DEFAULT 'default',
  code_theme_background INTEGER NOT NULL DEFAULT 0,
  code_diagonal_lines INTEGER NOT NULL DEFAULT 0,
  diff_layout TEXT NOT NULL DEFAULT 'unified',
  diff_structural INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- A pending change of sign-in address. Codes are stored only as SHA-256 hashes.
CREATE TABLE IF NOT EXISTS email_changes (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  id TEXT NOT NULL,
  new_email TEXT NOT NULL,
  old_hash TEXT,
  new_hash TEXT NOT NULL,
  old_confirmed INTEGER NOT NULL DEFAULT 0,
  new_confirmed INTEGER NOT NULL DEFAULT 0,
  attempts INTEGER NOT NULL DEFAULT 0,
  created_ms INTEGER NOT NULL,
  expires_ms INTEGER NOT NULL
);

-- Connected accounts: a person's identity at another service (GitHub), used to attribute
-- what they do there. Server-side like `tokens`: not synced.
CREATE TABLE IF NOT EXISTS user_identities (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  external_id TEXT NOT NULL,
  login TEXT NOT NULL,
  created_at TEXT NOT NULL,
  UNIQUE (provider, external_id),
  UNIQUE (user_id, provider)
);
-- Connections in progress, hashed, each good for 10 minutes: a start ticket the app opens in
-- the browser (`stage` 'ticket'), then the OAuth `state` bound to that browser's cookie
-- (`stage` 'state', `browser_hash`).
CREATE TABLE IF NOT EXISTS identity_links (
  state_hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  provider TEXT NOT NULL,
  expires_ms INTEGER NOT NULL,
  stage TEXT NOT NULL DEFAULT 'state',
  browser_hash TEXT
);
"#;

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
    Ok(n > 0)
}

/// Tables, the `handle` and `avatar_url` columns on users, and a handle for every person who
/// has none yet (recorded as ops, so replicas receive them).
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(TABLES)?;
    for column in ["handle", "avatar_url"] {
        if !has_column(&tx, "users", column)? {
            tx.execute_batch(&format!("ALTER TABLE users ADD COLUMN {column} TEXT"))?;
        }
    }
    if !has_column(&tx, "user_settings", "merge_method")? {
        tx.execute_batch("ALTER TABLE user_settings ADD COLUMN merge_method TEXT NOT NULL DEFAULT 'squash'")?;
    }
    for (column, ddl) in [
        ("git_attachment_format", "TEXT NOT NULL DEFAULT 'title_repo'"),
        ("start_on_branch_copy", "INTEGER NOT NULL DEFAULT 1"),
        ("start_on_open_in_tool", "INTEGER NOT NULL DEFAULT 1"),
        ("pr_open_in", "TEXT NOT NULL DEFAULT 'tangent'"),
        ("coding_tools", "TEXT NOT NULL DEFAULT '[]'"),
        ("coding_builtin", "TEXT NOT NULL DEFAULT '[]'"),
        ("coding_prompt", "TEXT"),
        ("coding_terminal", "TEXT NOT NULL DEFAULT 'default'"),
        ("code_light_theme", "TEXT NOT NULL DEFAULT 'tangent'"),
        ("code_dark_theme", "TEXT NOT NULL DEFAULT 'tangent'"),
        ("code_font_size", "TEXT NOT NULL DEFAULT 'default'"),
        ("code_line_spacing", "TEXT NOT NULL DEFAULT 'default'"),
        ("code_theme_background", "INTEGER NOT NULL DEFAULT 0"),
        ("code_diagonal_lines", "INTEGER NOT NULL DEFAULT 0"),
        ("diff_layout", "TEXT NOT NULL DEFAULT 'unified'"),
        ("diff_structural", "INTEGER NOT NULL DEFAULT 1"),
    ] {
        if !has_column(&tx, "user_settings", column)? {
            tx.execute_batch(&format!("ALTER TABLE user_settings ADD COLUMN {column} {ddl}"))?;
        }
    }
    tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS users_handle ON users(handle) WHERE handle IS NOT NULL")?;
    if !has_column(&tx, "identity_links", "browser_hash")? {
        // Links started before browser binding cannot finish: they have no cookie to match.
        tx.execute_batch("DELETE FROM identity_links; ALTER TABLE identity_links ADD COLUMN stage TEXT NOT NULL DEFAULT 'state'; ALTER TABLE identity_links ADD COLUMN browser_hash TEXT;")?;
    }
    // How they signed in: `gh` (the GitHub CLI's), `token` (pasted) or `app` (in the browser).
    if !has_column(&tx, "user_identities", "via")? {
        tx.execute_batch("ALTER TABLE user_identities ADD COLUMN via TEXT")?;
    }
    let missing: Vec<String> =
        tx.prepare("SELECT id FROM users WHERE handle IS NULL AND kind = 'person' ORDER BY created_at")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    if !missing.is_empty() {
        let mut ctx = Ctx::new("", Some("server"), crate::time::system_ms());
        for id in missing {
            assign_handle(&tx, &id)?;
            record(&tx, &mut ctx, &schema::USERS, &id, None)?;
        }
    }
    tx.commit()
}

// ---- handles -----------------------------------------------------------------------------

/// A handle: 1-32 of `a-z 0-9 . _ -`, starting with a letter or digit (lower-cased first).
pub fn clean_handle(raw: &str) -> Result<String, String> {
    let h = raw.trim().to_lowercase();
    let ok = !h.is_empty()
        && h.chars().count() <= 32
        && h.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && h.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(c));
    if ok { Ok(h) } else { Err("a handle is 1-32 letters, digits, dots, dashes or underscores, starting with a letter or digit".into()) }
}

/// Give person `id` a free handle made from their email's local part (else their name). Run
/// right after inserting them, before their row is recorded.
pub fn assign_handle(tx: &Connection, id: &str) -> rusqlite::Result<()> {
    let row: Option<(String, Option<String>, String)> =
        tx.query_row("SELECT name, email, kind FROM users WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((name, email, kind)) = row else { return Ok(()) };
    if kind != "person" {
        return Ok(());
    }
    let source = email.as_deref().and_then(|e| e.split('@').next()).filter(|s| !s.is_empty()).unwrap_or(&name).to_lowercase();
    let mut base: String = source.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(*c)).collect();
    base = base.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).chars().take(28).collect();
    if base.is_empty() {
        base = "user".into();
    }
    let mut candidate = base.clone();
    let mut n = 2;
    loop {
        let taken: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE handle = ?1 AND id != ?2", params![candidate, id], |r| r.get(0))?;
        if taken == 0 {
            break;
        }
        candidate = format!("{base}{n}");
        n += 1;
    }
    tx.execute("UPDATE users SET handle = ?1 WHERE id = ?2", params![candidate, id])?;
    Ok(())
}

// ---- profile over sync -------------------------------------------------------------------

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// What a person may change on their own `users` row: `name`, `handle`, `avatar_url` (and
/// `color`). Runs before the generic write.
pub(crate) fn check_profile(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if !ctx.actor_id.is_empty() && m.id != ctx.actor_id {
        return fail(m, "you can only edit your own profile");
    }
    if let Some(name) = data.get("name") {
        let n = name.as_str().map(str::trim).unwrap_or_default().to_string();
        if n.is_empty() || n.chars().count() > 100 {
            return fail(m, "enter a name (up to 100 characters)");
        }
        data.insert("name".into(), json!(n));
    }
    if let Some(handle) = data.get("handle") {
        let h = clean_handle(handle.as_str().unwrap_or_default()).or_else(|e| fail(m, e))?;
        let taken: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE handle = ?1 AND id != ?2", params![h, m.id], |r| r.get(0)).map_err(db(m))?;
        if taken > 0 {
            return fail(m, format!("the handle '{h}' is taken"));
        }
        data.insert("handle".into(), json!(h));
    }
    // Away until (triage duty skips the person until then): an RFC 3339 timestamp, stored in the
    // server's format.
    match data.get("away_until") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) => match s.trim().parse::<jiff::Timestamp>() {
            Ok(t) => {
                data.insert("away_until".into(), json!(crate::time::format_ts(t.as_millisecond())));
            }
            Err(_) => return fail(m, "away_until must be a timestamp with a time zone, such as 2026-12-10T09:00:00Z"),
        },
        Some(_) => return fail(m, "away_until must be a timestamp with a time zone, such as 2026-12-10T09:00:00Z"),
    }
    if let Some(Json::String(url)) = data.get("avatar_url") {
        let Some(file_id) = url.strip_prefix("/api/files/").filter(|id| !id.is_empty() && !id.contains('/')) else {
            return fail(m, "avatar_url must be a picture uploaded to /api/files");
        };
        let file: Option<(Option<String>, Option<String>)> = tx
            .query_row("SELECT uploader_id, image_type FROM files WHERE id = ?1", [file_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(db(m))?;
        let Some((uploader, image)) = file else { return fail(m, "avatar_url: that file does not exist; upload it to /api/files first") };
        if !ctx.actor_id.is_empty() && uploader.as_deref() != Some(ctx.actor_id) {
            return fail(m, "the picture must be your own upload");
        }
        if image.is_none() {
            return fail(m, "a profile picture must be a PNG, JPEG or GIF image");
        }
    }
    Ok(())
}

// ---- user_settings -----------------------------------------------------------------------

/// Whether `home` is a place `user` can open (`default_home`): a page, or a team, project or
/// view they see.
fn home_error(tx: &Connection, user: &str, home: &str) -> rusqlite::Result<Option<String>> {
    if PAGES.contains(&home) {
        return Ok(None);
    }
    let access = crate::access::Access::for_user(tx, user)?;
    let found = match home.split_once(':') {
        Some(("team", id)) => match read_row(tx, &schema::TEAMS, id)? {
            Some(t) if t["deleted_at"].is_null() && t["retired_at"].is_null() => access.sees_row(tx, "teams", &t)?,
            _ => false,
        },
        Some(("project", id)) => match read_row(tx, &schema::PROJECTS, id)? {
            Some(p) if p["deleted_at"].is_null() => access.sees_row(tx, "projects", &p)?,
            _ => false,
        },
        Some(("view", id)) => match read_row(tx, &schema::VIEWS, id)? {
            Some(v) if v["shared"].as_bool() == Some(true) || v["owner_id"].as_str() == Some(user) => access.sees_row(tx, "views", &v)?,
            _ => false,
        },
        _ => return Ok(Some(format!("default_home must be one of {}, team:<id>, project:<id> or view:<id>", PAGES.join(", ")))),
    };
    Ok((!found).then(|| format!("default_home: '{home}' does not exist or you cannot open it")))
}

/// A custom theme string: `tangent-theme:1:<light|dark>:<base>:<accent>:<contrast 0-100>`,
/// colours as six hex digits.
pub fn theme_string_ok(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split(':').collect();
    let hex = |p: &str| p.len() == 6 && p.chars().all(|c| c.is_ascii_hexdigit());
    parts.len() == 6
        && parts[0] == "tangent-theme"
        && parts[1] == "1"
        && matches!(parts[2], "light" | "dark")
        && hex(parts[3])
        && hex(parts[4])
        && parts[5].parse::<u8>().is_ok_and(|n| n <= 100)
}

fn check_settings(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: Option<&Json>, data: &Map<String, Json>) -> Result<(), MutationError> {
    for (k, v) in data {
        if v.is_null() && NOT_NULL.contains(&k.as_str()) {
            return fail(m, format!("{k} cannot be empty"));
        }
        let s = v.as_str().unwrap_or_default();
        let bad = match k.as_str() {
            "name_display" if !matches!(s, "full_name" | "handle") => Some("name_display must be full_name or handle".to_string()),
            "submit_key" if !matches!(s, "enter" | "cmd_enter") => Some("submit_key must be enter or cmd_enter".into()),
            "font_size" if !v.is_null() && !FONT_SIZES.contains(&s) => Some(format!("font_size must be one of {}", FONT_SIZES.join(", "))),
            "week_start" if !v.is_null() && !v.as_i64().is_some_and(|d| (0..=6).contains(&d)) => {
                Some("week_start must be 0 (Sunday) to 6 (Saturday), or null to follow the device".into())
            }
            "theme" if s != "system" && s != "custom" && !LIGHT_THEMES.contains(&s) && !DARK_THEMES.contains(&s) => {
                Some(format!("theme must be system, custom or one of {}, {}", LIGHT_THEMES.join(", "), DARK_THEMES.join(", ")))
            }
            "light_theme" if !LIGHT_THEMES.contains(&s) && s != "custom" => Some(format!("light_theme must be custom or one of {}", LIGHT_THEMES.join(", "))),
            "dark_theme" if !DARK_THEMES.contains(&s) && s != "custom" => Some(format!("dark_theme must be custom or one of {}", DARK_THEMES.join(", "))),
            "custom_theme" if !v.is_null() && !theme_string_ok(s) => {
                Some("custom_theme must be a theme string (tangent-theme:1:<light|dark>:<base>:<accent>:<contrast>)".into())
            }
            "merge_method" if !MERGE_METHODS.contains(&s) => Some(format!("merge_method must be one of {}", MERGE_METHODS.join(", "))),
            "git_attachment_format" if !GIT_ATTACHMENT_FORMATS.contains(&s) => {
                Some(format!("git_attachment_format must be one of {}", GIT_ATTACHMENT_FORMATS.join(", ")))
            }
            "pr_open_in" if !PR_OPEN_IN.contains(&s) => Some(format!("pr_open_in must be one of {}", PR_OPEN_IN.join(", "))),
            "coding_tools" => coding_tools_error(v),
            "coding_builtin" => builtin_tools_error(v),
            "coding_prompt" if !v.is_null() => prompt_template_error(s),
            "coding_terminal" if !TERMINALS.contains(&s) => Some(format!("coding_terminal must be one of {}", TERMINALS.join(", "))),
            "code_light_theme" | "code_dark_theme" if !CODE_THEMES.contains(&s) => Some(format!("{k} must be one of {}", CODE_THEMES.join(", "))),
            "code_font_size" if !CODE_FONT_SIZES.contains(&s) => Some(format!("code_font_size must be one of {}", CODE_FONT_SIZES.join(", "))),
            "code_line_spacing" if !CODE_LINE_SPACINGS.contains(&s) => Some(format!("code_line_spacing must be one of {}", CODE_LINE_SPACINGS.join(", "))),
            "diff_layout" if !DIFF_LAYOUTS.contains(&s) => Some("diff_layout must be unified or split".into()),
            "default_home" if !v.is_null() => home_error(tx, ctx.actor_id, s).map_err(db(m))?,
            _ => None,
        };
        if let Some(why) = bad {
            return fail(m, why);
        }
    }
    let merged = |k: &str| data.get(k).or_else(|| before.and_then(|b| b.get(k))).filter(|v| !v.is_null()).cloned();
    let custom_used = ["theme", "light_theme", "dark_theme"].iter().any(|k| merged(k).as_ref().and_then(Json::as_str) == Some("custom"));
    if custom_used && merged("custom_theme").is_none() {
        return fail(m, "a custom theme needs custom_theme (a theme string)");
    }
    Ok(())
}

/// Why a `coding_builtin` list can't be saved (ISS-39): known tool ids, each once.
pub fn builtin_tools_error(v: &Json) -> Option<String> {
    let Some(list) = v.as_array() else { return Some(format!("coding_builtin must be a list of {}", BUILTIN_TOOLS.join(", "))) };
    let mut seen = std::collections::HashSet::new();
    for t in list {
        let id = t.as_str().unwrap_or_default();
        if !BUILTIN_TOOLS.contains(&id) {
            return Some(format!("coding_builtin: unknown tool {t}; use {}", BUILTIN_TOOLS.join(", ")));
        }
        if !seen.insert(id) {
            return Some(format!("coding_builtin lists {id} twice"));
        }
    }
    None
}

/// Why a standing prompt template can't be saved (ISS-39): at most 4,000 characters, using only
/// the prompt variables.
pub fn prompt_template_error(t: &str) -> Option<String> {
    if t.chars().count() > PROMPT_MAX {
        return Some(format!("coding_prompt is limited to {PROMPT_MAX} characters"));
    }
    let mut rest = t;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else { return Some("coding_prompt: a {{ has no closing }}".into()) };
        let var = after[..close].trim();
        if !PROMPT_VARIABLES.contains(&var) {
            return Some(format!("coding_prompt: unknown variable {{{{{var}}}}}; use {}", PROMPT_VARIABLES.iter().map(|v| format!("{{{{{v}}}}}")).collect::<Vec<_>>().join(", ")));
        }
        rest = &after[close + 2..];
    }
    None
}

/// Why a `coding_tools` list can't be saved (REV-28): at most 20 links, each `{id, name, url}`
/// with a name and an `https`, `http` or app URL (`cursor://…`) using known `{{variables}}`.
/// `javascript:`, `data:`, `file:` and other local schemes are refused: a link only ever opens
/// a URL, it never runs anything.
pub fn coding_tools_error(v: &Json) -> Option<String> {
    let Some(list) = v.as_array() else { return Some("coding_tools must be a list of {id, name, url}".into()) };
    if list.len() > TOOLS_MAX {
        return Some(format!("coding_tools holds at most {TOOLS_MAX} links"));
    }
    for t in list {
        let name = t.get("name").and_then(Json::as_str).map(str::trim).unwrap_or_default();
        let url = t.get("url").and_then(Json::as_str).map(str::trim).unwrap_or_default();
        if t.get("id").and_then(Json::as_str).is_none_or(|i| i.is_empty() || i.len() > 64) {
            return Some("each coding tool needs an id".into());
        }
        if name.is_empty() || name.chars().count() > 60 {
            return Some("each coding tool needs a name (1-60 characters)".into());
        }
        let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
        let scheme_ok = !scheme.is_empty()
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !["javascript", "data", "file", "vbscript", "about", "blob"].contains(&scheme.as_str());
        if url.len() > 2000 || !scheme_ok || !url.contains(':') {
            return Some(format!("{name}: the url must start with https://, http:// or an app's scheme (cursor://)"));
        }
        let mut rest = url;
        while let Some(open) = rest.find("{{") {
            let after = &rest[open + 2..];
            let Some(close) = after.find("}}") else { return Some(format!("{name}: a {{{{ in the url has no closing }}}}")) };
            let var = after[..close].trim();
            if !TOOL_LINK_VARIABLES.contains(&var) {
                return Some(format!("{name}: unknown variable {{{{{var}}}}} in the url; use {}", TOOL_LINK_VARIABLES.iter().map(|v| format!("{{{{{v}}}}}")).collect::<Vec<_>>().join(", ")));
            }
            rest = &after[close + 2..];
        }
    }
    None
}

pub(crate) fn settings_before_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("user_id") {
        None | Some(Json::Null) => {
            data.insert("user_id".into(), json!(ctx.actor_id));
        }
        Some(Json::String(u)) if u == ctx.actor_id => {}
        _ => return fail(m, "you can only add your own settings"),
    }
    let user = data["user_id"].as_str().unwrap_or_default().to_string();
    let dup: i64 = tx.query_row("SELECT COUNT(*) FROM user_settings WHERE user_id = ?1", [&user], |r| r.get(0)).map_err(db(m))?;
    if dup > 0 {
        return fail(m, "you already have a settings row; update it");
    }
    check_settings(tx, ctx, m, None, data)?;
    data.insert("created_at".into(), json!(ctx.ts));
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

pub(crate) fn settings_before_update(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["user_id"].as_str() != Some(ctx.actor_id) {
        return fail(m, format!("user_settings '{}' does not exist", m.id));
    }
    if data.get("user_id").is_some_and(|v| *v != before["user_id"]) {
        return fail(m, "settings cannot change owner");
    }
    check_settings(tx, ctx, m, Some(before), data)?;
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

// ---- changing the sign-in email ----------------------------------------------------------

pub const CHANGE_TTL_MS: i64 = 60 * 60 * 1000;
pub const MAX_ATTEMPTS: i64 = 5;
/// Email-change requests per person per hour.
pub const STARTS_PER_HOUR: i64 = 5;

fn six_digits() -> String {
    format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000)
}

fn code_hash(change: &str, which: &str, code: &str) -> String {
    hash_token(&format!("{change}:{which}:{code}"))
}

/// The pending change of `user`, if it still works.
fn pending(conn: &Connection, user: &str, now: i64) -> rusqlite::Result<Option<Json>> {
    conn.query_row(
        "SELECT new_email, old_confirmed, new_confirmed, old_hash IS NULL, expires_ms FROM email_changes WHERE user_id = ?1 AND expires_ms > ?2 AND attempts < ?3",
        params![user, now, MAX_ATTEMPTS],
        |r| {
            let no_old: bool = r.get(3)?;
            Ok(json!({
                "new_email": r.get::<_, String>(0)?,
                "old_confirmed": r.get::<_, bool>(1)? || no_old,
                "new_confirmed": r.get::<_, bool>(2)?,
                "expires_at": crate::time::format_ts(r.get(4)?),
            }))
        },
    )
    .optional()
}

fn email_state(conn: &Connection, user: &str, now: i64) -> rusqlite::Result<Json> {
    let email: Option<String> = conn.query_row("SELECT email FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?.flatten();
    Ok(json!({ "email": email, "pending": pending(conn, user, now)? }))
}

/// `GET /api/account/email`: `{email, pending}`.
pub async fn get_email(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    match st.store.with_conn(|c| email_state(c, &user, now)) {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

fn change_mail(server: &str, name: &str, to: &str, new_email: &str, code: &str, old: bool) -> Email {
    let why = if old {
        format!("Someone (hopefully you) asked to change the address you sign in to {server} with to {new_email}. To confirm from this address, enter this code in Tangent.")
    } else {
        format!("Someone (hopefully you) asked to sign in to {server} with this address ({new_email}). To confirm that it is yours, enter this code in Tangent.")
    };
    Email {
        to: to.to_string(),
        subject: format!("Confirm your new {server} email address: {code}"),
        body: format!(
            "Hi {name},\n\n{why}\n\nYour confirmation code is {code}\n\nThe address changes once both the old and the new address are confirmed. The code expires in an hour. If you didn't ask for this, ignore this email; nothing changes.\n"
        ),
    }
}

/// `POST /api/account/email` `{email}`: start a change; mails a code to both addresses.
pub async fn start_email(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the new `email`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(new_email) = input.get("email").and_then(Json::as_str).and_then(normalize_email) else {
        return error(StatusCode::BAD_REQUEST, "enter a valid email address");
    };
    let now = st.store.now_ms();
    enum Refused {
        Same,
        Taken,
        Busy,
    }
    let outcome = st.store.with_conn(|c| -> rusqlite::Result<Result<(String, Option<String>, String, Option<String>), Refused>> {
        let tx = c.unchecked_transaction()?;
        let (name, old): (String, Option<String>) = tx.query_row("SELECT name, email FROM users WHERE id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if old.as_deref().map(str::to_lowercase).as_deref() == Some(new_email.as_str()) {
            return Ok(Err(Refused::Same));
        }
        let taken: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1 AND id != ?2", params![new_email, user], |r| r.get(0))?;
        if taken > 0 {
            return Ok(Err(Refused::Taken));
        }
        let key = hash_token(&format!("email-change:{user}"));
        tx.execute("DELETE FROM auth_rate WHERE at_ms <= ?1", [now - 60 * 60 * 1000])?;
        let recent: i64 = tx.query_row("SELECT COUNT(*) FROM auth_rate WHERE key = ?1", [&key], |r| r.get(0))?;
        if recent >= STARTS_PER_HOUR {
            return Ok(Err(Refused::Busy));
        }
        tx.execute("INSERT INTO auth_rate (key, at_ms) VALUES (?1, ?2)", params![key, now])?;
        let id = uuid::Uuid::new_v4().to_string();
        let (old_code, new_code) = (old.as_ref().map(|_| six_digits()), six_digits());
        tx.execute(
            "INSERT OR REPLACE INTO email_changes (user_id, id, new_email, old_hash, new_hash, created_ms, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![user, id, new_email, old_code.as_ref().map(|c| code_hash(&id, "old", c)), code_hash(&id, "new", &new_code), now, now + CHANGE_TTL_MS],
        )?;
        tx.commit()?;
        Ok(Ok((name, old, new_code, old_code)))
    });
    let (name, old, new_code, old_code) = match outcome {
        Ok(Ok(v)) => v,
        Ok(Err(Refused::Same)) => return error(StatusCode::BAD_REQUEST, "that is already your email address"),
        Ok(Err(Refused::Taken)) => return error(StatusCode::CONFLICT, "another person already uses that address"),
        Ok(Err(Refused::Busy)) => return error(StatusCode::TOO_MANY_REQUESTS, "too many email changes; try again in an hour"),
        Err(e) => return internal(e),
    };
    let server = st.config.server_name.clone();
    let mut mails = vec![change_mail(&server, &name, &new_email, &new_email, &new_code, false)];
    if let (Some(old), Some(code)) = (old, old_code) {
        mails.insert(0, change_mail(&server, &name, &old, &new_email, &code, true));
    }
    let config = st.config.clone();
    tokio::spawn(async move {
        for m in mails {
            if !config.mailer.is_configured() {
                tracing::warn!("an email change was requested, but email is not configured (see docs/auth.md)");
            } else if let Err(e) = config.mailer.send(&m).await {
                tracing::warn!("could not send an email-change code: {e}");
            }
        }
    });
    match st.store.with_conn(|c| email_state(c, &user, now)) {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

/// `POST /api/account/email/confirm` `{code}`: confirm one address. When both are confirmed
/// the address changes (an op on the user, so every replica sees it) and pending sign-in
/// codes for the old address stop working.
pub async fn confirm_email(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the `code`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let code: String = input.get("code").and_then(Json::as_str).unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect();
    let origin = crate::audit::Origin::from_headers(&headers);
    enum Out {
        Wrong,
        Taken,
        Done(bool),
    }
    let result = st.store.write_internal(&user, |tx, ctx| -> rusqlite::Result<Out> {
        let now = ctx.now_ms;
        let row: Option<(String, String, Option<String>, String, bool, bool)> = tx
            .query_row(
                "SELECT id, new_email, old_hash, new_hash, old_confirmed, new_confirmed FROM email_changes WHERE user_id = ?1 AND expires_ms > ?2 AND attempts < ?3",
                params![user, now, MAX_ATTEMPTS],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((id, new_email, old_hash, new_hash, mut old_ok, mut new_ok)) = row else { return Ok(Out::Wrong) };
        if old_hash.is_none() {
            old_ok = true;
        }
        if !old_ok && old_hash.as_deref() == Some(code_hash(&id, "old", &code).as_str()) {
            old_ok = true;
        } else if !new_ok && new_hash == code_hash(&id, "new", &code) {
            new_ok = true;
        } else {
            tx.execute("UPDATE email_changes SET attempts = attempts + 1 WHERE user_id = ?1", [&user])?;
            return Ok(Out::Wrong);
        }
        if !(old_ok && new_ok) {
            tx.execute("UPDATE email_changes SET old_confirmed = ?1, new_confirmed = ?2 WHERE user_id = ?3", params![old_ok, new_ok, user])?;
            return Ok(Out::Done(false));
        }
        tx.execute("DELETE FROM email_changes WHERE user_id = ?1", [&user])?;
        let taken: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1 AND id != ?2", params![new_email, user], |r| r.get(0))?;
        if taken > 0 {
            return Ok(Out::Taken);
        }
        let old: Option<String> = tx.query_row("SELECT email FROM users WHERE id = ?1", [&user], |r| r.get(0))?;
        tx.execute("UPDATE users SET email = ?1 WHERE id = ?2", params![new_email, user])?;
        tx.execute("DELETE FROM email_logins WHERE user_id = ?1 AND used_at IS NULL", [&user])?;
        record(tx, ctx, &schema::USERS, &user, None)?;
        crate::audit::log(tx, &origin, now, "account.email_changed", Some(&user), Some(("user", &user)), json!({ "from": old, "to": new_email }))?;
        Ok(Out::Done(true))
    });
    let now = st.store.now_ms();
    match result {
        Ok(Out::Wrong) => error(StatusCode::BAD_REQUEST, "that code is wrong or has expired; start the change again if it keeps failing"),
        Ok(Out::Taken) => error(StatusCode::CONFLICT, "another person started using that address; start again with another one"),
        Ok(Out::Done(changed)) => match st.store.with_conn(|c| email_state(c, &user, now)) {
            Ok(mut v) => {
                v["changed"] = json!(changed);
                reply(StatusCode::OK, v)
            }
            Err(e) => internal(e),
        },
        Err(e) => internal(e),
    }
}

/// `DELETE /api/account/email`: drop a pending change.
pub async fn cancel_email(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        c.execute("DELETE FROM email_changes WHERE user_id = ?1", [&user])?;
        email_state(c, &user, now)
    });
    match out {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

// ---- connected accounts ------------------------------------------------------------------

/// GitHub OAuth app settings for connecting accounts (`TANGENT_GITHUB_CLIENT_ID`,
/// `TANGENT_GITHUB_CLIENT_SECRET`). The URLs are GitHub's unless a test points them elsewhere.
#[derive(Clone, Debug)]
pub struct GithubOAuth {
    pub client_id: String,
    pub client_secret: String,
    pub web_url: String,
    pub api_url: String,
}

impl GithubOAuth {
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().filter(|s| !s.trim().is_empty());
        Some(GithubOAuth {
            client_id: get("TANGENT_GITHUB_CLIENT_ID")?,
            client_secret: get("TANGENT_GITHUB_CLIENT_SECRET")?,
            web_url: "https://github.com".into(),
            api_url: "https://api.github.com".into(),
        })
    }
}

pub(crate) mod github_setup;
pub(crate) mod github_token;

const LINK_TTL_MS: i64 = 10 * 60 * 1000;

/// The OAuth client for connecting GitHub accounts: the server's environment
/// (`TANGENT_GITHUB_CLIENT_ID` / `_SECRET`), else the github.com App an admin registered in
/// Settings › Integrations › GitHub (`github_app.rs`), whose OAuth client does the same job.
fn github_oauth(st: &AuthState) -> Option<GithubOAuth> {
    st.config.github_oauth.clone().or_else(|| crate::github_app::oauth_client(&st.store))
}

fn identities_json(conn: &Connection, user: &str) -> rusqlite::Result<Json> {
    let list: Vec<Json> = conn
        .prepare(
            "SELECT i.id, i.provider, i.login, i.created_at, i.via, c.status FROM user_identities i
             LEFT JOIN integration_connections c ON i.provider = 'github' AND c.provider = 'github_user' AND c.user_id = i.user_id AND lower(COALESCE(c.account, 'github.com')) = 'github.com'
             WHERE i.user_id = ?1 ORDER BY i.provider, i.created_at",
        )?
        .query_map([user], |r| {
            let status = r.get::<_, Option<String>>(5)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?, "provider": r.get::<_, String>(1)?, "login": r.get::<_, String>(2)?, "created_at": r.get::<_, String>(3)?, "via": r.get::<_, Option<String>>(4)?,
                // `reconnect`: GitHub refused the sign-in, or none was kept.
                "status": if status.as_deref() == Some("active") { "connected" } else { "reconnect" },
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(Json::Array(list))
}

/// `GET /api/account/identities`: `{identities: [{id, provider, login, created_at, via, status}],
/// providers}`. `token`: this server takes a sign-in the person already has.
pub async fn list_identities(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| identities_json(c, &user)) {
        Ok(list) => reply(
            StatusCode::OK,
            json!({
                "identities": list,
                "providers": [{ "provider": "github", "name": "GitHub", "available": github_oauth(&st).is_some(), "token": true,
                                "purpose": "Pull requests and comments you make on GitHub show as yours." }],
            }),
        ),
        Err(e) => internal(e),
    }
}

fn callback_url(st: &AuthState) -> String {
    format!("{}/account/identities/github/callback", st.config.trusted_base())
}

/// The cookie that ties a GitHub connection to the browser that started it.
pub const LINK_COOKIE: &str = "tangent_gh_link";
const LINK_COOKIE_PATH: &str = "/account/identities/github";

// Loopback workspaces share a cookie jar across ports. Give each flow its own cookie.
fn cookie_name(state: &str) -> String {
    format!("{LINK_COOKIE}_{}", &hash_token(state)[..24])
}

fn link_cookie(headers: &HeaderMap, state: &str) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{}=", cookie_name(state))).map(str::to_string))
        .filter(|v| !v.is_empty())
}

fn with_cookie(mut res: Response, cookie: &str) -> Response {
    if let Ok(v) = axum::http::HeaderValue::from_str(cookie) {
        res.headers_mut().append(axum::http::header::SET_COOKIE, v);
    }
    res
}

fn secure_flag(st: &AuthState) -> &'static str {
    if st.config.trusted_base().starts_with("https://") { "; Secure" } else { "" }
}

/// `POST /api/account/identities/github`: `{url}`, a Tangent page for the person's browser. It
/// names the account being connected, ties the connection to that browser, and links on to the
/// GitHub page that asks them to allow it. GitHub sends them back to the callback below.
pub async fn start_github(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if github_oauth(&st).is_none() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Signing in through the browser isn’t set up here. Connect with your Mac’s GitHub sign-in or a token instead.");
    }
    issue_ticket(&st, &user, false)
}

fn issue_ticket(st: &AuthState, user: &str, setup: bool) -> Response {
    match ticket_url(&st.store, &st.config.trusted_base(), user, setup, None) {
        Ok(url) => reply(StatusCode::OK, json!({ "url": url })),
        Err(e) => internal(e),
    }
}

fn ticket_url(store: &crate::Store, base: &str, user: &str, setup: bool, connector: Option<uuid::Uuid>) -> rusqlite::Result<String> {
    let mut ticket = crate::auth::secret("ght_");
    if let Some(id) = connector {
        ticket.push_str(&format!(".{id}"));
    }
    let (stage, path) = if setup { ("setup_ticket", "setup") } else { ("ticket", "start") };
    let now = store.now_ms();
    store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute("DELETE FROM identity_links WHERE expires_ms <= ?1", [now])?;
        c.execute(
            "INSERT INTO identity_links (state_hash, user_id, provider, expires_ms, stage) VALUES (?1, ?2, 'github', ?3, ?4)",
            params![hash_token(&ticket), user, now + LINK_TTL_MS, stage],
        )?;
        Ok(())
    })?;
    Ok(format!("{base}{LINK_COOKIE_PATH}/{path}?ticket={ticket}"))
}

/// `GET /account/identities/github/start?ticket`: the page the app opens in the browser. The
/// ticket works once; this browser gets an HttpOnly cookie that the callback must see, and the
/// page names the Tangent account so nobody connects GitHub to someone else's by mistake.
pub async fn github_start_page(State(st): State<AuthState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(gh) = github_oauth(&st) else { return notice(&st, StatusCode::SERVICE_UNAVAILABLE, "GitHub isn't set up", "This server can't connect GitHub accounts.") };
    let BrowserFlow { name, email, state, browser, .. } = match claim_ticket(&st, &q, "ticket", "state") {
        Ok(flow) => flow,
        Err(r) => return r,
    };
    oauth_page(&st, gh, name, email, state, browser)
}

struct BrowserFlow {
    user: String,
    name: String,
    email: Option<String>,
    state: String,
    browser: String,
}

fn claim_ticket(st: &AuthState, q: &HashMap<String, String>, ticket_stage: &str, next_stage: &str) -> Result<BrowserFlow, Response> {
    let ticket = q.get("ticket").cloned().unwrap_or_default();
    let now = st.store.now_ms();
    // The optional connector UUID is part of both hashed, one-use secrets. An
    // agent grant cannot be substituted for a personal account link or vice versa.
    let mut state = crate::auth::secret("ghs_");
    if let Some((_, connector)) = ticket.split_once('.') {
        state.push_str(&format!(".{connector}"));
    }
    let browser = format!("{}{}", crate::auth::secret("ghb_"), crate::auth::secret(""));
    let claimed = st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String, Option<String>)>> {
        let tx = c.unchecked_transaction()?;
        let user: Option<String> = tx
            .query_row(
                "DELETE FROM identity_links WHERE state_hash = ?1 AND provider = 'github' AND stage = ?3 AND expires_ms > ?2 RETURNING user_id",
                params![hash_token(&ticket), now, ticket_stage],
                |r| r.get(0),
            )
            .optional()?;
        let Some(user) = user else { return Ok(None) };
        tx.execute(
            "INSERT INTO identity_links (state_hash, user_id, provider, expires_ms, stage, browser_hash) VALUES (?1, ?2, 'github', ?3, ?5, ?4)",
            params![hash_token(&state), user, now + LINK_TTL_MS, hash_token(&browser), next_stage],
        )?;
        let (name, email): (String, Option<String>) = tx.query_row("SELECT name, email FROM users WHERE id = ?1", [&user], |r| Ok((r.get(0)?, r.get(1)?)))?;
        tx.commit()?;
        Ok(Some((user, name, email)))
    });
    match claimed {
        Ok(Some((user, name, email))) if st.store.is_active(&user) => Ok(BrowserFlow { user, name, email, state, browser }),
        Ok(_) => Err(notice(st, StatusCode::BAD_REQUEST, "This link can't be used", "It expired or was already used. Start connecting again from Tangent's settings.")),
        Err(e) => Err(internal(e)),
    }
}

fn browser_page(st: &AuthState, page: Response, state: &str, browser: &str) -> Response {
    let cookie = format!("{}={browser}; Path={LINK_COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age={}{}", cookie_name(state), LINK_TTL_MS / 1000, secure_flag(st));
    with_cookie(page, &cookie)
}

fn oauth_page(st: &AuthState, gh: GithubOAuth, name: String, email: Option<String>, state: String, browser: String) -> Response {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(browser.as_bytes()));
    let query = serde_urlencoded::to_string([
        ("client_id", gh.client_id.as_str()),
        ("redirect_uri", &callback_url(&st)),
        ("allow_signup", "false"),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
    ])
    .unwrap_or_default();
    let authorize = format!("{}/login/oauth/authorize?{query}", gh.web_url.trim_end_matches('/'));
    let esc = crate::auth::pages::escape;
    let who = match email {
        Some(e) => format!("{} ({})", esc(&name), esc(&e)),
        None => esc(&name),
    };
    let body = format!(
        "<h1>Connect GitHub</h1><p class=\"lede\">You are connecting a GitHub account to the Tangent account <strong>{who}</strong>. \
         If that isn't you, close this page.</p><a class=\"primary\" href=\"{}\">Continue to GitHub</a>",
        esc(&authorize)
    );
    let page = crate::auth::pages::page(StatusCode::OK, "Connect GitHub", &st.config.server_name, &body, None);
    browser_page(st, page, &state, &browser)
}

fn notice(st: &AuthState, status: StatusCode, title: &str, message: &str) -> Response {
    let body = format!("<h1>{}</h1><p class=\"lede\">{}</p>", crate::auth::pages::escape(title), crate::auth::pages::escape(message));
    crate::auth::pages::page(status, title, &st.config.server_name, &body, None)
}

/// Trade the OAuth code for a token and read who it belongs to. Returns the GitHub user id,
/// login and the token response (kept as the person's user-to-server token, `pr_detail.rs`).
async fn github_user(gh: &GithubOAuth, code: &str, redirect: &str, verifier: &str) -> Result<(String, String, Json), String> {
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
    let form = serde_urlencoded::to_string([
        ("client_id", gh.client_id.as_str()),
        ("client_secret", &gh.client_secret),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect),
    ])
    .map_err(|e| e.to_string())?;
    let res = client
        .post(format!("{}/login/oauth/access_token", gh.web_url.trim_end_matches('/')))
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("GitHub answered {}", res.status()));
    }
    let token: Json = serde_json::from_str(&res.text().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let Some(access) = token["access_token"].as_str().filter(|s| !s.is_empty()) else {
        return Err(format!("GitHub refused the code: {}", token["error"].as_str().unwrap_or("no token")));
    };
    let res = client
        .get(format!("{}/user", gh.api_url.trim_end_matches('/')))
        .header("authorization", format!("Bearer {access}"))
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "tangent-server")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("GitHub answered {}", res.status()));
    }
    let me: Json = serde_json::from_str(&res.text().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let id = match &me["id"] {
        Json::Number(n) => n.to_string(),
        Json::String(s) => s.clone(),
        _ => return Err("GitHub sent no user id".into()),
    };
    let login = me["login"].as_str().filter(|l| !l.is_empty()).ok_or("GitHub sent no login")?.to_string();
    Ok((id, login, token))
}

/// `GET /account/identities/github/callback?code&state`: finish connecting; a small page says
/// how it went. The state works once.
pub async fn github_callback(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(gh) = github_oauth(&st) else { return notice(&st, StatusCode::SERVICE_UNAVAILABLE, "GitHub isn't set up", "This server can't connect GitHub accounts.") };
    let state = q.get("state").map(String::as_str).unwrap_or_default();
    let (user, verifier) = match consume_state(&st, &headers, state, "state") {
        Ok(v) => v,
        Err(r) => return r,
    };
    clear_cookie(&st, state, finish_github(&st, &gh, &headers, &q, &user, &verifier).await)
}

fn clear_cookie(st: &AuthState, state: &str, response: Response) -> Response {
    with_cookie(response, &format!("{}=; Path={LINK_COOKIE_PATH}; HttpOnly; SameSite=Lax; Max-Age=0{}", cookie_name(state), secure_flag(st)))
}

fn consume_state(st: &AuthState, headers: &HeaderMap, state: &str, stage: &str) -> Result<(String, String), Response> {
    let browser = link_cookie(headers, state).unwrap_or_default();
    let now = st.store.now_ms();
    let claimed = st.store.with_conn(|c| {
        c.query_row(
            "DELETE FROM identity_links WHERE state_hash = ?1 AND provider = 'github' AND stage = ?4 AND browser_hash = ?3 AND expires_ms > ?2 RETURNING user_id",
            params![hash_token(state), now, hash_token(&browser), stage],
            |r| r.get::<_, String>(0),
        )
        .optional()
    });
    match claimed {
        Ok(Some(u)) if st.store.is_active(&u) => Ok((u, browser)),
        Ok(_) => Err(notice(
            st,
            StatusCode::BAD_REQUEST,
            "This link can't be used",
            "It expired, was already used, or was started in another browser. Start again from Tangent's settings.",
        )),
        Err(e) => Err(internal(e)),
    }
}

async fn finish_github(st: &AuthState, gh: &GithubOAuth, headers: &HeaderMap, q: &HashMap<String, String>, user: &str, verifier: &str) -> Response {
    let Some(code) = q.get("code").filter(|s| !s.is_empty() && !q.contains_key("error")) else {
        return notice(st, StatusCode::BAD_REQUEST, "GitHub authorization cancelled", "You can try again from Tangent’s settings.");
    };
    let (st, gh, user) = (st, gh, user.to_string());
    let (external, login, token) = match github_user(gh, code, &callback_url(st), verifier).await {
        Ok(v) => v,
        Err(e) => return notice(st, StatusCode::BAD_GATEWAY, "Couldn't connect GitHub", &format!("{e}. Start again from Tangent's settings.")),
    };
    let domain = reqwest::Url::parse(&gh.web_url).ok().and_then(|u| u.host_str().map(str::to_ascii_lowercase)).unwrap_or_else(|| "github.com".into());
    match save_identity(st, headers, &user, &Linked { external: &external, login: &login, token: &token, domain: &domain, via: "app" }) {
        Ok(true) => github_setup::connected(st, &user, &login),
        Ok(false) => notice(st, StatusCode::CONFLICT, "Already connected", &format!("The GitHub account {login} is connected to someone else in this workspace.")),
        Err(_) => notice(st, StatusCode::INTERNAL_SERVER_ERROR, "Couldn’t save GitHub access", "Check server credential storage and try again."),
    }
}

/// A GitHub account GitHub confirmed, with its token response.
struct Linked<'a> {
    external: &'a str,
    login: &'a str,
    token: &'a Json,
    domain: &'a str,
    via: &'a str,
}

/// Link the account and seal its sign-in, together; then Reviews turns on and fills by itself.
/// `false`: someone else here has that GitHub account.
fn save_identity(st: &AuthState, headers: &HeaderMap, user: &str, new: &Linked<'_>) -> anyhow::Result<bool> {
    let now = st.store.now_ms();
    let origin = crate::audit::Origin::from_headers(headers);
    let key = crate::connections::key(&st.store)?;
    let creds = crate::pr_detail::user_credentials(&st.store, new.token, Some(new.login))?;
    let saved = st.store.with_conn(|c| -> anyhow::Result<bool> {
        let tx = c.unchecked_transaction()?;
        anyhow::ensure!(crate::auth::role_of(&tx, user)?.is_some(), "inactive user");
        let other: i64 =
            tx.query_row("SELECT COUNT(*) FROM user_identities WHERE provider = 'github' AND external_id = ?1 AND user_id != ?2", params![new.external, user], |r| r.get(0))?;
        if other > 0 {
            return Ok(false);
        }
        crate::connections::save_in(
            &tx,
            &key,
            &crate::time::format_ts(now),
            &crate::connections::NewConnection { provider: crate::pr_detail::USER_PROVIDER, user_id: Some(user), account: Some(new.domain), credentials: &creds, created_by: user },
        )?;
        tx.execute("DELETE FROM user_identities WHERE user_id = ?1 AND provider = 'github'", [user])?;
        tx.execute(
            "INSERT INTO user_identities (id, user_id, provider, external_id, login, created_at, via) VALUES (?1, ?2, 'github', ?3, ?4, ?5, ?6)",
            params![uuid::Uuid::new_v4().to_string(), user, new.external, new.login, crate::time::format_ts(now), new.via],
        )?;
        crate::audit::log(&tx, &origin, now, "account.identity_linked", Some(user), Some(("user", user)), json!({ "provider": "github", "login": new.login, "via": new.via }))?;
        tx.commit()?;
        Ok(true)
    })?;
    if saved {
        crate::reviews::personal::connected(&st.store, user)?;
        let (store, user) = (st.store.clone(), user.to_string());
        tokio::spawn(async move {
            let _ = crate::reviews::personal::sync(&store, &user, 0).await;
        });
    }
    Ok(saved)
}

/// `DELETE /api/account/identities/{id}`: unlink one of your own connected accounts.
pub async fn unlink_identity(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match in_person(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        let tx = c.unchecked_transaction()?;
        let row: Option<(String, String)> =
            tx.query_row("DELETE FROM user_identities WHERE id = ?1 AND user_id = ?2 RETURNING provider, login", params![id, user], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((provider, login)) = row else { return Ok(None) };
        if provider == "github" {
            crate::pr_detail::forget_user_tokens(&tx, &user)?;
        }
        crate::audit::log(&tx, &origin, now, "account.identity_unlinked", Some(&user), Some(("user", &user)), json!({ "provider": provider, "login": login }))?;
        let list = identities_json(&tx, &user)?;
        tx.commit()?;
        Ok(Some(list))
    });
    if matches!(out, Ok(Some(_)))
        && let Err(e) = crate::reviews::personal::disconnected(&st.store, &user)
    {
        return internal(e);
    }
    match out {
        Ok(Some(list)) => reply(StatusCode::OK, json!({ "identities": list })),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such connected account"),
        Err(e) => internal(e),
    }
}

/// "Assign to me when I move an issue to started" (`user_settings.assign_on_start`), applied by
/// the server so it holds for every client: the apps, the API, MCP and a pull request opened
/// as the person (`github.rs`). An unassigned issue that `ctx`'s person moves from a
/// not-started status into a started one gets them as assignee, unless the same write sets one.
pub(crate) fn assign_on_start(tx: &Transaction<'_>, ctx: &Ctx<'_>, before: &Json, data: &mut Map<String, Json>) -> rusqlite::Result<()> {
    if ctx.actor_id.is_empty() || data.contains_key("assignee_id") || !before["assignee_id"].is_null() {
        return Ok(());
    }
    let Some(to) = data.get("state_id").and_then(Json::as_str) else { return Ok(()) };
    let kind = |id: &str| tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional();
    if kind(to)?.as_deref() != Some("started") || before["state_id"].as_str().map(kind).transpose()?.flatten().as_deref() == Some("started") {
        return Ok(());
    }
    let wants: bool = tx
        .query_row(
            "SELECT s.assign_on_start FROM user_settings s JOIN users u ON u.id = s.user_id WHERE s.user_id = ?1 AND u.kind = 'person' AND u.active = 1",
            [ctx.actor_id],
            |r| r.get::<_, Option<bool>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(false);
    if wants {
        data.insert("assignee_id".into(), json!(ctx.actor_id));
    }
    Ok(())
}

/// The active person who connected GitHub user `gh_user` (`{login, id}` from a webhook).
pub fn linked_github_user(conn: &Connection, gh_user: &Json) -> rusqlite::Result<Option<String>> {
    let id = match &gh_user["id"] {
        Json::Number(n) => n.to_string(),
        Json::String(s) => s.clone(),
        _ => return Ok(None),
    };
    conn.query_row(
        "SELECT i.user_id FROM user_identities i JOIN users u ON u.id = i.user_id WHERE i.provider = 'github' AND i.external_id = ?1 AND u.active = 1 AND u.kind = 'person'",
        [id],
        |r| r.get(0),
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_and_theme_strings() {
        assert_eq!(clean_handle(" Max.P ").unwrap(), "max.p");
        assert!(clean_handle("_max").is_err());
        assert!(clean_handle("m x").is_err());
        assert!(theme_string_ok("tangent-theme:1:dark:101014:7c86e3:30"));
        assert!(theme_string_ok("tangent-theme:1:light:FAFAFA:5B66D1:100"));
        assert!(!theme_string_ok("tangent-theme:1:dark:101014:7c86e3:101"));
        assert!(!theme_string_ok("tangent-theme:2:dark:101014:7c86e3:30"));
        assert!(!theme_string_ok("tangent-theme:1:sepia:101014:7c86e3:30"));
        assert!(!theme_string_ok("tangent-theme:1:dark:10101:7c86e3:30"));
    }

    /// PREF-09: colours are exactly six hex digits. A leading `+` (which a plain integer parse
    /// takes) is refused in either colour, as TangentKit's `CustomTheme.isHex6` refuses it, and
    /// the strings the app writes (`CustomTheme.string`: lower-case `%06x`) all pass.
    #[test]
    fn theme_colours_refuse_a_leading_plus() {
        assert!(!theme_string_ok("tangent-theme:1:dark:+10101:7c86e3:30"));
        assert!(!theme_string_ok("tangent-theme:1:dark:101014:+c86e3:30"));
        assert!(!theme_string_ok("tangent-theme:1:dark:+101014:7c86e3:30"));
        assert!(!theme_string_ok("tangent-theme:1:light:-10101:7c86e3:30"));
        assert!(theme_string_ok("tangent-theme:1:light:000000:ffffff:0"));
        assert!(theme_string_ok("  tangent-theme:1:dark:0a0b0c:7c86e3:100\n"), "pasted with spaces around it, as the app reads it");
    }
}
