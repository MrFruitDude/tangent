//! A tolerant HTML reader and an HTML → Markdown writer for imported pages (DOC-16). It reads
//! what Confluence and Google Docs write into their exports: headings, paragraphs, emphasis
//! (tags or inline `font-weight`/`font-style`), links, images, lists (task lists too), quotes,
//! code, tables and rules. What Markdown can't carry is counted in [`Cx`] for the import report.

use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Node {
    /// Lower-case tag name; empty for text and for the document root.
    pub tag: String,
    pub attrs: HashMap<String, String>,
    pub text: Option<String>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs.get(k).map(String::as_str)
    }
    pub fn has_class(&self, c: &str) -> bool {
        self.attr("class").is_some_and(|v| v.split_whitespace().any(|x| x == c))
    }
    /// The first node (depth first, this one included) that matches.
    pub fn find(&self, f: &dyn Fn(&Node) -> bool) -> Option<&Node> {
        if f(self) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(f))
    }
    pub fn find_all<'a>(&'a self, f: &dyn Fn(&Node) -> bool, out: &mut Vec<&'a Node>) {
        if f(self) {
            out.push(self);
        }
        for c in &self.children {
            c.find_all(f, out);
        }
    }
    /// All text inside, whitespace collapsed.
    pub fn text_content(&self) -> String {
        let mut s = String::new();
        fn walk(n: &Node, s: &mut String) {
            if let Some(t) = &n.text {
                s.push_str(t);
            }
            for c in &n.children {
                walk(c, s);
            }
        }
        walk(self, &mut s);
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

const VOID: &[&str] = &["br", "img", "hr", "meta", "link", "input", "col", "area", "base", "wbr", "source", "embed", "param", "track"];
const RAW: &[&str] = &["script", "style", "title", "textarea"];

/// Decode character references.
pub fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[..rest.len().min(12)].find(';');
        let Some(end) = end else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let ch = if let Some(n) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            u32::from_str_radix(n, 16).ok().and_then(char::from_u32).map(String::from)
        } else if let Some(n) = name.strip_prefix('#') {
            n.parse::<u32>().ok().and_then(char::from_u32).map(String::from)
        } else {
            match name {
                "amp" => Some("&"),
                "lt" => Some("<"),
                "gt" => Some(">"),
                "quot" => Some("\""),
                "apos" => Some("'"),
                "nbsp" => Some(" "),
                "rsquo" => Some("’"),
                "lsquo" => Some("‘"),
                "rdquo" => Some("”"),
                "ldquo" => Some("“"),
                "mdash" => Some("—"),
                "ndash" => Some("–"),
                "hellip" => Some("…"),
                "copy" => Some("©"),
                "bull" => Some("•"),
                _ => None,
            }
            .map(String::from)
        };
        match ch {
            Some(c) => {
                out.push_str(&c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_attrs(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let key = s[start..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let vs = i + 1;
                i = vs;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                val = decode(&s[vs..i.min(s.len())]);
                i += 1;
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() {
                    i += 1;
                }
                val = decode(&s[vs..i]);
            }
        }
        out.insert(key, val);
    }
    out
}

/// Parse a document into a tree (the root has an empty tag).
pub fn parse(html: &str) -> Node {
    let mut stack: Vec<Node> = vec![Node::default()];
    let mut rest = html;
    fn close(stack: &mut Vec<Node>, tag: &str) {
        if let Some(pos) = stack.iter().rposition(|n| n.tag == tag) {
            if pos == 0 {
                return;
            }
            while stack.len() > pos {
                let n = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(n);
            }
        }
    }
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            stack.last_mut().unwrap().children.push(Node { text: Some(decode(rest)), ..Default::default() });
            break;
        };
        if lt > 0 {
            stack.last_mut().unwrap().children.push(Node { text: Some(decode(&rest[..lt])), ..Default::default() });
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|e| &rest[e + 3..]).unwrap_or("");
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map(|e| &rest[e + 1..]).unwrap_or("");
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let inner = &rest[1..gt];
        rest = &rest[gt + 1..];
        if let Some(name) = inner.strip_prefix('/') {
            close(&mut stack, &name.trim().to_ascii_lowercase());
            continue;
        }
        let name_end = inner.find(|c: char| c.is_ascii_whitespace() || c == '/').unwrap_or(inner.len());
        let tag = inner[..name_end].to_ascii_lowercase();
        if tag.is_empty() || !tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            stack.last_mut().unwrap().children.push(Node { text: Some(format!("<{inner}>")), ..Default::default() });
            continue;
        }
        let attrs = parse_attrs(&inner[name_end..]);
        if RAW.contains(&tag.as_str()) {
            let end = format!("</{tag}");
            let lower = rest.to_ascii_lowercase();
            let (body, after) = match lower.find(&end) {
                Some(e) => (&rest[..e], rest[e..].find('>').map(|g| &rest[e + g + 1..]).unwrap_or("")),
                None => (rest, ""),
            };
            stack.last_mut().unwrap().children.push(Node { tag, attrs, text: None, children: vec![Node { text: Some(decode(body)), ..Default::default() }] });
            rest = after;
            continue;
        }
        // A new paragraph or list item ends an open one.
        if matches!(tag.as_str(), "p" | "li" | "tr" | "td" | "th") {
            let stop: &[&str] = match tag.as_str() {
                "li" => &["ul", "ol"],
                "tr" => &["table", "tbody", "thead"],
                "td" | "th" => &["tr", "table"],
                _ => &["div", "td", "th", "li", "blockquote", "body"],
            };
            if let Some(pos) = stack.iter().rposition(|n| n.tag == tag || stop.contains(&n.tag.as_str()))
                && stack[pos].tag == tag
                && pos > 0
            {
                close(&mut stack, &tag);
            }
        }
        let node = Node { tag: tag.clone(), attrs, text: None, children: vec![] };
        if VOID.contains(&tag.as_str()) || inner.trim_end().ends_with('/') {
            stack.last_mut().unwrap().children.push(node);
        } else {
            stack.push(node);
        }
    }
    while stack.len() > 1 {
        let n = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(n);
    }
    stack.pop().unwrap()
}

