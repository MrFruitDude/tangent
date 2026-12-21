//! The shared update-feed cases (tests/fixtures/pulse_feed.json), which TangentKit's
//! `PulseFixtureTests` runs too, so the server's feed rules (`pulse.rs`) and the app's
//! (`Pulse.swift`) can't drift apart.

use serde_json::{Value, json};
use tangent_server::Store;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/pulse_feed.json")).unwrap()
}

fn ms(ts: &str) -> i64 {
    ts.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

/// The fixture's rows, written straight into a fresh database.
fn load(store: &Store, entities: &Value) {
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute_batch("PRAGMA foreign_keys = OFF")?;
            for (table, rows) in entities.as_object().unwrap() {
                for row in rows.as_array().unwrap() {
                    let obj = row.as_object().unwrap();
                    let cols: Vec<&String> = obj.keys().collect();
                    let vals: Vec<rusqlite::types::Value> = obj
                        .values()
                        .map(|v| match v {
                            Value::Null => rusqlite::types::Value::Null,
                            Value::Bool(b) => rusqlite::types::Value::Integer(*b as i64),
                            Value::Number(n) => rusqlite::types::Value::Integer(n.as_i64().unwrap()),
                            Value::String(s) => rusqlite::types::Value::Text(s.clone()),
                            other => rusqlite::types::Value::Text(other.to_string()),
                        })
                        .collect();
                    let sql = format!(
                        "INSERT INTO {table} ({}) VALUES ({})",
                        cols.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", "),
                        (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ")
                    );
                    c.execute(&sql, rusqlite::params_from_iter(vals)).unwrap_or_else(|e| panic!("{table} {row}: {e}"));
                }
            }
            c.execute_batch("PRAGMA foreign_keys = ON")
        })
        .unwrap();
}

#[test]
fn shared_pulse_fixture_cases() {
    let fx = fixture();
    let cases = fx["cases"].as_array().unwrap();
    assert!(cases.len() >= 15, "fixture has {} cases", cases.len());
    let mut failures = vec![];
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let store = Store::open_memory().unwrap();
        load(&store, &fx["entities"]);
        let viewer = case.get("viewer").unwrap_or(&fx["viewer"]).as_str().unwrap();
        let initiatives = case.get("initiatives").and_then(Value::as_bool).unwrap_or(true);
        let prefs = case.get("prefs").cloned().unwrap_or(json!({}));
        store
            .with_conn(|c| -> rusqlite::Result<()> {
                tangent_server::pulse::set_settings(c, &tangent_server::pulse::Settings { enabled: true, schedule: "weekly".into() })?;
                let mut s = tangent_server::initiatives::settings(c)?;
                s.enabled = initiatives;
                tangent_server::initiatives::set_settings(c, s)?;
                c.execute(
                    "INSERT INTO user_preferences (id, user_id, key, value, created_at, updated_at) VALUES ('pref', ?1, 'pulse', ?2, '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
                    rusqlite::params![viewer, prefs.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let now = ms(case.get("now").unwrap_or(&fx["now"]).as_str().unwrap());
        let got: Vec<String> = store
            .with_conn(|c| tangent_server::pulse::feed(c, viewer, case["tab"].as_str().unwrap(), case["feed"].as_str(), now))
            .unwrap()
            .unwrap_or_else(|e| panic!("{name}: {e:?}"))
            .into_iter()
            .map(|u| u.id)
            .collect();
        let want: Vec<String> = case["expect"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
