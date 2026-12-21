//! Publish an SSH-signed commit through Git's native transport. A fresh bare
//! repository has no checkout, project hooks, inherited Git config or helpers.
//! Only the server handles the signature and network credentials.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

pub(super) const KEY_CHANGED: &str =
    "Your signing key changed. Start a new coding session to use the current key.";
const GIT: &str =
    "Couldn’t prepare a signed commit. Check Git on the Tangent server and repository access.";
const PUSH: &str =
    "Git didn’t confirm the signed branch update. Check the branch and its rules before retrying.";
const IDENTITY: &str = "Reconnect GitHub to confirm the account for commit signing.";

pub(super) fn policy(
    required: bool,
    writing: bool,
    automated: bool,
    rebase: bool,
    key: Option<String>,
) -> JobResult<Option<String>> {
    if !writing {
        return Ok(None);
    }
    if required && automated {
        return Err("A scheduled or triggered run cannot sign with a personal key.");
    }
    if required && rebase {
        return Err(
            "This workspace requires personal signatures. Rebase and sign the branch locally.",
        );
    }
    if automated || rebase {
        return Ok(None);
    }
    if required && key.is_none() {
        return Err(
            "This workspace requires signed commits. Generate a signing key in Settings → Code & reviews before starting.",
        );
    }
    Ok(key)
}

fn identity(id: &str, login: &str, domain: &str) -> JobResult<String> {
    if id.is_empty()
        || !id.bytes().all(|c| c.is_ascii_digit())
        || login.is_empty()
        || !login
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(IDENTITY);
    }
    Ok(format!("{login} <{id}+{login}@users.noreply.{domain}>"))
}

fn encode(headers: &str, message: &str, signature: &str) -> String {
    let sig = signature.trim_end().replace('\n', "\n ");
    format!("{headers}\ngpgsig {sig}\n\n{message}\n")
}

struct Bare(PathBuf);
impl Drop for Bare {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Bare {
    fn create() -> JobResult<Self> {
        let dir = std::env::temp_dir().join(format!("tangent-sign-{}", uuid::Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir).map_err(|_| GIT)?;
        Ok(Self(dir))
    }

    async fn git(&self, args: &[&str], stdin: &[u8], remote: Option<&Remote>) -> JobResult<String> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.0)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or(GIT)?)
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "http.followRedirects=false",
                "-c",
                "credential.helper=",
            ]);
        if let Some(remote) = remote {
            cmd.env("GIT_ALLOW_PROTOCOL", remote.protocol)
                .env("GIT_CONFIG_COUNT", "2")
                .env("GIT_CONFIG_KEY_0", "http.extraHeader")
                .env("GIT_CONFIG_VALUE_0", &remote.auth)
                .env("GIT_CONFIG_KEY_1", "http.curloptResolve")
                .env("GIT_CONFIG_VALUE_1", &remote.resolve);
        } else {
            cmd.env("GIT_ALLOW_PROTOCOL", "");
        }
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        tokio::time::timeout(Duration::from_secs(90), async {
            let mut child = cmd.spawn().map_err(|_| GIT)?;
            if !stdin.is_empty() {
                child
                    .stdin
                    .take()
                    .ok_or(GIT)?
                    .write_all(stdin)
                    .await
                    .map_err(|_| GIT)?;
            }
            let out = child.wait_with_output().await.map_err(|_| GIT)?;
            if !out.status.success() {
                return Err(GIT);
            }
            Ok(String::from_utf8(out.stdout)
                .map_err(|_| GIT)?
                .trim()
                .to_owned())
        })
        .await
        .map_err(|_| GIT)?
    }

    async fn tree(&self, parent: &str, entries: &[Value]) -> JobResult<String> {
        self.git(&["read-tree", parent], &[], None).await?;
        let mut records = Vec::new();
        for entry in entries {
            let path = entry["path"].as_str().ok_or(PATCH)?;
            let line = if let Some(body) = entry["content"].as_str() {
                let blob = self
                    .git(&["hash-object", "-w", "--stdin"], body.as_bytes(), None)
                    .await?;
                format!("100644 {blob}\t{path}\0")
            } else if entry.get("sha") == Some(&Value::Null) {
                format!("0 {}\t{path}\0", "0".repeat(40))
            } else {
                return Err(PATCH);
            };
            records.extend(line.as_bytes());
        }
        self.git(&["update-index", "-z", "--index-info"], &records, None)
            .await?;
        self.git(&["write-tree", "--missing-ok"], &[], None).await
    }
}

struct Remote {
    url: String,
    protocol: &'static str,
    auth: String,
    resolve: String,
}

impl Remote {
    async fn new(store: &Store, gh: &GitHub, repo: &str) -> JobResult<Self> {
        // Always bind the Git and REST destinations to the same installation.
        // A local test host must never result in a real github.com push.
        let (base, protocol) = if gh.host.api_url == format!("https://api.{}", gh.host.domain)
            && gh.host.web_url == format!("https://{}", gh.host.domain)
        {
            (&gh.host.web_url, "https")
        } else if store.allow_private_outbound()
            && gh
                .host
                .api_url
                .strip_prefix("http://127.0.0.1:")
                .is_some_and(|p| p.parse::<u16>().is_ok())
        {
            (&gh.host.api_url, "http")
        } else {
            return Err(GIT);
        };
        let url = format!("{base}/{repo}.git");
        let (host, address) = crate::outbound::guard(store, &url).await.map_err(|_| GIT)?;
        let ip = match address.ip() {
            std::net::IpAddr::V4(addr) => addr.to_string(),
            std::net::IpAddr::V6(addr) => format!("[{addr}]"),
        };
        let token = STANDARD.encode(format!("x-access-token:{}", gh.token));
        Ok(Self {
            url,
            protocol,
            auth: format!("Authorization: Basic {token}"),
            resolve: format!("{host}:{}:{ip}", address.port()),
        })
    }
}

