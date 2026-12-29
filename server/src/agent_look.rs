//! How an agent's avatar looks (`agent_identities.color` and `.avatar`): a small character that
//! the agent puts together from named parts with `introduce_yourself`. Only the parts are stored.
//! The apps draw it (`apple/Shared/AgentBlob.swift`), so the names here and there must match.

use serde_json::{Map, Value as Json, json};

/// Each choice, and what it looks like: an agent picks without seeing the picture.
const EYES: &[(&str, &str)] = &[
    ("round", "round and open"),
    ("tall", "tall ovals"),
    ("dots", "small dots"),
    ("happy", "arched with joy"),
    ("calm", "relaxed, nearly closed"),
    ("wink", "one eye winking"),
    ("squint", "squeezed shut with laughter, > <"),
    ("sleepy", "closed, asleep"),
    ("hearts", "two hearts"),
];
const MOUTHS: &[(&str, &str)] = &[("smile", "wide gentle smile"), ("grin", "open smile"), ("laugh", "big open laugh"), ("shy", "small smile"), ("kiss", "puckered lips")];
const LOOKS: &[&str] = &["ahead", "left", "right", "up", "down", "up-left", "up-right", "down-left", "down-right"];
const SPACINGS: &[&str] = &["close", "normal", "wide"];
const MAX_TILT: i64 = 20;

/// Character and background colours for agents that choose none.
pub const PAIRS: &[(&str, &str)] = &[
    ("#F88C49", "#0A5B83"),
    ("#69D2E7", "#0A5B83"),
    ("#F1F4DC", "#1C799F"),
    ("#1C799F", "#F1F4DC"),
    ("#F49AC1", "#7A2E5D"),
    ("#7BC47F", "#1F5C3F"),
    ("#FFD15C", "#B4531A"),
    ("#B9A5F0", "#4B3A94"),
    ("#D9534F", "#FBD9C5"),
    ("#0E7C66", "#CDEFE3"),
];

/// The inputs `color` and `avatar` of `introduce_yourself`.
pub fn inputs() -> (Json, Json) {
    let names = |all: &[(&str, &str)]| all.iter().map(|(n, _)| json!(n)).collect::<Vec<_>>();
    let meanings = |all: &[(&str, &str)]| all.iter().map(|(n, d)| format!("{n} ({d})")).collect::<Vec<_>>().join(", ");
    (
        json!({ "type": "string", "description": "Your character's color as #RRGGBB. Its face turns black or white to stay readable." }),
        json!({
            "type": ["object", "null"],
            "description": "How your avatar looks: a small round-headed character that people see beside everything you write. Make it your own. Anything you leave out is chosen for you, or stays as it is when you change your profile. null starts over with an automatic look.",
            "properties": {
                "eyes": { "type": "string", "enum": names(EYES), "description": meanings(EYES) },
                "mouth": { "type": "string", "enum": names(MOUTHS), "description": meanings(MOUTHS) },
                "background": { "type": "string", "description": "The color behind the character as #RRGGBB. Must differ clearly from `color`." },
                "tilt": { "type": "integer", "minimum": -MAX_TILT, "maximum": MAX_TILT, "description": "Leans the head, in degrees. Above 0 leans right." },
                "look": { "type": "string", "enum": LOOKS, "description": "Where the face looks." },
                "eye_spacing": { "type": "string", "enum": SPACINGS },
            },
            "additionalProperties": false,
        }),
    )
}

/// `#rrggbb` in capitals.
pub fn color(key: &str, value: &str) -> Result<String, String> {
    match rgb(value) {
        Some(_) => Ok(value.to_ascii_uppercase()),
        None => Err(format!("{key} must look like #69D2E7")),
    }
}

/// What an agent asked to change: `None` for nothing, `Some(None)` to start over.
pub type Change = Option<Option<Map<String, Json>>>;

