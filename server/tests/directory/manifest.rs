//! The directory manifest check. `docs/integrations/directory.json` lists every
//! third-party product with the scenario test that proves it. This test fails when:
//!
//! - a row is listed twice;
//! - a row is `have` but names no test;
//! - a named test does not exist in this suite, or is `#[ignore]`d;
//! - a test is named by two rows, or a row's mode is not `client`/`connector`.
//!
//! That a named test passes is enforced by this same suite run: every test it names lives in
//! the `directory` test binary, so `cargo test --test directory` fails if any of them fail.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// `module::fn` of every test in the suite, and whether it is ignored.
fn suite() -> BTreeMap<String, bool> {
    let dir = root().join("server/tests/directory");
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let module = path.file_stem().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let Some(rest) = l.trim().strip_prefix("async fn ").or_else(|| l.trim().strip_prefix("fn ")) else { continue };
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let attrs: Vec<&str> = lines[..i].iter().rev().take_while(|a| a.trim().starts_with("#[") || a.trim().starts_with("///")).copied().collect();
            if attrs.iter().any(|a| a.contains("#[tokio::test") || a.contains("#[test]")) {
                out.insert(format!("{module}::{name}"), attrs.iter().any(|a| a.contains("#[ignore")));
            }
        }
    }
    out
}

#[test]
fn every_have_row_has_a_passing_test() {
    let manifest: Value = serde_json::from_slice(&std::fs::read(root().join("docs/integrations/directory.json")).unwrap()).unwrap();
    let rows = manifest["rows"].as_array().unwrap();
    let tests = suite();
    assert!(tests.contains_key("manifest::every_have_row_has_a_passing_test"), "the suite scan finds this test");

    let ids: Vec<String> = rows.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    let unique: BTreeSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "duplicate rows in the manifest");

    let mut named: BTreeMap<String, String> = BTreeMap::new();
    let mut problems = Vec::new();
    for r in rows {
        let id = r["id"].as_str().unwrap();
        let have = r["status"] == "have";
        match r["test"].as_str() {
            None if have => problems.push(format!("{id} is have but names no test")),
            None => {}
            Some(t) => {
                match tests.get(t) {
                    None => problems.push(format!("{id} names {t}, which is not a test in server/tests/directory/")),
                    Some(true) => problems.push(format!("{id} names {t}, which is #[ignore]d")),
                    Some(false) => {}
                }
                if let Some(other) = named.insert(t.to_string(), id.to_string()) {
                    problems.push(format!("{t} is named by both {other} and {id}"));
                }
                if !matches!(r["mode"].as_str(), Some("client" | "connector")) {
                    problems.push(format!("{id} has a test but its mode is not client or connector"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "directory manifest problems:\n{}", problems.join("\n"));
}
