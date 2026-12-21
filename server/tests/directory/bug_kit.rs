//! The bug-capture client kit (wave 15). Bug reporters, feedback widgets and screen recorders
//! all connect the same way, so every test in `bug_capture.rs` builds on this:
//!
//! 1. sign in (OAuth with PKCE or a client secret, or a personal API key), then read the
//!    teams, projects, labels and people the tool's setup screen offers;
//! 2. upload the evidence (screenshots, recordings, console and network logs) with
//!    `fileUpload` and a `PUT` to the presigned URL (API-22), or, for mobile SDKs and browser
//!    `FormData`, a `multipart/form-data` post to `/api/files`;
//! 3. file the issue with the evidence in its description, then attach a link back to the
//!    report in the tool (`attachmentCreate`, API-24), idempotent per URL;
//! 4. two-way tools subscribe to Issue and Comment webhooks to keep their own status in step.
//!
//! [`check`] proves the round trip for every report: each uploaded file comes back byte for
//! byte with its type, to the tool and to a teammate who can see the issue, and the link back
//! is on the issue with its metadata.

#![allow(dead_code)]

use crate::kit::*;
use serde_json::{Value, json};

/// A 1x1 PNG: the screenshot every tool attaches.
pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4,
    0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 0x05, 0, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0, 0,
    0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Bytes that start like the named container (WebM's EBML header, MP4's `ftyp` box, a PDF, an
/// Ogg audio page) and carry a tag, so each upload is distinct. Nothing decodes them: the
/// server stores and returns bytes.
pub fn webm(tag: &str) -> Vec<u8> {
    [&[0x1a, 0x45, 0xdf, 0xa3][..], format!(" webm recording {tag}").as_bytes()].concat()
}

pub fn mp4(tag: &str) -> Vec<u8> {
    [&b"\0\0\0\x18ftypisom"[..], format!(" mp4 recording {tag}").as_bytes()].concat()
}

pub fn pdf(tag: &str) -> Vec<u8> {
    format!("%PDF-1.7\n% {tag}\n%%EOF\n").into_bytes()
}

pub fn ogg(tag: &str) -> Vec<u8> {
    [&b"OggS\0\x02"[..], format!(" voice note {tag}").as_bytes()].concat()
}

/// A console log as browser extensions export it.
pub fn console_log(lines: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&lines.iter().enumerate().map(|(i, l)| json!({"level": if l.starts_with("Uncaught") { "error" } else { "log" }, "t": i * 120, "message": l})).collect::<Vec<_>>()).unwrap()
}

/// A network log in HAR form (one failing request).
pub fn har(url: &str, status: u16) -> Vec<u8> {
    serde_json::to_vec(&json!({"log": {"version": "1.2", "creator": {"name": "capture"}, "entries": [{"request": {"method": "POST", "url": url}, "response": {"status": status}, "time": 412}]}})).unwrap()
}

/// A bug-capture tool signed in to Tangent.
pub struct Tool {
    pub name: String,
    pub api: ApiKeyClient,
    pub base: String,
}

/// Sign in as an OAuth app: PKCE (`confidential == false`, browser extensions and desktop
/// apps) or with the client secret (web services).
pub async fn oauth(s: &Server, name: &str, scope: &str, confidential: bool) -> Tool {
    let app = s.public_oauth_app(name).await;
    let api = if confidential { app.authorize_confidential(scope).await } else { app.authorize_pkce(scope).await };
    Tool { name: name.into(), api, base: s.base.clone() }
}

/// Sign in with a personal API key Ada pasted into the tool's settings.
pub fn keyed(s: &Server, name: &str) -> Tool {
    let key = tangent_server::compat::create_personal_key(&s.store, &s.admin, name).unwrap();
    Tool { name: name.into(), api: ApiKeyClient { http: s.http.clone(), url: format!("{}/graphql", s.base), auth: key }, base: s.base.clone() }
}

/// One piece of evidence: what it is called in the issue, its bytes, type and file name, and
/// whether the tool posts it as a multipart form (mobile SDKs, `FormData`).
#[derive(Clone)]
pub struct Evidence {
    pub label: String,
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub filename: String,
    pub multipart: bool,
}

pub fn ev(label: &str, bytes: &[u8], content_type: &str, filename: &str) -> Evidence {
    Evidence { label: label.into(), bytes: bytes.to_vec(), content_type: content_type.into(), filename: filename.into(), multipart: false }
}

pub fn ev_form(label: &str, bytes: &[u8], content_type: &str, filename: &str) -> Evidence {
    Evidence { multipart: true, ..ev(label, bytes, content_type, filename) }
}

/// A report as the tool assembles it before filing.
pub struct Report {
    pub title: String,
    /// The reporter's own words (Markdown).
    pub body: String,
    pub evidence: Vec<Evidence>,
    /// Technical details shown as a table (browser, OS, viewport, device, page...).
    pub details: Vec<(String, String)>,
    /// Extra `IssueCreateInput` fields (team is filled in): project, labels, priority, state...
    pub input: Value,
    /// The link back to the report in the tool: `(url, title, subtitle, metadata)`.
    pub link: (String, String, String, Value),
}