/// What a conversion left behind, for the report.
#[derive(Debug, Default)]
pub struct Cx {
    pub colors: usize,
    pub columns: usize,
    pub embeds: Vec<String>,
}

fn style_has(n: &Node, key: &str, values: &[&str]) -> bool {
    n.attr("style").is_some_and(|s| {
        s.split(';').any(|d| {
            let mut kv = d.splitn(2, ':');
            let (k, v) = (kv.next().unwrap_or("").trim().to_ascii_lowercase(), kv.next().unwrap_or("").trim().to_ascii_lowercase());
            k == key && values.iter().any(|x| v == *x)
        })
    })
}

fn colored(n: &Node) -> bool {
    n.attr("style").is_some_and(|s| {
        s.split(';').any(|d| {
            let mut kv = d.splitn(2, ':');
            let (k, v) = (kv.next().unwrap_or("").trim().to_ascii_lowercase(), kv.next().unwrap_or("").trim().to_ascii_lowercase());
            (k == "color" && !matches!(v.as_str(), "#000000" | "#000" | "black" | "rgb(0, 0, 0)" | "inherit")) || (k == "background-color" && !matches!(v.as_str(), "transparent" | "#ffffff" | "#fff" | "white" | "inherit"))
        })
    })
}

const BLOCKS: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "blockquote", "pre", "table", "hr", "section", "article", "main", "body", "html", "figure", "header",
    "footer", "nav", "aside", "dl", "dt", "dd", "details", "summary",
];

fn is_block(n: &Node) -> bool {
    BLOCKS.contains(&n.tag.as_str()) || (n.tag.is_empty() && n.text.is_none())
}

fn wrap(s: String, mark: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return s;
    }
    let lead = &s[..s.len() - s.trim_start().len()];
    let trail = &s[s.trim_end().len()..];
    format!("{lead}{mark}{t}{mark}{trail}")
}

