//! The pull request metadata block (REV-34): external tools embed versioned plugin data in a
//! hidden HTML comment in a pull request's description, a review or a review comment:
//!
//! ```text
//! <!-- tangent:extension {"version":1,"plugins":[{"plugin":"riskScore","level":2}]} -->
//! ```
//!
//! The `linear:extension` marker is read too, so tools that already write that form work
//! unchanged. `version` must be 1 and `plugins` holds one or more objects, each named by its
//! `plugin` key. Two plugins are understood:
//!
//! - `onBehalfOf` (REV-32): the comment was written by an AI agent for a person. `agent` is
//!   required (`claude`, `codex`, `linear`, `pi`, `opencode`; anything else shows as a generic
//!   agent), `model` is optional (at most 200 characters). `"visible": false` hides the
//!   attribution.
//! - `riskScore` (REV-33): a provider's four-level risk rating, validated strictly: an unknown
//!   key or a bad area discards the whole score. See [`RiskScore`].
//!
//! A comment whose only content is extension blocks is hidden from the activity feed unless a
//! block (or one of its plugins) says `"visible": true`. The TangentKit parser
//! (`PullRequestDetail.swift`, `PRExtension`) implements the same rules for the apps.

use serde_json::{Value as Json, json};

pub const MARKERS: &[&str] = &["tangent:extension", "linear:extension"];
pub const KNOWN_AGENTS: &[&str] = &["claude", "codex", "linear", "pi", "opencode"];

/// One parsed block: its plugins (objects with a `plugin` key) and its own `visible`.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub plugins: Vec<Json>,
    pub visible: Option<bool>,
}

/// A body split into its text (blocks removed, trimmed) and its valid blocks.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Parsed {
    pub text: String,
    pub blocks: Vec<Block>,
}

/// Find every extension block in `body`. Comments that are not extension blocks stay in the
/// text; malformed blocks (bad JSON, another version, no plugins) are removed and ignored.
pub fn parse(body: &str) -> Parsed {
    let mut text = String::new();
    let mut blocks = vec![];
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else { break };
        let inner = after[..end].trim();
        let marker = MARKERS.iter().find(|m| inner.starts_with(**m));
        match marker {
            Some(m) => {
                text.push_str(&rest[..start]);
                if let Some(b) = block(inner[m.len()..].trim()) {
                    blocks.push(b);
                }
            }
            None => text.push_str(&rest[..start + 4 + end + 3]),
        }
        rest = &after[end + 3..];
    }
    text.push_str(rest);
    Parsed { text: text.trim().to_string(), blocks }
}

fn block(raw: &str) -> Option<Block> {
    let v: Json = serde_json::from_str(raw).ok()?;
    if v["version"].as_i64() != Some(1) {
        return None;
    }
    let plugins: Vec<Json> = v["plugins"].as_array()?.iter().filter(|p| p["plugin"].as_str().is_some_and(|s| !s.is_empty())).cloned().collect();
    if plugins.is_empty() {
        return None;
    }
    Some(Block { plugins, visible: v["visible"].as_bool() })
}

impl Parsed {
    fn plugins<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Json> + 'a {
        self.blocks.iter().flat_map(|b| b.plugins.iter()).filter(move |p| p["plugin"] == name)
    }

    /// Whether the comment shows in the feed: it has text of its own, or a block (or plugin)
    /// asks to stay visible.
    pub fn visible(&self) -> bool {
        !self.text.is_empty() || self.blocks.is_empty() || self.blocks.iter().any(|b| b.visible == Some(true) || b.plugins.iter().any(|p| p["visible"] == true))
    }

    /// The agent that wrote this for a person, if a visible `onBehalfOf` plugin says so.
    pub fn on_behalf_of(&self) -> Option<Json> {
        let p = self.plugins("onBehalfOf").find(|p| p["visible"] != false)?;
        let agent = p["agent"].as_str().map(str::trim).filter(|a| !a.is_empty())?.to_ascii_lowercase();
        let known = KNOWN_AGENTS.contains(&agent.as_str());
        let model = p["model"].as_str().map(str::trim).filter(|m| !m.is_empty() && m.chars().count() <= 200);
        Some(json!({ "agent": if known { agent.as_str() } else { "generic" }, "raw_agent": agent, "model": model }))
    }

    /// The first valid risk score in the body.
    pub fn risk(&self) -> Option<RiskScore> {
        self.plugins("riskScore").find_map(RiskScore::from_plugin)
    }
}

/// A risk area: a one-line name (≤ 60), a level 1–4 and an optional explanation (≤ 200).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskArea {
    pub name: String,
    pub level: i64,
    pub explanation: Option<String>,
}

/// A provider's risk rating: 1 Low, 2 Typical, 3 High, 4 Very high.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskScore {
    /// The overall level: the supplied one, raised to the highest area unless `override`.
    pub level: i64,
    pub supplied_level: i64,
    pub override_level: bool,
    pub sha: Option<String>,
    pub explanations: Vec<String>,
    /// Highest risk first; equal levels keep the supplied order.
    pub areas: Vec<RiskArea>,
}

const RISK_KEYS: &[&str] = &["plugin", "level", "override", "sha", "explanations", "areas", "visible"];
const AREA_KEYS: &[&str] = &["name", "level", "explanation"];