/// Check the `avatar` argument. A part set to null goes back to the automatic one.
pub fn change(avatar: Option<&Json>) -> Result<Change, String> {
    let given = match avatar {
        None => return Ok(None),
        Some(Json::Null) => return Ok(Some(None)),
        Some(Json::Object(o)) => o,
        Some(_) => return Err("avatar must be an object such as {\"eyes\": \"happy\", \"mouth\": \"grin\"}".into()),
    };
    let names = |all: &[(&'static str, &str)]| all.iter().map(|(n, _)| *n).collect::<Vec<_>>();
    let mut out = Map::new();
    for (key, value) in given {
        let one_of = |all: &[&str]| match value.as_str().filter(|v| all.contains(v)) {
            Some(v) => Ok(json!(v)),
            None => Err(format!("avatar.{key} must be one of: {}", all.join(", "))),
        };
        let checked = match key.as_str() {
            "eyes" | "mouth" | "look" | "eye_spacing" | "tilt" | "background" if value.is_null() => Json::Null,
            "eyes" => one_of(&names(EYES))?,
            "mouth" => one_of(&names(MOUTHS))?,
            "look" => one_of(LOOKS)?,
            "eye_spacing" => one_of(SPACINGS)?,
            "tilt" => match value.as_i64().filter(|t| (-MAX_TILT..=MAX_TILT).contains(t)) {
                Some(t) => json!(t),
                None => return Err(format!("avatar.tilt must be a whole number from -{MAX_TILT} to {MAX_TILT}")),
            },
            "background" => json!(color("avatar.background", value.as_str().unwrap_or_default())?),
            _ => return Err(format!("avatar has no {key}. It takes eyes, mouth, background, tilt, look and eye_spacing. The character's own color is `color`")),
        };
        out.insert(key.clone(), checked);
    }
    Ok(Some(Some(out)))
}

/// The look of the agent `id` in `color`: what it had, with `change` made to it. Every part has a
/// value, so that all apps draw the same picture.
pub fn apply(id: &str, color: &str, had: Option<&Json>, change: Change) -> Result<Json, String> {
    let auto = automatic(id, color);
    let mut look = auto.clone();
    let start_over = matches!(change, Some(None));
    let change = change.flatten().unwrap_or_default();
    if let Some(had) = had.and_then(Json::as_object).filter(|_| !start_over) {
        look.extend(had.clone());
    }
    for (key, value) in &change {
        look.insert(key.clone(), if value.is_null() { auto[key].clone() } else { value.clone() });
    }
    if look["background"].as_str().is_none_or(|b| !differ(b, color)) {
        if change.get("background").is_some_and(|b| !b.is_null()) {
            return Err(format!("avatar.background is too close to your color {color}, so your character would disappear. Pick a clearly lighter or darker one"));
        }
        // A new color that hides the character against the background it had.
        look.insert("background".into(), auto["background"].clone());
    }
    Ok(Json::Object(look))
}

/// The look of an agent that chooses nothing. Always the same for the same agent. The parts that
/// say something (hearts, asleep, a kiss) are left for agents that mean them.
fn automatic(id: &str, color: &str) -> Map<String, Json> {
    let seed = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let pick = |shift: u32, n: usize| (seed >> shift) as usize % n;
    let background = PAIRS.iter().find(|(c, _)| *c == color).map_or_else(|| behind(color), |(_, b)| (*b).to_string());
    let look = json!({
        "eyes": EYES[pick(8, EYES.len() - 2)].0,
        "mouth": MOUTHS[pick(16, MOUTHS.len() - 1)].0,
        "background": background,
        "tilt": pick(24, 25) as i64 - 12,
        "look": LOOKS[pick(32, LOOKS.len())],
        "eye_spacing": SPACINGS[pick(40, SPACINGS.len())],
    });
    look.as_object().cloned().unwrap_or_default()
}

fn rgb(hex: &str) -> Option<[f64; 3]> {
    let digits = hex.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let v = u32::from_str_radix(digits, 16).ok()?;
    Some([16, 8, 0].map(|s| f64::from(v >> s & 0xFF)))
}

/// Whether a character in one color can be seen on the other.
fn differ(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (rgb(a), rgb(b)) else { return false };
    a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt() >= 60.0
}

/// A background for any color: a dark shade of a light one, a light tint of a dark one.
fn behind(color: &str) -> String {
    let c = rgb(color).unwrap_or([128.0; 3]);
    let light = c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114 > 128.0;
    let [r, g, b] = c.map(|v| if light { v * 0.4 } else { v + (255.0 - v) * 0.8 }.round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_always_shows_on_its_own_background() {
        for (c, b) in PAIRS {
            assert!(differ(c, b), "{c} on {b}");
        }
        for v in 0..=0xFFF_u32 {
            let c = format!("#{0:X}{0:X}{1:X}{1:X}{2:X}{2:X}", v >> 8, v >> 4 & 15, v & 15);
            assert!(differ(&c, &behind(&c)), "{c} on {}", behind(&c));
        }
    }
}