fn inline(n: &Node, cx: &mut Cx) -> String {
    if let Some(t) = &n.text {
        return t.replace(['\n', '\r', '\t'], " ");
    }
    if colored(n) {
        cx.colors += 1;
    }
    let kids = || -> Vec<&Node> { n.children.iter().collect() };
    let inner = |cx: &mut Cx| kids().into_iter().map(|c| inline(c, cx)).collect::<String>();
    match n.tag.as_str() {
        "br" => "\n".into(),
        "img" => {
            let src = n.attr("src").unwrap_or_default();
            let alt = n.attr("alt").unwrap_or_default().replace(['[', ']'], "");
            if src.is_empty() { String::new() } else { format!("![{alt}]({})", src.replace(' ', "%20")) }
        }
        "strong" | "b" => wrap(inner(cx), "**"),
        "em" | "i" => wrap(inner(cx), "*"),
        "s" | "del" | "strike" => wrap(inner(cx), "~~"),
        "code" | "kbd" | "tt" => {
            let t = n.text_content();
            if t.is_empty() { t } else { format!("`{t}`") }
        }
        "a" => {
            let text = inner(cx);
            // Google Docs wraps outside links in a redirect: keep the real address.
            let href = n.attr("href").map(|h| match h.strip_prefix("https://www.google.com/url?q=") {
                Some(q) => super::doc_import::unescape(q.split('&').next().unwrap_or(q)),
                None => h.to_string(),
            });
            match href.as_deref() {
                Some(h) if !h.is_empty() && !h.starts_with('#') && !h.starts_with("javascript:") => {
                    if text.trim().is_empty() {
                        format!("<{h}>")
                    } else {
                        format!("[{}]({})", text.trim(), h.replace(' ', "%20"))
                    }
                }
                _ => text,
            }
        }
        "sup" if n.find(&|x: &Node| x.tag == "a" && x.attr("href").is_some_and(|h| h.starts_with("#cmnt"))).is_some() => String::new(),
        "iframe" | "object" | "embed" | "video" | "audio" | "canvas" | "svg" => {
            cx.embeds.push(n.attr("src").or(n.attr("data")).unwrap_or(n.tag.as_str()).to_string());
            String::new()
        }
        "input" => match n.attr("type") {
            Some("checkbox") => if n.attrs.contains_key("checked") { "[x] ".into() } else { "[ ] ".into() },
            _ => String::new(),
        },
        "script" | "style" | "title" | "head" | "meta" | "link" => String::new(),
        _ => {
            let s = inner(cx);
            if style_has(n, "font-weight", &["700", "bold", "800", "900"]) {
                wrap(s, "**")
            } else if style_has(n, "font-style", &["italic"]) {
                wrap(s, "*")
            } else if style_has(n, "text-decoration", &["line-through"]) {
                wrap(s, "~~")
            } else {
                s
            }
        }
    }
}

fn tidy(s: &str) -> String {
    let mut out = String::new();
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&line.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    }
    out.trim().to_string()
}

/// A node's blocks as Markdown, blank-line separated.
pub fn blocks(n: &Node, cx: &mut Cx) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<String>| {
        let t = tidy(run);
        if !t.is_empty() {
            out.push(t);
        }
        run.clear();
    };
    for c in &n.children {
        if c.text.is_none() && is_block(c) {
            flush(&mut run, &mut out);
            out.extend(block(c, cx));
        } else {
            run.push_str(&inline(c, cx));
        }
    }
    flush(&mut run, &mut out);
    out
}

fn list(n: &Node, cx: &mut Cx, depth: usize) -> String {
    let ordered = n.tag == "ol";
    let task = n.has_class("inline-task-list");
    let mut lines = vec![];
    let mut k = 0;
    for li in n.children.iter().filter(|c| c.tag == "li") {
        k += 1;
        let marker = if ordered { format!("{k}. ") } else { "- ".into() };
        let pad = "  ".repeat(depth);
        let mut own = String::new();
        let mut nested = vec![];
        for c in &li.children {
            if c.tag == "ul" || c.tag == "ol" {
                nested.push(list(c, cx, depth + 1));
            } else if c.text.is_none() && is_block(c) {
                own.push(' ');
                own.push_str(&blocks(&Node { children: vec![c.clone()], ..Default::default() }, cx).join(" "));
            } else {
                own.push_str(&inline(c, cx));
            }
        }
        let check = if task { if li.has_class("checked") { "[x] " } else { "[ ] " } } else { "" };
        lines.push(format!("{pad}{marker}{check}{}", tidy(&own).replace('\n', " ")));
        lines.extend(nested);
    }
    lines.join("\n")
}

fn cell(n: &Node, cx: &mut Cx) -> String {
    blocks(n, cx).join(" ").replace('\n', " ").replace('|', "\\|")
}