fn level(v: &Json) -> Option<i64> {
    v.as_i64().filter(|l| (1..=4).contains(l)).filter(|_| v.is_i64() || v.is_u64())
}

fn short(v: &Json, max: usize) -> Result<Option<String>, ()> {
    match v {
        Json::Null => Ok(None),
        Json::String(s) => {
            let t = s.trim();
            if t.is_empty() || t.chars().count() > max { Err(()) } else { Ok(Some(t.to_string())) }
        }
        _ => Err(()),
    }
}

impl RiskScore {
    pub fn from_plugin(p: &Json) -> Option<RiskScore> {
        let obj = p.as_object()?;
        if obj.keys().any(|k| !RISK_KEYS.contains(&k.as_str())) {
            return None;
        }
        let supplied = level(&p["level"])?;
        let override_level = match &p["override"] {
            Json::Null => false,
            Json::Bool(b) => *b,
            _ => return None,
        };
        let sha = match &p["sha"] {
            Json::Null => None,
            Json::String(s) if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) => Some(s.to_ascii_lowercase()),
            _ => return None,
        };
        let mut explanations = vec![];
        if !p["explanations"].is_null() {
            let list = p["explanations"].as_array()?;
            if list.len() > 8 {
                return None;
            }
            for e in list {
                explanations.push(short(e, 200).ok()??);
            }
        }
        let mut areas = vec![];
        if !p["areas"].is_null() {
            let list = p["areas"].as_array()?;
            if list.len() > 8 {
                return None;
            }
            for a in list {
                let o = a.as_object()?;
                if o.keys().any(|k| !AREA_KEYS.contains(&k.as_str())) {
                    return None;
                }
                let name = short(&a["name"], 60).ok()??;
                if name.contains('\n') || name.contains('\r') {
                    return None;
                }
                areas.push(RiskArea { name, level: level(&a["level"])?, explanation: short(&a["explanation"], 200).ok()? });
            }
        }
        // Stable: equal levels keep the order they came in.
        areas.sort_by_key(|a| std::cmp::Reverse(a.level));
        let top = areas.iter().map(|a| a.level).max().unwrap_or(0);
        let level = if override_level { supplied } else { supplied.max(top) };
        Some(RiskScore { level, supplied_level: supplied, override_level, sha, explanations, areas })
    }

    pub fn title(level: i64) -> &'static str {
        match level {
            1 => "Low risk",
            2 => "Typical risk",
            3 => "High risk",
            _ => "Very high risk",
        }
    }

    pub fn to_json(&self) -> Json {
        json!({
            "level": self.level, "title": Self::title(self.level), "supplied_level": self.supplied_level, "override": self.override_level, "sha": self.sha,
            "explanations": self.explanations,
            "areas": self.areas.iter().map(|a| json!({ "name": a.name, "level": a.level, "explanation": a.explanation })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_found_stripped_and_validated() {
        let p = parse("Looks good.\n<!-- tangent:extension {\"version\":1,\"plugins\":[{\"plugin\":\"onBehalfOf\",\"agent\":\"claude\",\"model\":\"opus\"}]} -->");
        assert_eq!(p.text, "Looks good.");
        assert_eq!(p.on_behalf_of().unwrap()["agent"], "claude");
        assert!(p.visible());
        // Other comments stay; another version is ignored; a block alone hides the comment.
        let p = parse("<!-- note --> hi <!-- linear:extension {\"version\":2,\"plugins\":[{\"plugin\":\"x\"}]} -->");
        assert_eq!(p.text, "<!-- note --> hi");
        assert!(p.blocks.is_empty());
        let only = parse("<!-- linear:extension {\"version\":1,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2}]} -->");
        assert!(!only.visible());
        assert_eq!(only.risk().unwrap().level, 2);
        let kept = parse("<!-- tangent:extension {\"version\":1,\"visible\":true,\"plugins\":[{\"plugin\":\"riskScore\",\"level\":2}]} -->");
        assert!(kept.visible());
    }

    #[test]
    fn risk_scores_are_strict() {
        let ok = |s: &str| RiskScore::from_plugin(&serde_json::from_str(s).unwrap());
        let r = ok(r#"{"plugin":"riskScore","level":2,"areas":[{"name":"Auth","level":3},{"name":"Docs","level":1},{"name":"Sync","level":3}]}"#).unwrap();
        assert_eq!(r.level, 3, "raised to the highest area");
        assert_eq!(r.areas.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Auth", "Sync", "Docs"]);
        assert_eq!(ok(r#"{"plugin":"riskScore","level":2,"override":true,"areas":[{"name":"Auth","level":4}]}"#).unwrap().level, 2);
        for bad in [
            r#"{"plugin":"riskScore","level":5}"#,
            r#"{"plugin":"riskScore","level":2,"color":"red"}"#,
            r#"{"plugin":"riskScore","level":2,"areas":[{"name":"A","level":2,"weight":1}]}"#,
            r#"{"plugin":"riskScore","level":2,"areas":[{"name":"","level":2}]}"#,
            r#"{"plugin":"riskScore","level":2,"sha":"abc"}"#,
            r#"{"plugin":"riskScore","level":2,"explanations":["a","b","c","d","e","f","g","h","i"]}"#,
        ] {
            assert!(ok(bad).is_none(), "{bad}");
        }
    }
}