/// What filing a report produced.
pub struct Filed {
    pub issue: Value,
    /// Asset URL per evidence item, in order.
    pub assets: Vec<String>,
    pub attachment: Value,
    pub evidence: Vec<Evidence>,
    pub link: (String, String, String, Value),
}

const ISSUE: &str = "id identifier title description url priority state { type name } project { name } labels { nodes { name } } assignee { name } \
    attachments { nodes { id url title subtitle metadata } }";

impl Tool {
    pub fn auth(&self) -> &str {
        &self.api.auth
    }

    /// The tool's setup screen: teams with their states, labels and triage, projects, people.
    pub async fn setup(&self) -> Value {
        self.api
            .ok(
                "{ viewer { id name email } teams { nodes { id key name triageEnabled triageIssueState { id name } states { nodes { id name type } } labels { nodes { id name } } } } \
                   projects { nodes { id name } } users { nodes { id name email } } }",
                json!({}),
            )
            .await
    }

    pub async fn team_id(&self, key: &str) -> String {
        let t = self.setup().await;
        t["teams"]["nodes"].as_array().unwrap().iter().find(|n| n["key"] == key).unwrap()["id"].as_str().unwrap().to_string()
    }

    /// API-22: ask `fileUpload` for a presigned URL, `PUT` the bytes with the headers it
    /// returned, and hand back the asset URL.
    pub async fn upload(&self, bytes: &[u8], content_type: &str, filename: &str) -> String {
        let d = self
            .api
            .ok(
                "mutation($c: String!, $f: String!, $s: Int!) { fileUpload(contentType: $c, filename: $f, size: $s) { success uploadFile { uploadUrl assetUrl headers { key value } } } }",
                json!({"c": content_type, "f": filename, "s": bytes.len()}),
            )
            .await;
        let f = &d["fileUpload"]["uploadFile"];
        let mut put = self.api.http.put(f["uploadUrl"].as_str().unwrap()).body(bytes.to_vec());
        for h in f["headers"].as_array().unwrap() {
            put = put.header(h["key"].as_str().unwrap(), h["value"].as_str().unwrap());
        }
        let res = put.send().await.unwrap();
        assert_eq!(res.status(), 200, "{} PUT of {filename}", self.name);
        f["assetUrl"].as_str().unwrap().to_string()
    }

    /// A `multipart/form-data` post to `/api/files` with the tool's credential; returns the
    /// absolute file URL.
    pub async fn upload_form(&self, bytes: &[u8], content_type: &str, filename: &str) -> String {
        let (ct, body) = multipart(&[("note", None, None, b"sent from the SDK"), ("file", Some(filename), Some(content_type), bytes)]);
        let res = self.api.http.post(format!("{}/api/files", self.base)).header("authorization", self.auth()).header("content-type", ct).body(body).send().await.unwrap();
        assert_eq!(res.status(), 201, "{} multipart upload of {filename}", self.name);
        let v = body_json(res).await;
        assert_eq!((v["filename"].as_str(), v["content_type"].as_str(), v["size"].as_u64()), (Some(filename), Some(content_type), Some(bytes.len() as u64)));
        format!("{}{}", self.base, v["url"].as_str().unwrap())
    }

    /// Fetch a file back: `(status, content type, bytes)`.
    pub async fn fetch(&self, url: &str) -> (u16, String, Vec<u8>) {
        fetch_as(&self.api.http, self.auth(), url).await
    }

    /// `issueCreate`; returns the issue with its state, project, labels and attachments.
    pub async fn file(&self, input: Value) -> Value {
        let d = self.api.ok(&format!("mutation($i: IssueCreateInput!) {{ issueCreate(input: $i) {{ success issue {{ {ISSUE} }} }} }}"), json!({"i": input})).await;
        assert_eq!(d["issueCreate"]["success"], true);
        d["issueCreate"]["issue"].clone()
    }

    pub async fn issue(&self, id: &str) -> Value {
        self.api.ok(&format!("query($id: String!) {{ issue(id: $id) {{ {ISSUE} comments {{ nodes {{ body user {{ name }} }} }} }} }}"), json!({"id": id})).await["issue"].clone()
    }

    /// API-24: the link back to the report, with the tool's metadata.
    pub async fn link_back(&self, issue: &str, link: &(String, String, String, Value)) -> Value {
        let d = self
            .api
            .ok(
                "mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id url title subtitle metadata } } }",
                json!({"i": {"issueId": issue, "url": link.0, "title": link.1, "subtitle": link.2, "metadata": link.3}}),
            )
            .await;
        d["attachmentCreate"]["attachment"].clone()
    }

    pub async fn comment(&self, issue: &str, body: &str) {
        self.api.ok("mutation($i: CommentCreateInput!) { commentCreate(input: $i) { success } }", json!({"i": {"issueId": issue, "body": body}})).await;
    }

    pub async fn set_state(&self, issue: &str, state: &str) {
        self.api.ok("mutation($id: String!, $s: String!) { issueUpdate(id: $id, input: { stateId: $s }) { success } }", json!({"id": issue, "s": state})).await;
    }

