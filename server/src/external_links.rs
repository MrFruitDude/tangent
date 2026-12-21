//! External links: attachments that point at a record in another product (a support ticket,
//! a chat thread, an alert, a pull request). A child module of `store`, like `labels`.
//!
//! - `source` names the product (`zendesk`, `intercom`, `front`, `discord`, …). A writer may
//!   give it; otherwise it is worked out from the URL's host (`source_for_url`), matching whole
//!   host names or their subdomains only (`acme.zendesk.com` is Zendesk, `zendesk.com.evil.io`
//!   is not). Files have no source. Views filter on it (`source` in `viewfilter.rs`).
//! - `external_id` is the record's id in that product. An issue holds many external links, but
//!   at most one per `(source, external_id)`: creating a second is refused, and connectors use
//!   `upsert`, which updates the existing link instead. The same ticket may sit on many issues.
//! - Databases from before these columns get `source` filled in once, on open, with ops so
//!   cached clients learn it (`backfill`).

use super::{Ctx, Mutation, MutationError, Store, fail, record, str_field};
use crate::schema;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// A product external links can come from, and the hosts its URLs live on.
pub struct Source {
    pub id: &'static str,
    pub name: &'static str,
    pub hosts: &'static [&'static str],
}

/// Known sources. Clients keep a matching id → name table for display (`LinkSource` in
/// TangentKit); the host rules live only here.
pub const SOURCES: &[Source] = &[
    Source { id: "zendesk", name: "Zendesk", hosts: &["zendesk.com"] },
    Source { id: "intercom", name: "Intercom", hosts: &["intercom.com", "intercom.io"] },
    Source { id: "front", name: "Front", hosts: &["frontapp.com", "front.com"] },
    Source { id: "discord", name: "Discord", hosts: &["discord.com", "discordapp.com", "discord.gg"] },
    Source { id: "slack", name: "Slack", hosts: &["slack.com"] },
    Source { id: "teams", name: "Microsoft Teams", hosts: &["teams.microsoft.com", "teams.live.com"] },
    Source { id: "github", name: "GitHub", hosts: &["github.com"] },
    Source { id: "gitlab", name: "GitLab", hosts: &["gitlab.com"] },
    Source { id: "sentry", name: "Sentry", hosts: &["sentry.io"] },
    // Monitoring tools with two-way connectors (monitoring/).
    Source { id: "honeybadger", name: "Honeybadger", hosts: &["honeybadger.io"] },
    Source { id: "spike", name: "Spike", hosts: &["spike.sh"] },
    Source { id: "flare", name: "Flare", hosts: &["flareapp.io"] },
    Source { id: "rollbar", name: "Rollbar", hosts: &["rollbar.com"] },
    Source { id: "nightwatch", name: "Laravel Nightwatch", hosts: &["nightwatch.laravel.com"] },
    Source { id: "datadog", name: "Datadog", hosts: &["datadoghq.com", "datadoghq.eu", "ddog-gov.com"] },
    Source { id: "highlight", name: "Highlight", hosts: &["highlight.io"] },
    Source { id: "jira", name: "Jira", hosts: &["atlassian.net"] },
    Source { id: "figma", name: "Figma", hosts: &["figma.com"] },
    Source { id: "notion", name: "Notion", hosts: &["notion.so", "notion.site"] },
    Source { id: "helpscout", name: "Help Scout", hosts: &["helpscout.net"] },
    Source { id: "freshdesk", name: "Freshdesk", hosts: &["freshdesk.com"] },
    Source { id: "hubspot", name: "HubSpot", hosts: &["hubspot.com"] },
    Source { id: "salesforce", name: "Salesforce", hosts: &["salesforce.com", "force.com"] },
    Source { id: "pagerduty", name: "PagerDuty", hosts: &["pagerduty.com"] },
    Source { id: "posthog", name: "PostHog", hosts: &["posthog.com"] },
    Source { id: "loom", name: "Loom", hosts: &["loom.com"] },
    // Help desks and support platforms that link tickets through the API (support-desk-clients).
    Source { id: "dixa", name: "Dixa", hosts: &["dixa.com"] },
    Source { id: "happyfox", name: "HappyFox", hosts: &["happyfox.com"] },
    Source { id: "gleap", name: "Gleap", hosts: &["gleap.io"] },
    Source { id: "pylon", name: "Pylon", hosts: &["usepylon.com"] },
    Source { id: "plain", name: "Plain", hosts: &["plain.com"] },
    Source { id: "chatwoot", name: "Chatwoot", hosts: &["chatwoot.com"] },
    Source { id: "deskpro", name: "Deskpro", hosts: &["deskpro.com"] },
    Source { id: "supportbee", name: "SupportBee", hosts: &["supportbee.com"] },
    Source { id: "unthread", name: "Unthread", hosts: &["unthread.io"] },
    Source { id: "thena", name: "Thena", hosts: &["thena.ai"] },
    Source { id: "clearfeed", name: "ClearFeed", hosts: &["clearfeed.app"] },
    Source { id: "sparrowdesk", name: "SparrowDesk", hosts: &["sparrowdesk.com"] },
    Source { id: "hipporello", name: "Hipporello", hosts: &["hipporello.com"] },
    Source { id: "startdeliver", name: "Startdeliver", hosts: &["startdeliver.com"] },
    Source { id: "fernand", name: "Fernand", hosts: &["getfernand.com"] },
    Source { id: "atlas", name: "Atlas", hosts: &["atlas.so"] },
];

