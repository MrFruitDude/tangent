//! Update a reviewed GitHub branch. Never create a second PR or force a ref.
//! The linked user's token stays on the server, including during sandbox setup.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha1::{Digest, Sha1};

const MOVED: &str =
    "The pull request changed or closed. Refresh it and review the latest revision.";
const UNSUPPORTED: &str = "Choose an open pull request from a non-default branch of this repository. Forks are unsupported.";
const TREE: &str = "Couldn’t reconstruct this pull request from the prepared snapshot. Check the file types, size and default branch.";
const WRITE: &str = "GitHub did not confirm the branch update. Check the pull request and branch protections before retrying.";
const CONTEXT: &str = "Couldn’t read the review or checks for this pull request.";

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Chore {
    Review,
    Lint,
    Tests,
    Rebase,
}

impl Chore {
    pub(super) fn instruction(self) -> &'static str {
        match self {
            Self::Review => "Address the review feedback in this pull request. Test the changes.",
            Self::Lint => "Fix lint failures on this pull request. Run the relevant lint check.",
            Self::Tests => "Add tests covering this pull request. Run the new tests.",
            Self::Rebase => "Rebase this pull request onto its base branch.",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Review => "Address review comments",
            Self::Lint => "Fix lint",
            Self::Tests => "Add tests",
            Self::Rebase => "Rebase",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub number: u64,
    pub head: String,
    pub branch: String,
    pub task: Chore,
}

pub(super) struct Pull {
    pub target: Target,
    node: String,
    base: String,
    base_sha: String,
    pub context: Value,
    files: BTreeSet<String>,
}

async fn read(gh: &GitHub, store: &Store, repo: &str, path: &str) -> JobResult<Value> {
    gh.get(store, &format!("/repos/{repo}/{path}"))
        .await
        .map_err(|_| CONTEXT)
}

impl Target {
    pub(super) async fn open(
        self,
        gh: &GitHub,
        store: &Store,
        repo: &str,
        default: &str,
    ) -> JobResult<Pull> {
        let pr = read(gh, store, repo, &format!("pulls/{}", self.number)).await?;
        if self.number == 0
            || self.branch.is_empty()
            || self.branch == default
            || self.branch == pr["base"]["ref"]
            || !["head", "base"].iter().all(|k| {
                pr[*k]["repo"]["full_name"]
                    .as_str()
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
            })
        {
            return Err(UNSUPPORTED);
        }
        let pull = Pull {
            node: pr["node_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(MOVED)?
                .into(),
            base: pr["base"]["ref"].as_str().ok_or(MOVED)?.into(),
            base_sha: oid(&pr["base"]["sha"]).ok_or(MOVED)?.into(),
            context: json!({"number":self.number,"title":pr["title"],"description":pr["body"].as_str().unwrap_or_default().chars().take(4000).collect::<String>()}),
            files: BTreeSet::new(),
            target: self,
        };
        pull.validate(&pr, repo, &pull.target.head)?;
        Ok(pull)
    }
}

impl Pull {
    fn validate(&self, pr: &Value, repo: &str, expected: &str) -> JobResult<()> {
        if pr["number"] != self.target.number
            || pr["state"] != "open"
            || pr["merged"] == true
            || pr["node_id"] != self.node
            || pr["head"]["ref"] != self.target.branch
            || oid(&pr["head"]["sha"]) != Some(expected)
            || pr["base"]["ref"] != self.base
            || pr["base"]["sha"] != self.base_sha
            || !["head", "base"].iter().all(|k| {
                pr[*k]["repo"]["full_name"]
                    .as_str()
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
            })
        {
            return Err(MOVED);
        }
        Ok(())
    }

    pub(super) async fn current(
        &self,
        gh: &GitHub,
        store: &Store,
        repo: &str,
        expected: &str,
    ) -> JobResult<()> {
        let pr = read(gh, store, repo, &format!("pulls/{}", self.target.number))
            .await
            .map_err(|_| MOVED)?;
        self.validate(&pr, repo, expected)
    }

