//! DOC-16. A model can propose source identifiers, never supply the text of a
//! document or approve its own proposal. A chat owner confirms up to five reads.
use super::{St, agent_user, connectors, emit, message, own_chat};
use crate::{
    Store,
    ai_writing::{
        doc_import::{self, Converted, Destination, Item, Page},
        html,
    },
    auth::{error, internal},
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
};

pub(super) fn member(store: &Store, user: &str) -> bool {
    store.with_conn(|c| {
        matches!(
            crate::auth::role_of(c, user).ok().flatten().as_deref(),
            Some("owner" | "admin" | "member")
        )
    })
}

pub(super) fn spec() -> Value {
    json!({"name":"import_documents",
    "description":"Propose a chat import. Use page IDs or Notion links from the user or connector search, parents before children, up to 100. Supply cloud_id for Confluence. For Google list the Drive folder and its contents, include owned folders as parents and use Drive file IDs. Default to My documents unless another destination was explicit. Ask the user to confirm in the card. Never supply page bodies.",
    "inputSchema":{"type":"object","required":["source","pages"],"properties":{
        "source":{"type":"string","enum":doc_import::SOURCES},
        "pages":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"string"},"title":{"type":"string"},"parent":{"type":"string","description":"Source id of the parent page"}}}},
        "cloud_id":{"type":"string"},"reader":{"type":"string","description":"Exact exposed read tool name, if multiple accounts are connected"},
        "metadata_reader":{"type":"string","description":"Exact exposed Drive get_file_metadata tool name if ambiguous"},
        "destination":{"type":"object","properties":{"kind":{"type":"string","enum":["personal","workspace","team","project","page"]},"id":{"type":"string"}}}
    }}})
}

fn reader(
    tools: &[connectors::Exposed],
    names: &[&str],
    name: Option<&str>,
) -> Result<Value, String> {
    let mut matches = tools
        .iter()
        .filter(|t| names.contains(&t.tool.as_str()) && name.is_none_or(|n| n == t.name));
    let Some(t) = matches.next() else {
        return Err(format!(
            "Connect a source offering {} in Agent personalization → MCP connectors.",
            names[0]
        ));
    };
    if matches.next().is_some() {
        return Err("Choose the exact reader tool for this account.".into());
    }
    Ok(json!({"connector":t.connector_id,"name":t.connector_name,"tool":t.tool}))
}

pub(super) fn propose(
    tools: &[connectors::Exposed],
    args: &Map<String, Value>,
) -> Result<Value, String> {
    let arg = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    };
    let source = arg("source").ok_or("Choose a source.")?;
    let names: &[&str] = match source {
        "notion" => &["notion-fetch", "notion_fetch"],
        "confluence" => &["getConfluencePage"],
        "google_docs" => &["read_doc"],
        _ => return Err("Unknown document source.".into()),
    };
    let reader = reader(tools, names, arg("reader"))?;
    let metadata = if source == "google_docs" {
        self::reader(tools, &["get_file_metadata"], arg("metadata_reader"))?
    } else {
        Value::Null
    };
    let cloud = arg("cloud_id").unwrap_or("");
    if source == "confluence" && (cloud.is_empty() || cloud.len() > 256) {
        return Err("Specify the Atlassian cloud_id.".into());
    }
    let raw = args
        .get("pages")
        .and_then(Value::as_array)
        .filter(|p| !p.is_empty() && p.len() <= 100)
        .ok_or("Choose 1–100 pages.")?;
    let mut ids = HashSet::new();
    let mut pages = vec![];
    for p in raw {
        let id = p["id"]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 512 && !v.contains(char::is_control))
            .ok_or("Missing or invalid page ID.")?;
        let parent = p["parent"].as_str().filter(|s| !s.is_empty());
        if parent.is_some_and(|k| !ids.contains(k)) || !ids.insert(id) {
            return Err("Choose unique pages and list parents before children.".into());
        }
        let title = super::tools::clip(
            p["title"].as_str().filter(|v| !v.is_empty()).unwrap_or(id),
            160,
        );
        pages.push(json!({"id":id,"title":title,"parent":parent}));
    }
    let d = args
        .get("destination")
        .cloned()
        .unwrap_or(json!({"kind":"personal"}));
    let (kind, id) = match Destination::parse(&d)? {
        Destination::Personal => ("personal", None),
        Destination::Workspace => ("workspace", None),
        Destination::Team(id) => ("team", Some(id)),
        Destination::Project(id) => ("project", Some(id)),
        Destination::Under(id) => ("page", Some(id)),
    };
    Ok(
        json!({"source":source,"pages":pages,"reader":reader,"metadata":metadata,"cloud_id":cloud,
        "destination":{"kind":kind,"id":id},"offset":0,"imported":[],"gaps":[],
        "status":"Awaiting user confirmation in chat"}),
    )
}

