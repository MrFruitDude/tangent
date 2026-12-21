//! Linear's mention syntax in Markdown written through the API, turned into Tangent's.
//!
//! Linear's API takes a plain `@displayName` in an issue description or comment body and makes
//! it a mention; its Markdown export writes mentions as links to the person's profile
//! (`[@sam](https://linear.app/acme/profiles/sam)`). Tangent stores a mention as a link to
//! `tangent://user/<id>` (`inbox::MENTION_PREFIX`), which is what notifies and subscribes. So a
//! client written for Linear (a Zapier action, a script) gets real mentions here too:
//!
//! - `@Sam Lee` (the name `displayName` returns), `@sam` (the start of their email), `@samlee`
//!   (the name without spaces) or `@<user id>` becomes `[@Sam Lee](tangent://user/<id>)`, when
//!   exactly one person matches;
//! - `[@…](…/profiles/<handle or id>)`, on this server or on linear.app, becomes the same.
//!
//! Text in code (fenced blocks, inline code spans), email addresses, Tangent's own mentions and
//! anything that matches nobody or several people are left as written.

use super::Env;
use crate::inbox::MENTION_PREFIX;
use serde_json::{Map, Value as Json};

/// A person who can be mentioned.
struct Person {
    id: String,
    name: String,
    /// Lowercase handles: the email's local part and the name without spaces.
    handles: Vec<String>,
}

/// Everyone mentionable, for one piece of Markdown.
struct Directory {
    people: Vec<Person>,
}

