//! Link previews: what a Tangent address (an issue, project, page or initiative) looks like as a
//! small card. One service for every consumer: chat unfurls (`chat::`, public teams only) and
//! `GET /api/link-preview?url=` for the apps (as the viewer). Nothing here fetches anything; a
//! preview is read from the database.
//!
//! - Addresses are the server's own: `<public_url>/issue/TNG-12`, `/project/<identifier|id>`,
//!   `/initiative/<identifier|id>`, `/document/<id>` (also `/doc/<id>`), `/view/<id>` (a saved
//!   view: its name, where it lives and how many issues it shows). Another host gets no preview.
//! - The same card feeds Notion's link previews (`notion.rs`), which also want the short
//!   identifier, the status colour and when the thing last changed.
//! - `Reader::Outsider` sees what someone in no team sees: public teams only (a page only when it
//!   sits in a public team or its project). That is what a chat unfurl may show, since anyone in
//!   the channel reads it.
//! - A saved view that is not shared previews only for its owner, whoever else sees its team
//!   (`store::audience_of`).

use crate::access::Access;
use crate::schema;
use crate::store::read_row;
use crate::targets::{Target, target_scope};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};

/// Who the preview is for.
pub enum Reader<'a> {
    /// Anyone (a chat channel): public teams only.
    Outsider,
    /// A signed-in person: what they may see.
    User(&'a str),
    /// A person through a credential that may be narrowed to some teams (an OAuth token or a
    /// team-limited key, `compat::Caller::access`): what that access sees.
    Access(&'a Access),
}

/// A preview card.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    /// `issue`, `project`, `initiative`, `document` or `view`.
    pub kind: &'static str,
    pub url: String,
    /// "TNG-12 Login fails" / "Mobile launch".
    pub title: String,
    /// One short line under the title (the first line of the description).
    pub summary: Option<String>,
    /// Label/value pairs: Status, Priority, Assignee, Lead, Target date …
    pub fields: Vec<(String, String)>,
    /// The short handle shown beside a mention: `TNG-12`, a project's or initiative's
    /// identifier, "View", "Page".
    pub identifier: Option<String>,
    /// The status colour (an issue's state, a project's or view's own colour), `#rrggbb`.
    pub color: Option<String>,
    /// When it last changed (RFC 3339).
    pub updated_at: Option<String>,
}

impl Preview {
    pub fn to_json(&self) -> Json {
        json!({
            "kind": self.kind, "url": self.url, "title": self.title, "summary": self.summary,
            "identifier": self.identifier, "color": self.color, "updatedAt": self.updated_at,
            "fields": self.fields.iter().map(|(k, v)| json!({"label": k, "value": v})).collect::<Vec<_>>(),
        })
    }
}

/// `(kind, key)` of a Tangent address on `public_url`, or None.
pub fn parse(public_url: &str, url: &str) -> Option<(&'static str, String)> {
    let base = public_url.trim_end_matches('/');
    let base_host = crate::store::external_links::host_of(base)?;
    let host = crate::store::external_links::host_of(url)?;
    if host != base_host {
        return None;
    }
    let (_, rest) = url.split_once("://")?;
    let path = rest.split_once('/').map(|(_, p)| p).unwrap_or_default();
    let path = path.split(['?', '#']).next().unwrap_or_default();
    // Paths under a public URL with a prefix (`https://x.io/tangent/issue/…`) still match.
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    for (i, p) in parts.iter().enumerate() {
        let kind = match *p {
            "issue" => "issue",
            "project" => "project",
            "initiative" => "initiative",
            "document" | "doc" => "document",
            "view" => "view",
            _ => continue,
        };
        let key = parts.get(i + 1)?;
        return Some((kind, percent_decode(key)));
    }
    None
}

/// The canonical address of what `url` points at: `<public_url>/<kind>/<id>`, with the entity's
/// own id (not an identifier that changes when an issue moves), and no slug, query or fragment.
/// Two spellings of one link (`/issue/TNG-1`, `/issue/TNG-1/login?x=1#c`, `/issue/<id>`) give the
/// same answer. A link to something that no longer exists keeps its parsed key. No access check:
/// this only names a link the caller already holds.
pub fn canonical(c: &Connection, public_url: &str, url: &str) -> Option<String> {
    let (kind, key) = parse(public_url, url)?;
    let id = match kind {
        "issue" => crate::lookup::issue(c, &key).ok().and_then(|i| i["id"].as_str().map(str::to_string)),
        "project" => row_by(c, "projects", &key, "identifier").or_else(|| row_by(c, "projects", &key, "id")),
        "initiative" => row_by(c, "initiatives", &key, "identifier").or_else(|| row_by(c, "initiatives", &key, "id")),
        _ => None,
    };
    Some(format!("{}/{kind}/{}", public_url.trim_end_matches('/'), id.unwrap_or(key)))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("```"))?;
    let line = line.trim_start_matches(['#', '>', '-', '*', ' ']);
    let mut s: String = line.chars().take(160).collect();
    if line.chars().count() > 160 {
        s.push('…');
    }
    (!s.is_empty()).then_some(s)
}

