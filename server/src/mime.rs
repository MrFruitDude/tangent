//! A small MIME reader, written for intake rather than for a mail client: it reads raw RFC 5322
//! messages (email intake) and `multipart/form-data` bodies (form adapters, Mailgun).
//!
//! It handles folded headers, RFC 2047 encoded words, quoted and RFC 2231 parameters, nested
//! multiparts, `base64` and `quoted-printable`, UTF-8 and Latin-1 text, and attached
//! `message/rfc822` messages (forwards). Anything it cannot read is kept as raw bytes rather
//! than failing the delivery.

use base64::Engine;
use std::collections::HashMap;

/// Deepest nesting of multiparts and attached messages we follow.
const MAX_DEPTH: usize = 8;

/// Header fields in order, names lowercased, values unfolded but not decoded.
#[derive(Clone, Debug, Default)]
pub struct Headers(pub Vec<(String, String)>);

impl Headers {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.0.iter().filter(move |(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The value with encoded words decoded, e.g. a subject.
    pub fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(decode_words)
    }
}

/// Split a part into its header block and body at the first empty line.
pub fn split_head_body(raw: &[u8]) -> (&[u8], &[u8]) {
    let mut i = 0;
    while i < raw.len() {
        // A line that is empty (just CRLF or LF) ends the header block.
        let line_end = raw[i..].iter().position(|&b| b == b'\n').map(|p| i + p);
        let Some(end) = line_end else { return (raw, &[]) };
        let line = &raw[i..end];
        if line.is_empty() || line == b"\r" {
            return (&raw[..i], &raw[end + 1..]);
        }
        i = end + 1;
    }
    (raw, &[])
}

pub fn parse_headers(head: &[u8]) -> Headers {
    let text = latin1_or_utf8(head);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with([' ', '\t']) {
            if let Some((_, v)) = out.last_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            out.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    Headers(out)
}

fn latin1_or_utf8(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// Text in a named charset. UTF-8 and ASCII are read as UTF-8; Latin-1 and Windows-1252 map
/// byte for byte; anything else is read as UTF-8, replacing what does not fit.
pub fn decode_charset(charset: &str, bytes: &[u8]) -> String {
    match charset.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252" | "iso-8859-15" => bytes.iter().map(|&c| c as char).collect(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Decode RFC 2047 encoded words (`=?utf-8?B?…?=`, `=?iso-8859-1?Q?…?=`). Whitespace between
/// two adjacent encoded words is dropped, as the RFC says.
pub fn decode_words(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    let mut last_was_word = false;
    while let Some(start) = rest.find("=?") {
        let (before, after) = rest.split_at(start);
        let decoded = parse_word(after);
        match decoded {
            Some((text, used)) => {
                if !(last_was_word && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &after[used..];
                last_was_word = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &after[2..];
                last_was_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One encoded word at the start of `s`: its text and how many bytes it used.
fn parse_word(s: &str) -> Option<(String, usize)> {
    let inner = s.strip_prefix("=?")?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?;
    let encoding = parts.next()?;
    let rest = parts.next()?;
    let end = rest.find("?=")?;
    let payload = &rest[..end];
    if payload.contains(' ') {
        return None;
    }
    let charset = charset.split('*').next().unwrap_or(charset); // RFC 2231 language suffix
    let bytes = match encoding {
        "B" | "b" => base64_decode(payload.as_bytes()),
        "Q" | "q" => qp_decode(payload.replace('_', " ").as_bytes()),
        _ => return None,
    };
    let used = 2 + charset.len() + 1 + encoding.len() + 1 + end + 2;
    Some((decode_charset(charset, &bytes), used.min(s.len())))
}

/// A `Content-Type` or `Content-Disposition` value: the main value (lowercased) and its
/// parameters (names lowercased). RFC 2231 `name*=utf-8''…` and `name*0=` continuations work.
#[derive(Clone, Debug, Default)]
pub struct HeaderValue {
    pub value: String,
    pub params: HashMap<String, String>,
}

impl HeaderValue {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(String::as_str)
    }
}

pub fn header_value(raw: &str) -> HeaderValue {
    let mut chars = raw.char_indices().peekable();
    let mut fields: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                if let Some((_, n)) = chars.next() {
                    cur.push(n);
                }
            }
            ';' if !quoted => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    let mut it = fields.into_iter();
    let value = it.next().unwrap_or_default().trim().to_ascii_lowercase();
    let mut params: HashMap<String, String> = HashMap::new();
    let mut continued: Vec<(String, usize, bool, String)> = Vec::new();
    for f in it {
        let Some((k, v)) = f.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().to_string();
        if let Some((base, rest)) = k.split_once('*') {
            let rest = rest.trim_end_matches('*');
            let extended = k.ends_with('*');
            let n = if rest.is_empty() { 0 } else { rest.parse().unwrap_or(0) };
            continued.push((base.to_string(), n, extended, v));
        } else {
            params.insert(k, v);
        }
    }
    continued.sort_by(|a, b| (a.0.as_str(), a.1).cmp(&(b.0.as_str(), b.1)));
    let mut joined: HashMap<String, (String, Vec<u8>)> = HashMap::new();
    for (base, n, extended, v) in continued {
        let entry = joined.entry(base).or_insert_with(|| (String::from("utf-8"), Vec::new()));
        if extended {
            let mut v = v.as_str();
            if n == 0
                && let Some((charset, rest)) = v.split_once('\'')
                && let Some((_, text)) = rest.split_once('\'')
            {
                entry.0 = charset.to_string();
                v = text;
            }
            entry.1.extend(percent_decode(v));
        } else {
            entry.1.extend(v.as_bytes());
        }
    }
    for (k, (charset, bytes)) in joined {
        params.insert(k, decode_charset(&charset, &bytes));
    }
    HeaderValue { value, params }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(h) = hex_pair(b[i + 1], b[i + 2])
        {
            out.push(h);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn hex_pair(a: u8, b: u8) -> Option<u8> {
    let d = |c: u8| (c as char).to_digit(16);
    Some((d(a)? * 16 + d(b)?) as u8)
}

/// Lenient base64: whitespace and stray characters are skipped, missing padding is fine.
pub fn base64_decode(b: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = b.iter().copied().filter(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/')).collect();
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean).unwrap_or_else(|_| {
        // A truncated last quantum: drop it rather than lose the whole part.
        let keep = clean.len() - clean.len() % 4;
        base64::engine::general_purpose::STANDARD_NO_PAD.decode(&clean[..keep]).unwrap_or_default()
    })
}

pub fn qp_decode(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'=' {
            // Soft line break: `=` at the end of a line.
            if b.get(i + 1) == Some(&b'\n') {
                i += 2;
                continue;
            }
            if b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') {
                i += 3;
                continue;
            }
            if i + 2 < b.len()
                && let Some(h) = hex_pair(b[i + 1], b[i + 2])
            {
                out.push(h);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

pub fn transfer_decode(encoding: Option<&str>, body: &[u8]) -> Vec<u8> {
    match encoding.map(|e| e.trim().to_ascii_lowercase()).as_deref() {
        Some("base64") => base64_decode(body),
        Some("quoted-printable") => qp_decode(body),
        _ => body.to_vec(),
    }
}

/// The parts of a multipart body, without the boundary lines and the preamble/epilogue.
pub fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delim = format!("--{boundary}");
    let d = delim.as_bytes();
    let mut starts: Vec<(usize, usize, bool)> = Vec::new(); // (line start, line end incl. newline, closing)
    let mut i = 0;
    while i < body.len() {
        let line_start = i;
        let end = body[i..].iter().position(|&b| b == b'\n').map(|p| i + p + 1).unwrap_or(body.len());
        let line = &body[line_start..end];
        if line.starts_with(d) {
            let rest = &line[d.len()..];
            let closing = rest.starts_with(b"--");
            let trailing_ok = rest.iter().skip(if closing { 2 } else { 0 }).all(|c| c.is_ascii_whitespace());
            if trailing_ok {
                starts.push((line_start, end, closing));
                if closing {
                    break;
                }
            }
        }
        i = end;
    }
    let mut parts = Vec::new();
    for w in starts.windows(2) {
        let (from, to) = (w[0].1, w[1].0);
        if w[0].2 || from > to {
            continue;
        }
        // The CRLF before a delimiter belongs to the delimiter.
        let mut part = &body[from..to];
        if part.ends_with(b"\r\n") {
            part = &part[..part.len() - 2];
        } else if part.ends_with(b"\n") {
            part = &part[..part.len() - 1];
        }
        parts.push(part);
    }
    parts
}

/// A file carried in a message.
#[derive(Clone, Debug)]
pub struct Attachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
    /// Shown in the body (an inline image) rather than offered as a download.
    pub inline: bool,
}

/// What intake needs from one message.
#[derive(Clone, Debug, Default)]
pub struct Message {
    pub headers: Headers,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Messages attached whole (`message/rfc822`), as a forward "as attachment" sends them.
    pub attached: Vec<Message>,
}

impl Message {
    /// The plain-text body, or the HTML body as text.
    pub fn body_text(&self) -> String {
        match (&self.text, &self.html) {
            (Some(t), _) if !t.trim().is_empty() => t.replace("\r\n", "\n"),
            (_, Some(h)) => html_to_text(h),
            _ => String::new(),
        }
    }
}

pub fn parse_message(raw: &[u8]) -> Message {
    let mut msg = Message::default();
    let (head, _) = split_head_body(raw);
    msg.headers = parse_headers(head);
    walk(raw, &mut msg, 0);
    msg
}

fn walk(part: &[u8], msg: &mut Message, depth: usize) {
    let (head, body) = split_head_body(part);
    let headers = parse_headers(head);
    let ct = header_value(headers.get("content-type").unwrap_or("text/plain"));
    let ct_value = if ct.value.is_empty() { "text/plain".to_string() } else { ct.value.clone() };
    if ct_value.starts_with("multipart/") && depth < MAX_DEPTH {
        if let Some(boundary) = ct.param("boundary") {
            for p in split_multipart(body, boundary) {
                walk(p, msg, depth + 1);
            }
            return;
        }
    }
    let data = transfer_decode(headers.get("content-transfer-encoding"), body);
    if ct_value == "message/rfc822" && depth < MAX_DEPTH {
        msg.attached.push(parse_message(&data));
        return;
    }
    let disposition = headers.get("content-disposition").map(header_value).unwrap_or_default();
    let filename = disposition.param("filename").or(ct.param("name")).map(decode_words).filter(|f| !f.trim().is_empty());
    let is_attachment = disposition.value == "attachment" || filename.is_some();
    let charset = ct.param("charset").unwrap_or("utf-8");
    if !is_attachment && (ct_value == "text/plain" || ct_value == "text/html") {
        let text = decode_charset(charset, &data);
        let slot = if ct_value == "text/plain" { &mut msg.text } else { &mut msg.html };
        match slot {
            // Several inline text parts in a mixed message: keep them all, in order.
            Some(existing) => {
                existing.push_str("\n\n");
                existing.push_str(&text);
            }
            None => *slot = Some(text),
        }
        return;
    }
    if data.is_empty() {
        return;
    }
    let ext = match ct_value.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        "text/html" => "html",
        _ => "bin",
    };
    msg.attachments.push(Attachment {
        filename: filename.unwrap_or_else(|| format!("attachment-{}.{ext}", msg.attachments.len() + 1)),
        content_type: ct_value,
        data,
        inline: disposition.value == "inline",
    });
}

/// Readable text from HTML: block tags become line breaks, other tags go, common entities are
/// decoded, and `<style>`/`<script>` contents are dropped.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt..];
        let Some(gt) = after.find('>') else {
            rest = "";
            break;
        };
        let tag = after[1..gt].trim().to_ascii_lowercase();
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        rest = &after[gt + 1..];
        if (name == "style" || name == "script") && !tag.starts_with('/') {
            let close = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            rest = match lower.find(&close) {
                Some(i) => &rest[i..],
                None => "",
            };
            continue;
        }
        if matches!(name.as_str(), "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "blockquote") {
            out.push('\n');
        }
    }
    out.push_str(rest);
    let decoded = out.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    // Collapse runs of blank lines and trailing spaces.
    let mut lines: Vec<&str> = Vec::new();
    for l in decoded.lines() {
        let l = l.trim_end();
        if l.trim().is_empty() && lines.last().is_some_and(|p: &&str| p.trim().is_empty()) {
            continue;
        }
        lines.push(l);
    }
    lines.join("\n").trim().to_string()
}

/// One field of a `multipart/form-data` body.
#[derive(Clone, Debug)]
pub struct FormField {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
}

impl FormField {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }
}

/// Read a form body: `multipart/form-data` or `application/x-www-form-urlencoded`.
pub fn parse_form(content_type: &str, body: &[u8]) -> Result<Vec<FormField>, String> {
    let ct = header_value(content_type);
    if ct.value == "multipart/form-data" {
        let boundary = ct.param("boundary").ok_or("multipart/form-data without a boundary")?;
        let mut out = Vec::new();
        for part in split_multipart(body, boundary) {
            let (head, data) = split_head_body(part);
            let headers = parse_headers(head);
            let disp = header_value(headers.get("content-disposition").unwrap_or(""));
            let Some(name) = disp.param("name") else { continue };
            out.push(FormField {
                name: name.to_string(),
                filename: disp.param("filename").map(str::to_string),
                content_type: headers.get("content-type").map(|c| header_value(c).value),
                data: transfer_decode(headers.get("content-transfer-encoding"), data),
            });
        }
        return Ok(out);
    }
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body).map_err(|e| format!("the form body could not be read: {e}"))?;
    Ok(pairs.into_iter().map(|(name, v)| FormField { name, filename: None, content_type: None, data: v.into_bytes() }).collect())
}

/// Addresses in a header like `To` or `From`: `(display name, address)`, address lowercased.
pub fn addresses(value: &str) -> Vec<(Option<String>, String)> {
    let value = decode_words(value);
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut angle) = (false, false);
    let mut items = Vec::new();
    for c in value.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            '<' if !quoted => {
                angle = true;
                cur.push(c);
            }
            '>' if !quoted => {
                angle = false;
                cur.push(c);
            }
            ',' if !quoted && !angle => items.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    items.push(cur);
    for item in items {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (name, addr) = match (item.rfind('<'), item.rfind('>')) {
            (Some(a), Some(b)) if a < b => {
                let name = item[..a].trim().trim_matches('"').trim();
                (Some(name.to_string()).filter(|n| !n.is_empty()), item[a + 1..b].trim())
            }
            _ => (None, item),
        };
        if addr.contains('@') {
            out.push((name, addr.to_ascii_lowercase()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_words_and_params() {
        assert_eq!(decode_words("=?utf-8?B?Q2Fmw6k=?= =?utf-8?Q?_ouvert?="), "Café ouvert");
        assert_eq!(decode_words("Re: =?iso-8859-1?Q?caf=E9?= now"), "Re: café now");
        let v = header_value(r#"attachment; filename*=utf-8''r%C3%A9sum%C3%A9.pdf"#);
        assert_eq!(v.value, "attachment");
        assert_eq!(v.param("filename"), Some("résumé.pdf"));
        let v = header_value(r#"multipart/mixed; boundary="a;b""#);
        assert_eq!(v.param("boundary"), Some("a;b"));
    }

    #[test]
    fn quoted_printable_and_base64() {
        assert_eq!(qp_decode(b"caf=C3=A9 =\r\nau lait"), "café au lait".as_bytes());
        assert_eq!(base64_decode(b"aGVs\r\nbG8="), b"hello");
    }

    #[test]
    fn address_lists() {
        let a = addresses(r#""Doe, Jane" <Jane@Example.com>, bob@example.com"#);
        assert_eq!(a, vec![(Some("Doe, Jane".to_string()), "jane@example.com".to_string()), (None, "bob@example.com".to_string())]);
    }
}
