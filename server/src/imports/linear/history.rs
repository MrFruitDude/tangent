//! Turn each source history record into dated activity rows, retaining the
//! attribution of each change and never exposing a hidden resource's ID.
use super::{Json, model};
use model::HistoryEntry;
use std::collections::HashSet;

fn name(v: &Json) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn names(values: &Json) -> Vec<String> {
    values.as_array().into_iter().flatten().filter_map(|v| name(&v["name"]).map(str::to_owned)).collect()
}

fn resources(values: &Json, ids: &Json, noun: &str) -> Vec<String> {
    let mut visible = names(values);
    let missing = ids.as_array().map_or(0, Vec::len).saturating_sub(visible.len());
    if missing > 0 {
        visible.push(format!("{missing} unavailable {noun}{}", if missing == 1 { "" } else { "s" }));
    }
    visible
}

pub(super) fn read(nodes: &Json) -> Result<Vec<HistoryEntry>, String> {
    let mut seen = HashSet::new();
    let mut history = Vec::new();
    for h in nodes.as_array().ok_or("Linear omitted issue history")? {
        let id = name(&h["id"]).ok_or("Linear omitted a history ID")?;
        if !seen.insert(id) {
            continue;
        }
        let at = name(&h["createdAt"]).and_then(model::ts).ok_or("Linear returned an invalid history date")?;
        let actor = name(&h["actor"]["id"]).or_else(|| name(&h["actorId"]));
        let bot = &h["botActor"];
        let fallback = name(&h["actor"]["name"])
            .or_else(|| name(&bot["name"]))
            .or_else(|| name(&bot["userDisplayName"]))
            .or_else(|| name(&bot["type"]))
            .or_else(|| (h["triageResponsibilityAutoAssigned"] == true || !h["triageResponsibilityTeam"].is_null()).then_some("Triage"))
            .or_else(|| (h["autoArchived"] == true || h["autoClosed"] == true).then_some("Automation"));
        let editors = names(&h["descriptionUpdatedBy"]);
        let (lines, description) = history_text(h, !editors.is_empty());
        for (index, text) in lines.into_iter().enumerate() {
            // A single source record may also include edits made by the primary actor.
            let (actor, actor_name) = if description == Some(index) && !editors.is_empty() {
                (None, Some(editors.join(", ")))
            } else {
                (actor.map(str::to_owned), fallback.map(str::to_owned))
            };
            history.push(HistoryEntry { at: at.clone(), actor, actor_name, text });
        }
    }
    history.sort_by(|a, b| a.at.cmp(&b.at));
    Ok(history)
}

fn field(h: &Json, side: &str, key: &str) -> Option<String> {
    let v = &h[format!("{side}{key}")];
    if let Some(text) = name(&v["name"]).or_else(|| name(&v["identifier"])) {
        return Some(text.into());
    }
    if let Some(number) = v["number"].as_f64() {
        return Some(format!("Cycle {number}"));
    }
    if let Some(n) = v.as_f64() {
        if key == "Priority" {
            return Some(match n {
                0.0 => "No priority".into(),
                1.0 => "Urgent".into(),
                2.0 => "High".into(),
                3.0 => "Medium".into(),
                4.0 => "Low".into(),
                _ => n.to_string(),
            });
        }
        return Some(n.to_string());
    }
    if let Some(s) = v.as_str() {
        if matches!(key, "SlaStartedAt" | "SlaBreachesAt") && let Some(ts) = model::ts(s) {
            let time = ts.trim_end_matches('Z').trim_end_matches(".000").replace('T', " ");
            return Some(format!("{time} UTC"));
        }
        return Some(
            match (key, s) {
                ("SlaType", "all") => "All days",
                ("SlaType", "onlyBusinessDays") => "Business days",
                _ => s,
            }
            .into(),
        );
    }
    name(&h[format!("{side}{key}Id")]).map(|_| "unavailable".into())
}

