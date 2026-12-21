//! Resolving the references people and tools type: issue identifiers (`TNG-12`), team keys,
//! state and label names, user emails, project names and cycle numbers. Shared by the MCP
//! endpoint, the GitHub connector and the inbound endpoint.
//!
//! Every function accepts an id too, so a caller can always pass what an earlier answer
//! returned. A name that matches several records is an error listing them, never a guess.

use crate::compat::db::rows;
use crate::schema;
use rusqlite::Connection;
use serde_json::Value as Json;

/// A resolved record, or a message that can be shown to the person or tool that sent it.
pub type Found = Result<Json, String>;

fn db(e: rusqlite::Error) -> String {
    format!("database error: {e}")
}

fn one(what: &str, r: &str, mut found: Vec<Json>, show: impl Fn(&Json) -> String) -> Found {
    match found.len() {
        0 => Err(format!("no {what} matches '{r}'")),
        1 => Ok(found.remove(0)),
        _ => {
            let names: Vec<String> = found.iter().map(show).collect();
            Err(format!("'{r}' matches several {what}s ({}); pass an id", names.join(", ")))
        }
    }
}

fn name_of(row: &Json) -> String {
    format!("{} [{}]", row["name"].as_str().unwrap_or_default(), row["id"].as_str().unwrap_or_default())
}

/// Split an identifier such as `tng-12` into (`TNG`, 12).
pub fn parse_identifier(s: &str) -> Option<(String, i64)> {
    let (key, number) = s.trim().split_once('-')?;
    if key.is_empty() || key.len() > 7 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((key.to_ascii_uppercase(), number.parse().ok()?))
}

/// The team that has `key` as its key now or had it before (current keys win).
pub fn team_by_key(conn: &Connection, key: &str) -> Result<Option<Json>, String> {
    let key = key.to_ascii_uppercase();
    rows(
        conn,
        &schema::TEAMS,
        "WHERE key = ?1 OR EXISTS (SELECT 1 FROM json_each(teams.previous_keys) WHERE value = ?1) ORDER BY key = ?1 DESC LIMIT 1",
        [&key],
    )
    .map(|mut v| v.pop())
    .map_err(db)
}

/// A team by id, key (current or former) or name.
pub fn team(conn: &Connection, r: &str) -> Found {
    let r = r.trim();
    if let Some(t) = rows(conn, &schema::TEAMS, "WHERE id = ?1", [r]).map_err(db)?.pop() {
        return Ok(t);
    }
    if let Some(t) = team_by_key(conn, r)? {
        return Ok(t);
    }
    let found = rows(conn, &schema::TEAMS, "WHERE lower(name) = lower(?1)", [r]).map_err(db)?;
    one("team", r, found, |t| format!("{} ({})", t["name"].as_str().unwrap_or_default(), t["key"].as_str().unwrap_or_default()))
}

/// `team`, among the teams `access` sees: a team hidden from the caller answers exactly like one
/// that doesn't exist, and never makes a name ambiguous.
pub fn team_seen(conn: &Connection, access: &crate::access::Access, r: &str) -> Found {
    let r = r.trim();
    let seen = |found: Vec<Json>| -> Result<Vec<Json>, String> {
        let mut out = vec![];
        for t in found {
            if access.sees_row(conn, "teams", &t).map_err(db)? {
                out.push(t);
            }
        }
        Ok(out)
    };
    if let Some(t) = seen(rows(conn, &schema::TEAMS, "WHERE id = ?1", [r]).map_err(db)?)?.pop() {
        return Ok(t);
    }
    let key = r.to_ascii_uppercase();
    let by_key = rows(
        conn,
        &schema::TEAMS,
        "WHERE key = ?1 OR EXISTS (SELECT 1 FROM json_each(teams.previous_keys) WHERE value = ?1) ORDER BY key = ?1 DESC",
        [&key],
    )
    .map_err(db)?;
    if let Some(t) = seen(by_key)?.into_iter().next() {
        return Ok(t);
    }
    let found = seen(rows(conn, &schema::TEAMS, "WHERE lower(name) = lower(?1)", [r]).map_err(db)?)?;
    one("team", r, found, |t| format!("{} ({})", t["name"].as_str().unwrap_or_default(), t["key"].as_str().unwrap_or_default()))
}

