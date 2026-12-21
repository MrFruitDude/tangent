//! Jira text formats and Markdown (INT-32).
//!
//! - Jira Cloud (REST v3) writes rich text as the Atlassian Document Format: a JSON tree of
//!   block nodes (`paragraph`, `heading`, `bulletList`, `orderedList`, `codeBlock`,
//!   `blockquote`, `rule`) holding inline `text` nodes with marks (`strong`, `em`, `code`,
//!   `strike`, `link`), plus `hardBreak`, `mention`, `emoji` and `inlineCard`.
//! - Jira Server and Data Center (REST v2) use wiki markup; reading reuses the importer's
//!   `wiki_to_markdown`, and `markdown_to_wiki` writes it.
//!
//! Both directions cover what issue descriptions and comments use. Unknown ADF nodes keep their
//! text, so nothing a person wrote is dropped.

use serde_json::{Value as Json, json};

// ---- ADF -> Markdown ---------------------------------------------------------------------------

pub fn adf_to_markdown(doc: &Json) -> String {
    if let Some(s) = doc.as_str() {
        // A v2 payload (wiki markup) where ADF was expected.
        return crate::imports::jira::wiki_to_markdown(s);
    }
    let mut blocks = vec![];
    for node in doc["content"].as_array().into_iter().flatten() {
        if let Some(b) = block(node, 0) {
            blocks.push(b);
        }
    }
    blocks.join("\n\n").trim().to_string()
}

fn children(node: &Json) -> impl Iterator<Item = &Json> {
    node["content"].as_array().into_iter().flatten()
}

fn block(node: &Json, depth: usize) -> Option<String> {
    let kind = node["type"].as_str().unwrap_or_default();
    Some(match kind {
        "paragraph" => inline_all(node),
        "heading" => {
            let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6) as usize;
            format!("{} {}", "#".repeat(level), inline_all(node))
        }
        "bulletList" | "orderedList" => list(node, depth, kind == "orderedList"),
        "codeBlock" => {
            let lang = node["attrs"]["language"].as_str().unwrap_or_default();
            let text: String = children(node).filter_map(|t| t["text"].as_str()).collect();
            format!("```{lang}\n{text}\n```")
        }
        "blockquote" => {
            let inner: Vec<String> = children(node).filter_map(|b| block(b, depth)).collect();
            inner.join("\n\n").lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n")
        }
        "rule" => "---".to_string(),
        "panel" | "expand" | "nestedExpand" | "layoutSection" | "layoutColumn" => {
            let inner: Vec<String> = children(node).filter_map(|b| block(b, depth)).collect();
            inner.join("\n\n")
        }
        "mediaSingle" | "mediaGroup" => return None,
        _ => {
            let text = inline_all(node);
            if text.is_empty() {
                return None;
            }
            text
        }
    })
}

fn list(node: &Json, depth: usize, ordered: bool) -> String {
    let indent = "  ".repeat(depth);
    let mut out = vec![];
    for (i, item) in children(node).enumerate() {
        let marker = if ordered { format!("{}.", i + 1) } else { "-".to_string() };
        let mut first = true;
        for child in children(item) {
            let kind = child["type"].as_str().unwrap_or_default();
            if kind == "bulletList" || kind == "orderedList" {
                out.push(list(child, depth + 1, kind == "orderedList"));
            } else if let Some(text) = block(child, depth + 1) {
                if first {
                    out.push(format!("{indent}{marker} {text}"));
                    first = false;
                } else {
                    out.push(format!("{indent}  {text}"));
                }
            }
        }
        if first {
            out.push(format!("{indent}{marker} "));
        }
    }
    out.join("\n")
}

fn inline_all(node: &Json) -> String {
    children(node).map(inline).collect()
}

