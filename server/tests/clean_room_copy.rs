//! Clean room for copy: wording too close to another product's docs stays out of every
//! server and app source (labels, comments and strings alike). Tangent says these things in its
//! own words. Add a phrase here whenever a verifier flags one, so it can't come back.

const LIFTED: &[&str] = &[
    // Release pipelines' carry-over setting (wave 26, RLS-05).
    "Move open issues to the next release",
    // Inherited labels in team settings (wave 26, labels).
    "update it in the parent team",
];

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "target" | ".build" | "node_modules" | "dist" | ".git" | "Tangent.xcodeproj") {
                walk(&p, out);
            }
        } else if matches!(p.extension().and_then(|e| e.to_str()), Some("rs" | "swift" | "yml" | "yaml" | "html" | "js" | "ts" | "css")) {
            out.push(p);
        }
    }
}

#[test]
fn lifted_wording_is_in_no_source() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = vec![];
    for d in ["server/src", "server/tests", "apple/Shared", "apple/macOS", "apple/iOS", "apple/TangentKit/Sources", "apple/TangentKit/Tests", "tools"] {
        walk(&root.join(d), &mut files);
    }
    assert!(files.len() > 100, "found only {} sources under {}", files.len(), root.display());
    let this = std::path::Path::new(file!()).file_name().unwrap();
    let mut hits = vec![];
    for f in &files {
        if f.file_name() == Some(this) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        let lower = text.to_lowercase();
        for phrase in LIFTED {
            if lower.contains(&phrase.to_lowercase()) {
                hits.push(format!("{}: \"{phrase}\"", f.strip_prefix(&root).unwrap_or(f).display()));
            }
        }
    }
    assert!(hits.is_empty(), "lifted wording in sources:\n{}", hits.join("\n"));
}