/// Longest `external_id`, in bytes.
pub const EXTERNAL_ID_MAX: usize = 200;

/// The lower-case host of an absolute URL (`scheme://[user@]host[:port]/…`), if it has one.
pub fn host_of(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') { host } else { host.split(':').next()? };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// The source of a URL: the known product whose host it is, or a subdomain of.
pub fn source_for_url(url: &str) -> Option<&'static str> {
    let host = host_of(url)?;
    SOURCES
        .iter()
        .find(|s| s.hosts.iter().any(|h| host == *h || host.strip_suffix(h).is_some_and(|p| p.ends_with('.'))))
        .map(|s| s.id)
}

/// A source id: lower-case letters, digits, `-`, `_` and `.`, starting with a letter or digit,
/// at most 40 long. Sources outside `SOURCES` are allowed (a connector for a product Tangent
/// does not know by host).
pub fn valid_source(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: super::friendly_db_error(&e) }
}

fn check_fields(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    if let Some(s) = data.get("source").filter(|v| !v.is_null()) {
        if !s.as_str().is_some_and(valid_source) {
            return fail(m, "source must be a lower-case id such as \"zendesk\" (letters, digits, - _ .; at most 40)");
        }
    }
    if let Some(e) = data.get("external_id").filter(|v| !v.is_null()) {
        if !e.as_str().is_some_and(|e| !e.trim().is_empty() && e.len() <= EXTERNAL_ID_MAX) {
            return fail(m, format!("external_id must be a non-empty string of at most {EXTERNAL_ID_MAX} bytes"));
        }
    }
    Ok(())
}

/// The attachment already holding `(issue, source, external_id)`, other than `except`.
fn holder(tx: &Transaction<'_>, issue: &str, source: &str, external_id: &str, except: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row(
        "SELECT id FROM attachments WHERE issue_id = ?1 AND source = ?2 AND external_id = ?3 AND id != ?4",
        params![issue, source, external_id, except],
        |r| r.get(0),
    )
    .optional()
}