fn available(store: &Store, user: &str, plan: &Value) -> bool {
    store
        .with_conn(|c| connectors::exposed(c, user, None))
        .is_ok_and(|tools| {
            [&plan["reader"], &plan["metadata"]]
                .into_iter()
                .filter(|r| !r.is_null())
                .all(|r| {
                    tools.iter().any(|t| {
                        r["connector"] == t.connector_id
                            && r["tool"] == t.tool
                            && r["name"] == t.connector_name
                    })
                })
        })
}

async fn read(store: &Store, user: &str, reader: &Value, args: Value) -> Result<Value, String> {
    let r = connectors::call(
        store,
        user,
        reader["connector"].as_str().unwrap_or_default(),
        reader["tool"].as_str().unwrap_or_default(),
        args.as_object().expect("fixed read arguments"),
    )
    .await
    .map_err(|_| "Source read failed. Check the connection and page access.")?;
    if !r["structured"].is_null() {
        return Ok(r["structured"].clone());
    }
    let text = r["result"].as_str().unwrap_or_default();
    Ok(serde_json::from_str(text).unwrap_or_else(|_| json!({"text":text})))
}

fn google_text(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.into();
    }
    if let Some(arr) = value.as_array() {
        return arr.iter().map(google_text).collect::<Vec<_>>().join("");
    }
    for key in [
        "textRun",
        "paragraph",
        "elements",
        "body",
        "text",
        "content",
        "table",
        "tableRows",
        "tableCells",
    ] {
        if let Some(v) = value.get(key) {
            return google_text(v);
        }
    }
    String::new()
}
fn google_tabs(
    tabs: &[Value],
    parent: &str,
    out: &mut Vec<Page>,
    depth: usize,
) -> Result<(), String> {
    if depth > 32 {
        return Err("Tab nesting exceeds the import limit.".into());
    }
    for tab in tabs {
        let key = format!("{parent}-tab-{}", out.len());
        let body = google_text(tab.get("documentTab").unwrap_or(tab));
        let title = tab["title"].as_str().unwrap_or("Untitled tab").to_string();
        if body.trim().is_empty() && tab.get("childTabs").is_none() {
            return Err("Unsupported tab content.".into());
        }
        out.push(Page {
            key: key.clone(),
            title,
            body,
            parent: Some(parent.into()),
        });
        if let Some(children) = tab["childTabs"].as_array() {
            google_tabs(children, &key, out, depth + 1)?;
        }
    }
    Ok(())
}
fn between<'a>(s: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    Some(s.split_once(begin)?.1.split_once(end)?.0)
}

async fn fetch(
    store: &Store,
    user: &str,
    plan: &Value,
    request: &Value,
    key: String,
    parent: Option<String>,
) -> Result<Vec<Page>, String> {
    let id = request["id"].as_str().ok_or("Missing ID.")?;
    let mut title = request["title"].as_str().unwrap_or(id).to_owned();
    let source = &plan["source"];
    let args = if source == "google_docs" {
        let file = read(
            store,
            user,
            &plan["metadata"],
            json!({"fileId":id,"excludeContentSnippets":true,"includeRichMetadata":true}),
        )
        .await?;
        let folder = file["mimeType"] == "application/vnd.google-apps.folder";
        if file["id"] != id
            || (!folder && file["mimeType"] != "application/vnd.google-apps.document")
        {
            return Err("Skipped a non-Docs file or mismatched Drive ID.".into());
        }
        let email: String = store
            .with_conn(|c| c.query_row("SELECT email FROM users WHERE id=?", [user], |r| r.get(0)))
            .unwrap_or_default();
        let owned = file["ownedByMe"].as_bool().unwrap_or_else(|| {
            !email.is_empty()
                && file["owner"]
                    .as_str()
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(&email))
        });
        if !owned {
            return Err(
                "Only documents you own can be imported. Make a personal copy first.".into(),
            );
        }
        if let Some(name) = file["title"].as_str() {
            title = name.into();
        }
        if folder {
            return Ok(vec![Page {
                key,
                title,
                body: String::new(),
                parent,
            }]);
        }
        json!({"documentId":id})
    } else if source == "confluence" {
        json!({"cloudId":plan["cloud_id"],"pageId":id,"contentFormat":"markdown"})
    } else {
        json!({"id":id})
    };
    let raw = read(store, user, &plan["reader"], args).await?;
    let mut children = vec![];
    let body = if source == "google_docs" {
        let doc = raw.get("content").filter(|v| v.is_object()).unwrap_or(&raw);
        if doc["documentId"].as_str().is_some_and(|v| v != id) {
            return Err("Unexpected document ID.".into());
        }
        if let Some(tabs) = doc["tabs"].as_array() {
            google_tabs(tabs, &key, &mut children, 0)?;
        }
        google_text(doc)
    } else {
        let text = raw["text"].as_str().unwrap_or_default();
        if let Some(name) = raw["title"]
            .as_str()
            .or_else(|| between(text, "<title>", "</title>"))
        {
            title = name.into();
        }
        if source == "notion" {
            if matches!(
                raw["metadata"]["type"].as_str(),
                Some("database" | "data_source")
            ) || text.contains("<database ") && !text.contains("<content>")
            {
                return Err("Notion databases aren't pages.".into());
            }
            raw["markdown"]
                .as_str()
                .or_else(|| between(text, "<content>", "</content>"))
                .or_else(|| raw["content"].as_str())
                .unwrap_or(text)
                .to_string()
        } else if let Some(markdown) = raw["body"]
            .as_str()
            .or_else(|| raw["body"]["markdown"]["value"].as_str())
            .or_else(|| raw["markdown"].as_str())
        {
            markdown.to_owned()
        } else if let Some(storage) = raw["body"]["storage"]["value"].as_str() {
            html::to_markdown(&html::parse(storage), &mut html::Cx::default())
        } else {
            text.to_string()
        }
    };
    if body.trim().is_empty() && children.is_empty() {
        return Err("Source returned no readable text.".into());
    }
    if children.len() > 99
        || body.len() + children.iter().map(|p| p.body.len()).sum::<usize>() > 1_000_000
    {
        return Err("This document exceeds the batch size limit.".into());
    }
    let mut pages = vec![Page {
        key,
        title,
        body,
        parent,
    }];
    pages.extend(children);
    Ok(pages)
}

