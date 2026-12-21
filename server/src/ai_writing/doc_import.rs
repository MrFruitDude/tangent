//! Importing pages from other tools (DOC-16): a Notion export (Markdown & CSV zip), a Confluence
//! space export (HTML zip) or Google Docs downloads (a zipped Web page, Markdown, or a Drive
//! folder), turned into Tangent pages with a report of what did not come across.
//!
//! - **Pages.** Each exported page becomes a page; its place in the export's tree becomes its
//!   place among sub-pages (Notion: the folder beside a page; Confluence: the breadcrumbs;
//!   Google Drive: a folder becomes a parent page). Pages nest at most five levels
//!   ([`crate::documents::MAX_DEPTH`], the top page counting as level one): anything deeper is
//!   moved up to level five and named in the report.
//! - **Files.** Images and files the export carries are stored as Tangent files and embedded;
//!   links to the web stay links to the original. A file the export points at but doesn't carry
//!   is reported. Links between imported pages become links to the new pages.
//! - **Report.** Databases (Notion CSVs), comments, labels, colours, side-by-side sections
//!   (stacked), embeds and skipped files (Sheets, Slides, PDFs, Word files) are listed per page.
//! - **Where.** The pages go where the person says: My documents (private, the default, so
//!   they can be reviewed first), the workspace, a team or a project, or under a page they may
//!   edit. Everything is written by `Store::mutate` as that person in one write: it syncs, and
//!   the originals are untouched.
//!
//! Entry point: `POST /api/documents/import` (the app's "Import with agent" sheet), as the
//! person asking. Agent chat imports share the same placement and reporting via [`plan_pages`].
//! Files are stored before the pages are written (the pages embed their addresses); when the
//! write is refused, the files this import stored are removed again.

use super::html::{self, Cx, Node};
use super::zip;
use crate::Store;
use crate::store::Mutation;
use regex::Regex;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub const SOURCES: &[&str] = &["notion", "confluence", "google_docs"];
/// Most pages one import makes.
pub const MAX_PAGES: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct Page {
    /// The page's path in the export (its identity while importing).
    pub key: String,
    pub title: String,
    pub body: String,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Item {
    /// The page it concerns (its title), or none for the whole export.
    pub page: Option<String>,
    pub what: String,
}

#[derive(Debug, Default)]
pub struct Converted {
    pub pages: Vec<Page>,
    pub not_transferred: Vec<Item>,
    pub skipped: Vec<Item>,
    /// Files in the export, by path, for embedding.
    pub files: HashMap<String, Vec<u8>>,
    /// Paths whose links become plain text (already reported, such as databases).
    pub dropped: HashSet<String>,
}

static HASH_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+[0-9a-f]{32}$").expect("notion id"));
static MD_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(!?)\[([^\]]*)\]\(([^)\s]+)\)").expect("markdown link"));
static ASIDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<aside>\s*(.*?)\s*</aside>").expect("aside"));

fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file)
}

