//! For a test that sets environment variables. The whole suite is one process, and the
//! environment belongs to all of it, so such a test runs again in a process of its own.

/// Call first: `if alone::again(module_path!(), "the_test_name") { return; }`. True in the shared
/// process, once the test has passed in its own; false in that one, where the test goes on.
pub fn again(module: &str, test: &str) -> bool {
    const MARK: &str = "TANGENT_TEST_ALONE";
    let name = module.split_once("::").map_or(test.to_string(), |(_, path)| format!("{path}::{test}"));
    if std::env::var(MARK).is_ok_and(|v| v == name) {
        return false;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--include-ignored", "--nocapture"])
        .env(MARK, &name)
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("1 passed"), "{name} on its own:\n{text}");
    true
}
