//! GitHub Issues source (IMP-16), through the installed GitHub App: the repositories an
//! installation covers (`github_installations`, kept by the webhook connector) are offered, and
//! the import authenticates as that installation (`TANGENT_GITHUB_APP_ID` and
//! `TANGENT_GITHUB_APP_PRIVATE_KEY` or `..._FILE`). A personal `token` works too.
//! Issues (pull requests skipped), labels with colours, comments, sub-issues and the repository's
//! projects come over; every contributor who maps to a member joins the team.

use super::http::{Http, base, text};
use super::model::{self, Bundle, Comment, Issue, Person, Project};
use base64::Engine;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value as Json, json};

const API: &str = "https://api.github.com";

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The App's credentials from the environment, if configured.
pub fn app_credentials() -> Option<(String, String)> {
    let id = std::env::var("TANGENT_GITHUB_APP_ID").ok().filter(|s| !s.trim().is_empty())?;
    let pem = std::env::var("TANGENT_GITHUB_APP_PRIVATE_KEY").ok().filter(|s| !s.trim().is_empty()).or_else(|| {
        let path = std::env::var("TANGENT_GITHUB_APP_PRIVATE_KEY_FILE").ok()?;
        std::fs::read_to_string(path).ok()
    })?;
    Some((id.trim().to_string(), pem))
}

/// A GitHub App JWT (RS256, valid ten minutes) signed with the App's private key (PKCS#1 or
/// PKCS#8 PEM).
pub fn app_jwt(app_id: &str, pem: &str, now_s: i64) -> Result<String, String> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| "the GitHub App private key is not a PEM file".to_string())?;
    let key = ring::signature::RsaKeyPair::from_der(&der)
        .or_else(|_| ring::signature::RsaKeyPair::from_pkcs8(&der))
        .map_err(|_| "the GitHub App private key is not an RSA key".to_string())?;
    let header = b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = b64url(json!({ "iat": now_s - 60, "exp": now_s + 540, "iss": app_id }).to_string().as_bytes());
    let message = format!("{header}.{claims}");
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), message.as_bytes(), &mut sig).map_err(|_| "could not sign the GitHub App token".to_string())?;
    Ok(format!("{message}.{}", b64url(&sig)))
}