fn ext(path: &str) -> String {
    path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// Percent-decoding for paths written as links.
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `base`'s directory joined with a relative link, `..` resolved.
fn resolve(base_dir: &str, link: &str) -> String {
    let link = unescape(link.split(['#', '?']).next().unwrap_or(link));
    let mut parts: Vec<&str> = if base_dir.is_empty() { vec![] } else { base_dir.split('/').collect() };
    for p in link.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

fn notion_title(name: &str) -> String {
    HASH_SUFFIX.replace(name, "").trim().to_string()
}

/// Notion's "Markdown & CSV" export.
pub fn notion(entries: Vec<zip::Entry>) -> Converted {
    let mut c = Converted::default();
    let mds: HashSet<String> = entries.iter().filter(|e| ext(&e.name) == "md").map(|e| e.name.clone()).collect();
    let mut folders_needed: Vec<String> = vec![];
    for e in &entries {
        match ext(&e.name).as_str() {
            "md" => {
                let text = String::from_utf8_lossy(&e.data).replace("\r\n", "\n");
                let mut lines = text.lines();
                let first = lines.clone().next().unwrap_or_default();
                let (title, body) = match first.strip_prefix("# ") {
                    Some(t) => (t.trim().to_string(), lines.by_ref().skip(1).collect::<Vec<_>>().join("\n")),
                    None => (notion_title(stem(&e.name)), text.clone()),
                };
                let body = ASIDE.replace_all(body.trim(), |m: &regex::Captures| m[1].lines().map(|l| format!("> {}", l.trim())).collect::<Vec<_>>().join("\n")).into_owned();
                // The page beside the folder this page sits in is its parent: "A abc/B def.md" → "A abc.md".
                let dir = dir_of(&e.name);
                let parent = (!dir.is_empty()).then(|| format!("{dir}.md"));
                if let Some(p) = &parent
                    && !mds.contains(p)
                    && !folders_needed.contains(p)
                    && dir.contains(' ')
                {
                    folders_needed.push(p.clone());
                }
                let parent = parent.filter(|p| mds.contains(p) || folders_needed.contains(p));
                c.pages.push(Page { key: e.name.clone(), title: if title.is_empty() { "Untitled".into() } else { title }, body, parent });
            }
            "csv" => {
                let name = notion_title(stem(&e.name).trim_end_matches("_all"));
                c.dropped.insert(e.name.clone());
                if !e.name.ends_with("_all.csv") {
                    c.not_transferred.push(Item { page: None, what: format!("Database “{name}” (databases don't transfer; its rows aren't pages here)") });
                }
            }
            _ => {
                c.files.insert(e.name.clone(), e.data.clone());
            }
        }
    }
    // A folder of pages whose own page isn't in the export still groups them.
    for p in folders_needed {
        let dir = p.trim_end_matches(".md").to_string();
        let parent = Some(format!("{}.md", dir_of(&dir))).filter(|x| x != ".md" && mds.contains(x));
        c.pages.push(Page { key: p, title: notion_title(dir.rsplit('/').next().unwrap_or(&dir)), body: String::new(), parent });
    }
    c.not_transferred.push(Item { page: None, what: "Comments and page covers aren't part of a Notion export, so none came across".into() });
    c
}

fn page_title(doc: &Node) -> Option<String> {
    let t = doc.find(&|n: &Node| n.tag == "title")?.text_content();
    let t = t.split_once(" : ").map(|(_, t)| t.to_string()).unwrap_or(t);
    (!t.trim().is_empty()).then(|| t.trim().to_string())
}

/// A Confluence space exported as HTML.
pub fn confluence(entries: Vec<zip::Entry>) -> Converted {
    let mut c = Converted::default();
    let htmls: HashSet<String> = entries.iter().filter(|e| ext(&e.name) == "html").map(|e| e.name.clone()).collect();
    for e in entries {
        if ext(&e.name) != "html" {
            if !e.name.contains("/styles/") && !e.name.contains("images/icons/") {
                c.files.insert(e.name.clone(), e.data);
            }
            continue;
        }
        if stem(&e.name) == "index" {
            continue;
        }
        let doc = html::parse(&String::from_utf8_lossy(&e.data));
        let title = doc
            .find(&|n: &Node| n.attr("id") == Some("title-text"))
            .map(|n| n.text_content())
            .map(|t| t.split_once(" : ").map(|(_, t)| t.to_string()).unwrap_or(t))
            .or_else(|| page_title(&doc))
            .unwrap_or_else(|| stem(&e.name).replace(['-', '_'], " "));
        let main = doc.find(&|n: &Node| n.attr("id") == Some("main-content")).cloned().unwrap_or_else(|| doc.find(&|n: &Node| n.tag == "body").cloned().unwrap_or(doc.clone()));
        let mut cx = Cx::default();
        let body = html::to_markdown(&main, &mut cx);
        let dir = dir_of(&e.name).to_string();
        let mut crumbs: Vec<&Node> = vec![];
        if let Some(b) = doc.find(&|n: &Node| n.attr("id") == Some("breadcrumbs")) {
            b.find_all(&|n: &Node| n.tag == "a", &mut crumbs);
        }
        let parent = crumbs.last().and_then(|a| a.attr("href")).map(|h| resolve(&dir, h)).filter(|p| htmls.contains(p) && stem(p) != "index" && *p != e.name);
        let mut comments: Vec<&Node> = vec![];
        if let Some(s) = doc.find(&|n: &Node| n.attr("id") == Some("comments-section")) {
            s.find_all(&|n: &Node| n.has_class("comment"), &mut comments);
        }
        let mut labels: Vec<&Node> = vec![];
        doc.find_all(&|n: &Node| n.has_class("label") || n.has_class("aui-label"), &mut labels);
        let mut status: Vec<&Node> = vec![];
        main.find_all(&|n: &Node| n.has_class("status-macro"), &mut status);
        let mut lost = vec![];
        if !comments.is_empty() {
            lost.push(format!("{} comment{}", comments.len(), if comments.len() == 1 { "" } else { "s" }));
        }
        if !labels.is_empty() {
            lost.push(format!("labels ({})", labels.iter().map(|l| l.text_content()).collect::<Vec<_>>().join(", ")));
        }
        if !status.is_empty() || cx.colors > 0 {
            lost.push("text and status colours".into());
        }
        if cx.columns > 0 {
            lost.push("side-by-side sections (now one below the other)".into());
        }
        for embed in &cx.embeds {
            lost.push(format!("embedded content ({embed})"));
        }
        for what in lost {
            c.not_transferred.push(Item { page: Some(title.clone()), what });
        }
        c.pages.push(Page { key: e.name, title, body, parent });
    }
    c
}

/// Google Docs: a zipped Web page, Markdown, or a Drive folder download.
pub fn google_docs(entries: Vec<zip::Entry>) -> Converted {
    let mut c = Converted::default();
    let mut folders: HashSet<String> = HashSet::new();
    for e in entries {
        let key = e.name.clone();
        let dir = dir_of(&key).to_string();
        let kind = ext(&key);
        let parent_folder = || {
            // A doc's own image folder (a last folder named exactly "images") isn't a Drive
            // folder; "Product images" is.
            let d = dir.trim_end_matches('/');
            let d = if d == "images" { "" } else { d.strip_suffix("/images").unwrap_or(d) };
            (!d.is_empty()).then(|| d.to_string())
        };
        match kind.as_str() {
            "html" | "htm" => {
                let doc = html::parse(&String::from_utf8_lossy(&e.data));
                let title = page_title(&doc).unwrap_or_else(|| stem(&key).to_string());
                let mut body = doc.find(&|n: &Node| n.tag == "body").cloned().unwrap_or(doc.clone());
                // Comments sit at the end as footnote blocks linking back ("#cmnt_ref1").
                let mut comments = 0;
                body.children.retain(|n| {
                    let is = n.find(&|x: &Node| x.tag == "a" && x.attr("href").is_some_and(|h| h.starts_with("#cmnt_ref"))).is_some();
                    comments += is as usize;
                    !is
                });
                // The doc's own title paragraph repeats the page title.
                if let Some(first) = body.children.iter().position(|n| n.tag == "p" && n.has_class("title")) {
                    body.children.remove(first);
                }
                let mut cx = Cx::default();
                let md = html::to_markdown(&body, &mut cx);
                if comments > 0 {
                    c.not_transferred.push(Item { page: Some(title.clone()), what: format!("{comments} comment{}", if comments == 1 { "" } else { "s" }) });
                }
                for embed in &cx.embeds {
                    c.not_transferred.push(Item { page: Some(title.clone()), what: format!("embedded content ({embed})") });
                }
                let parent = parent_folder().map(|d| format!("{d}/"));
                if let Some(p) = &parent {
                    folders.insert(p.clone());
                }
                c.pages.push(Page { key, title, body: md, parent });
            }
            "md" | "markdown" | "txt" => {
                let text = String::from_utf8_lossy(&e.data).replace("\r\n", "\n");
                let (title, body) = match text.lines().next().and_then(|l| l.strip_prefix("# ")) {
                    Some(t) => (t.trim().to_string(), text.lines().skip(1).collect::<Vec<_>>().join("\n").trim().to_string()),
                    None => (stem(&key).to_string(), text.trim().to_string()),
                };
                let parent = parent_folder().map(|d| format!("{d}/"));
                if let Some(p) = &parent {
                    folders.insert(p.clone());
                }
                c.pages.push(Page { key, title, body, parent });
            }
            "xlsx" | "xls" | "ods" | "csv" => c.skipped.push(Item { page: None, what: format!("{} (spreadsheets are skipped)", key) }),
            "pptx" | "ppt" | "odp" => c.skipped.push(Item { page: None, what: format!("{} (presentations are skipped)", key) }),
            "pdf" => c.skipped.push(Item { page: None, what: format!("{} (PDFs are skipped)", key) }),
            "docx" | "doc" | "odt" | "rtf" => c.skipped.push(Item { page: None, what: format!("{} (download it as Web page or Markdown to import it)", key) }),
            _ => {
                c.files.insert(key, e.data);
            }
        }
    }
    // Drive folders become parent pages, nested like the folders.
    let mut all: Vec<String> = folders.into_iter().collect();
    let mut i = 0;
    while i < all.len() {
        let up = dir_of(all[i].trim_end_matches('/')).to_string();
        if !up.is_empty() && !all.contains(&format!("{up}/")) {
            all.push(format!("{up}/"));
        }
        i += 1;
    }
    all.sort();
    for f in all {
        let path = f.trim_end_matches('/');
        let up = dir_of(path);
        c.pages.push(Page { key: f.clone(), title: path.rsplit('/').next().unwrap_or(path).to_string(), body: String::new(), parent: (!up.is_empty()).then(|| format!("{up}/")) });
    }
    c.not_transferred.push(Item { page: None, what: "Equations and suggestions in Google Docs don't come across".into() });
    c
}

/// The export's files: a zip, or one Markdown or HTML file.
pub fn unpack(filename: &str, data: &[u8]) -> Result<Vec<zip::Entry>, String> {
    if zip::is_zip(data) {
        return zip::read(data);
    }
    match ext(filename).as_str() {
        "md" | "markdown" | "html" | "htm" | "txt" => Ok(vec![zip::Entry { name: filename.rsplit('/').next().unwrap_or(filename).to_string(), data: data.to_vec() }]),
        e => Err(format!("Tangent reads .zip exports, or one .md or .html file (got .{e})")),
    }
}

/// Which tool an export probably came from.
pub fn detect(entries: &[zip::Entry]) -> &'static str {
    if entries.iter().any(|e| HASH_SUFFIX.is_match(stem(&e.name))) {
        "notion"
    } else if entries.iter().any(|e| e.name.ends_with("index.html") || e.name.contains("/attachments/")) {
        "confluence"
    } else {
        "google_docs"
    }
}

/// Where the imported top pages go.
#[derive(Clone, Debug, PartialEq)]
pub enum Destination {
    Personal,
    Workspace,
    Team(String),
    Project(String),
    Under(String),
}

impl Destination {
    pub fn parse(v: &Json) -> Result<Destination, String> {
        let kind = v["kind"].as_str().or(v.as_str()).unwrap_or("personal");
        let id = || v["id"].as_str().map(str::to_string).filter(|s| !s.is_empty()).ok_or_else(|| format!("destination {kind} needs an id"));
        Ok(match kind {
            "personal" | "my_documents" => Destination::Personal,
            "workspace" => Destination::Workspace,
            "team" => Destination::Team(id()?),
            "project" => Destination::Project(id()?),
            "page" | "parent" => Destination::Under(id()?),
            k => return Err(format!("unknown destination {k}: use personal, workspace, team, project or page")),
        })
    }
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub source: String,
    pub pages: Vec<Json>,
    pub files: usize,
    pub not_transferred: Vec<Item>,
    pub moved_up: Vec<Item>,
    pub skipped: Vec<Item>,
}

fn mime_of(path: &str) -> &'static str {
    match ext(path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn m(entity: &str, id: &str, kind: &str, data: Map<String, Json>) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data }
}