impl Directory {
    fn load(env: &Env) -> async_graphql::Result<Directory> {
        let rows = env.db(|c| {
            let mut stmt = c.prepare(
                "SELECT id, name, COALESCE(email, '') FROM users WHERE active = 1 \
                 AND (kind = 'person' OR id IN (SELECT actor_user_id FROM oauth_apps WHERE actor_user_id IS NOT NULL))",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        let mut people: Vec<Person> = rows
            .into_iter()
            .map(|(id, name, email)| {
                let mut handles = vec![name.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()];
                if let Some((local, _)) = email.split_once('@') {
                    handles.push(local.to_lowercase());
                }
                handles.retain(|h| !h.is_empty());
                Person { id, name, handles }
            })
            .collect();
        // Longest names first, so `@Sam Lee` wins over a `Sam`.
        people.sort_by_key(|p| std::cmp::Reverse(p.name.len()));
        Ok(Directory { people })
    }

    /// The one person `handle` names (an id or a handle), if exactly one.
    fn by_handle(&self, handle: &str) -> Option<&Person> {
        if let Some(p) = self.people.iter().find(|p| p.id == handle) {
            return Some(p);
        }
        let h = handle.to_lowercase();
        let mut found = self.people.iter().filter(|p| p.handles.iter().any(|x| *x == h));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    /// The person whose full name starts `text` (case-insensitively, ending at a word
    /// boundary), and the matched length in bytes. Ambiguous names match nobody.
    fn by_name(&self, text: &str) -> Option<(&Person, usize)> {
        let mut best: Option<(&Person, usize)> = None;
        for p in &self.people {
            if !p.name.contains(' ') {
                continue; // one-word names are handles, matched below
            }
            let Some(len) = prefix_len_ci(text, &p.name) else { continue };
            if text[len..].chars().next().is_some_and(|c| c.is_alphanumeric()) {
                continue;
            }
            match best {
                Some((b, blen)) if blen == len && b.name.to_lowercase() == p.name.to_lowercase() => return None,
                Some((_, blen)) if blen >= len => {}
                _ => best = Some((p, len)),
            }
        }
        best
    }
}

/// The byte length of `name` at the start of `text`, compared case-insensitively.
fn prefix_len_ci(text: &str, name: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    for n in name.chars() {
        let (_, t) = chars.next()?;
        if !t.to_lowercase().eq(n.to_lowercase()) {
            return None;
        }
    }
    Some(chars.next().map(|(i, _)| i).unwrap_or(text.len()))
}

fn mention(p: &Person) -> String {
    format!("[@{}]({MENTION_PREFIX}{})", p.name, p.id)
}

/// Rewrite Linear-style mentions in `data[column]` (see the module docs).
pub(crate) fn rewrite(env: &Env, data: &mut Map<String, Json>, column: &str) -> async_graphql::Result<()> {
    let Some(text) = data.get(column).and_then(Json::as_str) else { return Ok(()) };
    if !text.contains('@') {
        return Ok(());
    }
    let dir = Directory::load(env)?;
    let out = convert(&dir, text, &env.config.public_url);
    if out != text {
        data.insert(column.into(), Json::String(out));
    }
    Ok(())
}

fn convert(dir: &Directory, markdown: &str, public_url: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fenced = false;
    for (i, line) in markdown.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            out.push_str(line);
            continue;
        }
        if fenced {
            out.push_str(line);
            continue;
        }
        // Odd-numbered pieces between backticks are inline code.
        for (j, piece) in line.split('`').enumerate() {
            if j > 0 {
                out.push('`');
            }
            if j % 2 == 1 {
                out.push_str(piece);
            } else {
                out.push_str(&bare(dir, &links(dir, piece, public_url)));
            }
        }
    }
    out
}

/// `[@label](…/profiles/<x>)` on this server or linear.app → a Tangent mention.
fn links(dir: &Directory, text: &str, public_url: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("[@") {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let parsed = tail.find("](").and_then(|mid| {
            let close = tail[mid + 2..].find(')')? + mid + 2;
            Some((mid, close))
        });
        let Some((mid, close)) = parsed else {
            out.push_str("[@");
            rest = &tail[2..];
            continue;
        };
        let target = &tail[mid + 2..close];
        let ours = target.starts_with(&format!("{}/profiles/", public_url.trim_end_matches('/')));
        let linear = target.starts_with("https://linear.app/") && target.contains("/profiles/");
        let person = (ours || linear).then(|| target.rsplit_once("/profiles/").map(|(_, h)| h.trim_end_matches('/'))).flatten().and_then(|h| dir.by_handle(h));
        match person {
            Some(p) => out.push_str(&mention(p)),
            None => out.push_str(&tail[..=close]),
        }
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Bare `@name` / `@handle` → a Tangent mention.
fn bare(dir: &Directory, text: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while let Some(pos) = text[i..].find('@') {
        let at = i + pos;
        out.push_str(&text[i..at]);
        let before = text[..at].chars().next_back();
        // Not an email address, a link's text or a path.
        let starts = before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '[' | '/' | '.' | '_' | '-' | '@' | '+')));
        let after = &text[at + 1..];
        let found = starts.then(|| match dir.by_name(after) {
            Some((p, len)) => Some((p, len)),
            None => {
                let len = after.char_indices().find(|(_, c)| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))).map(|(k, _)| k).unwrap_or(after.len());
                let handle = after[..len].trim_end_matches(['.', '-', '_']);
                (!handle.is_empty()).then(|| dir.by_handle(handle).map(|p| (p, handle.len()))).flatten()
            }
        });
        match found.flatten() {
            Some((p, len)) => {
                out.push_str(&mention(p));
                i = at + 1 + len;
            }
            None => {
                out.push('@');
                i = at + 1;
            }
        }
    }
    out.push_str(&text[i..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> Directory {
        let mut people = vec![
            Person { id: "u-sam".into(), name: "Sam Lee".into(), handles: vec!["samlee".into(), "sam".into()] },
            Person { id: "u-ada".into(), name: "Ada".into(), handles: vec!["ada".into(), "ada.l".into()] },
            Person { id: "u-max1".into(), name: "Max One".into(), handles: vec!["maxone".into(), "max".into()] },
            Person { id: "u-max2".into(), name: "Max Two".into(), handles: vec!["maxtwo".into(), "max".into()] },
        ];
        people.sort_by_key(|p| std::cmp::Reverse(p.name.len()));
        Directory { people }
    }

    #[test]
    fn linear_mentions_become_tangent_mentions() {
        let d = dir();
        let url = "https://t.example";
        assert_eq!(convert(&d, "Ping @Sam Lee and @ada.", url), "Ping [@Sam Lee](tangent://user/u-sam) and [@Ada](tangent://user/u-ada).");
        assert_eq!(convert(&d, "cc @sam, @SAMLEE @ada.l", url), "cc [@Sam Lee](tangent://user/u-sam), [@Sam Lee](tangent://user/u-sam) [@Ada](tangent://user/u-ada)");
        assert_eq!(convert(&d, "[@sam](https://linear.app/acme/profiles/sam)", url), "[@Sam Lee](tangent://user/u-sam)");
        assert_eq!(convert(&d, "[@Sam](https://t.example/profiles/u-sam)", url), "[@Sam Lee](tangent://user/u-sam)");
        // Left alone: emails, code, unknown or ambiguous handles, Tangent's own mentions.
        for s in ["mail sam@example.com", "`@sam`", "```\n@sam\n```", "@nobody", "@max", "[@Sam Lee](tangent://user/u-sam)", "@Samuel"] {
            assert_eq!(convert(&d, s, url), s);
        }
    }
}
