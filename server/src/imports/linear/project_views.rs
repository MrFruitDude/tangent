//! Standalone project and initiative views. Resolve identities only after all
//! destination teams, projects and initiatives have been assigned IDs.
use super::super::linear_views::{next_day, priorities};
use super::{Json, json};
use crate::project_views::{Kind, RowFilter};

pub(super) const FIELDS: &str =
    "projectLayout projectGrouping projectViewOrdering showCompletedProjects projectZoomLevel";

fn single(v: &Json) -> Option<(&str, &Json)> {
    let map = v.as_object()?;
    if map.len() != 1 {
        return None;
    }
    map.iter().next().map(|(k, v)| (k.as_str(), v))
}

pub(super) fn initiative_status(status: &str) -> Option<&'static str> {
    match status {
        "Active" => Some("active"),
        "Proposed" => Some("proposed"),
        "Planned" => Some("planned"),
        "Completed" => Some("done"),
        "Canceled" => Some("canceled"),
        _ => None,
    }
}

/// The categories a list of project statuses stands for. Tangent keeps a project's category, so
/// a list translates only when it holds every status of the categories it touches.
fn categories(by: &str, list: &[Json], statuses: &[Json]) -> Option<Vec<String>> {
    let named = |s: &Json| list.contains(&s[by]);
    if !list.iter().all(|v| statuses.iter().any(|s| s[by] == *v)) {
        return None;
    }
    let mut types: Vec<&str> = statuses.iter().filter(|s| named(s)).map(|s| s["type"].as_str()).collect::<Option<_>>()?;
    types.sort_unstable();
    types.dedup();
    statuses.iter().filter(|s| types.iter().any(|t| s["type"] == *t)).all(named).then(|| types.iter().map(|t| t.to_string()).collect())
}