/// Import an export as `user`.
pub fn run(store: &Store, user: &str, source: Option<&str>, filename: &str, data: &[u8], dest: &Destination) -> Result<Report, String> {
    let entries = unpack(filename, data)?;
    if entries.is_empty() {
        return Err("the export has no files".into());
    }
    let source = match source.filter(|s| !s.is_empty() && *s != "auto") {
        Some(s) if SOURCES.contains(&s) => s,
        Some(s) => return Err(format!("unknown source {s}: use notion, confluence or google_docs")),
        None => detect(&entries),
    };
    let conv = match source {
        "notion" => notion(entries),
        "confluence" => confluence(entries),
        _ => google_docs(entries),
    };
    let batch = plan_pages(store, user, source, conv, dest, None)?;
    if let Err(e) = store.mutate(user, None, &batch.mutations) {
        discard_files(store, &batch.saved);
        return Err(e.message);
    }
    Ok(batch.report)
}

pub(crate) struct Batch {
    pub report: Report,
    pub mutations: Vec<Mutation>,
    saved: Vec<(String, String)>,
}

/// Use the same access, nesting and link conversion for exports and chat imports.
/// Only chat imports supply previous pages, from the server's persisted report.
pub(crate) fn plan_pages(store: &Store, user: &str, source: &str, mut conv: Converted, dest: &Destination, previous: Option<&[Json]>) -> Result<Batch, String> {
    if conv.pages.is_empty() {
        return Err("no pages in the export".into());
    }
    if conv.pages.len() > MAX_PAGES {
        return Err(format!("the export has more than {MAX_PAGES} pages; import it in parts"));
    }
    // Where the top pages go, and how deep they start.
    let start_depth = store
        .with_conn(|c| -> rusqlite::Result<Result<usize, String>> {
            let guest = crate::auth::role_of(c, user)?.is_none_or(|r| r == "guest");
            match dest {
                Destination::Personal => Ok(Ok(1)),
                Destination::Workspace if guest => Ok(Err("guests can't add pages to the workspace".into())),
                Destination::Workspace => Ok(Ok(1)),
                Destination::Team(t) => Ok(if crate::access::Access::for_user(c, user)?.sees_team(t) { Ok(1) } else { Err("no such team".into()) }),
                Destination::Project(p) => {
                    let row = crate::store::read_row(c, &crate::schema::PROJECTS, p)?;
                    Ok(match row {
                        Some(r) if crate::access::Access::for_user(c, user)?.sees_row(c, "projects", &r)? => Ok(1),
                        _ => Err("no such project".into()),
                    })
                }
                Destination::Under(d) => {
                    let row = crate::store::read_row(c, &crate::documents::DOCUMENTS, d)?;
                    let Some(r) = row else { return Ok(Err("no such page".into())) };
                    if !crate::documents::rights(c, user, &r)?.1 {
                        return Ok(Err("you can't add pages under that page".into()));
                    }
                    let mut depth = 1;
                    let mut cur = r["parent_id"].as_str().map(str::to_string);
                    while let Some(p) = cur {
                        depth += 1;
                        cur = crate::store::read_row(c, &crate::documents::DOCUMENTS, &p)?.and_then(|r| r["parent_id"].as_str().map(str::to_string));
                    }
                    Ok(Ok(depth + 1))
                }
            }
        })
        .map_err(|e| e.to_string())??;
    if start_depth > crate::documents::MAX_DEPTH {
        return Err("that page is already five levels deep".into());
    }
    // Ids, depth and the five-level limit.
    let prior: HashMap<&str, &str> = previous.unwrap_or_default().iter()
        .filter_map(|p| Some((p["id"].as_str()?, p["source_key"].as_str()?))).collect();
    let keys: HashSet<String> = conv.pages.iter().map(|p| p.key.clone()).chain(prior.values().map(|k| k.to_string())).collect();
    for p in conv.pages.iter_mut() {
        if p.parent.as_ref().is_some_and(|x| !keys.contains(x) || *x == p.key) {
            p.parent = None;
        }
    }
    let mut ids: HashMap<String, String> = conv.pages.iter().map(|p| (p.key.clone(), uuid::Uuid::new_v4().to_string())).collect();
    let mut parent_of: HashMap<String, Option<String>> = conv.pages.iter().map(|p| (p.key.clone(), p.parent.clone())).collect();
    for old in previous.unwrap_or_default() {
        if let (Some(id), Some(key)) = (old["id"].as_str(), old["source_key"].as_str()) {
            ids.insert(key.to_owned(), id.to_owned());
            let parent = old["parent_id"].as_str().and_then(|pid| prior.get(pid)).map(|v| v.to_string());
            parent_of.insert(key.to_owned(), parent);
        }
    }
    let chain = |key: &str| -> Vec<String> {
        let mut out = vec![];
        let mut cur = parent_of.get(key).cloned().flatten();
        while let Some(k) = cur {
            if out.contains(&k) || out.len() > MAX_PAGES {
                break;
            }
            out.push(k.clone());
            cur = parent_of.get(&k).cloned().flatten();
        }
        out.reverse();
        out
    };
    let mut report = Report { source: source.into(), ..Default::default() };
    let max_rel = crate::documents::MAX_DEPTH - start_depth; // levels below the top page
    let mut placed: Vec<(Page, Option<String>, usize)> = vec![];
    for p in &conv.pages {
        let ancestors = chain(&p.key);
        let (parent, depth) = if ancestors.len() > max_rel {
            let keep = &ancestors[..max_rel];
            report.moved_up.push(Item { page: Some(p.title.clone()), what: format!("moved up from level {} to level {}", ancestors.len() + start_depth, crate::documents::MAX_DEPTH) });
            (keep.last().cloned(), keep.len())
        } else {
            (ancestors.last().cloned(), ancestors.len())
        };
        placed.push((p.clone(), parent, depth));
    }
    placed.sort_by_key(|(_, _, d)| *d);
    // Files and links, per page.
    let mut stored: HashMap<String, String> = HashMap::new();
    let mut saved: Vec<(String, String)> = vec![]; // (file id, sha256), to remove on a refusal
    let mut mutations = vec![];
    for (i, (p, parent, _)) in placed.iter().enumerate() {
        let base = dir_of(&p.key).to_string();
        let mut missing: Vec<String> = vec![];
        let body = MD_LINK
            .replace_all(&p.body, |cap: &regex::Captures| {
                let (bang, text, target) = (&cap[1], &cap[2], &cap[3]);
                if target.starts_with("http://") || target.starts_with("https://") || target.starts_with("mailto:") || target.starts_with("tangent://") || target.starts_with('#') {
                    return cap[0].to_string();
                }
                let path = resolve(&base, target);
                if conv.dropped.contains(&path) {
                    return text.to_string();
                }
                if let Some(id) = ids.get(&path) {
                    return format!("[{text}]({})", crate::documents::link(id));
                }
                if let Some(bytes) = conv.files.get(&path) {
                    let url = match stored.get(&path) {
                        Some(u) => u.clone(),
                        None => match crate::files::save(store, bytes, mime_of(&path), path.rsplit('/').next().unwrap_or(&path), Some(user)) {
                            Ok(v) => {
                                let u = v["url"].as_str().unwrap_or_default().to_string();
                                stored.insert(path.clone(), u.clone());
                                saved.push((v["id"].as_str().unwrap_or_default().to_string(), v["sha256"].as_str().unwrap_or_default().to_string()));
                                u
                            }
                            Err((_, why)) => {
                                missing.push(format!("“{}” ({why})", path.rsplit('/').next().unwrap_or(&path)));
                                return text.to_string();
                            }
                        },
                    };
                    return format!("{bang}[{text}]({url})");
                }
                missing.push(format!("“{}”", unescape(target)));
                if text.is_empty() { String::new() } else { text.to_string() }
            })
            .into_owned();
        for f in missing {
            report.not_transferred.push(Item { page: Some(p.title.clone()), what: format!("file {f} wasn't in the export") });
        }
        let id = &ids[&p.key];
        let mut data = Map::new();
        data.insert("title".into(), json!(p.title.chars().take(255).collect::<String>()));
        data.insert("body".into(), json!(body));
        data.insert("sort_order".into(), json!(i as f64));
        match parent {
            Some(k) => {
                data.insert("parent_id".into(), json!(ids[k]));
            }
            None => match dest {
                Destination::Personal => {}
                Destination::Workspace => {
                    data.insert("workspace".into(), json!(true));
                }
                Destination::Team(t) => {
                    data.insert("team_id".into(), json!(t));
                }
                Destination::Project(pr) => {
                    data.insert("project_id".into(), json!(pr));
                }
                Destination::Under(d) => {
                    data.insert("parent_id".into(), json!(d));
                }
            },
        }
        let mut page = json!({ "id": id, "title": p.title, "parent_id": data.get("parent_id").cloned().unwrap_or(Json::Null) });
        if previous.is_some() { page["source_key"] = json!(p.key); }
        report.pages.push(page);
        mutations.push(m("documents", id, "create", data));
    }
    report.files = stored.len();
    report.not_transferred.extend(conv.not_transferred);
    report.skipped.extend(conv.skipped);
    Ok(Batch { report, mutations, saved })
}

