//! Bodies built from a sender-side template (groundcover's Jinja, All Quiet's Handlebars, Better
//! Stack's `$VARIABLE` body template) are JSON only as long as no value contains a quote, a
//! line break or a backslash: those tools paste values into the template as they are. An alert
//! whose message has a line break must still be filed, so these adapters read the body
//! leniently: strict JSON first, and only when that fails, the same text with the characters a
//! pasted value can break repaired inside its strings.
//!
//! The repair, inside a string:
//! - a raw line break, tab or other control character is escaped;
//! - a backslash that does not start a JSON escape is kept as a backslash (`C:\Data`);
//! - a quote ends the string only when what follows it can follow a string (`,` then another
//!   key or value, `:`, `}`, `]` or the end); any other quote is part of the value.
//!
//! What it cannot recover: a value containing a quote followed by `, "` (it reads as the end of
//! the value), and a value whose backslash happens to form a valid escape (`\n` as two
//! characters arrives as a line break). Templates that escape values (`| tojson`) avoid both.

use serde_json::{Map, Value as Json};

type Failure = (axum::http::StatusCode, String);

/// The body as a JSON object, repairing template-pasted values when strict parsing fails.
pub fn object(body: &[u8]) -> Result<Map<String, Json>, Failure> {
    match crate::adapters::object(body) {
        Ok(o) => Ok(o),
        Err(strict) => {
            let Ok(text) = std::str::from_utf8(body) else { return Err(strict) };
            match serde_json::from_str::<Json>(&repair(text)) {
                Ok(Json::Object(o)) => Ok(o),
                _ => Err(strict),
            }
        }
    }
}

/// Undo Handlebars' default HTML escaping (`{{value}}`) in every string of `v`.
pub fn html_unescape(v: &mut Json) {
    match v {
        Json::String(s) if s.contains('&') => *s = unescape(s),
        Json::Array(a) => a.iter_mut().for_each(html_unescape),
        Json::Object(o) => o.values_mut().for_each(html_unescape),
        _ => {}
    }
}

fn unescape(s: &str) -> String {
    // Handlebars escapes & < > " ' ` = ; `&amp;` goes last so "&amp;quot;" stays "&quot;".
    [("&quot;", "\""), ("&#x27;", "'"), ("&#39;", "'"), ("&#x60;", "`"), ("&#x3D;", "="), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")]
        .iter()
        .fold(s.to_string(), |acc, (from, to)| acc.replace(from, to))
}

pub fn repair(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 16);
    let mut in_string = false;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if !in_string {
            out.push(ch);
            in_string = ch == '"';
            i += 1;
            continue;
        }
        match ch {
            '\\' => match c.get(i + 1) {
                Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => {
                    out.push(ch);
                    out.push(c[i + 1]);
                    i += 2;
                    continue;
                }
                Some('u') if c.len() > i + 5 && c[i + 2..i + 6].iter().all(char::is_ascii_hexdigit) => {
                    out.extend(&c[i..i + 6]);
                    i += 6;
                    continue;
                }
                _ => out.push_str("\\\\"),
            },
            '"' if ends_string(&c, i + 1) => {
                out.push('"');
                in_string = false;
            }
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
        i += 1;
    }
    out
}

/// Whether a quote followed by `c[from..]` closes a string.
fn ends_string(c: &[char], from: usize) -> bool {
    let next = |mut j: usize| {
        while j < c.len() && c[j].is_whitespace() {
            j += 1;
        }
        j
    };
    let j = next(from);
    match c.get(j) {
        None | Some('}' | ']' | ':') => true,
        Some(',') => {
            let k = next(j + 1);
            matches!(c.get(k), Some('"' | '{' | '[' | '-' | '0'..='9' | 't' | 'f' | 'n'))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repairs_pasted_values() {
        let raw = "{\"a\": \"disk \"sda1\" at 91%, rising\nline two C:\\Data\", \"b\": [\"x\", 2]}";
        assert!(serde_json::from_str::<Json>(raw).is_err());
        let v: Json = serde_json::from_str(&repair(raw)).unwrap();
        assert_eq!(v, json!({"a": "disk \"sda1\" at 91%, rising\nline two C:\\Data", "b": ["x", 2]}));
        let mut h = json!({"m": "say &quot;hi&quot; &amp; &lt;go&gt; &#x3D; &#x27;now&#x27;"});
        html_unescape(&mut h);
        assert_eq!(h["m"], "say \"hi\" & <go> = 'now'");
        // Valid JSON is left exactly as it was.
        assert_eq!(repair("{\"k\": \"a\\\"b\\n\"}"), "{\"k\": \"a\\\"b\\n\"}");
    }
}