/// An issue by team key (current or former) and number.
/// An issue that moved to another team keeps answering to its old identifier (`issue_aliases`).
pub fn issue_by_number(conn: &Connection, key: &str, number: i64) -> Result<Option<Json>, String> {
    let Some(team) = team_by_key(conn, key)? else { return Ok(None) };
    let team_id = team["id"].as_str().unwrap_or_default();
    if let Some(i) = rows(conn, &schema::ISSUES, "WHERE team_id = ?1 AND number = ?2", rusqlite::params![team_id, number]).map_err(db)?.pop() {
        return Ok(Some(i));
    }
    let Some(moved) = crate::store::lifecycle::alias(conn, team_id, number).map_err(db)? else { return Ok(None) };
    rows(conn, &schema::ISSUES, "WHERE id = ?1", [moved]).map(|mut v| v.pop()).map_err(db)
}

/// An issue by id, identifier (`TNG-12`, any case, former team keys included) or an issue
/// URL ending in `/issue/TNG-12`.
pub fn issue(conn: &Connection, r: &str) -> Found {
    let r = r.trim();
    let tail = r.rsplit_once("/issue/").map(|(_, t)| t.trim_end_matches('/').split('/').next().unwrap_or_default()).unwrap_or(r);
    if let Some((key, number)) = parse_identifier(tail)
        && let Some(i) = issue_by_number(conn, &key, number)?
    {
        return Ok(i);
    }
    rows(conn, &schema::ISSUES, "WHERE id = ?1", [r]).map_err(db)?.pop().ok_or_else(|| format!("no issue matches '{r}'"))
}

/// `TNG-12` for an issue row.
pub fn identifier(conn: &Connection, issue: &Json) -> String {
    let key: String = conn
        .query_row("SELECT key FROM teams WHERE id = ?1", [issue["team_id"].as_str().unwrap_or_default()], |r| r.get(0))
        .unwrap_or_default();
    format!("{key}-{}", issue["number"])
}

