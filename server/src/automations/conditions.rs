//! Trigger conditions (AUTO-12, AUTO-13): up to eight `{field, op, value}` filters, all of which
//! must hold. Each entity a trigger watches has its own fields; values are ids (a status, a
//! person, a label), numbers (priority, estimate) or text (words in a title).

use rusqlite::Connection;
use serde_json::{Value as Json, json};

/// Conditions per automation.
pub const MAX_CONDITIONS: usize = 8;

pub const OPS: &[&str] = &["is", "is_not", "includes", "excludes", "is_empty", "is_not_empty", "contains"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// One value in a column (an id, a number, a short code).
    Scalar(&'static str),
    /// A JSON array of ids in a column.
    List(&'static str),
    /// Free text in a column (matched with `contains`).
    Text(&'static str),
    /// The type of the issue's status (`triage`, `started`, …).
    StateType,
}

/// The fields an entity's conditions may use.
fn fields(entity: &str) -> &'static [(&'static str, Shape)] {
    use Shape::*;
    match entity {
        "issues" => &[
            ("status", Scalar("state_id")),
            ("status_type", StateType),
            ("priority", Scalar("priority")),
            ("assignee", Scalar("assignee_id")),
            ("creator", Scalar("creator_id")),
            ("label", List("label_ids")),
            ("project", Scalar("project_id")),
            ("cycle", Scalar("cycle_id")),
            ("team", Scalar("team_id")),
            ("estimate", Scalar("estimate")),
            ("source", Scalar("source")),
            ("title", Text("title")),
            ("description", Text("description")),
        ],
        "projects" => &[
            ("status", Scalar("status")),
            ("priority", Scalar("priority")),
            ("lead", Scalar("lead_id")),
            ("team", List("team_ids")),
            ("label", List("label_ids")),
            ("health", Scalar("health")),
            ("name", Text("name")),
        ],
        "initiatives" => &[("status", Scalar("status")), ("owner", Scalar("owner_id")), ("name", Text("name"))],
        "cycles" => &[("team", Scalar("team_id")), ("name", Text("name"))],
        // Releases (releases.rs): `status` is the type of the release's stage.
        "releases" => &[("pipeline", Scalar("pipeline_id")), ("stage", Scalar("stage_id")), ("status", Scalar("status")), ("name", Text("name")), ("version", Text("version"))],
        _ => &[],
    }
}

fn shape(entity: &str, field: &str) -> Option<Shape> {
    fields(entity).iter().find(|(f, _)| *f == field).map(|(_, s)| *s)
}

/// The field names `entity` takes, for error messages and the editor.
pub fn field_names(entity: &str) -> Vec<&'static str> {
    fields(entity).iter().map(|(f, _)| *f).collect()
}

/// Check and normalize `conditions` for `entity`: at most eight, known fields and operators, a
/// value where the operator needs one.
pub fn validate(entity: &str, conditions: &Json) -> Result<Json, String> {
    let list = match conditions {
        Json::Null => return Ok(json!([])),
        Json::Array(l) => l,
        _ => return Err("conditions must be a list of {field, op, value}".into()),
    };
    if list.len() > MAX_CONDITIONS {
        return Err(format!("an automation can have at most {MAX_CONDITIONS} conditions"));
    }
    let mut out = vec![];
    for c in list {
        let field = c["field"].as_str().unwrap_or_default();
        let Some(sh) = shape(entity, field) else {
            return Err(format!("unknown condition field '{field}' for {entity}; use one of {}", field_names(entity).join(", ")));
        };
        let op = c["op"].as_str().unwrap_or("is");
        if !OPS.contains(&op) {
            return Err(format!("unknown condition operator '{op}'; use one of {}", OPS.join(", ")));
        }
        let fits = match sh {
            Shape::Text(_) => matches!(op, "contains" | "is_empty" | "is_not_empty"),
            Shape::List(_) => matches!(op, "includes" | "excludes" | "is_empty" | "is_not_empty"),
            Shape::Scalar(_) | Shape::StateType => matches!(op, "is" | "is_not" | "is_empty" | "is_not_empty"),
        };
        if !fits {
            return Err(format!("'{op}' doesn't apply to {field}"));
        }
        let value = &c["value"];
        let needs_value = !matches!(op, "is_empty" | "is_not_empty");
        let ok = match value {
            Json::Null => !needs_value,
            Json::String(s) => !s.trim().is_empty(),
            Json::Number(_) => true,
            Json::Array(a) => !a.is_empty() && a.iter().all(|v| v.is_string() || v.is_number()),
            _ => false,
        };
        if !ok {
            return Err(format!("the {field} condition needs a value"));
        }
        out.push(json!({ "field": field, "op": op, "value": if needs_value { value.clone() } else { Json::Null } }));
    }
    Ok(Json::Array(out))
}