fn name_of(c: &Connection, user: Option<&str>) -> Option<String> {
    let user = user?;
    c.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get(0)).optional().ok().flatten()
}

const PRIORITIES: [&str; 5] = ["No priority", "Urgent", "High", "Medium", "Low"];

fn row_by(c: &Connection, table: &str, key: &str, column: &str) -> Option<String> {
    c.query_row(&format!("SELECT id FROM {table} WHERE {column} = ?1 COLLATE NOCASE LIMIT 1"), [key], |r| r.get(0)).optional().ok().flatten()
}

fn sees(c: &Connection, reader: &Reader<'_>, target: &Target) -> bool {
    match reader {
        Reader::User(u) => crate::targets::user_sees(c, u, target).unwrap_or(false),
        Reader::Access(a) => match target {
            // Pages stay private to their own people even for someone who sees every team.
            Target::Document(_) | Target::Comment(_) => target_scope(c, target).is_ok_and(|s| a.sees(&s)),
            _ => a.sees_all() || target_scope(c, target).is_ok_and(|s| a.sees(&s)),
        },
        Reader::Outsider => {
            let Ok(access) = Access::outsider(c) else { return false };
            let Ok(scope) = target_scope(c, target) else { return false };
            match (target, &scope) {
                // A page previews only when it lives in a public team (or its project): never a
                // personal page, a workspace page or one shared with a few people.
                (Target::Document(_), crate::access::Scope::Users { base: Some(b), .. }) => {
                    matches!(b.as_ref(), crate::access::Scope::Teams(_) | crate::access::Scope::TeamRow(_) | crate::access::Scope::AllOf(_)) && access.sees(b)
                }
                (Target::Document(_), _) => false,
                _ => access.sees(&scope),
            }
        }
    }
}