fn inline(node: &Json) -> String {
    match node["type"].as_str().unwrap_or_default() {
        "text" => {
            let mut t = node["text"].as_str().unwrap_or_default().to_string();
            let marks: Vec<&Json> = node["marks"].as_array().into_iter().flatten().collect();
            let has = |k: &str| marks.iter().any(|m| m["type"] == k);
            if has("code") {
                t = format!("`{t}`");
            } else {
                if has("strong") {
                    t = format!("**{t}**");
                }
                if has("em") {
                    t = format!("*{t}*");
                }
                if has("strike") {
                    t = format!("~~{t}~~");
                }
            }
            if let Some(href) = marks.iter().find(|m| m["type"] == "link").and_then(|m| m["attrs"]["href"].as_str()) {
                t = format!("[{t}]({href})");
            }
            t
        }
        "hardBreak" => "\n".into(),
        "mention" => node["attrs"]["text"].as_str().map(|s| if s.starts_with('@') { s.to_string() } else { format!("@{s}") }).unwrap_or_default(),
        "emoji" => node["attrs"]["text"].as_str().or(node["attrs"]["shortName"].as_str()).unwrap_or_default().to_string(),
        "inlineCard" | "blockCard" => node["attrs"]["url"].as_str().unwrap_or_default().to_string(),
        _ => inline_all(node),
    }
}

// ---- Markdown -> ADF ---------------------------------------------------------------------------

/// Markdown to an ADF document: headings, paragraphs, bullet and numbered lists (nested by two
/// spaces), fenced code, quotes, rules, and inline bold, italics, strike, code and links.
pub fn markdown_to_adf(md: &str) -> Json {
    let lines: Vec<&str> = md.lines().collect();
    let content = blocks_of(&lines);
    json!({ "type": "doc", "version": 1, "content": content })
}

fn blocks_of(lines: &[&str]) -> Vec<Json> {
    let mut out = vec![];
    let mut i = 0;
    let mut para: Vec<&str> = vec![];
    let flush = |para: &mut Vec<&str>, out: &mut Vec<Json>| {
        if !para.is_empty() {
            out.push(json!({ "type": "paragraph", "content": inline_md(&para.join("\n")) }));
            para.clear();
        }
    };
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim_start();
        if t.is_empty() {
            flush(&mut para, &mut out);
            i += 1;
            continue;
        }
        if let Some(lang) = t.strip_prefix("```") {
            flush(&mut para, &mut out);
            let mut code = vec![];
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            i += 1;
            let mut node = json!({ "type": "codeBlock", "content": [{ "type": "text", "text": code.join("\n") }] });
            if !lang.trim().is_empty() {
                node["attrs"] = json!({ "language": lang.trim() });
            }
            if code.is_empty() {
                node["content"] = json!([]);
            }
            out.push(node);
            continue;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            flush(&mut para, &mut out);
            out.push(json!({ "type": "heading", "attrs": { "level": hashes }, "content": inline_md(t[hashes..].trim()) }));
            i += 1;
            continue;
        }
        if t == "---" || t == "***" || t == "___" {
            flush(&mut para, &mut out);
            out.push(json!({ "type": "rule" }));
            i += 1;
            continue;
        }
        if t.starts_with('>') {
            flush(&mut para, &mut out);
            let mut inner = vec![];
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                let l = lines[i].trim_start().trim_start_matches('>');
                inner.push(l.strip_prefix(' ').unwrap_or(l));
                i += 1;
            }
            out.push(json!({ "type": "blockquote", "content": blocks_of(&inner) }));
            continue;
        }
        if list_marker(line).is_some() {
            flush(&mut para, &mut out);
            let start = i;
            while i < lines.len() && (list_marker(lines[i]).is_some() || (lines[i].starts_with("  ") && !lines[i].trim().is_empty())) {
                i += 1;
            }
            out.push(list_md(&lines[start..i], 0));
            continue;
        }
        para.push(line);
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

/// (indent in spaces, ordered, the text after the marker).
fn list_marker(line: &str) -> Option<(usize, bool, &str)> {
    let indent = line.len() - line.trim_start().len();
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
        return Some((indent, false, rest));
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && t[digits..].starts_with(". ") {
        return Some((indent, true, &t[digits + 2..]));
    }
    None
}