#[derive(Deserialize)]
pub(super) struct Confirmation {
    offset: usize,
}
static ACTIVE: LazyLock<Mutex<HashSet<(usize, i64)>>> = LazyLock::new(Default::default);
struct Claim((usize, i64));
impl Drop for Claim {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.0);
    }
}

pub(super) async fn confirm(
    State(st): State<St>,
    headers: HeaderMap,
    Path((chat, row)): Path<(String, i64)>,
    Json(confirm): Json<Confirmation>,
) -> Result<Json<Value>, Response> {
    let store = &st.store;
    let user = agent_user(store, &headers)?;
    own_chat(store, &user, &chat)?;
    if !member(store, &user) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Guests cannot import connected documents.",
        ));
    }
    let key = (std::sync::Arc::as_ptr(store) as usize, row);
    let stale = || {
        error(
            StatusCode::CONFLICT,
            "This batch is already running or finished. Reopen the chat.",
        )
    };
    if !ACTIVE.lock().unwrap().insert(key) {
        return Err(stale());
    }
    let _claim = Claim(key);
    let mut msg = store
        .with_conn(|c| message(c, row).ok())
        .filter(|m| {
            m["role"] == "progress"
                && m["chat_id"] == chat
                && m["meta"]["tool"] == "import_documents"
        })
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "No import in this chat."))?;
    let meta = &mut msg["meta"];
    let plan = &mut meta["document_import"];
    let start = confirm.offset;
    let pages = plan["pages"].as_array().ok_or_else(stale)?;
    if plan["offset"] != start || start >= pages.len() {
        return Err(stale());
    }
    let denied = || {
        error(
            StatusCode::FORBIDDEN,
            "Reconnect the original source in Agent personalization and try again.",
        )
    };
    if !available(store, &user, plan) {
        return Err(denied());
    }
    let end = (start + 5).min(pages.len());
    let mut conv = Converted::default();
    let previous = plan["imported"].as_array().ok_or_else(stale)?.clone();
    let mut mutations = vec![];
    let mut gaps = vec![];
    let source = plan["source"].as_str().unwrap_or_default().to_owned();
    if start == 0 {
        gaps.push(json!(match source.as_str() {
            "notion" => "Comments, covers and databases stay in Notion. Files remain links.",
            "confluence" => "Labels, colours and comments stay in Confluence. Files remain links.",
            _ => "Images, equations and comments stay in Google Docs.",
        }));
    }
    for (i, page) in pages.iter().enumerate().take(end).skip(start) {
        let parent = page["parent"]
            .as_str()
            .and_then(|pid| pages.iter().position(|p| p["id"] == pid))
            .map(|n| format!("page-{n}"));
        let title = page["title"].as_str().unwrap_or("Page");
        match fetch(
            store,
            &user,
            plan,
            page,
            format!("page-{i}"),
            parent.clone(),
        )
        .await
        {
            Ok(mut copies) => {
                if parent.is_some_and(|key| {
                    !conv.pages.iter().any(|p| p.key == key)
                        && !previous.iter().any(|p| p["source_key"] == key)
                }) {
                    gaps.push(json!(format!(
                        "{title} — moved up because its parent could not be imported."
                    )));
                }
                conv.pages.append(&mut copies);
            }
            Err(why) => gaps.push(json!(format!("{title} — {why}"))),
        }
    }
    own_chat(store, &user, &chat)?;
    if !member(store, &user) || !available(store, &user, plan) {
        return Err(denied());
    }
    let bad = |why: String| error(StatusCode::BAD_REQUEST, why);
    let dest = Destination::parse(&plan["destination"]).map_err(bad)?;
    if !conv.pages.is_empty() {
        let batch = doc_import::plan_pages(store, &user, &source, conv, &dest, Some(&previous))
            .map_err(bad)?;
        mutations = batch.mutations;
        let report = batch.report;
        plan["imported"]
            .as_array_mut()
            .unwrap()
            .extend(report.pages);
        for Item { page, what } in report
            .not_transferred
            .into_iter()
            .chain(report.moved_up)
            .chain(report.skipped)
        {
            gaps.push(json!(format!("{} — {what}", page.unwrap_or_default())));
        }
    }
    plan["gaps"].as_array_mut().unwrap().extend(gaps);
    plan["offset"] = json!(end);
    let done = end == plan["pages"].as_array().unwrap().len();
    plan["status"] = json!(if done {
        "Complete"
    } else {
        "Continue importing"
    });
    let count = plan["imported"].as_array().unwrap().len();
    meta["detail"] = json!(format!("{count} pages imported"));
    // Compare the durable offset in the same transaction as page creation.
    // A failed write rolls the report back too, including on another server process.
    let save = |db: &rusqlite::Connection| {
        db.execute(
            "UPDATE agent_messages SET content='Document import', meta=?1, updated_ms=?2
         WHERE id=?3 AND chat_id=?4 AND json_extract(meta,'$.document_import.offset')=?5
         AND EXISTS (SELECT 1 FROM agent_chats WHERE id=?4 AND user_id=?6)",
            rusqlite::params![
                meta.to_string(),
                store.now_ms(),
                row,
                chat,
                start as i64,
                user
            ],
        )
    };
    if mutations.is_empty() {
        if store.with_conn(save).map_err(internal)? != 1 {
            return Err(stale());
        }
    } else {
        let mut changed = false;
        let ops = store
            .mutate_computed(&user, None, |db| {
                // Do not silently follow a parent that was moved into a different audience.
                let earlier: std::collections::HashMap<_, _> = previous
                    .iter()
                    .filter_map(|p| Some((p["id"].as_str()?, p)))
                    .collect();
                let mut checked = HashSet::new();
                for m in &mutations {
                    let mut cursor = m.data.get("parent_id").and_then(Value::as_str);
                    while let Some(id) = cursor {
                        let Some(old) = earlier.get(id) else { break };
                        if !checked.insert(id) {
                            break;
                        }
                        let prior = crate::store::read_row(db, &crate::documents::DOCUMENTS, id)?;
                        let valid = prior.as_ref().is_some_and(|page| {
                            page["parent_id"] == old["parent_id"]
                                && (page["parent_id"].is_string()
                                    || match &dest {
                                        Destination::Personal => {
                                            page["location"] == "personal"
                                                && page["creator_id"] == user
                                        }
                                        Destination::Workspace => page["location"] == "workspace",
                                        Destination::Team(t) => page["team_id"].as_str() == Some(t),
                                        Destination::Project(p) => {
                                            page["project_id"].as_str() == Some(p)
                                        }
                                        Destination::Under(_) => false,
                                    })
                        });
                        if !valid {
                            changed = true;
                            return Ok(vec![]);
                        }
                        cursor = old["parent_id"].as_str();
                    }
                }
                if save(db)? != 1 {
                    return Ok(vec![]);
                }
                Ok(mutations)
            })
            .map_err(|e| bad(e.message))?;
        if changed {
            return Err(error(
                StatusCode::CONFLICT,
                "An imported parent was moved or removed. Review the destination before importing again.",
            ));
        }
        if ops.is_empty() {
            return Err(stale());
        }
    }
    let updated = store.with_conn(|c| message(c, row)).map_err(internal)?;
    emit(
        store,
        &user,
        json!({"type":"message","chat_id":chat,"message":updated}),
    );
    Ok(Json(updated))
}
