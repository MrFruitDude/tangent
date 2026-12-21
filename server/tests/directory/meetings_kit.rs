//! The shared "action items to issues" client path for meeting, call, research and retro tools
//! (`meetings.rs`): the way these apps use the GraphQL API, as their directory listings
//! and public docs describe. A [`NoteApp`] is an authorized app (OAuth or a personal API key);
//! [`NoteApp::file_items`] files each action item once, as a structured `issueCreate` followed by
//! an evidence attachment (`attachmentCreate` with the transcript, recording or report link,
//! upserted per URL, so a re-run finds it through `attachmentsForURL` and files nothing).

#![allow(dead_code)]

use crate::kit::*;
use serde_json::{Value, json};

/// A meeting, call, interview or retro, as a note-taker holds it.
#[derive(Clone, Debug, Default)]
pub struct Note {
    pub title: String,
    /// The transcript, recording or board page.
    pub link: String,
    pub date: String,
    pub summary: String,
    pub items: Vec<Item>,
}

/// One action item, finding, decision or retro action.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub text: String,
    pub detail: String,
    pub owner: Option<String>,
    /// Seconds into the recording.
    pub at: Option<i64>,
    /// A quote from the transcript backing it.
    pub quote: Option<(String, String)>,
}

pub fn item(text: &str) -> Item {
    Item { text: text.into(), ..Default::default() }
}

pub fn note(title: &str, link: &str, items: Vec<Item>) -> Note {
    Note { title: title.into(), link: link.into(), date: "2030-01-15".into(), summary: format!("Notes from {title}."), items }
}

pub const ISSUE: &str = "id identifier title description url priority estimate dueDate state { name type } assignee { email name } team { key } labels { nodes { name } } cycle { number } project { name } parent { identifier } attachments { nodes { url title subtitle metadata } }";

/// An app acting on Tangent through the compatible API.
pub struct NoteApp {
    pub name: String,
    pub api: ApiKeyClient,
}

impl NoteApp {
    /// A member's OAuth grant (authorization code with PKCE), as a public vendor app gets it.
    pub async fn oauth(s: &Server, name: &str, scope: &str) -> NoteApp {
        let api = s.public_oauth_app(name).await.authorize_pkce(scope).await;
        NoteApp { name: name.into(), api }
    }

    /// A confidential web app's grant (client secret).
    pub async fn confidential(s: &Server, name: &str, scope: &str) -> NoteApp {
        let api = s.oauth_app(name).await.authorize_confidential(scope).await;
        NoteApp { name: name.into(), api }
    }