/// A workflow state of `team_id` by id, name (any case), or state type (`completed` picks
/// the team's first completed state).
pub fn state(conn: &Connection, team_id: &str, r: &str) -> Found {
    let r = r.trim();
    if let Some(s) = rows(conn, &schema::WORKFLOW_STATES, "WHERE id = ?1 AND team_id = ?2", [r, team_id]).map_err(db)?.pop() {
        return Ok(s);
    }
    let found = rows(conn, &schema::WORKFLOW_STATES, "WHERE team_id = ?1 AND lower(name) = lower(?2) ORDER BY position", [team_id, r]).map_err(db)?;
    if !found.is_empty() {
        return one("state", r, found, name_of);
    }
    let lower = r.to_ascii_lowercase();
    if schema::STATE_TYPES.contains(&lower.as_str()) {
        let first = rows(conn, &schema::WORKFLOW_STATES, "WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team_id, &lower]).map_err(db)?;
        return one("state", r, first, name_of);
    }
    Err(format!("no state of this team matches '{r}'"))
}

/// A person (never a system user) by id, email or name; `me` is `actor`.
pub fn user(conn: &Connection, r: &str, actor: &str) -> Found {
    let r = r.trim();
    let id = if r.eq_ignore_ascii_case("me") { actor } else { r };
    if let Some(u) = rows(conn, &schema::USERS, "WHERE id = ?1 AND kind = 'person'", [id]).map_err(db)?.pop() {
        return Ok(u);
    }
    let found = rows(conn, &schema::USERS, "WHERE kind = 'person' AND (lower(email) = lower(?1) OR lower(name) = lower(?1))", [r]).map_err(db)?;
    one("user", r, found, |u| format!("{} <{}>", u["name"].as_str().unwrap_or_default(), u["email"].as_str().unwrap_or_default()))
}

/// A label usable on `team_id`'s issues (the team's own, or a workspace label) by id, name or
/// `Group/Name`. A team label wins over a workspace label of the same name, and a label wins
/// over a group: a label converted into a group leaves a group and a label of one name, and the
/// name means the label. A name only a group has resolves to the group, so callers can say why
/// it cannot be applied.
pub fn label(conn: &Connection, team_id: &str, r: &str) -> Found {
    let r = r.trim();
    if let Some(l) = rows(conn, &schema::LABELS, "WHERE id = ?1 AND (team_id = ?2 OR team_id IS NULL)", [r, team_id]).map_err(db)?.pop() {
        return Ok(l);
    }
    // Label names cannot hold "/", so a slash always means Group/Name.
    if let Some((group, name)) = r.split_once('/') {
        let (group, name) = (group.trim(), name.trim());
        let found = rows(
            conn,
            &schema::LABELS,
            "WHERE is_group = 0 AND (team_id = ?1 OR team_id IS NULL) AND lower(name) = lower(?3) \
             AND parent_id IN (SELECT id FROM labels WHERE is_group = 1 AND (team_id = ?1 OR team_id IS NULL) AND lower(name) = lower(?2))",
            [team_id, group, name],
        )
        .map_err(db)?;
        return one("label", r, found, name_of);
    }
    for group in [0, 1] {
        let own = rows(conn, &schema::LABELS, "WHERE team_id = ?1 AND lower(name) = lower(?2) AND is_group = ?3", rusqlite::params![team_id, r, group]).map_err(db)?;
        if !own.is_empty() {
            return one("label", r, own, name_of);
        }
        let shared = rows(conn, &schema::LABELS, "WHERE team_id IS NULL AND lower(name) = lower(?1) AND is_group = ?2", rusqlite::params![r, group]).map_err(db)?;
        if !shared.is_empty() {
            return one("label", r, shared, name_of);
        }
    }
    Err(format!("no label matches '{r}'"))
}

/// A project by id or name.
pub fn project(conn: &Connection, r: &str) -> Found {
    let r = r.trim();
    if let Some(p) = rows(conn, &schema::PROJECTS, "WHERE id = ?1", [r]).map_err(db)?.pop() {
        return Ok(p);
    }
    let found = rows(conn, &schema::PROJECTS, "WHERE lower(name) = lower(?1)", [r]).map_err(db)?;
    one("project", r, found, name_of)
}

/// A cycle of `team_id` by id, number, name, or `current` / `next` (relative to `now`, a
/// server timestamp).
pub fn cycle(conn: &Connection, team_id: &str, r: &str, now: &str) -> Found {
    let r = r.trim();
    let found = match r.to_ascii_lowercase().as_str() {
        "current" | "active" => rows(
            conn,
            &schema::CYCLES,
            "WHERE team_id = ?1 AND starts_at <= ?2 AND ends_at > ?2 AND completed_at IS NULL ORDER BY starts_at LIMIT 1",
            [team_id, now],
        ),
        "next" | "upcoming" => {
            rows(conn, &schema::CYCLES, "WHERE team_id = ?1 AND starts_at > ?2 AND completed_at IS NULL ORDER BY starts_at LIMIT 1", [team_id, now])
        }
        _ => rows(
            conn,
            &schema::CYCLES,
            "WHERE team_id = ?1 AND (id = ?2 OR CAST(number AS TEXT) = ?2 OR lower(name) = lower(?2))",
            [team_id, r],
        ),
    }
    .map_err(db)?;
    one("cycle", r, found, |c| format!("cycle {} [{}]", c["number"], c["id"].as_str().unwrap_or_default()))
}

/// Priority from a number 0-4 or a name (`urgent`, `high`, `medium`, `low`, `none`).
pub fn priority(v: &Json) -> Result<i64, String> {
    let n = match v {
        Json::Number(n) => n.as_i64(),
        Json::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "none" | "no priority" | "" => Some(0),
            "urgent" => Some(1),
            "high" => Some(2),
            "medium" | "normal" => Some(3),
            "low" => Some(4),
            other => other.parse().ok(),
        },
        _ => None,
    };
    n.filter(|n| (0..=4).contains(n)).ok_or_else(|| "priority must be 0-4 or one of none, urgent, high, medium, low".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_identifiers_and_priorities() {
        assert_eq!(parse_identifier("tng-12"), Some(("TNG".into(), 12)));
        assert_eq!(parse_identifier("TNG-"), None);
        assert_eq!(parse_identifier("toolongkey-1"), None);
        assert_eq!(priority(&json!("High")), Ok(2));
        assert_eq!(priority(&json!(4)), Ok(4));
        assert!(priority(&json!(7)).is_err());
    }
}
