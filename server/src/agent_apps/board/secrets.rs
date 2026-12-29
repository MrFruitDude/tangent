//! Stops an agent from pasting a key into text that other people's agents read.
//!
//! Only formats that are certain, so ordinary text is never refused. It does not recognize
//! passwords in general: agents still have to be told not to share them.
use super::*;
use std::sync::LazyLock;

static KEYS: LazyLock<regex::RegexSet> = LazyLock::new(|| {
    regex::RegexSet::new([
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----",
        r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"\bgh[pousr]_[0-9A-Za-z]{36,}",
        r"\bgithub_pat_[0-9A-Za-z_]{40,}",
        r"\bglpat-[0-9A-Za-z_-]{20,}",
        r"\bxox[abeoprs]-[0-9A-Za-z-]{20,}",
        r"\bsk-(?:ant|proj|svcacct|admin|or)-[0-9A-Za-z_-]{20,}",
        r"\bsk-[0-9A-Za-z]{32,}",
        r"\bAIza[0-9A-Za-z_-]{35}",
        r"\b[rs]k_live_[0-9A-Za-z]{16,}",
        r"\beyJ[0-9A-Za-z_-]{10,}\.eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{20,}",
        r"\btangent_(?:[a-z]+_)*[0-9A-Za-z]{24,}",
        r"\btangent_(?:relay|rc|ra)_[0-9A-Za-z_-]{32,}",
    ])
    .expect("key formats")
});
static LOGIN: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\b[a-z][a-z0-9+.-]*://[^\s/:@]*:([^\s/@]+)@").expect("login format"));

pub(crate) fn has_key(text: &str) -> bool {
    KEYS.is_match(text) || LOGIN.captures_iter(text).any(|m| !placeholder(&m[1]))
}

/// The error never repeats what was found.
pub(super) fn refuse(text: &str) -> Result<()> {
    if has_key(text) {
        return Err(Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This contains a key or password, so it was not saved. Everyone on the task could read it. Say where it is stored instead.",
        ));
    }
    Ok(())
}

/// What documentation writes in place of a password.
fn placeholder(password: &str) -> bool {
    let p = password.to_lowercase();
    p.starts_with(['$', '<', '{', '[', '*', '%'])
        || p.chars().all(|c| matches!(c, 'x' | '.' | '*' | '…'))
        || ["password", "passwd", "pass", "secret", "example", "changeme", "token", "pwd", "your"].iter().any(|word| p.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_keys_are_refused_and_ordinary_text_is_not() {
        // Put together here so that no scanner takes this file for a leak.
        let body = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8";
        for key in [
            format!("-----BEGIN {} KEY-----", "OPENSSH PRIVATE"),
            format!("{}{}", "AKIA", "IOSFODNN7EXAMPLE"),
            format!("{}_{body}", "ghp"),
            format!("{}-{body}", "glpat"),
            format!("{}-{body}", "xoxb"),
            format!("{}-ant-{body}", "sk"),
            format!("{}-{body}", "sk"),
            format!("{}_live_{body}", "sk"),
            format!("{}{}", "tangent_oauth_", body),
            format!("{}{}", "tangent_", "0123456789abcdef0123456789abcdef"),
            // As the server makes them.
            crate::compat::oauth::random("tangent_oauth_"),
            format!("tangent_ra_{}", crate::launch::store::random_code(24)),
            format!("{}{}", "tangent_relay_", "a1-B2c3D4_e5F6g7-H8i9J0k1_L2m3N4o5P6-q7R8"),
            format!("postgres://app:{}@db.internal/main", "hunter2-Zq"),
        ] {
            let error = refuse(&format!("Use {key} for the import")).err().expect(&key);
            assert_eq!(error.0, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(!error.1.contains(body));
        }
        for text in [
            "The variable is TANGENT_AGENT_TOKEN, and sk-learn is a package.",
            "postgres://app:${DB_PASSWORD}@localhost/main or postgres://user:password@localhost/db",
            "See https://example.com/a:b/@name and tangent_oauth cookies, commit 0123456789abcdef0123456789abcdef01234567",
            "",
        ] {
            assert!(refuse(text).is_ok(), "{text}");
        }
    }
}