/// Remove files an import stored for pages that were never written: their rows, and each blob
/// no other file shares.
fn discard_files(store: &Store, saved: &[(String, String)]) {
    if saved.is_empty() {
        return;
    }
    let blobs: Vec<String> = store
        .with_conn(|c| -> rusqlite::Result<Vec<String>> {
            let mut gone = vec![];
            for (id, sha) in saved {
                c.execute("DELETE FROM files WHERE id = ?1", [id])?;
                let shared: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM files WHERE sha256 = ?1)", [sha], |r| r.get(0))?;
                if !shared && !gone.contains(sha) {
                    gone.push(sha.clone());
                }
            }
            Ok(gone)
        })
        .unwrap_or_default();
    if let Some(dir) = store.files_dir() {
        crate::files::remove_blobs(&dir, &blobs, store.file_key());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_resolve_against_the_page_folder() {
        assert_eq!(resolve("Space/Team abc", "../img%20one.png"), "Space/img one.png");
        assert_eq!(resolve("", "Child%20def.md#x"), "Child def.md");
        assert_eq!(notion_title("Roadmap 0123456789abcdef0123456789abcdef"), "Roadmap");
    }

    #[test]
    fn drive_folders_ending_in_images_keep_their_names() {
        let e = |name: &str| zip::Entry { name: name.into(), data: b"# Spec\n\nText".to_vec() };
        let c = google_docs(vec![e("Product images/Spec.md"), e("Team/images/Note.md"), e("images/Loose.md"), e("Top.md")]);
        let parents: Vec<(String, Option<String>)> = c.pages.iter().map(|p| (p.key.clone(), p.parent.clone())).collect();
        assert!(parents.contains(&("Product images/Spec.md".into(), Some("Product images/".into()))), "{parents:?}");
        assert!(parents.contains(&("Team/images/Note.md".into(), Some("Team/".into()))), "a doc's own images folder isn't a Drive folder: {parents:?}");
        assert!(parents.contains(&("images/Loose.md".into(), None)), "{parents:?}");
        assert!(parents.contains(&("Top.md".into(), None)), "{parents:?}");
    }
}