fn condition(kind: Kind, key: &str, value: &Json, statuses: &[Json]) -> Option<Json> {
    let (mut cmp, mut raw) = single(value)?;
    // Linear's teams collection is different from an initiative's lead team.
    // Reject project-only predicates even if they have a familiar shape.
    let key = if kind == Kind::Initiatives {
        match key {
            "leadTeam" => "team",
            "owner" | "health" | "priority" | "targetDate" | "name" | "status" => key,
            _ => return None,
        }
    } else {
        key
    };
    let mut collection = None;
    let field = match key {
        "name" if cmp == "containsIgnoreCase" && !raw.as_str()?.trim().is_empty() => {
            return Some(json!({"field":"name","op":"contains","values":[raw]}));
        }
        "targetDate" | "startDate" if cmp == "lt" || cmp == "gte" => {
            if !crate::time::is_date(raw.as_str()?) {
                return None;
            }
            return Some(
                json!({"field":key,"op":if cmp=="lt" {"before"} else {"after"},"values":[raw]}),
            );
        }
        // "Until the 5th" is "before the 6th".
        "targetDate" | "startDate" if cmp == "lte" || cmp == "gt" => {
            let day = raw.as_str().filter(|d| crate::time::is_date(d)).and_then(next_day)?;
            return Some(json!({"field":key,"op":if cmp=="lte" {"before"} else {"after"},"values":[day]}));
        }
        "priority" if matches!(cmp, "lt" | "lte" | "gt" | "gte") => {
            return Some(json!({"field":"priority","op":"in","values":priorities(cmp, raw)?}));
        }
        "status" if kind == Kind::Projects && matches!(cmp, "id" | "name") => {
            let by = cmp;
            (cmp, raw) = single(raw)?;
            let (op, list) = match cmp {
                "in" | "nin" => (cmp == "in", raw.as_array()?.as_slice()),
                "eq" | "neq" => (cmp == "eq", std::slice::from_ref(raw)),
                _ => return None,
            };
            let types = categories(by, list, statuses).filter(|t| !t.is_empty())?;
            return Some(json!({"field":"projectStatus","op":if op {"in"} else {"notIn"},"values":types}));
        }
        "lead" | "startDate" | "targetDate" if cmp == "null" => {
            return Some(
                json!({"field":key,"op":if raw.as_bool()? {"empty"} else {"notEmpty"},"values":[]}),
            );
        }
        "owner" | "team" if kind == Kind::Initiatives && cmp == "null" => {
            return Some(json!({"field":key,"op":if raw.as_bool()? {"empty"} else {"notEmpty"},"values":[]}));
        }
        "owner" | "team" if kind == Kind::Initiatives && cmp == "id" => {
            (cmp, raw) = single(raw)?;
            key
        }
        "status" if kind == Kind::Initiatives => "initiativeStatus",
        "health" => "health",
        "priority" => "priority",
        "state" => "projectStatus",
        "status" if cmp == "type" => {
            (cmp, raw) = single(raw)?;
            "projectStatus"
        }
        "lead" if cmp == "id" => {
            (cmp, raw) = single(raw)?;
            "lead"
        }
        "accessibleTeams" | "initiatives" if matches!(cmp, "some" | "every") => {
            collection = Some(cmp);
            let ("id", id) = single(raw)? else {
                return None;
            };
            (cmp, raw) = single(id)?;
            if key == "accessibleTeams" {
                "team"
            } else {
                "initiative"
            }
        }
        _ => return None,
    };
    let op = match cmp {
        "eq" | "in" => "in",
        "neq" | "nin" => "notIn",
        _ => return None,
    };
    if collection.is_some_and(|c| (c == "some") != (op == "in")) {
        return None;
    }
    let args = if matches!(cmp, "in" | "nin") {
        raw.as_array()?.as_slice()
    } else {
        std::slice::from_ref(raw)
    };
    if args.is_empty() {
        return None;
    }
    let mut values = vec![];
    for arg in args {
        let text = match field {
            "priority" => {
                let n = arg.as_u64()?;
                if n > 4 {
                    return None;
                }
                n.to_string()
            }
            "initiativeStatus" => initiative_status(arg.as_str()?)?.to_owned(),
            "health" => match arg.as_str()? {
                "onTrack" => "on_track".into(),
                "atRisk" => "at_risk".into(),
                "offTrack" => "off_track".into(),
                _ => return None,
            },
            "projectStatus" if !crate::schema::PROJECT_STATUSES.contains(&arg.as_str()?) => {
                return None;
            }
            _ => arg.as_str().filter(|s| !s.trim().is_empty())?.to_owned(),
        };
        values.push(text);
    }
    Some(json!({"field":field,"op":op,"values":values}))
}

fn conditions(kind: Kind, input: &Json, statuses: &[Json], depth: u8) -> Option<Vec<Json>> {
    if depth > 12 {
        return None;
    }
    let mut result = vec![];
    for (key, value) in input.as_object()? {
        match key.as_str() {
            "and" => {
                for part in value.as_array()? {
                    result.extend(conditions(kind, part, statuses, depth + 1)?);
                }
            }
            "or" => {
                // Only a disjunction of positive membership tests on one
                // field can be flattened without dropping the team boundary.
                // An empty list adds no condition in Linear either.
                if value.as_array()?.is_empty() {
                    continue;
                }
                let mut terms = vec![];
                for part in value.as_array()? {
                    let mut branch = conditions(kind, part, statuses, depth + 1)?;
                    // "Nobody or Ada": no lead is one more value of the same list.
                    if branch.len() == 1 && branch[0]["op"] == "empty" && matches!(branch[0]["field"].as_str(), Some("lead" | "owner")) {
                        branch[0]["op"] = json!("in");
                        branch[0]["values"] = json!([null]);
                    }
                    if branch.len() != 1 || branch[0]["op"] != "in" {
                        return None;
                    }
                    terms.push(branch.pop()?);
                }
                let mut first = terms.pop()?;
                for term in terms {
                    if term["field"] != first["field"] {
                        return None;
                    }
                    first["values"]
                        .as_array_mut()?
                        .extend_from_slice(term["values"].as_array()?);
                }
                result.push(first);
            }
            _ => result.push(condition(kind, key, value, statuses)?),
        }
    }
    Some(result)
}

