//! A checkout is chosen by the operator. For a connected repository, GitHub
//! verifies the person creating it and each non-admin using its settings.
use super::*;
use futures_util::{StreamExt, stream};

#[derive(PartialEq)]
struct Scope {
    admin: bool,
    account: Option<(String, String)>,
    revision: u64,
    // None is an operator-only checkout without a GitHub installation.
    eligible: BTreeMap<String, Option<u64>>,
}

fn scope(c: &Connection, user: &str) -> Result<Scope, Response> {
    let role = auth::role_of(c, user).map_err(internal)?;
    let admin = role.as_deref().is_some_and(access::is_admin_role);
    if !admin && (role.as_deref() != Some("member") || !crate::agent::enabled(c)) {
        return Err(deny(
            "Coding environments require an active workspace membership.",
        ));
    }
    let policy = policy(c)?;
    let account = identity(c, user)?;
    let installed = github_app::code_repositories(c).map_err(internal)?;
    let mut eligible = BTreeMap::new();
    for repo in super::super::environments::repositories().into_keys() {
        if !github_app::valid_repo(&repo) {
            if admin {
                eligible.insert(repo, None);
            }
            continue;
        }
        let full = format!("github.com/{repo}").to_ascii_lowercase();
        let Some((org, _)) = full.rsplit_once('/') else {
            continue;
        };
        if let Some(grant) = policy.organizations.get(org) {
            if installed.contains(&(full.clone(), grant.installation))
                && (admin || grant.teams.is_empty() || grant.teams.iter().any(|team| {
                    c.query_row("SELECT EXISTS(SELECT 1 FROM teams t JOIN team_members m ON t.id=m.team_id
                        WHERE t.id=? AND t.deleted_at IS NULL AND t.retired_at IS NULL AND m.user_id=?)",
                        [team,user], |r|r.get::<_,bool>(0)).unwrap_or(false)
                }))
            {
                eligible.insert(repo, Some(grant.organization_id));
            }
        } else if admin {
            let owner = repo.split('/').next().unwrap_or_default();
            let connected = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM github_installations WHERE host='github.com' AND account_login=? COLLATE NOCASE)",
                [owner], |r|r.get::<_,bool>(0)).map_err(internal)?;
            if !connected && !installed.iter().any(|(name, _)| name == &full) {
                eligible.insert(repo, None);
            }
        }
    }
    if !admin && eligible.is_empty() {
        return Err(deny(
            "Ask an admin to enable coding for your team and repository.",
        ));
    }
    Ok(Scope {
        admin,
        account,
        revision: policy.revision,
        eligible,
    })
}

pub(in crate::ai) struct Management {
    pub user: String,
    scope: Scope,
    writable: BTreeSet<String>,
}

impl Management {
    pub async fn load(
        store: &Store,
        headers: &HeaderMap,
        creating: Option<&str>,
    ) -> Result<Self, Response> {
        let user = auth::signed_in(store, headers)?;
        let local = store.with_conn(|c| scope(c, &user))?;
        let mut writable = BTreeSet::new();
        // Administrators can recover existing settings after loss of GitHub access.
        // Creating a connected environment still requires their own push permission.
        let checks: Vec<_> = local
            .eligible
            .iter()
            .filter_map(|(repo, org)| {
                if local.admin && creating != Some(repo.as_str()) {
                    return None;
                }
                org.map(|id| (repo.clone(), id))
            })
            .collect();
        if !checks.is_empty() {
            let gh = GitHub::linked(store, &user, "github.com").await?;
            if local.account.as_ref() != Some(&gh.identity) {
                return Err(changed());
            }
            let verified = stream::iter(checks.into_iter().map(|(repo, org)| {
                let gh = &gh;
                async move {
                    let remote = gh.get(store, &format!("/repos/{repo}")).await.ok()?;
                    writer(&remote, &repo, org).then_some(repo)
                }
            }))
            .buffer_unordered(4)
            .collect::<Vec<_>>()
            .await;
            writable.extend(verified.into_iter().flatten());
        }
        if let Some(repo) = creating {
            if local.admin && !super::super::environments::repositories().contains_key(repo) {
                return Err(invalid(
                    "Choose a repository enabled by the server operator.",
                ));
            }
            match local.eligible.get(repo) {
                Some(None) if local.admin => (),
                Some(Some(_)) if writable.contains(repo) => (),
                _ => {
                    return Err(deny(
                        "Enable coding access and connect a GitHub account with write access to this repository.",
                    ));
                }
            }
        }
        let rights = Self {
            user,
            scope: local,
            writable,
        };
        store.with_conn(|c| rights.recheck(c))?;
        Ok(rights)
    }

    pub fn recheck(&self, c: &Connection) -> Result<(), Response> {
        if scope(c, &self.user)? != self.scope {
            return Err(changed());
        }
        Ok(())
    }

    pub fn admin(&self) -> bool {
        self.scope.admin
    }
    pub fn repository(&self, repo: &str) -> bool {
        self.admin() || self.writable.contains(repo)
    }
    pub fn manages(&self, repo: &str, owners: &BTreeSet<String>) -> bool {
        self.admin() || (self.writable.contains(repo) && owners.contains(&self.user))
    }
}