/// The installation that covers `repo` (`owner/name`).
fn installation_for(store: &crate::Store, repo: &str) -> Option<i64> {
    store
        .with_conn(|c| {
            c.query_row(
                "SELECT installation_id FROM github_installations WHERE suspended_at IS NULL AND EXISTS (
                   SELECT 1 FROM json_each(github_installations.repositories) WHERE lower(json_extract(value, '$.full_name')) = lower(?1) OR lower(value) = lower(?1))",
                [repo],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten()
}

pub async fn fetch(store: &crate::Store, input: &Map<String, Json>, actor: &str) -> Result<Bundle, String> {
    let api = base(input, &std::env::var("TANGENT_GITHUB_API_URL").unwrap_or_else(|_| API.into()));
    let repos: Vec<String> = input
        .get("repos")
        .and_then(Json::as_array)
        .map(|r| r.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| s.contains('/')).collect())
        .unwrap_or_default();
    if repos.is_empty() {
        return Err("pick one or more repositories (owner/name)".into());
    }
    let token = match text(input, "token") {
        Some(t) => t.to_string(),
        None => {
            let Some((app_id, pem)) = app_credentials() else {
                return Err("the GitHub App is not configured on this server: set TANGENT_GITHUB_APP_ID and TANGENT_GITHUB_APP_PRIVATE_KEY, or enter a personal access token".into());
            };
            let Some(installation) = input.get("installation_id").and_then(Json::as_i64).or_else(|| installation_for(store, &repos[0])) else {
                return Err(format!("the GitHub App is not installed on {}: install it on that organisation first", repos[0]));
            };
            let jwt = app_jwt(&app_id, &pem, store.now_ms() / 1000)?;
            let app = Http::new(store, vec![("authorization".into(), format!("Bearer {jwt}")), ("x-github-api-version".into(), "2022-11-28".into())]);
            let t = app.post(&format!("{api}/app/installations/{installation}/access_tokens"), &json!({})).await?;
            t["token"].as_str().ok_or("GitHub did not issue an installation token")?.to_string()
        }
    };
    let http = Http::new(store, vec![("authorization".into(), format!("Bearer {token}")), ("x-github-api-version".into(), "2022-11-28".into())]);
    let mut sorted = repos.clone();
    sorted.sort();
    let mut b = Bundle { source: "github".into(), scope: format!("github:{}", sorted.join(",").to_lowercase()), ..Default::default() };
    let first_name = repos[0].split('/').nth(1).unwrap_or("Repo").to_string();
    b.team_name = Some(first_name.clone());
    b.team_key = Some(first_name.chars().filter(|c| c.is_ascii_alphanumeric()).take(3).collect::<String>().to_uppercase()).filter(|k| !k.is_empty());
    let several = repos.len() > 1;
    let person = |b: &mut Bundle, u: &Json| -> Option<String> {
        let login = u["login"].as_str()?.to_string();
        b.add_person(Person { role: None, inactive: false, id: login.clone(), name: u["name"].as_str().unwrap_or(&login).to_string(), email: u["email"].as_str().map(str::to_string), handle: Some(login.clone()) });
        Some(login)
    };
    for repo in &repos {
        let id_of = |n: i64| if several { format!("{repo}#{n}") } else { n.to_string() };
        let mut page = 1;
        let mut by_number: std::collections::HashMap<i64, usize> = Default::default();
        loop {
            let list = http.get(&format!("{api}/repos/{repo}/issues?state=all&per_page=100&page={page}")).await?;
            let items = list.as_array().cloned().unwrap_or_default();
            for it in &items {
                if it.get("pull_request").is_some_and(|p| !p.is_null()) {
                    continue;
                }
                let n = it["number"].as_i64().unwrap_or_default();
                let closed = it["state"].as_str() == Some("closed");
                let state_type = match (closed, it["state_reason"].as_str()) {
                    (true, Some("not_planned")) | (true, Some("duplicate")) => "canceled",
                    (true, _) => "completed",
                    (false, _) => "unstarted",
                };
                let mut labels = vec![];
                for l in it["labels"].as_array().into_iter().flatten() {
                    if let Some(name) = l["name"].as_str() {
                        labels.push(name.to_string());
                        if let Some(c) = l["color"].as_str() {
                            b.label_colors.insert(name.to_string(), format!("#{c}"));
                        }
                    }
                }
                let assignee = it["assignees"].as_array().and_then(|a| a.first()).cloned().or_else(|| Some(it["assignee"].clone()).filter(|a| !a.is_null()));
                let assignee = assignee.and_then(|a| person(&mut b, &a));
                let creator = person(&mut b, &it["user"]);
                by_number.insert(n, b.issues.len());
                b.issues.push(Issue {
                    id: id_of(n),
                    key: Some(format!("{repo}#{n}")),
                    number: (!several).then_some(n),
                    title: it["title"].as_str().unwrap_or_default().to_string(),
                    description: it["body"].as_str().unwrap_or_default().to_string(),
                    state: Some(if closed { "Done".into() } else { "Todo".into() }),
                    state_type: state_type.into(),
                    labels,
                    assignee,
                    creator,
                    created_at: it["created_at"].as_str().and_then(model::ts),
                    updated_at: it["updated_at"].as_str().and_then(model::ts),
                    url: it["html_url"].as_str().map(str::to_string),
                    ..Default::default()
                });
                if it["sub_issues_summary"]["total"].as_i64().unwrap_or(0) > 0 {
                    for child in http.get(&format!("{api}/repos/{repo}/issues/{n}/sub_issues?per_page=100")).await?.as_array().into_iter().flatten() {
                        if let Some(c) = child["number"].as_i64() {
                            // Children are fixed up once every issue of the repo is in.
                            b.relations.push(model::Relation { from: id_of(n), to: id_of(c), kind: "parent".into() });
                        }
                    }
                }
            }
            if items.len() < 100 {
                break;
            }
            page += 1;
        }
        let mut page = 1;
        loop {
            let list = http.get(&format!("{api}/repos/{repo}/issues/comments?per_page=100&page={page}")).await?;
            let items = list.as_array().cloned().unwrap_or_default();
            for c in &items {
                let Some(n) = c["issue_url"].as_str().and_then(|u| u.rsplit('/').next()).and_then(|n| n.parse::<i64>().ok()) else { continue };
                let Some(&idx) = by_number.get(&n) else { continue };
                let author = person(&mut b, &c["user"]);
                b.issues[idx].comments.push(Comment {
                    id: c["id"].as_i64().map(|i| i.to_string()).unwrap_or_default(),
                    author,
                    body: c["body"].as_str().unwrap_or_default().to_string(),
                    created_at: c["created_at"].as_str().and_then(model::ts),
                    parent: None,
                });
            }
            if items.len() < 100 {
                break;
            }
            page += 1;
        }
        // The repository's projects (Projects v2) and which of its issues each holds.
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        let graphql = if api == API { format!("{API}/graphql") } else if api.ends_with("/api/v3") { format!("{}/api/graphql", api.trim_end_matches("/api/v3")) } else { format!("{api}/graphql") };
        let q = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){projectsV2(first:20){nodes{id title shortDescription closed items(first:100){nodes{content{... on Issue{number}}}}}}}}";
        match http.post(&graphql, &json!({ "query": q, "variables": { "owner": owner, "name": name } })).await {
            Ok(res) => {
                for p in res["data"]["repository"]["projectsV2"]["nodes"].as_array().into_iter().flatten() {
                    let pid = p["id"].as_str().unwrap_or_default().to_string();
                    if !b.projects.iter().any(|x| x.id == pid) {
                        b.projects.push(Project {
                            id: pid.clone(),
                            name: p["title"].as_str().unwrap_or("Project").to_string(),
                            description: p["shortDescription"].as_str().unwrap_or_default().to_string(),
                            status: Some(if p["closed"].as_bool() == Some(true) { "completed".into() } else { "started".into() }),
                            ..Default::default()
                        });
                    }
                    for item in p["items"]["nodes"].as_array().into_iter().flatten() {
                        if let Some(&idx) = item["content"]["number"].as_i64().and_then(|n| by_number.get(&n)) {
                            b.issues[idx].project = Some(pid.clone());
                        }
                    }
                }
            }
            Err(e) => b.warnings.push(format!("Projects of {repo} could not be read ({e}).")),
        }
    }
    // Sub-issues: the parent relation becomes `parent` on the child.
    let parents: Vec<(String, String)> = b.relations.iter().filter(|r| r.kind == "parent").map(|r| (r.to.clone(), r.from.clone())).collect();
    b.relations.retain(|r| r.kind != "parent");
    for (child, parent) in parents {
        if let Some(i) = b.issues.iter_mut().find(|i| i.id == child) {
            i.parent = Some(parent);
        }
    }
    let _ = actor;
    Ok(b)
}