fn list_md(lines: &[&str], base: usize) -> Json {
    let ordered = lines.first().and_then(|l| list_marker(l)).is_some_and(|(_, o, _)| o);
    let mut items: Vec<Json> = vec![];
    let mut i = 0;
    while i < lines.len() {
        let Some((indent, _, text)) = list_marker(lines[i]) else {
            i += 1;
            continue;
        };
        if indent > base {
            i += 1;
            continue;
        }
        let mut content = vec![json!({ "type": "paragraph", "content": inline_md(text) })];
        let start = i + 1;
        let mut j = start;
        while j < lines.len() && list_marker(lines[j]).is_none_or(|(ind, _, _)| ind > base) {
            j += 1;
        }
        if j > start {
            let nested: Vec<&str> = lines[start..j].to_vec();
            content.push(list_md(&nested, base + 2));
        }
        items.push(json!({ "type": "listItem", "content": content }));
        i = j;
    }
    json!({ "type": if ordered { "orderedList" } else { "bulletList" }, "content": items })
}

/// Inline Markdown to ADF text nodes.
fn inline_md(s: &str) -> Vec<Json> {
    let mut out: Vec<Json> = vec![];
    for (n, line) in s.split('\n').enumerate() {
        if n > 0 {
            out.push(json!({ "type": "hardBreak" }));
        }
        spans(line, &[], &mut out);
    }
    out.retain(|n| n["type"] != "text" || n["text"].as_str().is_some_and(|t| !t.is_empty()));
    out
}

fn text_node(text: &str, marks: &[Json]) -> Json {
    let mut n = json!({ "type": "text", "text": text });
    if !marks.is_empty() {
        n["marks"] = json!(marks);
    }
    n
}

