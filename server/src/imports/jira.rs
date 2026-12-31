//! Jira API source (IMP-13): one Jira project becomes a team. Needs the site, an Atlassian
//! account email and API token, the project key and an optional JQL filter (it narrows only this
//! import). Epics become projects, labels / components / issue types become labels, comments,
//! estimates (story points, else original estimate in hours), due and created dates, parents and
//! attachments (copied into Tangent) come over. Uses the enhanced search
//! (`/rest/api/2/search/jql`, wiki-markup text) with `nextPageToken` paging.

use super::http::{Http, base, query, text};
use super::model::{self, Bundle, Comment, FileRef, Issue, Person, Project};
use base64::Engine;
use serde_json::{Map, Value as Json};

pub async fn fetch(http_store: &crate::Store, input: &Map<String, Json>, actor: &str) -> Result<Bundle, String> {
    let site = base(input, text(input, "site").unwrap_or(""));
    if site.is_empty() {
        return Err("enter your Jira site, such as https://acme.atlassian.net".into());
    }
    let site = if site.starts_with("http") { site } else { format!("https://{site}") };
    let (Some(email), Some(token)) = (text(input, "email"), text(input, "token")) else {
        return Err("enter the email of your Atlassian account and an API token".into());
    };
    let Some(project) = text(input, "project").map(str::to_uppercase) else { return Err("enter the Jira project key, such as ENG".into()) };
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("{email}:{token}"));
    let http = Http::new(http_store, vec![("authorization".into(), format!("Basic {auth}"))]);
    let jql = match text(input, "jql") {
        Some(extra) => format!("project = \"{project}\" AND ({extra}) ORDER BY key ASC"),
        None => format!("project = \"{project}\" ORDER BY key ASC"),
    };
    let mut raw: Vec<Json> = vec![];
    let mut names = Map::new();
    let mut next: Option<String> = None;
    loop {
        let mut url = format!("{site}/rest/api/2/search/jql?jql={}&fields=*all&expand=names&maxResults=100", query(&jql));
        if let Some(t) = &next {
            url.push_str(&format!("&nextPageToken={}", query(t)));
        }
        let page = http.get(&url).await?;
        if let Some(n) = page["names"].as_object() {
            names.extend(n.clone());
        }
        raw.extend(page["issues"].as_array().cloned().unwrap_or_default());
        next = page["nextPageToken"].as_str().map(str::to_string);
        if next.is_none() || page["isLast"].as_bool() == Some(true) || raw.len() > 50_000 {
            break;
        }
    }
    // The story points field is a custom field; find it by its display name.
    let points_field = names
        .iter()
        .find(|(_, v)| v.as_str().is_some_and(|n| n.eq_ignore_ascii_case("story points") || n.eq_ignore_ascii_case("story point estimate")))
        .map(|(k, _)| k.clone());
    let epic_link_field = names.iter().find(|(_, v)| v.as_str().is_some_and(|n| n.eq_ignore_ascii_case("epic link"))).map(|(k, _)| k.clone());

    let mut b = Bundle { source: "jira".into(), scope: format!("jira:{site}/{project}"), team_key: Some(project.clone()), ..Default::default() };
    let epics: std::collections::HashMap<String, String> = raw
        .iter()
        .filter(|i| i["fields"]["issuetype"]["name"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("epic")))
        .map(|i| (i["key"].as_str().unwrap_or_default().to_string(), i["id"].as_str().unwrap_or_default().to_string()))
        .collect();
    for i in &raw {
        let f = &i["fields"];
        let id = i["id"].as_str().unwrap_or_default().to_string();
        let key = i["key"].as_str().unwrap_or_default().to_string();
        if b.team_name.is_none() {
            b.team_name = f["project"]["name"].as_str().map(str::to_string);
        }
        if epics.values().any(|e| *e == id) {
            b.projects.push(Project {
                id,
                name: f["summary"].as_str().unwrap_or(&key).to_string(),
                description: wiki_to_markdown(f["description"].as_str().unwrap_or("")),
                status: Some(match category(f) {
                    "completed" | "canceled" => "completed".into(),
                    "started" => "started".into(),
                    _ => "planned".into(),
                }),
                target_date: f["duedate"].as_str().and_then(model::day),
                ..Default::default()
            });
            continue;
        }
        let person = |b: &mut Bundle, v: &Json| -> Option<String> {
            let pid = v["accountId"].as_str().or(v["name"].as_str())?.to_string();
            b.add_person(Person { role: None, inactive: false, id: pid.clone(), name: v["displayName"].as_str().unwrap_or(&pid).to_string(), email: v["emailAddress"].as_str().map(str::to_string), handle: None });
            Some(pid)
        };
        let assignee = person(&mut b, &f["assignee"]);
        let creator = person(&mut b, &f["reporter"]).or_else(|| person(&mut b, &f["creator"]));
        let mut labels: Vec<String> = f["labels"].as_array().map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        labels.extend(f["components"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(str::to_string)));
        if let Some(t) = f["issuetype"]["name"].as_str() {
            labels.push(t.to_string());
        }
        let estimate = points_field
            .as_ref()
            .and_then(|k| f[k].as_f64())
            .or_else(|| f["timeoriginalestimate"].as_f64().map(|s| (s / 3600.0).round()));
        let mut comments = vec![];
        for c in f["comment"]["comments"].as_array().into_iter().flatten() {
            let author = person(&mut b, &c["author"]);
            comments.push(Comment {
                id: c["id"].as_str().unwrap_or_default().to_string(),
                author,
                body: wiki_to_markdown(c["body"].as_str().unwrap_or("")),
                created_at: c["created"].as_str().and_then(model::ts),
                parent: None,
            });
        }
        let mut files = vec![];
        for a in f["attachment"].as_array().into_iter().flatten() {
            let name = a["filename"].as_str().unwrap_or("file").to_string();
            let url = a["content"].as_str().unwrap_or_default().to_string();
            let file_id = if url.is_empty() { None } else { http.copy_file_from(Some(&site), &url, &name, actor).await };
            files.push(FileRef { name, url, file_id });
        }
        // The parent: an epic makes it part of that project; an issue makes it a sub-issue.
        let parent_key = f["parent"]["key"].as_str().map(str::to_string).or_else(|| epic_link_field.as_ref().and_then(|k| f[k].as_str().map(str::to_string)));
        let (parent, project_ref) = match parent_key {
            Some(k) if epics.contains_key(&k) => (None, epics.get(&k).cloned()),
            Some(_) => (f["parent"]["id"].as_str().map(str::to_string), None),
            None => (None, None),
        };
        b.issues.push(Issue {
            id,
            number: model::number_of(&key),
            url: Some(format!("{site}/browse/{key}")),
            key: Some(key),
            title: f["summary"].as_str().unwrap_or_default().to_string(),
            description: wiki_to_markdown(f["description"].as_str().unwrap_or("")),
            state: f["status"]["name"].as_str().map(str::to_string),
            state_type: category(f).to_string(),
            priority: f["priority"]["name"].as_str().map(model::priority_from_word).unwrap_or(0),
            estimate,
            due_date: f["duedate"].as_str().and_then(model::day),
            labels,
            assignee,
            creator,
            created_at: f["created"].as_str().and_then(model::ts),
            updated_at: f["updated"].as_str().and_then(model::ts),
            parent,
            project: project_ref,
            comments,
            files,
            ..Default::default()
        });
        for link in f["issuelinks"].as_array().into_iter().flatten() {
            let kind = link["type"]["name"].as_str().unwrap_or("").to_lowercase();
            let kind = if kind.contains("block") { "blocks" } else if kind.contains("duplic") { "duplicate" } else { "related" };
            // Only outward links, so each pair is added once.
            if let Some(other) = link["outwardIssue"]["id"].as_str() {
                b.relations.push(model::Relation { from: i["id"].as_str().unwrap_or_default().to_string(), to: other.to_string(), kind: kind.into() });
            }
        }
    }
    Ok(b)
}