fn block(n: &Node, cx: &mut Cx) -> Vec<String> {
    if colored(n) {
        cx.colors += 1;
    }
    match n.tag.as_str() {
        h @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
            let level = h[1..].parse::<usize>().unwrap_or(1);
            let t = tidy(&n.children.iter().map(|c| inline(c, cx)).collect::<String>()).replace('\n', " ");
            if t.is_empty() { vec![] } else { vec![format!("{} {t}", "#".repeat(level))] }
        }
        "ul" | "ol" => {
            let l = list(n, cx, 0);
            if l.is_empty() { vec![] } else { vec![l] }
        }
        "pre" => vec![format!("```\n{}\n```", n.text_content_raw().trim_end())],
        "blockquote" => {
            let inner = blocks(n, cx).join("\n\n");
            if inner.is_empty() { vec![] } else { vec![inner.lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n")] }
        }
        "hr" => vec!["---".into()],
        "table" => {
            let mut rows: Vec<&Node> = vec![];
            n.find_all(&|x: &Node| x.tag == "tr", &mut rows);
            let grid: Vec<Vec<String>> = rows.iter().map(|r| r.children.iter().filter(|c| c.tag == "td" || c.tag == "th").map(|c| cell(c, cx)).collect()).filter(|r: &Vec<String>| !r.is_empty()).collect();
            let width = grid.iter().map(Vec::len).max().unwrap_or(0);
            if width == 0 {
                return vec![];
            }
            let line = |r: &Vec<String>| format!("| {} |", (0..width).map(|i| r.get(i).cloned().unwrap_or_default()).collect::<Vec<_>>().join(" | "));
            let mut out = vec![line(&grid[0]), format!("|{}|", vec![" --- "; width].join("|"))];
            out.extend(grid[1..].iter().map(line));
            vec![out.join("\n")]
        }
        "head" | "script" | "style" | "title" | "nav" => vec![],
        _ => {
            // Side-by-side sections become a vertical stack.
            if n.has_class("columnLayout") || n.has_class("column") && n.children.iter().filter(|c| c.has_class("cell")).count() > 1 {
                cx.columns += 1;
            }
            blocks(n, cx)
        }
    }
}

impl Node {
    fn text_content_raw(&self) -> String {
        let mut s = String::new();
        fn walk(n: &Node, s: &mut String) {
            if let Some(t) = &n.text {
                s.push_str(t);
            }
            if n.tag == "br" {
                s.push('\n');
            }
            for c in &n.children {
                walk(c, s);
            }
        }
        walk(self, &mut s);
        s
    }
}

/// A node as Markdown.
pub fn to_markdown(n: &Node, cx: &mut Cx) -> String {
    let wrapper = Node { children: vec![n.clone()], ..Default::default() };
    blocks(&wrapper, cx).join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_html_becomes_markdown() {
        let html = r#"<html><head><title>T</title><style>p{}</style></head><body>
          <h1>Launch &amp; plan</h1><p>We <strong>ship</strong> on <em>Friday</em>.<br>Next line</p>
          <p><span style="font-weight:700">Bold span</span> and <span style="color:#ff0000">red</span></p>
          <ul><li>One<ul><li>Nested</li></ul></li><li>Two</ul>
          <ol><li>First<li>Second</ol>
          <blockquote><p>Quote</p></blockquote>
          <pre>let x = 1;
let y = 2;</pre>
          <table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2|3</td></tr></table>
          <p><a href="https://example.com/a b">Link</a> <img src="images/one.png" alt="One"></p><hr>
          <ul class="inline-task-list"><li class="checked">Done</li><li>Open</li></ul>
        </body></html>"#;
        let mut cx = Cx::default();
        let md = to_markdown(&parse(html), &mut cx);
        assert_eq!(
            md,
            "# Launch & plan\n\nWe **ship** on *Friday*.\nNext line\n\n**Bold span** and red\n\n- One\n  - Nested\n- Two\n\n1. First\n2. Second\n\n> Quote\n\n```\nlet x = 1;\nlet y = 2;\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2\\|3 |\n\n[Link](https://example.com/a%20b) ![One](images/one.png)\n\n---\n\n- [x] Done\n- [ ] Open"
        );
        assert_eq!(cx.colors, 1);
    }
}