/// Split `s` into marked runs. Handles `code`, [links](url), **bold**, ~~strike~~ and *em*/_em_.
fn spans(s: &str, marks: &[Json], out: &mut Vec<Json>) {
    let mut plain = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        let found = if let Some(r) = rest.strip_prefix('`') {
            r.find('`').map(|end| (vec![json!({"type": "code"})], &r[..end], &r[end + 1..], true))
        } else if let Some(r) = rest.strip_prefix('[') {
            r.find("](").and_then(|mid| r[mid + 2..].find(')').map(|end| (mid, end))).map(|(mid, end)| {
                let href = &r[mid + 2..mid + 2 + end];
                (vec![json!({"type": "link", "attrs": {"href": href}})], &r[..mid], &r[mid + 3 + end..], false)
            })
        } else if let Some(r) = rest.strip_prefix("**") {
            r.find("**").filter(|e| *e > 0).map(|end| (vec![json!({"type": "strong"})], &r[..end], &r[end + 2..], false))
        } else if let Some(r) = rest.strip_prefix("~~") {
            r.find("~~").filter(|e| *e > 0).map(|end| (vec![json!({"type": "strike"})], &r[..end], &r[end + 2..], false))
        } else if let Some(r) = rest.strip_prefix('*').or_else(|| rest.strip_prefix('_')) {
            let close = rest.chars().next().unwrap_or('*');
            r.find(close).filter(|e| *e > 0).map(|end| (vec![json!({"type": "em"})], &r[..end], &r[end + 1..], false))
        } else {
            None
        };
        match found {
            Some((mark, inner, after, literal)) => {
                if !plain.is_empty() {
                    out.push(text_node(&plain, marks));
                    plain.clear();
                }
                let mut all = marks.to_vec();
                all.extend(mark);
                if literal {
                    out.push(text_node(inner, &all));
                } else {
                    spans(inner, &all, out);
                }
                rest = after;
            }
            None => {
                let ch = rest.chars().next().unwrap_or(' ');
                plain.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    if !plain.is_empty() {
        out.push(text_node(&plain, marks));
    }
}

// ---- Markdown -> wiki (Jira Server) -------------------------------------------------------------

pub fn markdown_to_wiki(md: &str) -> String {
    let link = regex::Regex::new(r"\[([^\]]+)\]\(([^)]+)\)").expect("regex");
    let code = regex::Regex::new(r"`([^`]+)`").expect("regex");
    let bold = regex::Regex::new(r"\*\*([^*]+)\*\*").expect("regex");
    let italic = regex::Regex::new(r"(^|[^*])\*([^*\n]+)\*").expect("regex");
    let mut out = vec![];
    let mut in_code = false;
    for line in md.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            out.push("{code}".to_string());
            in_code = !in_code;
            continue;
        }
        if in_code {
            out.push(line.to_string());
            continue;
        }
        let indent = (line.len() - t.len()) / 2;
        let hashes = t.chars().take_while(|c| *c == '#').count();
        let (prefix, body) = if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            (format!("h{hashes}. "), t[hashes..].trim().to_string())
        } else if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            (format!("{} ", "*".repeat(indent + 1)), r.to_string())
        } else if let Some((_, true, r)) = list_marker(line) {
            (format!("{} ", "#".repeat(indent + 1)), r.to_string())
        } else if let Some(r) = t.strip_prefix("> ") {
            ("bq. ".to_string(), r.to_string())
        } else {
            (String::new(), line.to_string())
        };
        let mut l = link.replace_all(&body, "[$1|$2]").into_owned();
        l = code.replace_all(&l, "{{$1}}").into_owned();
        l = italic.replace_all(&l, "${1}_${2}_").into_owned();
        l = bold.replace_all(&l, "*$1*").into_owned();
        out.push(format!("{prefix}{l}"));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adf_reads_as_markdown() {
        let doc = json!({"type": "doc", "version": 1, "content": [
            {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Steps"}]},
            {"type": "paragraph", "content": [
                {"type": "text", "text": "Open "},
                {"type": "text", "text": "Billing", "marks": [{"type": "strong"}]},
                {"type": "text", "text": " and see "},
                {"type": "text", "text": "the docs", "marks": [{"type": "link", "attrs": {"href": "https://x.test"}}]},
                {"type": "hardBreak"},
                {"type": "text", "text": "rate()", "marks": [{"type": "code"}]}
            ]},
            {"type": "bulletList", "content": [
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "one"}]},
                    {"type": "orderedList", "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "inner"}]}]}]}]},
                {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "two", "marks": [{"type": "em"}]}]}]}
            ]},
            {"type": "codeBlock", "attrs": {"language": "rust"}, "content": [{"type": "text", "text": "let a = 1;"}]},
            {"type": "blockquote", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "quoted"}]}]},
            {"type": "rule"},
            {"type": "paragraph", "content": [{"type": "mention", "attrs": {"id": "a1", "text": "@Alice"}}, {"type": "text", "text": " please look"}]}
        ]});
        assert_eq!(
            adf_to_markdown(&doc),
            "## Steps\n\nOpen **Billing** and see [the docs](https://x.test)\n`rate()`\n\n- one\n  1. inner\n- *two*\n\n```rust\nlet a = 1;\n```\n\n> quoted\n\n---\n\n@Alice please look"
        );
    }

    #[test]
    fn markdown_round_trips_through_adf() {
        let md = "## Steps\n\nOpen **Billing** and see [the docs](https://x.test)\n`rate()` is *slow* and ~~fast~~\n\n- one\n  - inner\n- two\n\n1. first\n2. second\n\n```rust\nlet a = 1;\n```\n\n> quoted\n\n---";
        let adf = markdown_to_adf(md);
        assert_eq!(adf["type"], "doc");
        assert_eq!(adf["content"][1]["content"][1], json!({"type": "text", "text": "Billing", "marks": [{"type": "strong"}]}));
        assert_eq!(adf["content"][1]["content"][3]["marks"][0]["attrs"]["href"], "https://x.test");
        assert_eq!(adf["content"][2]["content"][0]["content"][1]["type"], "bulletList", "nested list");
        assert_eq!(adf["content"][3]["type"], "orderedList");
        assert_eq!(adf["content"][4]["attrs"]["language"], "rust");
        assert_eq!(adf_to_markdown(&adf), md);
    }

    #[test]
    fn markdown_writes_wiki_for_jira_server() {
        assert_eq!(markdown_to_wiki("## Steps\n- one **bold**\n  - nested\n1. first\n[docs](https://x.test) `code` *em*\n```\nlet a = 1;\n```"), "h2. Steps\n* one *bold*\n** nested\n# first\n[docs|https://x.test] {{code}} _em_\n{code}\nlet a = 1;\n{code}");
    }
}
