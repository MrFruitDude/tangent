//! The models a workspace can pick for coding work (AI-17) and their prices, which turn token
//! counts into cost. Built-in rows are list prices in US dollars per million tokens at the time
//! of writing; admins can change a price, add their own models, and must switch open-weight
//! models on before anyone can select them (AI-58).
//!
//! The coding model is `auto` or one model id. `auto` takes the first family with a provider
//! (Anthropic, then OpenAI, then open-weight) and, in it, the connection's default model or the
//! family's recommended model.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

/// (id, family, label, input $/MTok, output $/MTok, open weight, recommended)
const BUILTIN: &[(&str, &str, &str, f64, f64, bool, bool)] = &[
    ("claude-opus-5-5", "anthropic", "Claude Opus 5.5", 4.0, 20.0, false, true),
    ("claude-sonnet-5-5", "anthropic", "Claude Sonnet 5.5", 2.0, 10.0, false, false),
    ("claude-haiku-5-5", "anthropic", "Claude Haiku 5.5", 0.10, 0.50, false, false),
    ("gpt-5-codex", "openai", "GPT-5 Codex", 1.25, 10.0, false, true),
    ("gpt-5", "openai", "GPT-5", 1.25, 10.0, false, false),
    ("gpt-5-mini", "openai", "GPT-5 mini", 0.25, 2.0, false, false),
    ("glm-4.6", "open_weight", "GLM 4.6", 0.60, 2.20, true, true),
    ("qwen3-coder", "open_weight", "Qwen3 Coder", 0.40, 1.60, true, false),
    ("kimi-k2", "open_weight", "Kimi K2", 0.60, 2.50, true, false),
];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_models (
           id TEXT PRIMARY KEY,
           family TEXT NOT NULL,
           label TEXT NOT NULL,
           input_per_mtok REAL NOT NULL,
           output_per_mtok REAL NOT NULL,
           open_weight INTEGER NOT NULL DEFAULT 0,
           recommended INTEGER NOT NULL DEFAULT 0,
           enabled INTEGER NOT NULL DEFAULT 1,
           builtin INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS ai_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    for (id, family, label, input, output, open, rec) in BUILTIN {
        // Open-weight models start switched off: an admin enables them.
        conn.execute(
            "INSERT OR IGNORE INTO ai_models (id, family, label, input_per_mtok, output_per_mtok, open_weight, recommended, enabled, builtin) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1)",
            params![id, family, label, input, output, open, rec, !open],
        )?;
    }
    Ok(())
}

pub fn setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM ai_settings WHERE key = ?1", [key], |r| r.get(0)).optional()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO ai_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value]).map(|_| ())
}

#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub family: String,
    pub label: String,
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub open_weight: bool,
    pub recommended: bool,
    pub enabled: bool,
    pub builtin: bool,
}

impl Model {
    /// Cost of a call in micro-dollars: $X per million tokens is X micro-dollars per token.
    pub fn cost_micros(&self, input_tokens: i64, output_tokens: i64) -> i64 {
        (input_tokens as f64 * self.input_per_mtok + output_tokens as f64 * self.output_per_mtok).round() as i64
    }