impl Job {
    pub(super) async fn push_signed(
        &self,
        gh: &GitHub,
        head: &str,
        branch: &str,
        title: &str,
        entries: &[Value],
    ) -> JobResult<String> {
        self.check()?;
        let key = self.signing.as_deref().ok_or(KEY_CHANGED)?;
        let repo = self.repository.split_once('/').ok_or(READ)?.1;
        let target = format!("refs/heads/{branch}");
        let remote = Remote::new(&self.store, gh, repo).await?;
        let git = Bare::create()?;
        git.git(&["init", "--quiet", "--bare", "--template="], &[], None)
            .await?;
        git.git(&["check-ref-format", &target], &[], None).await?;
        // A partial fetch avoids copying all file contents. During pack
        // creation Git can still request the prior blob for a changed file.
        git.git(&["remote", "add", "origin", &remote.url], &[], None)
            .await?;
        git.git(
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--depth=1",
                "--filter=blob:none",
                "origin",
                head,
            ],
            &[],
            Some(&remote),
        )
        .await?;
        let tree = git.tree(head, entries).await?;
        let account = gh.get(&self.store, "/user").await.map_err(|_| IDENTITY)?;
        let login = account["login"].as_str().ok_or(IDENTITY)?;
        if account["id"].as_u64().map(|v| v.to_string()).as_ref() != Some(&gh.identity.0)
            || !login.eq_ignore_ascii_case(&gh.identity.1)
        {
            return Err(IDENTITY);
        }
        let person = identity(&gh.identity.0, login, &gh.host.domain)?;
        let when = self.store.now_ms() / 1000;
        let who = format!("{person} {when} +0000");
        let headers = format!("tree {tree}\nparent {head}\nauthor {who}\ncommitter {who}");
        let payload = format!("{headers}\n\n{title}\n");
        self.check()?;
        let signature =
            agent_review::sign_hosted(&self.store, &self.session, &self.user, key, &payload)
                .ok_or(KEY_CHANGED)?;
        let object = encode(&headers, title, &signature);
        let sha = git
            .git(
                &["hash-object", "-t", "commit", "-w", "--stdin"],
                object.as_bytes(),
                None,
            )
            .await?;
        if sha.len() != 40 || !sha.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(GIT);
        }
        let (access, live, repo_info) = authorize(
            &self.store,
            &self.user,
            &self.access.issue_id,
            &self.repository,
        )
        .await
        .map_err(|_| STALE)?;
        if access != self.access
            || live.identity != gh.identity
            || live.host.id != gh.host.id
            || repo_info["default_branch"] != self.branch
        {
            return Err(STALE);
        }
        let expected = if let Some(p) = &self.pull {
            p.current(gh, &self.store, repo, head).await?;
            head
        } else {
            if self.head(gh).await?.0 != head {
                return Err(STALE);
            }
            ""
        };
        let lease = format!("--force-with-lease={target}:{expected}");
        let change = format!("{sha}:{target}");
        self.check()?;
        // Existing branches can only advance by one direct child of the exact
        // reviewed revision. A new draft branch must not exist at all.
        git.git(
            &["push", "--quiet", "--porcelain", &lease, "origin", &change],
            &[],
            Some(&remote),
        )
        .await
        .map_err(|_| PUSH)?;
        self.progress(
            "thought",
            &format!("Pushed SSH-signed commit {}.", &sha[..8]),
            None,
        )?;
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_changes_can_sign() {
        let key = Some("fingerprint".to_owned());
        assert!(policy(true, true, false, false, None).is_err());
        assert!(policy(true, true, true, false, key.clone()).is_err());
        assert!(policy(true, true, false, true, key.clone()).is_err());
        assert_eq!(policy(true, false, false, false, None), Ok(None));
        assert_eq!(policy(false, true, true, false, key.clone()), Ok(None));
        assert_eq!(policy(true, true, false, false, key.clone()), Ok(key));
    }

    #[test]
    fn identity_and_armored_commit_are_unambiguous() {
        let who = identity("42", "ada", "github.com").unwrap();
        assert_eq!(who, "ada <42+ada@users.noreply.github.com>");
        assert!(identity("42", "ada\ncommitter", "github.com").is_err());
        let head = format!(
            "tree {}\nauthor {who} 1 +0000\ncommitter {who} 1 +0000",
            "a".repeat(40)
        );
        let commit =
            agent_review::parse_commit(&encode(&head, "Task", "BEGIN\nsig\nEND\n")).unwrap();
        assert_eq!(commit.payload, format!("{head}\n\nTask\n"));
        assert_eq!(commit.signature.as_deref(), Some("BEGIN\nsig\nEND\n"));
    }
}
