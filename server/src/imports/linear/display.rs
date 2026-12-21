//! Linear's preference strings are open-ended. Decode only values understood
//! by TangentKit.DisplayOptions so a new option cannot break the whole view.
use super::{Json, json};

pub(super) const FIELDS: &str = "layout issueGrouping issueSubGrouping issueNesting
    viewOrdering viewOrderingDirection showCompletedIssues showSubIssues showTriageIssues
    showEmptyGroups showEmptyGroupsList showEmptyGroupsBoard
    showEmptySubGroups showEmptySubGroupsList showEmptySubGroupsBoard
    fieldPriority fieldId fieldStatus fieldLabels fieldAssignee fieldDateCreated
    fieldDateUpdated fieldDueDate fieldEstimate fieldProject fieldCycle fieldMilestone
    fieldLinkCount fieldPullRequests fieldRelease fieldSentryIssues";

// Preserve native defaults when the source only specifies a few columns.
// An explicit false on every default column really means an empty field list.
const COLUMNS: &[(&str, &str, bool)] = &[
    ("fieldPriority", "priority", true),
    ("fieldId", "identifier", true),
    ("fieldStatus", "status", true),
    ("fieldLabels", "labels", true),
    ("fieldAssignee", "assignee", true),
    ("fieldDateCreated", "created", true),
    ("fieldDateUpdated", "updated", false),
    ("fieldDueDate", "dueDate", false),
    ("fieldEstimate", "estimate", false),
    ("fieldProject", "project", false),
    ("fieldCycle", "cycle", false),
    ("fieldMilestone", "milestone", false),
    ("fieldLinkCount", "links", false),
    ("fieldPullRequests", "pullRequests", false),
    ("fieldRelease", "release", false),
    ("fieldSentryIssues", "sentry", false),
];

fn grouping(value: &str) -> Option<&str> {
    Some(match value {
        "workflowState" => "status",
        "projectMilestone" => "milestone",
        "rootIssue" => "parent",
        "sla" | "focus" | "assignee" | "priority" | "project" | "cycle" | "team" | "label"
        | "customer" | "release" | "none" => value,
        _ => return None,
    })
}