/// `POST /api/documents/import {source?, filename, data (base64) | file_id, destination?}`.
pub async fn route(axum::extract::State(state): axum::extract::State<crate::compat::CompatState>, headers: axum::http::HeaderMap, bytes: axum::body::Bytes) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use base64::Engine;
    let store = &state.store;
    let user = match crate::auth::signed_in(store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: Json = serde_json::from_slice(&bytes).unwrap_or(Json::Null);
    if !b.is_object() {
        return crate::auth::error(StatusCode::BAD_REQUEST, "body must be a JSON object");
    }
    let (filename, data) = if let Some(d) = b["data"].as_str() {
        match base64::engine::general_purpose::STANDARD.decode(d.trim()) {
            Ok(v) => (b["filename"].as_str().unwrap_or("export.zip").to_string(), v),
            Err(_) => return crate::auth::error(StatusCode::BAD_REQUEST, "data must be base64"),
        }
    } else if let Some(f) = b["file_id"].as_str() {
        let row: Option<(String, String, Option<String>)> = store.with_conn(|c| {
            c.query_row("SELECT sha256, filename, uploader_id FROM files WHERE id = ?1", [f], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()
        });
        match row {
            Some((sha, name, Some(up))) if up == user => match crate::files::read_blob(store, &sha) {
                Some(v) => (name, v),
                None => return crate::auth::error(StatusCode::NOT_FOUND, "no such file"),
            },
            _ => return crate::auth::error(StatusCode::NOT_FOUND, "no such file"),
        }
    } else {
        return crate::auth::error(StatusCode::BAD_REQUEST, "send the export as data (base64) or file_id");
    };
    if data.len() > super::MAX_IMPORT {
        return crate::auth::error(StatusCode::PAYLOAD_TOO_LARGE, "exports can be at most 40 MB; import it in parts");
    }
    let dest = match Destination::parse(&b["destination"]) {
        Ok(d) => d,
        Err(m) => return crate::auth::error(StatusCode::BAD_REQUEST, m),
    };
    if let Err(m) = super::may_use(store, &user) {
        return crate::auth::error(StatusCode::FORBIDDEN, m);
    }
    match run(store, &user, b["source"].as_str(), &filename, &data, &dest) {
        Ok(r) => (StatusCode::OK, axum::Json(serde_json::to_value(&r).unwrap_or(Json::Null))).into_response(),
        Err(m) if m == "no such team" || m == "no such project" || m == "no such page" => crate::auth::error(StatusCode::NOT_FOUND, m),
        Err(m) => crate::auth::error(StatusCode::BAD_REQUEST, m),
    }
}