    pub fn json(&self) -> Json {
        json!({
            "id": self.id, "family": self.family, "label": self.label, "input_per_mtok": self.input_per_mtok,
            "output_per_mtok": self.output_per_mtok, "open_weight": self.open_weight, "recommended": self.recommended,
            "enabled": self.enabled, "builtin": self.builtin,
        })
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Model> {
    Ok(Model {
        id: r.get(0)?,
        family: r.get(1)?,
        label: r.get(2)?,
        input_per_mtok: r.get(3)?,
        output_per_mtok: r.get(4)?,
        open_weight: r.get(5)?,
        recommended: r.get(6)?,
        enabled: r.get(7)?,
        builtin: r.get(8)?,
    })
}

const COLS: &str = "id, family, label, input_per_mtok, output_per_mtok, open_weight, recommended, enabled, builtin";

pub fn all(conn: &Connection) -> rusqlite::Result<Vec<Model>> {
    conn.prepare(&format!("SELECT {COLS} FROM ai_models ORDER BY CASE family WHEN 'anthropic' THEN 0 WHEN 'openai' THEN 1 ELSE 2 END, builtin DESC, input_per_mtok DESC, id"))?
        .query_map([], row)?
        .collect()
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<Model>> {
    conn.query_row(&format!("SELECT {COLS} FROM ai_models WHERE id = ?1"), [id], row).optional()
}

/// Add a custom model or change a model's label, prices or whether it is offered.
pub fn upsert(conn: &Connection, body: &Json) -> Result<Model, String> {
    let id = body["id"].as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 120 && !s.chars().any(char::is_whitespace)).ok_or("id is required (no spaces)")?;
    let existing = get(conn, id).map_err(|e| e.to_string())?;
    let price = |k: &str| -> Result<Option<f64>, String> {
        match &body[k] {
            Json::Null => Ok(None),
            v => v.as_f64().filter(|p| p.is_finite() && *p >= 0.0 && *p <= 10_000.0).map(Some).ok_or(format!("{k} must be a price in dollars per million tokens")),
        }
    };
    let input = price("input_per_mtok")?;
    let output = price("output_per_mtok")?;
    match existing {
        Some(m) => {
            conn.execute(
                "UPDATE ai_models SET label = COALESCE(?2, label), input_per_mtok = COALESCE(?3, input_per_mtok), output_per_mtok = COALESCE(?4, output_per_mtok), enabled = COALESCE(?5, enabled) WHERE id = ?1",
                params![m.id, body["label"].as_str().map(str::trim).filter(|s| !s.is_empty()), input, output, body["enabled"].as_bool()],
            )
            .map_err(|e| e.to_string())?;
        }
        None => {
            let family = body["family"].as_str().filter(|f| crate::ai::providers::FAMILIES.contains(f)).ok_or("family must be anthropic, openai or open_weight")?;
            let open = body["open_weight"].as_bool().unwrap_or(family == "open_weight");
            conn.execute(
                "INSERT INTO ai_models (id, family, label, input_per_mtok, output_per_mtok, open_weight, recommended, enabled, builtin) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, 0)",
                params![id, family, body["label"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id), input.unwrap_or(0.0), output.unwrap_or(0.0), open, body["enabled"].as_bool().unwrap_or(true)],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    get(conn, id).map_err(|e| e.to_string())?.ok_or_else(|| "model vanished".into())
}

pub fn delete_custom(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.execute("DELETE FROM ai_models WHERE id = ?1 AND builtin = 0", [id]).map(|n| n > 0)
}

/// The workspace's coding model choice: `auto` or a model id.
pub fn coding_model(conn: &Connection) -> String {
    setting(conn, "coding_model").ok().flatten().unwrap_or_else(|| "auto".into())
}

/// Auto routes only narrow, low-complexity requests. Never infer speed from
/// token prices or switch a workspace to another provider.
pub fn quick_coding_model(conn: &Connection, default: &Model, request: &str) -> rusqlite::Result<Option<Model>> {
    if coding_model(conn) != "auto" || !default.builtin || request.len() > 320 {
        return Ok(None);
    }
    let candidate = match default.id.as_str() {
        "claude-opus-5-5" => "claude-sonnet-5-5",
        "claude-sonnet-5-5" => "claude-haiku-5-5",
        "gpt-5-codex" | "gpt-5" => "gpt-5-mini",
        _ => return Ok(None),
    };
    let words = request.to_lowercase();
    let words: Vec<_> = words.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
    let small = words.iter().any(|s| matches!(*s,
        "typo" | "typos" | "spelling" | "punctuation" | "tooltip" | "wording" |
        "readme" | "docstring" | "placeholder" | "capitalization" | "whitespace"))
        || words.windows(2).any(|pair| matches!(pair,
            ["button", "label" | "copy" | "text"] | ["error", "message"] | ["alt", "text"]));
    let complex = words.iter().any(|s| matches!(*s,
        "architecture" | "security" | "auth" | "authentication" | "permissions" | "password" |
        "database" | "schema" | "migration" | "migrate" | "refactor" | "performance" | "api" |
        "investigate" | "debug" | "downtime" | "race" | "concurrency" | "across" | "redesign" | "billing"));
    if !small || complex || words.len() > 48 {
        return Ok(None);
    }
    Ok(get(conn, candidate)?.filter(|m| m.enabled && m.builtin && m.family == default.family))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_is_tokens_times_price_in_micro_dollars() {
        let m = Model { id: "x".into(), family: "anthropic".into(), label: "x".into(), input_per_mtok: 4.0, output_per_mtok: 20.0, open_weight: false, recommended: false, enabled: true, builtin: true };
        // 1,000 in at $4/M = $0.004 = 4,000 µ$; 500 out at $20/M = $0.01 = 10,000 µ$.
        assert_eq!(m.cost_micros(1_000, 500), 14_000);
        assert_eq!(m.cost_micros(0, 0), 0);
    }
}
