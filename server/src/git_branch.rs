//! The workspace's branch format (GIT-08): the pattern git branch names are made from when
//! someone copies an issue's branch name, set by admins in the GitHub integration settings and
//! stored on the synced workspace row (`workspace.git_branch_format`, `PATCH /api/workspace`).
//!
//! A format is text with `{{variable}}` placeholders: `{{identifier}}` (the issue key,
//! `tng-12`), `{{title}}` (the title as a slug) and `{{username}}` (the person's handle, else
//! their email's local part, else their first name: [`username_from`]). The
//! result is lower case and safe for git: anything other than letters, digits, `/`, `-`, `_`
//! and `.` becomes `-`, a run of separators collapses to one (to `/` when the run holds one),
//! and separators never start or end it. The title is cut at a word so the whole name stays
//! within [`MAX_LEN`] characters. No format (null) keeps Tangent's default,
//! [`DEFAULT_FORMAT`]. The Mac and iOS apps expand formats with the same rules
//! (`TangentKit/DevPrefs.swift`, `BranchFormat`).

/// The variables a format may use.
pub const VARIABLES: &[&str] = &["identifier", "title", "username"];
/// What a workspace without a format uses (the apps' `branchName` before GIT-08).
pub const DEFAULT_FORMAT: &str = "{{username}}/{{identifier}}-{{title}}";
/// The longest branch name made (the title is cut at a word to fit).
pub const MAX_LEN: usize = 60;
/// The longest format an admin may save.
pub const FORMAT_MAX: usize = 120;

/// The `{{username}}` in someone's branch names: their handle, else their email's local part,
/// else their first name. The apps use the same rule (TangentKit `Workspace.branchUsername`).
pub fn username_from(handle: Option<&str>, email: Option<&str>, name: &str) -> String {
    if let Some(h) = handle.filter(|h| !h.is_empty()) {
        return h.to_string();
    }
    if let Some(local) = email.and_then(|e| e.split('@').find(|p| !p.is_empty())) {
        return local.to_string();
    }
    name.split(' ').find(|p| !p.is_empty()).unwrap_or_default().to_string()
}

/// [`username_from`] for the person `user`.
pub fn username(conn: &rusqlite::Connection, user: &str) -> rusqlite::Result<String> {
    use rusqlite::OptionalExtension;
    let row: Option<(Option<String>, Option<String>, String)> = conn.query_row("SELECT handle, email, name FROM users WHERE id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    Ok(row.map(|(h, e, n)| username_from(h.as_deref(), e.as_deref(), &n)).unwrap_or_default())
}

/// The workspace's format, if an admin set one.
pub fn workspace_format(conn: &rusqlite::Connection) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(conn.query_row("SELECT git_branch_format FROM workspace WHERE id = 'workspace'", [], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())
}

/// Why `format` can't be saved, or the trimmed format to store.
pub fn check(format: &str) -> Result<String, String> {
    let f = format.trim();
    if f.is_empty() {
        return Err("the branch format is empty; send null to use the default".into());
    }
    if f.chars().count() > FORMAT_MAX {
        return Err(format!("the branch format is at most {FORMAT_MAX} characters"));
    }
    let mut rest = f;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else { return Err("a {{ has no closing }}".into()) };
        let name = after[..close].trim();
        if !VARIABLES.contains(&name) {
            return Err(format!("unknown variable {{{{{name}}}}}; use {}", VARIABLES.iter().map(|v| format!("{{{{{v}}}}}")).collect::<Vec<_>>().join(", ")));
        }
        rest = &after[close + 2..];
    }
    if rest.contains("}}") || f.matches("}}").count() != f.matches("{{").count() {
        return Err("a }} has no opening {{".into());
    }
    Ok(f.to_string())
}

/// A title as a slug: ASCII letters and digits, lower case, words joined by dashes.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in fold(s).chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Accented Latin letters as their plain letter (`é` → `e`), the way the apps fold titles.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'ç' | 'Ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ñ' | 'Ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' => 'y',
            other => other,
        })
        .collect()
}

fn is_sep(c: char) -> bool {
    matches!(c, '-' | '/' | '_' | '.')
}