// One history row can describe several simultaneous changes.
fn history_text(h: &Json, has_editors: bool) -> (Vec<String>, Option<usize>) {
    let mut lines = vec![];
    for (key, title, empty) in [
        ("State", "Status", "none"),
        ("Assignee", "Assignee", "nobody"),
        ("Title", "Title", "none"),
        ("Priority", "Priority", "none"),
        ("Estimate", "Estimate", "none"),
        ("DueDate", "Due date", "none"),
        ("Cycle", "Cycle", "none"),
        ("Project", "Project", "none"),
        ("ProjectMilestone", "Milestone", "none"),
        ("Team", "Team", "none"),
        ("Parent", "Parent", "none"),
        ("Delegate", "Delegate", "nobody"),
        ("SlaStartedAt", "SLA start", "none"),
        ("SlaBreachesAt", "SLA deadline", "none"),
        ("SlaType", "SLA calendar", "none"),
    ] {
        let before = field(h, "from", key);
        let after = field(h, "to", key);
        if before == after && h[format!("from{key}Id")] != h[format!("to{key}Id")] && before.is_some() {
            lines.push(format!("Changed {}", title.to_lowercase()));
        } else if before != after {
            lines.push(format!("{title}: {} → {}", before.as_deref().unwrap_or(empty), after.as_deref().unwrap_or(empty)));
        }
    }
    let mut labels = vec![];
    for action in ["added", "removed"] {
        let names = resources(&h[format!("{action}Labels")], &h[format!("{action}LabelIds")], "label");
        if !names.is_empty() {
            labels.push(format!("{action} {}", names.join(", ")));
        }
    }
    if !labels.is_empty() {
        lines.push(format!("Labels: {}", labels.join("; ")));
    }
    if let Some(breached) = h["toSlaBreached"].as_bool() {
        lines.push(if breached { "SLA breached" } else { "SLA breach cleared" }.into());
    } else if h["fromSlaBreached"].as_bool().is_some() {
        lines.push("Removed SLA breach status".into());
    }
    for (key, action) in [("addedToRelease", "Added to"), ("removedFromRelease", "Removed from")] {
        let releases = names(&h[format!("{key}s")]);
        let missing = h[format!("{key}Ids")].as_array().map_or(0, Vec::len).saturating_sub(releases.len());
        for release in releases {
            lines.push(format!("{action} release {release}"));
        }
        if missing > 0 {
            lines.push(format!("{action} {missing} unavailable release{}", if missing == 1 { "" } else { "s" }));
        }
    }
    if let Some(project) = name(&h["toConvertedProject"]["name"]) {
        lines.push(format!("Converted to project {project}"));
    } else if h["toConvertedProjectId"].is_string() {
        lines.push("Converted to a project".into());
    }
    if let Some(attachment) = name(&h["attachment"]["title"]) {
        lines.push(format!("Attachment changed: {attachment}"));
    } else if h["attachmentId"].is_string() {
        lines.push("Changed an attachment".into());
    }
    if let Some(source) = name(&h["issueImport"]["displayName"]) {
        lines.push(format!("Imported from {source}"));
    }
    let team = name(&h["triageResponsibilityTeam"]["name"]);
    if h["triageResponsibilityAutoAssigned"] == true {
        lines.push(format!("{} automatically assigned the issue", team.unwrap_or("Triage")));
    }
    let notified = names(&h["triageResponsibilityNotifiedUsers"]);
    if !notified.is_empty() {
        lines.push(format!("Notified {}", notified.join(", ")));
    }
    let description = (h["updatedDescription"] == true || has_editors).then_some(lines.len());
    if description.is_some() {
        lines.push("Updated the description".into());
    }
    if h["autoClosed"] == true {
        lines.push("Automatically closed the issue".into());
    }
    if h["autoArchived"] == true {
        lines.push("Automatically archived the issue".into());
    }
    for (field, yes, no) in [("archived", "Archived the issue", "Unarchived the issue"), ("trashed", "Moved to trash", "Restored from trash")] {
        if field == "archived" && h["autoArchived"] == true {
            continue;
        }
        if let Some(flag) = h[field].as_bool() {
            lines.push(if flag { yes } else { no }.into());
        }
    }
    for change in h["relationChanges"].as_array().into_iter().flatten() {
        let Some(key) = change["identifier"].as_str() else { continue };
        let action = match change["type"].as_str() {
            Some("ax") => "Blocks",
            Some("rx") => "No longer blocks",
            Some("ab") => "Blocked by",
            Some("rb") => "No longer blocked by",
            Some("ar") => "Related to",
            Some("rr") => "Unlinked",
            Some("ad") => "Duplicate of",
            Some("rd") => "No longer a duplicate of",
            Some("am") => "Marked as a duplicate of this issue:",
            Some("rm") => "Removed duplicate",
            Some("br") => "Blocker resolved:",
            Some("bo") => "Blocker reopened:",
            Some("xr") => "Resolved while blocking",
            Some("xo") => "Reopened while blocking",
            _ => "Changed relationship with",
        };
        lines.push(format!("{action} {key}"));
    }
    if lines.is_empty() {
        lines.push("Updated the issue".into());
    }
    (lines, description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hidden_references_are_distinct_from_unset_and_automation_is_attributed() {
        let entries = read(&json!([
            {"id":"a","createdAt":"2026-10-01T01:02:03Z","fromAssigneeId":"gone",
             "toAssignee":{"name":"Eve"},"toAssigneeId":"person","toConvertedProjectId":"p","attachmentId":"att",
             "addedToReleaseIds":["missing"],"autoArchived":true,"archived":true,"autoClosed":true},
            {"id":"b","createdAt":"2026-10-01T01:02:03Z","fromSlaBreached":true,"toSlaBreached":false,
             "toConvertedProject":{"name":"Launch"},"issueImport":{"displayName":"Team migration"}}
        ]))
        .unwrap();
        let lines: Vec<_> = entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(
            lines,
            vec![
                "Assignee: unavailable → Eve",
                "Added to 1 unavailable release",
                "Converted to a project",
                "Changed an attachment",
                "Automatically closed the issue",
                "Automatically archived the issue",
                "SLA breach cleared",
                "Converted to project Launch",
                "Imported from Team migration"
            ]
        );
        assert_eq!(entries[0].actor_name.as_deref(), Some("Automation"));
        assert!(entries.last().unwrap().actor_name.is_none());
    }

    #[test]
    fn malformed_history_is_not_silently_accepted() {
        for nodes in [json!(null), json!([{"createdAt":"2026-11-12"}]), json!([{"id":"h","createdAt":"invalid"}])] {
            assert!(read(&nodes).is_err());
        }
    }
}