/// On create: check `source` and `external_id`, derive the source from the URL when none is
/// given, and refuse a second link to the same external record on one issue.
pub(crate) fn before_create(tx: &Transaction<'_>, m: &Mutation, kind: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    check_fields(m, data)?;
    if data.get("source").is_none_or(Json::is_null) {
        let derived = if kind == "file" { None } else { str_field(data, "url").and_then(source_for_url) };
        match derived {
            Some(s) => data.insert("source".into(), json!(s)),
            None => data.remove("source"),
        };
    }
    if let Some(ext) = str_field(data, "external_id").map(str::to_string) {
        let Some(source) = str_field(data, "source").map(str::to_string) else {
            return fail(m, "an external_id needs a source");
        };
        let issue = str_field(data, "issue_id").unwrap_or_default().to_string();
        if let Some(id) = holder(tx, &issue, &source, &ext, &m.id).map_err(db(m))? {
            return fail(m, format!("this issue already links {source} record {ext} (attachment {id}); update that attachment instead"));
        }
    }
    Ok(())
}

/// On update: when the URL changes and no source is given, a source that came from the old
/// URL follows the new one (a source a writer set explicitly stays), and the external record
/// stays unique per issue.
pub(crate) fn before_update(tx: &Transaction<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    check_fields(m, data)?;
    let old_source = before["source"].as_str();
    let derived_before = before["url"].as_str().and_then(source_for_url);
    if !data.contains_key("source")
        && let Some(url) = str_field(data, "url")
        && before["kind"].as_str() != Some("file")
        && (old_source.is_none() || old_source == derived_before)
    {
        match source_for_url(url) {
            Some(s) => data.insert("source".into(), json!(s)),
            None => data.insert("source".into(), Json::Null),
        };
    }
    let after = |k: &str| match data.get(k) {
        Some(v) => v.as_str().map(str::to_string),
        None => before[k].as_str().map(str::to_string),
    };
    let (source, ext) = (after("source"), after("external_id"));
    if let Some(ext) = &ext {
        let Some(source) = source else { return fail(m, "an external_id needs a source") };
        let issue = before["issue_id"].as_str().unwrap_or_default();
        if let Some(id) = holder(tx, issue, &source, ext, &m.id).map_err(db(m))? {
            return fail(m, format!("this issue already links {source} record {ext} (attachment {id})"));
        }
    }
    Ok(())
}

/// Before `ADDED_COLUMNS` runs: true when `attachments.source` does not exist yet, so the
/// one-time backfill should run after it is added.
pub(crate) fn source_column_is_new(conn: &Connection) -> rusqlite::Result<bool> {
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('attachments') WHERE name = 'source'", [], |r| r.get(0))?;
    Ok(has == 0)
}

/// After `ADDED_COLUMNS`: the uniqueness index and the source index for filters.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS attachments_external ON attachments(issue_id, source, external_id) WHERE external_id IS NOT NULL;
         CREATE INDEX IF NOT EXISTS attachments_source ON attachments(source) WHERE source IS NOT NULL;",
    )
}

/// Once, when the column is new: give existing links and pull requests the source their URL
/// names, recording ops so clients that cached the rows receive it.
pub(crate) fn backfill(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, column_is_new: bool) -> rusqlite::Result<()> {
    if !column_is_new {
        return Ok(());
    }
    let rows: Vec<(String, String)> = tx
        .prepare("SELECT id, url FROM attachments WHERE source IS NULL AND kind != 'file' AND url IS NOT NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, url) in rows {
        if let Some(source) = source_for_url(&url) {
            tx.execute("UPDATE attachments SET source = ?1 WHERE id = ?2", params![source, id])?;
            record(tx, ctx, &schema::ATTACHMENTS, &id, None)?;
        }
    }
    Ok(())
}

/// A link to a record in another product, as a connector writes it.
#[derive(Clone, Debug, Default)]
pub struct ExternalLink {
    pub issue_id: String,
    pub source: String,
    pub external_id: String,
    pub url: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub metadata: Option<Json>,
}