/// Jira's status category, refined by resolution: done with a "won't do" style resolution is
/// canceled.
fn category(f: &Json) -> &'static str {
    let resolution = f["resolution"]["name"].as_str().unwrap_or("").to_lowercase();
    match f["status"]["statusCategory"]["key"].as_str() {
        Some("done") if resolution.contains("won") || resolution.contains("duplicate") || resolution.contains("cancel") => "canceled",
        Some("done") => "completed",
        Some("indeterminate") => "started",
        Some("new") => {
            if f["status"]["name"].as_str().is_some_and(|n| n.to_lowercase().contains("backlog")) {
                "backlog"
            } else {
                "unstarted"
            }
        }
        _ => model::state_type_from_name(f["status"]["name"].as_str().unwrap_or("")),
    }
}

/// Jira wiki markup to Markdown, for the common cases: headings, bold, italics, monospace,
/// code blocks, quotes, links, bullet and numbered lists.
pub fn wiki_to_markdown(s: &str) -> String {
    let link = regex::Regex::new(r"\[([^|\]]+)\|([^\]]+)\]").expect("regex");
    let bold = regex::Regex::new(r"(^|[\s(])\*([^*\n]+)\*").expect("regex");
    let italic = regex::Regex::new(r"(^|[\s(])_([^_\n]+)_").expect("regex");
    let mono = regex::Regex::new(r"\{\{([^}]+)\}\}").expect("regex");
    let mut out = vec![];
    let mut in_code = false;
    for line in s.lines() {
        let t = line.trim_start();
        if t.starts_with("{code") || t.starts_with("{noformat") {
            in_code = !in_code;
            out.push("```".to_string());
            continue;
        }
        if in_code {
            out.push(line.to_string());
            continue;
        }
        let mut l = line.to_string();
        let mut heading = false;
        for n in 1..=6 {
            if let Some(rest) = t.strip_prefix(&format!("h{n}. ")) {
                l = format!("{} {rest}", "#".repeat(n));
                heading = true;
            }
        }
        if let Some(rest) = t.strip_prefix("bq. ") {
            l = format!("> {rest}");
        }
        let stars = t.chars().take_while(|c| *c == '*').count();
        if stars > 0 && t[stars..].starts_with(' ') {
            l = format!("{}- {}", "  ".repeat(stars - 1), &t[stars + 1..]);
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if hashes > 0 && t[hashes..].starts_with(' ') && !heading {
            l = format!("{}1. {}", "  ".repeat(hashes - 1), &t[hashes + 1..]);
        }
        l = link.replace_all(&l, "[$1]($2)").into_owned();
        l = mono.replace_all(&l, "`$1`").into_owned();
        l = bold.replace_all(&l, "$1**$2**").into_owned();
        l = italic.replace_all(&l, "$1*$2*").into_owned();
        out.push(l);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn wiki_markup() {
        let md = super::wiki_to_markdown("h2. Steps\n* one *bold*\n** nested\n# first\n[docs|https://x.test] {{code}}\n{code}\nlet a = 1;\n{code}");
        assert_eq!(md, "## Steps\n- one **bold**\n  - nested\n1. first\n[docs](https://x.test) `code`\n```\nlet a = 1;\n```");
    }
}