    /// The id of a team state by type, as the tool reads it from the setup screen.
    pub async fn state(&self, ty: &str) -> String {
        let t = self.setup().await;
        let states = t["teams"]["nodes"][0]["states"]["nodes"].as_array().unwrap().clone();
        states.iter().find(|s| s["type"] == ty).unwrap()["id"].as_str().unwrap().to_string()
    }

    /// Upload the evidence, file the issue in `team` with it in the description, and attach
    /// the link back.
    pub async fn send(&self, team: &str, r: Report) -> Filed {
        let mut assets = vec![];
        for e in &r.evidence {
            let url = if e.multipart { self.upload_form(&e.bytes, &e.content_type, &e.filename).await } else { self.upload(&e.bytes, &e.content_type, &e.filename).await };
            assets.push(url);
        }
        let mut description = r.body.clone();
        for (e, url) in r.evidence.iter().zip(&assets) {
            let bang = if e.content_type.starts_with("image/") { "!" } else { "" };
            description.push_str(&format!("\n\n{bang}[{}]({url})", e.label));
        }
        if !r.details.is_empty() {
            description.push_str("\n\n| Detail | Value |\n|---|---|");
            for (k, v) in &r.details {
                description.push_str(&format!("\n| {k} | {v} |"));
            }
        }
        let mut input = json!({"teamId": team, "title": r.title, "description": description});
        for (k, v) in r.input.as_object().cloned().unwrap_or_default() {
            input[k] = v;
        }
        let issue = self.file(input).await;
        let attachment = self.link_back(issue["id"].as_str().unwrap(), &r.link).await;
        Filed { issue, assets, attachment, evidence: r.evidence, link: r.link }
    }
}

pub async fn fetch_as(http: &reqwest::Client, auth: &str, url: &str) -> (u16, String, Vec<u8>) {
    let res = http.get(url).header("authorization", auth).send().await.unwrap();
    let status = res.status().as_u16();
    let ct = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    (status, ct, res.bytes().await.unwrap().to_vec())
}

/// The round trip every report must pass: the description embeds each file; each file comes
/// back byte for byte with its type, to the tool and to Sam, a teammate who sees the issue;
/// the link back is on the issue with its title, subtitle and metadata; filing the same link
/// again updates that attachment instead of adding a second (API-24).
pub async fn check(s: &Server, tool: &Tool, f: &Filed) {
    let id = f.issue["id"].as_str().unwrap();
    let stored = s.issue(id);
    let description = stored["description"].as_str().unwrap_or_default().to_string();
    let sam = tangent_server::compat::create_personal_key(&s.store, &s.sam, "teammate").unwrap();
    for (e, url) in f.evidence.iter().zip(&f.assets) {
        let path = url.strip_prefix(&s.base).unwrap_or(url);
        assert!(path.starts_with("/api/files/"), "{url}");
        assert!(description.contains(path), "{}: the description embeds {} ({path}): {description}", tool.name, e.label);
        let (status, ct, bytes) = tool.fetch(url).await;
        assert_eq!((status, ct.as_str()), (200, e.content_type.as_str()), "{}: {}", tool.name, e.label);
        assert_eq!(bytes, e.bytes, "{}: {} comes back byte for byte", tool.name, e.label);
        let (status, _, bytes) = fetch_as(&s.http, &sam, url).await;
        assert_eq!((status, bytes == e.bytes), (200, true), "{}: a teammate who sees the issue gets {}", tool.name, e.label);
        let (status, _, _) = s.http.get(url).send().await.map(|r| (r.status().as_u16(), (), ())).unwrap();
        assert_eq!(status, 401, "files need a credential");
    }
    let a = &f.attachment;
    assert_eq!((a["url"].as_str(), a["title"].as_str(), a["subtitle"].as_str()), (Some(f.link.0.as_str()), Some(f.link.1.as_str()), Some(f.link.2.as_str())));
    assert_eq!(a["metadata"], f.link.3);
    let again = tool.link_back(id, &f.link).await;
    assert_eq!(again["id"], a["id"], "the same URL updates the one attachment");
    let on_issue = tool.issue(id).await;
    let links: Vec<&Value> = on_issue["attachments"]["nodes"].as_array().unwrap().iter().filter(|n| n["url"] == f.link.0.as_str()).collect();
    assert_eq!(links.len(), 1);
}

/// Labels by name, for `labelIds`.
pub fn label(s: &Server, name: &str) -> String {
    s.store.with_conn(|c| c.query_row("SELECT id FROM labels WHERE name = ?1", [name], |r| r.get(0)).unwrap())
}

pub fn label_names(issue: &Value) -> Vec<String> {
    let mut v: Vec<String> = issue["labels"]["nodes"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect();
    v.sort();
    v
}

pub fn details(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

pub fn link(url: &str, title: &str, subtitle: &str, metadata: Value) -> (String, String, String, Value) {
    (url.into(), title.into(), subtitle.into(), metadata)
}