/// `statuses`: the source's project statuses, for filters that name one by id.
pub(super) fn translate(input: &Json, statuses: &[Json]) -> Option<Json> {
    Some(json!({"match":"all","conditions":conditions(Kind::Projects,input,statuses,0)?}))
}

pub(super) fn translate_initiative(input: &Json) -> Option<Json> {
    Some(json!({"match":"all","conditions":conditions(Kind::Initiatives,input,&[],0)?}))
}

// Unlike projects, initiatives may have no team. Keep a workspace view
// dynamic and only constrain it by lead team when the source did.
pub(in crate::imports) fn resolve_initiative(
    input: &Json,
    lookup: impl Fn(&str, &str) -> Option<String>,
) -> Option<Json> {
    let mut f = input.clone();
    for c in f["conditions"].as_array_mut()? {
        let field = c["field"].as_str()?.to_owned();
        if matches!(field.as_str(), "team" | "owner") {
            for v in c["values"].as_array_mut()?.iter_mut().filter(|v| !v.is_null()) {
                *v = json!(lookup(&field, v.as_str()?)?);
            }
        }
    }
    RowFilter::parse(Kind::Initiatives, &f).ok()?;
    Some(f)
}

pub(super) fn initiative_display(view: &Json) -> (Json, bool) {
    let prefs = if view["shared"] == false {
        &view["viewPreferencesValues"]
    } else {
        &view["organizationViewPreferences"]["preferences"]
    };
    let mut out = json!({});
    let mut partial = false;
    for (source, key) in [("initiativeGrouping", "grouping"), ("initiativesViewOrdering", "ordering")] {
        let Some(raw) = prefs[source].as_str() else { continue };
        let value = match (key, raw) {
            ("grouping", "owner") => "lead",
            ("grouping", "none" | "health") => raw,
            ("ordering", "sortOrder") => "manual",
            ("ordering", "updatedAt") => "updated",
            (_, "status" | "priority") => raw,
            _ => {
                partial = true;
                continue;
            }
        };
        out[key] = json!(value);
    }
    (out, partial)
}

pub(in crate::imports) fn resolve(
    input: &Json,
    teams: &[String],
    workspace: bool,
    lookup: impl Fn(&str, &str) -> Option<String>,
) -> Option<Json> {
    if teams.is_empty()
        || input["match"] != "all"
        || teams.iter().collect::<std::collections::HashSet<_>>().len() != teams.len()
    {
        return None;
    }
    let mut f = input.clone();
    let conditions = f["conditions"].as_array_mut()?;
    let mut scoped = false;
    for c in conditions.iter_mut() {
        let field = c["field"].as_str()?.to_owned();
        if !matches!(field.as_str(), "team" | "lead" | "initiative") {
            continue;
        }
        for v in c["values"].as_array_mut()?.iter_mut().filter(|v| !v.is_null()) {
            let id = lookup(&field, v.as_str()?)?;
            if field == "team" && !teams.contains(&id) {
                return None;
            }
            *v = json!(id);
        }
        scoped |= field == "team" && c["op"] == "in" && !c["values"].as_array()?.is_empty();
    }
    // Team views already have a team_id. Keep it separate from any
    // explicit accessibleTeams condition, including when the view moves.
    if workspace && !scoped {
        conditions.push(json!({"field":"team","op":"in","values":teams}));
    }
    RowFilter::parse(Kind::Projects, &f).ok()?;
    Some(f)
}

