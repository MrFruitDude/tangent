//! Every audit event the server records is listed in `audit::EVENT_TYPES`, so the audit log's
//! type filter and its documentation name each one.

use std::collections::BTreeSet;
use std::path::Path;

const PREFIXES: &[&str] = &["account", "agent", "api_key", "asks", "audit", "auth", "automation", "billing", "integration", "launch", "member", "oauth", "reviews", "scim", "security", "team", "workspace"];

fn literals(dir: &Path, out: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            literals(&path, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, chunk) in text.split('"').enumerate() {
            // Odd chunks sit between quotes.
            if i % 2 == 0 {
                continue;
            }
            let Some((prefix, rest)) = chunk.split_once('.') else { continue };
            if PREFIXES.contains(&prefix) && !rest.is_empty() && rest != "rs" && rest.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                out.insert(chunk.to_string());
            }
        }
    }
}

#[test]
fn every_recorded_audit_event_is_listed() {
    let mut found = BTreeSet::new();
    literals(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    let listed: BTreeSet<&str> = tangent_server::audit::EVENT_TYPES.iter().map(|(t, _)| *t).collect();
    let missing: Vec<&String> = found.iter().filter(|t| !listed.contains(t.as_str())).collect();
    assert!(missing.is_empty(), "add these to audit::EVENT_TYPES: {missing:?}");
    assert!(found.len() > 50, "the scan found {} event names; it should find every audit::log kind", found.len());
}