/// Create the link, or update the one the issue already holds for the same external record.
/// The read and the write happen in one transaction. Returns the attachment id and whether it
/// was created. Unchanged fields are not sent, so a repeated delivery writes nothing.
pub fn upsert(store: &Store, actor_id: &str, client_id: Option<&str>, link: &ExternalLink) -> Result<(String, bool), MutationError> {
    let mut out = (String::new(), false);
    store.mutate_computed(actor_id, client_id, |c| {
        let existing: Option<Json> = c
            .query_row(
                "SELECT id FROM attachments WHERE issue_id = ?1 AND source = ?2 AND external_id = ?3",
                params![link.issue_id, link.source, link.external_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|id| super::read_row(c, &schema::ATTACHMENTS, &id))
            .transpose()?
            .flatten();
        let mut data = Map::new();
        data.insert("url".into(), json!(link.url));
        if let Some(t) = &link.title {
            data.insert("title".into(), json!(t));
        }
        if let Some(s) = &link.subtitle {
            data.insert("subtitle".into(), json!(s));
        }
        if let Some(md) = &link.metadata {
            data.insert("metadata".into(), md.clone());
        }
        Ok(match existing {
            Some(row) => {
                let id = row["id"].as_str().unwrap_or_default().to_string();
                data.retain(|k, v| row.get(k) != Some(v));
                out = (id.clone(), false);
                if data.is_empty() { vec![] } else { vec![Mutation { mutation_id: None, entity: "attachments".into(), id, kind: "update".into(), data }] }
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                data.insert("issue_id".into(), json!(link.issue_id));
                data.insert("kind".into(), json!("link"));
                data.insert("source".into(), json!(link.source));
                data.insert("external_id".into(), json!(link.external_id));
                out = (id.clone(), true);
                vec![Mutation { mutation_id: None, entity: "attachments".into(), id, kind: "create".into(), data }]
            }
        })
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_match_whole_hosts_only() {
        assert_eq!(source_for_url("https://acme.zendesk.com/agent/tickets/12"), Some("zendesk"));
        assert_eq!(source_for_url("https://zendesk.com/x"), Some("zendesk"));
        assert_eq!(source_for_url("https://ZENDESK.com./x"), Some("zendesk"));
        assert_eq!(source_for_url("https://app.intercom.com/a/inbox/1"), Some("intercom"));
        assert_eq!(source_for_url("https://app.frontapp.com/open/cnv_1"), Some("front"));
        assert_eq!(source_for_url("https://acme.dixa.com/conversation/77"), Some("dixa"));
        assert_eq!(source_for_url("https://app.usepylon.com/issues/1"), Some("pylon"));
        assert_eq!(source_for_url("https://secure.helpscout.net/conversation/9/1"), Some("helpscout"));
        assert_eq!(source_for_url("https://dixa.com.evil.io/x"), None);
        assert_eq!(source_for_url("https://discordapp.com/channels/1/2/3"), Some("discord"));
        assert_eq!(source_for_url("https://user:pw@discord.com:443/channels/1"), Some("discord"));
        assert_eq!(source_for_url("https://zendesk.com.evil.io/x"), None);
        assert_eq!(source_for_url("https://notzendesk.com/x"), None);
        assert_eq!(source_for_url("https://evil.io/?u=https://acme.zendesk.com"), None);
        assert_eq!(source_for_url("https://evil.io/acme.zendesk.com"), None);
        assert_eq!(source_for_url("/api/files/abc"), None);
        assert_eq!(source_for_url("zendesk.com"), None);
    }

    #[test]
    fn source_ids_are_checked() {
        assert!(valid_source("zendesk"));
        assert!(valid_source("my-tool_2.0"));
        assert!(!valid_source(""));
        assert!(!valid_source("Zendesk"));
        assert!(!valid_source("-x"));
        assert!(!valid_source(&"a".repeat(41)));
        for s in SOURCES {
            assert!(valid_source(s.id), "{}", s.id);
        }
    }
}