/// The preview for `url`, if it is a Tangent address `reader` may see.
pub fn preview(c: &Connection, public_url: &str, reader: &Reader<'_>, url: &str) -> Option<Preview> {
    let (kind, key) = parse(public_url, url)?;
    match kind {
        "issue" => {
            let issue = crate::lookup::issue(c, &key).ok()?;
            let id = issue["id"].as_str()?.to_string();
            if issue["trashed_at"].is_string() || !sees(c, reader, &Target::Issue(id)) {
                return None;
            }
            let ident = crate::lookup::identifier(c, &issue);
            let mut fields = vec![];
            let state = issue["state_id"].as_str().and_then(|s| {
                c.query_row("SELECT name, color FROM workflow_states WHERE id = ?1", [s], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).optional().ok().flatten()
            });
            let color = state.as_ref().and_then(|(_, col)| col.clone());
            if let Some((state, _)) = state {
                fields.push(("Status".into(), state));
            }
            let p = issue["priority"].as_i64().unwrap_or(0).clamp(0, 4) as usize;
            fields.push(("Priority".into(), PRIORITIES[p].into()));
            fields.push(("Assignee".into(), name_of(c, issue["assignee_id"].as_str()).unwrap_or_else(|| "Unassigned".into())));
            if let Some(project) = issue["project_id"].as_str().and_then(|p| c.query_row("SELECT name FROM projects WHERE id = ?1", [p], |r| r.get::<_, String>(0)).optional().ok().flatten()) {
                fields.push(("Project".into(), project));
            }
            Some(Preview {
                kind,
                url: format!("{}/issue/{ident}", public_url.trim_end_matches('/')),
                title: format!("{ident} {}", issue["title"].as_str().unwrap_or_default()),
                summary: first_line(issue["description"].as_str().unwrap_or_default()),
                fields,
                identifier: Some(ident),
                color,
                updated_at: issue["updated_at"].as_str().map(str::to_string),
            })
        }
        "project" => {
            let id = row_by(c, "projects", &key, "identifier").or_else(|| row_by(c, "projects", &key, "id"))?;
            let p = read_row(c, &schema::PROJECTS, &id).ok()??;
            if p["deleted_at"].is_string() || !sees(c, reader, &Target::Project(id)) {
                return None;
            }
            let mut fields = vec![("Status".into(), title_case(p["status"].as_str().unwrap_or("planned")))];
            fields.push(("Lead".into(), name_of(c, p["lead_id"].as_str()).unwrap_or_else(|| "No lead".into())));
            if let Some(t) = p["target_date"].as_str() {
                fields.push(("Target date".into(), t.into()));
            }
            Some(Preview {
                kind,
                url: url.to_string(),
                title: p["name"].as_str().unwrap_or_default().into(),
                summary: first_line(p["description"].as_str().unwrap_or_default()),
                fields,
                identifier: p["identifier"].as_str().map(str::to_string),
                color: p["color"].as_str().map(str::to_string),
                updated_at: p["updated_at"].as_str().map(str::to_string),
            })
        }
        "initiative" => {
            let id = row_by(c, "initiatives", &key, "identifier").or_else(|| row_by(c, "initiatives", &key, "id"))?;
            let i = read_row(c, &crate::initiatives::INITIATIVES, &id).ok()??;
            if !sees(c, reader, &Target::Initiative(id)) {
                return None;
            }
            let mut fields = vec![("Status".into(), title_case(i["status"].as_str().unwrap_or("planned")))];
            fields.push(("Owner".into(), name_of(c, i["owner_id"].as_str()).unwrap_or_else(|| "No owner".into())));
            if let Some(t) = i["target_date"].as_str() {
                fields.push(("Target date".into(), t.into()));
            }
            Some(Preview {
                kind,
                url: url.to_string(),
                title: i["name"].as_str().unwrap_or_default().into(),
                summary: first_line(i["description"].as_str().unwrap_or_default()),
                fields,
                identifier: i["identifier"].as_str().map(str::to_string),
                color: i["color"].as_str().map(str::to_string),
                updated_at: i["updated_at"].as_str().map(str::to_string),
            })
        }
        "view" => view(c, reader, url, &key),
        _ => {
            let d = read_row(c, &crate::documents::DOCUMENTS, &key).ok()??;
            if !sees(c, reader, &Target::Document(key.clone())) {
                return None;
            }
            let fields = name_of(c, d["creator_id"].as_str()).map(|n| vec![("Created by".to_string(), n)]).unwrap_or_default();
            Some(Preview {
                kind,
                url: url.to_string(),
                title: d["title"].as_str().unwrap_or("Untitled").into(),
                summary: first_line(d["body"].as_str().unwrap_or_default()),
                fields,
                identifier: Some("Page".into()),
                color: d["color"].as_str().map(str::to_string),
                updated_at: d["updated_at"].as_str().map(str::to_string),
            })
        }
    }
}

/// A saved view: its name, where it lives (team, project, initiative or the workspace), its
/// owner and how many issues it shows the reader, open ones first. The count is the shared
/// view evaluator (viewfilter.rs) over the issues the reader sees, as the apps compute it.
fn view(c: &Connection, reader: &Reader<'_>, url: &str, key: &str) -> Option<Preview> {
    let owned;
    let access: &Access = match reader {
        Reader::Access(a) => a,
        Reader::User(u) => {
            owned = Access::for_user(c, u).ok()?;
            &owned
        }
        Reader::Outsider => {
            owned = Access::outsider(c).ok()?;
            &owned
        }
    };
    let viewer = match reader {
        Reader::User(u) => Some(*u),
        Reader::Access(a) => a.user.as_deref(),
        Reader::Outsider => None,
    };
    let v = crate::access::rows_for(c, access, &schema::VIEWS, "WHERE id = ?1", [key]).ok()?.into_iter().next()?;
    // Team scope is not enough: a view that is not shared is its owner's alone
    // (`store::audience_of`, as every other read applies), so nobody else gets its card.
    if crate::store::audience_of(schema::VIEWS.name, &v).is_some_and(|owner| Some(owner.as_str()) != viewer) {
        return None;
    }
    if v["kind"].as_str() == Some("projects") {
        // A tab on the Projects page lists projects, not issues: the name is all it shows.
        return Some(Preview { kind: "view", url: url.to_string(), title: v["name"].as_str().unwrap_or("View").into(), summary: first_line(v["description"].as_str().unwrap_or_default()), fields: vec![], identifier: Some("View".into()), color: v["color"].as_str().map(str::to_string), updated_at: v["updated_at"].as_str().map(str::to_string) });
    }
    let (total, open) = view_counts(c, access, &v, viewer)?;
    let place = if let Some(t) = v["team_id"].as_str() {
        c.query_row("SELECT name FROM teams WHERE id = ?1", [t], |r| r.get::<_, String>(0)).optional().ok().flatten()
    } else if let Some(p) = v["project_id"].as_str() {
        c.query_row("SELECT name FROM projects WHERE id = ?1", [p], |r| r.get::<_, String>(0)).optional().ok().flatten()
    } else if let Some(i) = v["initiative_id"].as_str() {
        c.query_row("SELECT name FROM initiatives WHERE id = ?1", [i], |r| r.get::<_, String>(0)).optional().ok().flatten()
    } else {
        Some("Workspace".into())
    };
    let mut fields = vec![("Issues".to_string(), format!("{open} open of {total}"))];
    if let Some(place) = place {
        fields.push(("In".into(), place));
    }
    if let Some(owner) = name_of(c, v["owner_id"].as_str()) {
        fields.push(("Owner".into(), owner));
    }
    Some(Preview {
        kind: "view",
        url: url.to_string(),
        title: v["name"].as_str().unwrap_or("View").into(),
        summary: first_line(v["description"].as_str().unwrap_or_default()),
        fields,
        identifier: Some("View".into()),
        color: v["color"].as_str().map(str::to_string),
        updated_at: v["updated_at"].as_str().map(str::to_string),
    })
}