/// Lower case, git-safe, separators collapsed and trimmed.
fn clean(raw: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    for c in fold(raw).chars().map(|c| c.to_ascii_lowercase()) {
        let c = if c.is_ascii_alphanumeric() || is_sep(c) { c } else { '-' };
        if is_sep(c) {
            run.push(c);
            continue;
        }
        if !run.is_empty() {
            if !out.is_empty() {
                out.push(if run.contains('/') { '/' } else { run.chars().next().unwrap_or('-') });
            }
            run.clear();
        }
        out.push(c);
    }
    out
}

fn fill(format: &str, identifier: &str, title: &str, username: &str) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        out.push_str(match after[..close].trim() {
            "identifier" => identifier,
            "title" => title,
            "username" => username,
            _ => "",
        });
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    out
}

/// The branch name for an issue. `format` None (or empty) uses [`DEFAULT_FORMAT`].
pub fn expand(format: Option<&str>, identifier: &str, title: &str, username: &str) -> String {
    let format = format.map(str::trim).filter(|f| !f.is_empty()).unwrap_or(DEFAULT_FORMAT);
    let identifier = identifier.to_lowercase();
    let username = slug(username);
    let words: Vec<String> = slug(title).split('-').filter(|w| !w.is_empty()).map(str::to_string).collect();
    let mut best = clean(&fill(format, &identifier, "", &username));
    for n in 1..=words.len() {
        let candidate = clean(&fill(format, &identifier, &words[..n].join("-"), &username));
        if candidate.chars().count() > MAX_LEN {
            break;
        }
        best = candidate;
    }
    if best.chars().count() > MAX_LEN {
        best = best.chars().take(MAX_LEN).collect::<String>().trim_end_matches(is_sep).to_string();
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_is_the_handle_then_the_email_then_the_first_name() {
        assert_eq!(username_from(Some("maya"), Some("m.r@x.test"), "Maya Rossi"), "maya");
        assert_eq!(username_from(Some(""), Some("m.r@x.test"), "Maya Rossi"), "m.r");
        assert_eq!(username_from(None, None, "Maya Rossi"), "Maya");
        assert_eq!(username_from(None, Some(""), " Maya"), "Maya");
    }

    #[test]
    fn default_format_matches_the_apps() {
        assert_eq!(expand(None, "TNG-1", "Sync engine: résumé on reconnect", "maya"), "maya/tng-1-sync-engine-resume-on-reconnect");
        assert_eq!(expand(None, "MOB-1", "iOS widget", ""), "mob-1-ios-widget");
        let long = expand(None, "TNG-2", &"word ".repeat(30), "maya");
        assert!(long.len() <= MAX_LEN && long.starts_with("maya/tng-2-word") && !long.ends_with('-'), "{long}");
    }

    #[test]
    fn custom_formats_expand_and_stay_git_safe() {
        assert_eq!(expand(Some("{{identifier}}-{{title}}/{{username}}"), "MAR-10", "Implement staging environment", "quinn"), "mar-10-implement-staging-environment/quinn");
        assert_eq!(expand(Some("{{identifier}}"), "TNG-7", "Anything", "ada"), "tng-7");
        assert_eq!(expand(Some("feature/{{identifier}}_{{title}}"), "TNG-7", "Fix: login (SSO)!", "ada"), "feature/tng-7_fix-login-sso");
        // Empty values never leave stray separators behind.
        assert_eq!(expand(Some("{{username}}/{{identifier}}-{{title}}"), "TNG-7", "", ""), "tng-7");
        assert_eq!(expand(Some("{{identifier}}-{{title}}/{{username}}"), "TNG-7", "", "ada"), "tng-7/ada");
        // Spaces and symbols in literal text become dashes; dots never double.
        assert_eq!(expand(Some("Team X..{{identifier}}"), "TNG-7", "", ""), "team-x.tng-7");
    }

    #[test]
    fn formats_are_checked() {
        assert_eq!(check("  {{identifier}}-{{title}} "), Ok("{{identifier}}-{{title}}".into()));
        assert!(check("").is_err());
        assert!(check("{{branch}}").unwrap_err().contains("unknown variable {{branch}}"));
        assert!(check("{{identifier").is_err());
        assert!(check("identifier}}").is_err());
        assert!(check(&"x".repeat(FORMAT_MAX + 1)).is_err());
    }
}
