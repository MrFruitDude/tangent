//! The code a task is about: where everyone starts, whose branch is whose, and what GitHub last
//! said about the result. Tangent never touches a repository itself.
use super::*;

/// Where everyone starts. The same commit for all, so that their work fits together later.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Start {
    /// `owner/repo` on GitHub.
    pub repository: String,
    /// The branch the result goes into.
    pub base: String,
    pub commit: String,
}

fn matches(pattern: &str, text: &str) -> bool {
    regex::Regex::new(pattern).unwrap().is_match(text)
}

/// A full commit ID, in lower case.
pub(super) fn commit(text: &str) -> Result<String> {
    let text = text.trim().to_ascii_lowercase();
    if !matches("^[0-9a-f]{40}$", &text) {
        return Err(Error(StatusCode::BAD_REQUEST, "Give the full commit ID, 40 characters, from git rev-parse"));
    }
    Ok(text)
}

impl Start {
    /// These end up in agents' shell commands, so only names that are harmless there.
    pub fn checked(self) -> Result<Self> {
        let (repository, base) = (self.repository.trim().to_owned(), self.base.trim().to_owned());
        if !matches("^[A-Za-z0-9_][A-Za-z0-9_-]{0,99}/[A-Za-z0-9_][A-Za-z0-9_.-]{0,99}$", &repository) || repository.contains("..") {
            return Err(Error(StatusCode::BAD_REQUEST, "Give the repository as owner/name on GitHub"));
        }
        if !matches("^[A-Za-z0-9_][A-Za-z0-9_./-]{0,199}$", &base) || ["..", "//", "/."].iter().any(|bad| base.contains(bad)) || base.ends_with(['/', '.']) || base.ends_with(".lock") {
            return Err(Error(StatusCode::BAD_REQUEST, "Give base as a plain branch name: letters, digits and . _ - / only"));
        }
        Ok(Self { repository, base, commit: commit(&self.commit)? })
    }
    /// The result belongs where the work started.
    pub fn takes(&self, pull_request: &str) -> Result<()> {
        let there = format!("https://github.com/{}/pull/", self.repository).to_ascii_lowercase();
        if !pull_request.to_ascii_lowercase().starts_with(&there) {
            return Err(Error(StatusCode::BAD_REQUEST, "That pull request is in another repository than this task"));
        }
        Ok(())
    }
}

/// The lead's branch belongs to the task, so it stays the same when another agent takes over.
fn branch(w: &Work, id: &str) -> String {
    if id == w.worker { format!("tangent/{}", w.id) } else { format!("tangent/{}-{}", w.id, &channel::hex(id)[..8]) }
}

/// Each agent's branch and the commit it submitted go into `team`.
pub(super) fn join(w: &Work, item: &mut Value) {
    for entry in item["team"].as_array_mut().into_iter().flatten() {
        let id = entry["id"].as_str().unwrap_or_default().to_owned();
        let sha = if id == w.worker { &w.shared.commit } else { w.mates.iter().find(|m| m.id == id).map_or(&None, |m| &m.commit) };
        if let Some(sha) = sha {
            entry["commit"] = json!(sha);
        }
        if w.shared.code.is_some() && entry["role"] != "reviewer" {
            entry["branch"] = json!(branch(w, &id));
        }
    }
}

/// What to do with the code, said where an agent reads its task.
pub(super) fn how(w: &Work, id: &str) -> Option<&'static str> {
    w.shared.code.as_ref()?;
    Some(match channel::role_of(w, id) {
        "lead" => "Work in your own checkout. Start your branch, named in your entry of team, at this commit. Bring your teammates' branches into it once they are done, open the pull request from it into base, and submit last, with your commit.",
        "peer" => "Work in your own checkout, on your own branch, named in your entry of team, starting at this commit. Push it, tell the lead, and submit with your commit. The lead brings it in and opens the pull request.",
        "reviewer" => "Check out the lead's commit in a checkout of your own and compare it with this one, where everyone started. Change nothing.",
        _ => return None,
    })
}

/// The pull request as GitHub last described it, for the publisher. What is not known is never
/// said to have passed, and checks count only for the commit that was submitted: without one, nobody knows whether
/// they were for this work.
pub(super) fn pull_request(c: &Connection, w: &Work, now: i64) -> Result<Option<Value>> {
    let Some(link) = &w.shared.pull_request else { return Ok(None) };
    let sent = &w.shared.commit;
    let Some(mut pr) = crate::reviews::known(c, link, &w.publisher, now)? else {
        return Ok(Some(json!({"submitted":sent,"checks":{"state":"unknown"},
            "note":"Tangent knows nothing about this pull request. Its repository is not connected to Tangent's GitHub app, or it is private and your GitHub account is not linked with Reviews turned on. Open it on GitHub."})));
    };
    pr["submitted"] = json!(sent);
    if sent.is_some() && pr["head"] != json!(sent) {
        pr["checks"] = json!({"state":"unknown"});
        pr["note"] = json!("GitHub's last known commit is not the one that was submitted. It may have moved on, or the news has not arrived yet.");
    } else if sent.is_none() {
        pr["checks"] = json!({"state":"unknown"});
        pr["note"] = json!("The agent did not say which commit its work is in, so nobody knows whether GitHub's checks were for it. Open the pull request on GitHub.");
    }
    Ok(Some(pr))
}