    /// Installed for the workspace as its own actor (`actor=app`), with a webhook when given.
    pub async fn installed(s: &Server, name: &str, scope: &str, webhook: Option<&str>) -> (NoteApp, crate::mcp_kit::OAuthTokens) {
        crate::mcp_kit::make_owner(s);
        let t = crate::mcp_kit::oauth_install(s, name, scope, webhook).await;
        let api = ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: format!("Bearer {}", t.access) };
        (NoteApp { name: name.into(), api }, t)
    }

    /// A member's personal API key pasted into the app.
    pub fn keyed(s: &Server, name: &str) -> NoteApp {
        NoteApp { name: name.into(), api: s.api_key() }
    }

    pub async fn gql(&self, q: &str, v: Value) -> Value {
        self.api.gql(q, v).await
    }

    pub async fn ok(&self, q: &str, v: Value) -> Value {
        self.api.ok(q, v).await
    }

    /// The team picker every app shows: `teams { id key name }`.
    pub async fn team(&self, key: &str) -> String {
        let d = self.ok("{ teams { nodes { id key name } } }", json!({})).await;
        d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == key).unwrap()["id"].as_str().unwrap().to_string()
    }

    /// A person by email (`users(filter: {email: {eq}})`), to assign an action item's owner.
    pub async fn user(&self, email: &str) -> Option<String> {
        let d = self.ok("query($e: String!) { users(filter: { email: { eq: $e } }) { nodes { id } } }", json!({"e": email})).await;
        d["users"]["nodes"][0]["id"].as_str().map(str::to_string)
    }

    pub async fn issue(&self, id: &str) -> Value {
        self.ok(&format!("query($id: String!) {{ issue(id: $id) {{ {ISSUE} comments {{ nodes {{ body user {{ name }} botActor {{ name }} }} }} }} }}"), json!({"id": id})).await["issue"].clone()
    }

    pub async fn create(&self, input: Value) -> Value {
        let d = self.ok(&format!("mutation($i: IssueCreateInput!) {{ issueCreate(input: $i) {{ success issue {{ {ISSUE} }} }} }}"), json!({"i": input})).await;
        assert_eq!(d["issueCreate"]["success"], true);
        d["issueCreate"]["issue"].clone()
    }

    pub async fn update(&self, id: &str, input: Value) -> Value {
        let d = self.ok(&format!("mutation($id: String!, $i: IssueUpdateInput!) {{ issueUpdate(id: $id, input: $i) {{ success issue {{ {ISSUE} }} }} }}"), json!({"id": id, "i": input})).await;
        assert_eq!(d["issueUpdate"]["success"], true);
        d["issueUpdate"]["issue"].clone()
    }

    /// The evidence attachment: upserted per URL on the issue.
    pub async fn evidence(&self, issue: &str, url: &str, title: &str, subtitle: &str, metadata: Value) -> Value {
        let d = self
            .ok(
                "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle metadata issue { identifier } } } }",
                json!({"i": {"issueId": issue, "url": url, "title": title, "subtitle": subtitle, "metadata": metadata}}),
            )
            .await;
        assert_eq!(d["attachmentCreate"]["success"], true);
        d["attachmentCreate"]["attachment"].clone()
    }

    /// The issues an evidence URL is attached to (`attachmentsForURL`).
    pub async fn issues_for_url(&self, url: &str) -> Vec<Value> {
        let d = self.ok("query($u: String!) { attachmentsForURL(url: $u) { nodes { issue { id identifier title state { type name } } } } }", json!({"u": url})).await;
        d["attachmentsForURL"]["nodes"].as_array().cloned().unwrap_or_default().into_iter().map(|n| n["issue"].clone()).collect()
    }

    pub async fn comment(&self, issue: &str, body: &str) -> Value {
        let d = self.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success comment { id body } } }", json!({"i": {"issueId": issue, "body": body}})).await;
        d["commentCreate"]["comment"].clone()
    }

    /// `searchIssues(term:)`: what an app checks before filing a duplicate.
    pub async fn search(&self, term: &str) -> Vec<Value> {
        let d = self.ok("query($t: String!) { searchIssues(term: $t, first: 10) { nodes { id identifier title } } }", json!({"t": term})).await;
        d["searchIssues"]["nodes"].as_array().cloned().unwrap_or_default()
    }

    /// The id of a team state by type, read the way apps do (`team.states`).
    pub async fn state(&self, team_key: &str, ty: &str) -> String {
        let d = self.ok("{ teams { nodes { key states { nodes { id type position } } } } }", json!({})).await;
        let t = d["teams"]["nodes"].as_array().unwrap().iter().find(|t| t["key"] == team_key).cloned().unwrap();
        let mut states: Vec<Value> = t["states"]["nodes"].as_array().unwrap().iter().filter(|s| s["type"] == ty).cloned().collect();
        states.sort_by(|a, b| a["position"].as_f64().partial_cmp(&b["position"].as_f64()).unwrap());
        states[0]["id"].as_str().unwrap().to_string()
    }

    /// The shared path: each item once (found again by its evidence URL), with the owner assigned
    /// when they are a member, the note linked as evidence, and `extra` on every create.
    /// Returns `(issue, created)` per item, in order.
    pub async fn file_items(&self, team_key: &str, n: &Note, extra: Value) -> Vec<(Value, bool)> {
        let team = self.team(team_key).await;
        let mut out = vec![];
        for (i, it) in n.items.iter().enumerate() {
            let url = match it.at {
                Some(t) => format!("{}?t={t}", n.link),
                None => format!("{}#item-{}", n.link, i + 1),
            };
            if let Some(found) = self.issues_for_url(&url).await.into_iter().next() {
                out.push((found, false));
                continue;
            }
            let mut desc = String::new();
            if !it.detail.is_empty() {
                desc.push_str(&format!("{}\n\n", it.detail));
            }
            if let Some((who, q)) = &it.quote {
                desc.push_str(&format!("> {q}\n>\n> — {who}{}\n\n", it.at.map(|t| format!(" at {}:{:02}", t / 60, t % 60)).unwrap_or_default()));
            }
            desc.push_str(&format!("From [{}]({}) on {} by {}.", n.title, n.link, n.date, self.name));
            let mut input = json!({"teamId": team, "title": it.text, "description": desc});
            for (k, v) in extra.as_object().cloned().unwrap_or_default() {
                input[k] = v;
            }
            if let Some(owner) = &it.owner
                && let Some(uid) = self.user(owner).await
            {
                input["assigneeId"] = json!(uid);
            }
            let issue = self.create(input).await;
            let subtitle = match it.at {
                Some(t) => format!("{} · {}:{:02}", n.title, t / 60, t % 60),
                None => n.title.clone(),
            };
            self.evidence(issue["id"].as_str().unwrap(), &url, &format!("{}: {}", self.name, n.title), &subtitle, json!({"source": self.name, "date": n.date})).await;
            out.push((self.issue(issue["id"].as_str().unwrap()).await, true));
        }
        out
    }
}

/// The labels of an issue read through GraphQL.
pub fn labels(issue: &Value) -> Vec<String> {
    let mut l: Vec<String> = issue["labels"]["nodes"].as_array().into_iter().flatten().filter_map(|n| n["name"].as_str().map(str::to_string)).collect();
    l.sort();
    l
}

/// The evidence attachments of an issue read through GraphQL: `(url, title, subtitle)`.
pub fn evidence(issue: &Value) -> Vec<(String, String, String)> {
    issue["attachments"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| (a["url"].as_str().unwrap_or_default().into(), a["title"].as_str().unwrap_or_default().into(), a["subtitle"].as_str().unwrap_or_default().into()))
        .collect()
}