    // Only add new tests, never guess at an unseen existing file or symlink.
    pub(super) fn new_test(&self, path: &str) -> bool {
        if self.target.task != Chore::Tests || self.files.contains(path) {
            return false;
        }
        let mut prefix = String::new();
        for part in path.split('/') {
            if self.files.contains(&prefix) {
                return false;
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
        }
        let lower = path.to_ascii_lowercase();
        let name = lower.rsplit('/').next().unwrap_or_default();
        lower
            .split('/')
            .any(|p| matches!(p, "test" | "tests" | "__tests__" | "spec"))
            || name.starts_with("test_")
            || name.starts_with("test.")
            || name.contains(".test.")
            || name.contains("_test.")
            || name.contains(".spec.")
            || name.contains("_spec.")
            || name.ends_with("tests.swift")
            || name.ends_with("test.java")
    }

    async fn feedback(&mut self, gh: &GitHub, store: &Store, repo: &str) -> JobResult<()> {
        let n = self.target.number;
        match self.target.task {
            Chore::Review => {
                let mut comments = vec![];
                for suffix in ["reviews", "comments"] {
                    for page in 1..=5 {
                        let list = read(
                            gh,
                            store,
                            repo,
                            &format!("pulls/{n}/{suffix}?per_page=100&page={page}"),
                        )
                        .await?;
                        let rows = list.as_array().ok_or(CONTEXT)?;
                        for r in rows {
                            if let Some(body) = r["body"].as_str().filter(|s| {
                                !s.trim().is_empty()
                                    && r["state"] != "DISMISSED"
                                    && r["state"] != "PENDING"
                            }) {
                                comments.push(json!({"path":r["path"],"line":r["line"],"body":body.chars().take(2000).collect::<String>()}));
                            }
                        }
                        if rows.len() < 100 {
                            break;
                        }
                    }
                }
                if comments.is_empty() {
                    return Err("No review comments found. Ask for a review first.");
                }
                self.context["feedback"] =
                    json!(comments.into_iter().rev().take(30).collect::<Vec<_>>());
            }
            Chore::Lint => {
                let checks = read(
                    gh,
                    store,
                    repo,
                    &format!("commits/{}/check-runs?per_page=100", self.target.head),
                )
                .await?;
                self.context["failed_checks"]=json!(checks["check_runs"].as_array().ok_or(CONTEXT)?.iter()
                    .filter(|v| v["conclusion"]=="failure").take(12).map(|v| json!({"name":v["name"],"summary":v["output"]["summary"].as_str().unwrap_or_default().chars().take(2000).collect::<String>()})).collect::<Vec<_>>());
            }
            _ => (),
        }
        Ok(())
    }

    // Compare both complete trees, including base-only changes made since the PR forked.
    // A merge-base diff alone would silently test a different tree on a behind branch.
    pub(super) async fn overlay(
        &mut self,
        gh: &GitHub,
        store: &Store,
        repo: &str,
        tree: &str,
    ) -> JobResult<Value> {
        let commit = read(gh, store, repo, &format!("commits/{}", self.target.head)).await?;
        if commit["sha"] != self.target.head {
            return Err(MOVED);
        }
        let pr_tree = oid(&commit["commit"]["tree"]["sha"]).ok_or(TREE)?;
        let before = listing(gh, store, repo, tree).await?;
        let after = listing(gh, store, repo, pr_tree).await?;
        self.files = after.keys().cloned().collect();
        let mut files = serde_json::Map::new();
        let mut size = 0;
        for path in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
            let a = before.get(path);
            let b = after.get(path);
            if a == b {
                continue;
            }
            if files.len() >= 64 || a.into_iter().chain(b).any(|v| v.0 != "100644") {
                return Err(TREE);
            }
            let value = if let Some((_, sha, len)) = b {
                if *len > 65536 || *len + size > 1_048_576 {
                    return Err(TREE);
                }
                size += len;
                let blob = read(gh, store, repo, &format!("git/blobs/{sha}")).await?;
                if blob["encoding"] != "base64" || blob["sha"] != *sha {
                    return Err(TREE);
                }
                let raw = STANDARD
                    .decode(
                        blob["content"]
                            .as_str()
                            .ok_or(TREE)?
                            .replace(['\n', '\r'], ""),
                    )
                    .map_err(|_| TREE)?;
                let hash = Sha1::new()
                    .chain_update(format!("blob {}\0", raw.len()))
                    .chain_update(&raw)
                    .finalize();
                if raw.len() != *len || raw.contains(&0) || format!("{hash:x}") != *sha {
                    return Err(TREE);
                }
                Value::String(String::from_utf8(raw).map_err(|_| TREE)?)
            } else {
                Value::Null
            };
            files.insert(path.clone(), value);
        }
        self.context["changed_paths"] = json!(files.keys().collect::<Vec<_>>());
        self.feedback(gh, store, repo).await?;
        Ok(json!({"head":self.target.head,"files":files}))
    }