pub(super) fn display(view: &Json) -> (Json, bool) {
    let prefs = if view["shared"] == false {
        &view["viewPreferencesValues"]
    } else {
        &view["organizationViewPreferences"]["preferences"]
    };
    let mut out = json!({});
    let mut partial = false;
    for (source, key) in [
        ("projectLayout", "layout"),
        ("projectGrouping", "grouping"),
        ("projectViewOrdering", "ordering"),
        ("showCompletedProjects", "completed"),
        ("projectZoomLevel", "timelineZoom"),
    ] {
        let Some(raw) = prefs[source].as_str() else {
            continue;
        };
        let text = match (key, raw) {
            ("layout", "board" | "timeline" | "list") => raw,
            ("grouping", "statusType") => "status",
            ("grouping", "startDate") => "start",
            ("grouping", "targetDate") => "target",
            (
                "grouping",
                "status" | "priority" | "lead" | "health" | "team" | "initiative" | "none",
            ) => raw,
            ("ordering", "sortOrder") => "manual",
            ("ordering", "updatedAt") => "updated",
            ("ordering", "createdAt") => "created",
            ("ordering", "status" | "priority") => raw,
            ("completed", "week") => "pastWeek",
            ("completed", "month") => "pastMonth",
            ("completed", "all" | "none") => raw,
            ("timelineZoom", "week" | "month" | "quarter" | "year") => raw,
            _ => {
                partial = true;
                continue;
            }
        };
        out[key] = json!(text);
    }
    if out["layout"] == "board" && out["grouping"].as_str().is_some_and(|g| g != "status") {
        partial = true;
    }
    (out, partial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initiatives_use_only_native_predicates_and_preserve_teamless_results() {
        for invalid in [
            json!({"status":{"eq":"done"}}),
            json!({"lead":{"id":{"eq":"not-an-owner"}}}),
            json!({"teams":{"some":{"id":{"eq":"t"}}}}),
            json!({"health":{"eq":"unknown"}}),
            json!({"or":[{"priority":{"eq":2}}, {"status":{"eq":"Active"}}]}),
            json!({"targetDate":{"lt":"P1M"}}),
        ] {
            assert!(translate_initiative(&invalid).is_none(), "{invalid}");
        }
        let input = json!({"owner":{"null":true},"leadTeam":{"null":true},"status":{"in":["Planned","Proposed","Canceled"]}});
        let native = resolve_initiative(&translate_initiative(&input).unwrap(), |_,_| None).unwrap();
        let f = RowFilter::parse(Kind::Initiatives, &native).unwrap();
        assert!(f.matches(&json!({"status":"proposed"}), &[]));
        assert!(!f.matches(&json!({"status":"planned","lead_team_id":"team"}), &[]));
        assert!(!f.matches(&json!({"status":"canceled","owner_id":"user"}), &[]));
        let (display, partial) = initiative_display(&json!({"organizationViewPreferences":{"preferences":{
            "initiativeGrouping":"labelGroup","initiativesViewOrdering":"sortOrder"
        }}}));
        assert!(partial);
        assert_eq!(display, json!({"ordering":"manual"}));
    }

    #[test]
    fn preserve_every_branch_or_skip_the_view() {
        for input in [
            Json::Null,
            json!({"or":[{"priority":{"eq":1}},{"state":{"eq":"started"}}]}),
            json!({"and":[{"priority":{"gte":"high"}},{"name":{"containsIgnoreCase":"x"}}]}),
            json!({"accessibleTeams":{"some":{"id":{"neq":"x"}}}}),
            json!({"status":{"type":{"in":["planned","unknown"]}}}),
            json!({"startDate":{"lt":"-P1M"}}),
            json!({"priority":{"eq":1.5}}),
            json!({"lead":{"id":{"eq":""}}}),
        ] {
            assert!(translate(&input, &[]).is_none(), "{input}");
        }
        let raw = json!({"and":[{"or":[{"state":{"eq":"started"}},{"status":{"type":{"eq":"planned"}}}]},
            {"accessibleTeams":{"every":{"id":{"nin":["other"]}}}},{"targetDate":{"gte":"2026-01-01"}},
            {"name":{"containsIgnoreCase":"API"}},{"lead":{"id":{"eq":"ada"}}}]});
        let f = translate(&raw, &[]).unwrap();
        let teams = ["a".into(), "b".into()];
        let map = |field: &str, _: &str| {
            Some(if field == "team" {
                "b".to_owned()
            } else {
                "user".to_owned()
            })
        };
        assert!(resolve(&f, &teams, true, |_, _| None).is_none());
        assert!(resolve(&f, &["b".into(), "b".into()], true, map).is_none());
        let saved = resolve(&f, &teams, true, map).unwrap();
        let native = RowFilter::parse(Kind::Projects, &saved).unwrap();
        let mut p = json!({"status":"started","name":"API service","team_ids":["a"],"target_date":"2026-01-01","lead_id":"user"});
        assert!(native.matches(&p, &[]));
        for team in ["b", "outside"] {
            p["team_ids"] = json!([team]);
            assert!(!native.matches(&p, &[]));
        }
    }

    #[test]
    fn unmapped_initiatives_and_unknown_layouts() {
        let f = translate(&json!({"initiatives":{"some":{"id":{"in":["i","missing"]}}}}), &[]).unwrap();
        assert!(
            resolve(&f, &["t".into()], true, |_, s| (s == "i")
                .then(|| "mapped".into()))
            .is_none()
        );
        let (d, warn) = display(&json!({"organizationViewPreferences":{"preferences":{
            "projectLayout":"timeline","projectZoomLevel":"quarter","projectGrouping":"labelGroup",
            "projectViewOrdering":"createdAt","showCompletedProjects":"month"}}}));
        assert!(warn);
        assert_eq!(
            d,
            json!({"layout":"timeline","timelineZoom":"quarter","ordering":"created","completed":"pastMonth"})
        );
    }

    #[test]
    fn a_project_status_named_by_id_needs_its_whole_category() {
        let statuses = [json!({"id":"a","name":"Doing","type":"started"}), json!({"id":"b","name":"Testing","type":"started"}), json!({"id":"c","name":"Done","type":"completed"})];
        let read = |f: Json| translate(&f, &statuses).map(|f| f["conditions"].clone());
        assert_eq!(read(json!({"status":{"id":{"in":["b","a"]}}})), Some(json!([{"field":"projectStatus","op":"in","values":["started"]}])));
        assert_eq!(read(json!({"status":{"name":{"neq":"Done"}}})), Some(json!([{"field":"projectStatus","op":"notIn","values":["completed"]}])));
        assert_eq!(read(json!({"status":{"id":{"eq":"a"}}})), None, "half a category");
        assert_eq!(read(json!({"status":{"id":{"in":["c","gone"]}}})), None);
        assert_eq!(read(json!({"or":[]})), Some(json!([])));
        assert_eq!(read(json!({"health":{"in":["atRisk"]},"priority":{"lte":1},"targetDate":{"lte":"2026-12-31"}})), Some(json!([
            {"field":"health","op":"in","values":["at_risk"]},
            {"field":"priority","op":"in","values":["0","1"]},
            {"field":"targetDate","op":"before","values":["2027-01-01"]},
        ])));
        let f = translate(&json!({"or":[{"lead":{"null":true}},{"lead":{"id":{"eq":"ada"}}}]}), &[]).unwrap();
        let saved = resolve(&f, &["t".into()], false, |_, _| Some("user".into())).unwrap();
        let native = RowFilter::parse(Kind::Projects, &saved).unwrap();
        assert!(native.matches(&json!({"lead_id":null}), &[]) && native.matches(&json!({"lead_id":"user"}), &[]));
        assert!(!native.matches(&json!({"lead_id":"other"}), &[]));
    }
}