pub(super) fn translate(view: &Json, private: bool) -> (Json, bool) {
    // The effective preferences on a shared view include the API key
    // holder's personal overrides. Only request and read its shared defaults.
    let prefs = if private {
        &view["viewPreferencesValues"]
    } else {
        &view["organizationViewPreferences"]["preferences"]
    };
    let mut out = json!({});
    let mut partial = false;
    match prefs["layout"].as_str() {
        Some(layout @ ("list" | "board")) => out["layout"] = json!(layout),
        Some(_) => partial = true,
        None => {}
    }
    for (key, target) in [
        ("issueGrouping", "grouping"),
        ("issueSubGrouping", "subGrouping"),
    ] {
        if let Some(raw) = prefs[key].as_str() {
            if let Some(group) = grouping(raw) {
                out[target] = json!(group);
            } else {
                partial = true;
            }
        }
    }
    if let Some(raw) = prefs["viewOrdering"].as_str() {
        let sort = match raw {
            "dateCreated" => Some("created"),
            "dateUpdated" => Some("updated"),
            "workflowState" => Some("status"),
            "manual" | "priority" | "title" | "dueDate" | "customerCount" | "customerRevenue" => {
                Some(raw)
            }
            _ => None,
        };
        if let Some(sort) = sort {
            out["ordering"] = json!(sort);
            if sort != "manual"
                && let Some(direction) = prefs["viewOrderingDirection"].as_str()
            {
                // The date and customer comparators start highest first.
                let descending = matches!(
                    sort,
                    "created" | "updated" | "customerCount" | "customerRevenue"
                );
                match direction {
                    "asc" | "desc" => out["reverse"] = json!((direction == "desc") != descending),
                    _ => partial = true,
                }
            }
        } else {
            partial = true;
        }
    }
    if let Some(raw) = prefs["showCompletedIssues"].as_str() {
        match raw {
            "all" | "none" => out["completed"] = json!(raw),
            "day" | "pastDay" | "lastDay" => out["completed"] = json!("pastDay"),
            "week" | "pastWeek" | "lastWeek" => out["completed"] = json!("pastWeek"),
            "month" | "pastMonth" | "lastMonth" => out["completed"] = json!("pastMonth"),
            _ => partial = true,
        }
    }
    match prefs["issueNesting"].as_str() {
        Some("none") => out["nestSubIssues"] = json!(false),
        Some("showMatching") => out["nestSubIssues"] = json!(true),
        // Don't pull issues outside the filter into a view.
        Some("showAll") => {
            out["nestSubIssues"] = json!(true);
            partial = true;
        }
        Some(_) => partial = true,
        None => {}
    }
    for (from, to) in [
        ("showTriageIssues", "showTriage"),
        ("showSubIssues", "showSubIssues"),
    ] {
        if let Some(flag) = prefs[from].as_bool() {
            out[to] = json!(flag);
        }
    }
    // Preserve both layouts across personal layout switches. The older
    // single flag still describes the active layout for pre-upgrade clients.
    for key in ["showEmptyGroups", "showEmptySubGroups"] {
        let list = format!("{key}List");
        let board = format!("{key}Board");
        let fallback = prefs[key].as_bool();
        let l = prefs[&list].as_bool().or(fallback);
        let b = prefs[&board].as_bool().or(fallback);
        if l.is_some() || b.is_some() {
            let (l, b) = (l.unwrap_or(false), b.unwrap_or(false));
            out[key] = json!(if out["layout"] == "board" { b } else { l });
            if l != b {
                out[list] = json!(l);
                out[board] = json!(b);
            }
        }
    }
    if COLUMNS.iter().any(|&(key, _, _)| prefs[key].is_boolean()) {
        out["fields"] = json!(
            COLUMNS
                .iter()
                .filter_map(|&(key, field, default)| prefs[key]
                    .as_bool()
                    .unwrap_or(default)
                    .then_some(field))
                .collect::<Vec<_>>()
        );
    }
    (out, partial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_defaults_never_publish_the_importers_overrides() {
        let v = json!({"organizationViewPreferences":{"preferences":{"layout":"board","issueGrouping":"workflowState",
            "issueSubGrouping":"projectMilestone","viewOrdering":"dateCreated","viewOrderingDirection":"asc",
            "showEmptyGroupsBoard":false,"showEmptyGroups":true,"fieldId":false,"fieldEstimate":true}},
            "viewPreferencesValues":{"layout":"list","issueGrouping":"assignee","viewOrdering":"title","viewOrderingDirection":"desc"}});
        let (shared, partial) = translate(&v, false);
        assert!(!partial);
        assert_eq!(
            shared,
            json!({"layout":"board","grouping":"status","subGrouping":"milestone","ordering":"created",
            "reverse":true,"showEmptyGroups":false,"showEmptyGroupsList":true,"showEmptyGroupsBoard":false,"fields":["priority","status","labels","assignee","created","estimate"]})
        );
        assert_eq!(
            translate(&v, true).0,
            json!({"layout":"list","grouping":"assignee","ordering":"title","reverse":true})
        );
        assert_eq!(
            translate(&json!({"viewPreferencesValues":{"layout":"board"}}), false).0,
            json!({})
        );
    }

    #[test]
    fn unsupported_options_keep_supported_fields_and_do_not_widen_filters() {
        let (display, partial) = translate(
            &json!({"viewPreferencesValues":{"layout":"split","issueGrouping":"labelGroup",
            "viewOrdering":"estimate","showCompletedIssues":"currentCycle","issueNesting":"showAll","showSubIssues":false,
            "fieldId":false,"fieldPriority":false,"fieldStatus":false,"fieldLabels":false,"fieldDateCreated":false,"fieldAssignee":false}}),
            true,
        );
        assert!(partial);
        assert_eq!(
            display,
            json!({"showSubIssues":false,"nestSubIssues":true,"fields":[]})
        );
    }
}