/// The values a condition compares with, as strings.
fn wanted(value: &Json) -> Vec<String> {
    let one = |v: &Json| match v {
        Json::String(s) => Some(s.trim().to_string()),
        Json::Number(n) => Some(n.to_string()),
        _ => None,
    };
    match value {
        Json::Array(a) => a.iter().filter_map(one).collect(),
        v => one(v).into_iter().collect(),
    }
}

fn scalar(v: &Json) -> Option<String> {
    match v {
        Json::String(s) if !s.is_empty() => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Whether `row` (of `entity`) meets every condition.
pub fn matches(conn: &Connection, entity: &str, row: &Json, conditions: &Json) -> bool {
    conditions.as_array().into_iter().flatten().all(|c| one(conn, entity, row, c))
}

fn one(conn: &Connection, entity: &str, row: &Json, c: &Json) -> bool {
    let field = c["field"].as_str().unwrap_or_default();
    let op = c["op"].as_str().unwrap_or("is");
    let want = wanted(&c["value"]);
    let Some(sh) = shape(entity, field) else { return false };
    match sh {
        Shape::Scalar(_) | Shape::StateType => {
            let have = match sh {
                Shape::Scalar(col) => scalar(&row[col]),
                _ => row["state_id"]
                    .as_str()
                    .and_then(|s| conn.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get::<_, String>(0)).ok()),
            };
            match op {
                "is" => have.is_some_and(|h| want.iter().any(|w| w.eq_ignore_ascii_case(&h))),
                "is_not" => have.is_none_or(|h| !want.iter().any(|w| w.eq_ignore_ascii_case(&h))),
                "is_empty" => have.is_none(),
                "is_not_empty" => have.is_some(),
                _ => false,
            }
        }
        Shape::List(col) => {
            let have: Vec<String> = row[col].as_array().into_iter().flatten().filter_map(scalar).collect();
            match op {
                "includes" => want.iter().any(|w| have.contains(w)),
                "excludes" => !want.iter().any(|w| have.contains(w)),
                "is_empty" => have.is_empty(),
                "is_not_empty" => !have.is_empty(),
                _ => false,
            }
        }
        Shape::Text(col) => {
            let have = row[col].as_str().unwrap_or_default().to_lowercase();
            match op {
                "contains" => want.iter().any(|w| have.contains(&w.to_lowercase())),
                "is_empty" => have.trim().is_empty(),
                "is_not_empty" => !have.trim().is_empty(),
                _ => false,
            }
        }
    }
}

/// A trigger's conditions as a short sentence for run history ("label includes Bug").
pub fn describe(conditions: &Json) -> String {
    let parts: Vec<String> = conditions
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let v = wanted(&c["value"]).join(" or ");
            format!("{} {} {v}", c["field"].as_str().unwrap_or_default(), c["op"].as_str().unwrap_or_default().replace('_', " ")).trim().to_string()
        })
        .collect();
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditions_validate_and_match() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE workflow_states (id TEXT, type TEXT); INSERT INTO workflow_states VALUES ('s-triage', 'triage');").unwrap();
        let nine: Vec<Json> = (0..9).map(|_| json!({"field": "priority", "op": "is", "value": 1})).collect();
        assert!(validate("issues", &json!(nine)).unwrap_err().contains("at most 8"));
        assert!(validate("issues", &json!([{"field": "colour", "op": "is", "value": "x"}])).is_err());
        assert!(validate("issues", &json!([{"field": "label", "op": "is", "value": "x"}])).is_err());
        assert!(validate("issues", &json!([{"field": "assignee", "op": "is"}])).is_err());
        let c = validate(
            "issues",
            &json!([
                {"field": "label", "op": "includes", "value": ["bug"]},
                {"field": "status_type", "op": "is", "value": "triage"},
                {"field": "assignee", "op": "is_empty"},
                {"field": "title", "op": "contains", "value": "crash"},
            ]),
        )
        .unwrap();
        let row = json!({"label_ids": ["bug", "ios"], "state_id": "s-triage", "assignee_id": null, "title": "App CRASHES on launch"});
        assert!(matches(&conn, "issues", &row, &c));
        let assigned = json!({"label_ids": ["bug"], "state_id": "s-triage", "assignee_id": "u1", "title": "crash"});
        assert!(!matches(&conn, "issues", &assigned, &c));
        assert_eq!(describe(&c), "label includes bug, status_type is triage, assignee is empty, title contains crash");
    }
}