/// `(issues, open issues)` a saved view shows to whoever holds `access`.
fn view_counts(c: &Connection, access: &Access, view: &Json, viewer: Option<&str>) -> Option<(usize, usize)> {
    let filter = crate::viewfilter::ViewFilter::parse(view.get("filters").unwrap_or(&json!({}))).ok()?;
    let mut entities = serde_json::Map::new();
    for entity in [&schema::ISSUES, &schema::WORKFLOW_STATES, &schema::ISSUE_RELATIONS, &schema::ATTACHMENTS, &schema::TEAMS, &schema::TEAM_MEMBERS, &schema::ISSUE_SUBSCRIPTIONS, &schema::LABELS, &schema::PROJECTS, &schema::PROJECT_LABELS, &schema::CYCLES] {
        let mut rows = crate::access::rows_for(c, access, entity, "", []).ok()?;
        if entity.name == "issues" {
            rows.retain(|r| r["trashed_at"].is_null() && r["archived_at"].is_null());
        }
        entities.insert(entity.name.into(), Json::Array(rows));
    }
    for entity in [&crate::customers::CUSTOMER_REQUESTS, &crate::customers::CUSTOMERS, &crate::releases::ISSUE_RELEASES, &crate::releases::RELEASES] {
        entities.insert(entity.name.into(), Json::Array(crate::access::rows_for(c, access, entity, "", []).ok()?));
    }
    let snap = crate::viewfilter::Snapshot::from_entities(&Json::Object(entities), viewer);
    let now = crate::compat::db::now_ms();
    let mut matching = snap.matching(&filter, now, &jiff::tz::TimeZone::UTC);
    if let Some(team) = view["team_id"].as_str() {
        matching.retain(|i| snap.issue(i).and_then(|row| row["team_id"].as_str()) == Some(team));
    }
    if let Some(project) = view["project_id"].as_str() {
        matching.retain(|i| snap.issue(i).and_then(|row| row["project_id"].as_str()) == Some(project));
    }
    let open_states: std::collections::HashSet<String> = c
        .prepare("SELECT id FROM workflow_states WHERE type NOT IN ('completed', 'canceled')")
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0))?.collect())
        .ok()?;
    let open = matching.iter().filter(|i| snap.issue(i).and_then(|row| row["state_id"].as_str()).is_some_and(|s| open_states.contains(s))).count();
    Some((matching.len(), open))
}

fn title_case(s: &str) -> String {
    let s = s.replace('_', " ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_only_this_servers_addresses() {
        let base = "https://tangent.example.com";
        assert_eq!(parse(base, "https://tangent.example.com/issue/TNG-12"), Some(("issue", "TNG-12".into())));
        assert_eq!(parse(base, "https://tangent.example.com/issue/TNG-12/login-fails?x=1"), Some(("issue", "TNG-12".into())));
        assert_eq!(parse(base, "https://tangent.example.com/project/P-TNG-1"), Some(("project", "P-TNG-1".into())));
        assert_eq!(parse(base, "https://tangent.example.com/doc/abc"), Some(("document", "abc".into())));
        assert_eq!(parse(base, "https://tangent.example.com/initiative/I-2#x"), Some(("initiative", "I-2".into())));
        assert_eq!(parse(base, "https://evil.example.com/issue/TNG-12"), None);
        assert_eq!(parse(base, "https://tangent.example.com/settings"), None);
    }
}