    async fn update(
        &self,
        job: &Job,
        gh: &GitHub,
        repo: &str,
        files: Option<BTreeMap<String, String>>,
    ) -> JobResult<String> {
        let rebase = self.target.task == Chore::Rebase;
        if job.signing.is_some() {
            let entries = files.ok_or(PATCH)?.into_iter()
                .map(|(path, content)| json!({"path":path,"content":content}))
                .collect::<Vec<_>>();
            let title = format!("{} {}", job.key, self.target.task.label());
            let sha = job.push_signed(gh, &self.target.head, &self.target.branch, &title, &entries).await?;
            self.current(gh, &job.store, repo, &sha).await.map_err(|_| WRITE)?;
            return Ok(format!("{}/{repo}/pull/{}", gh.host.web_url, self.target.number));
        }
        let (query, input) = if rebase {
            (
                "mutation Rebase($input:UpdatePullRequestBranchInput!){updatePullRequestBranch(input:$input){pullRequest{id headRefOid}}}",
                json!({"pullRequestId":self.node,"expectedHeadOid":self.target.head,"updateMethod":"REBASE"}),
            )
        } else {
            let additions = files
                .ok_or(PATCH)?
                .into_iter()
                .map(|(path, body)| json!({"path":path,"contents":STANDARD.encode(body)}))
                .collect::<Vec<_>>();
            (
                "mutation Commit($input:CreateCommitOnBranchInput!){createCommitOnBranch(input:$input){commit{oid}}}",
                json!({"branch":{"repositoryNameWithOwner":repo,"branchName":self.target.branch},"expectedHeadOid":self.target.head,
                    "message":{"headline":format!("{} {}",job.key,self.target.task.label())},"fileChanges":{"additions":additions}}),
            )
        };
        job.check()?;
        let (r, _) = pr_detail::call_as(
            &job.store,
            None,
            &gh.token,
            reqwest::Method::POST,
            &pr_detail::graphql_url(&gh.host.api_url),
            Some(json!({"query":query,"variables":{"input":input}})),
        )
        .await
        .map_err(|_| WRITE)?;
        if !r["errors"].is_null() {
            return Err(WRITE);
        }
        let result = if rebase {
            let p = &r["data"]["updatePullRequestBranch"]["pullRequest"];
            if p["id"] != self.node {
                return Err(WRITE);
            }
            &p["headRefOid"]
        } else {
            &r["data"]["createCommitOnBranch"]["commit"]["oid"]
        };
        let sha = oid(result).ok_or(WRITE)?;
        if sha == self.target.head && !rebase {
            return Err(WRITE);
        }
        self.current(gh, &job.store, repo, sha)
            .await
            .map_err(|_| WRITE)?;
        if rebase {
            let compare = read(
                gh,
                &job.store,
                repo,
                &format!("compare/{}...{sha}", self.base_sha),
            )
            .await
            .map_err(|_| WRITE)?;
            if compare["behind_by"] != 0 {
                return Err(WRITE);
            }
        }
        Ok(format!(
            "{}/{repo}/pull/{}",
            gh.host.web_url, self.target.number
        ))
    }
}

async fn listing(
    gh: &GitHub,
    store: &Store,
    repo: &str,
    tree: &str,
) -> JobResult<BTreeMap<String, (String, String, usize)>> {
    let data = read(gh, store, repo, &format!("git/trees/{tree}?recursive=1")).await?;
    if data["truncated"] != false || data["sha"] != tree {
        return Err(TREE);
    }
    let mut out = BTreeMap::new();
    for row in data["tree"].as_array().ok_or(TREE)? {
        if row["type"] == "tree" {
            continue;
        }
        let path = row["path"].as_str().ok_or(TREE)?;
        let entry = (
            row["mode"].as_str().ok_or(TREE)?.to_owned(),
            oid(&row["sha"]).ok_or(TREE)?.to_owned(),
            row["size"].as_u64().unwrap_or(u64::MAX) as usize,
        );
        if out.insert(path.into(), entry).is_some() {
            return Err(TREE);
        }
    }
    Ok(out)
}

impl Job {
    pub(super) async fn update_pull(
        &self,
        gh: &GitHub,
        files: Option<BTreeMap<String, String>>,
    ) -> JobResult<String> {
        let pull = self.pull.as_ref().ok_or(STALE)?;
        let repo = self.repository.split_once('/').ok_or(STALE)?.1;
        let (access, current, remote) = authorize(
            &self.store,
            &self.user,
            &self.access.issue_id,
            &self.repository,
        )
        .await
        .map_err(|_| STALE)?;
        if access != self.access
            || current.identity != gh.identity
            || current.host.id != gh.host.id
            || remote["default_branch"] != self.branch
            || remote["archived"] == true
            || remote["disabled"] == true
        {
            return Err(STALE);
        }
        pull.current(&current, &self.store, repo, &pull.target.head)
            .await?;
        pull.update(self, &current, repo, files).await
    }
}
