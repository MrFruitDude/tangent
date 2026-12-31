//! Every label of a team and of the source workspace, whether or not an issue uses it. Issues
//! carry label names; views and templates refer to labels by id, so the names go into `Names`.
use super::{Bundle, Http, Json, model::Label, pages};
use crate::imports::linear_views::Names;
use std::collections::{HashMap, HashSet};

/// A label row, and the label it is an inherited copy of. Sub-teams list copies of the labels
/// above them.
type Row = (Label, Option<String>);

fn read(row: &Json, workspace: bool) -> Result<Row, String> {
    let id = row["id"].as_str().filter(|s| !s.is_empty()).ok_or("Linear omitted a label ID")?;
    let name = row["name"].as_str().ok_or("Linear omitted a label name")?;
    let group = row["isGroup"] == true;
    let label = Label {
        id: id.into(),
        name: name.into(),
        color: row["color"].as_str().map(str::to_owned),
        description: row["description"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        parent: row["parent"]["id"].as_str().map(str::to_owned),
        group,
        // A group without an explicit type allows one label per issue.
        exclusive: group && row["groupType"] != "multiSelect",
        workspace,
        archived: row["archivedAt"].is_string() || row["retiredBy"].is_object(),
    };
    Ok((label, row["inheritedFrom"]["id"].as_str().map(str::to_owned)))
}

pub(super) async fn workspace(http: &Http<'_>, url: &str) -> Result<Vec<Label>, String> {
    pages::WORKSPACE_LABELS.fetch(http, url, None).await?.iter().map(|r| read(r, true).map(|(l, _)| l)).collect()
}

/// This team's labels into its bundle, and the names of all it can use into `names`. Returns
/// the labels of each group by group id, for form templates.
pub(super) async fn team(http: &Http<'_>, url: &str, team: &str, workspace: &[Label], b: &mut Bundle, names: &mut Names) -> Result<HashMap<String, Vec<String>>, String> {
    let rows = pages::LABELS.fetch(http, url, Some(team)).await?.iter().map(|r| read(r, false)).collect::<Result<Vec<Row>, _>>()?;
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for l in workspace.iter().chain(rows.iter().map(|(l, _)| l)).filter(|l| !l.group) {
        names.labels.insert(l.id.clone(), l.name.clone());
        if let Some(color) = &l.color {
            b.label_colors.entry(l.name.clone()).or_insert_with(|| color.clone());
        }
        if let Some(group) = &l.parent {
            groups.entry(group.clone()).or_default().push(l.name.clone());
        }
    }
    let shared: HashSet<&str> = workspace.iter().map(|l| l.id.as_str()).collect();
    for (label, origin) in rows {
        // The original stays in place for now: `settle` knows whether its team comes too.
        if shared.contains(label.id.as_str()) || origin.as_deref().is_some_and(|o| shared.contains(o)) {
            continue;
        }
        if let Some(origin) = origin {
            b.inherited_labels.insert(label.id.clone(), origin);
        }
        b.labels.push(label);
    }
    Ok(groups)
}

/// Once every team is read: a copy whose original comes too is not a label of its own.
pub(super) fn settle(parts: &mut [Bundle]) {
    let all: HashSet<String> = parts.iter().flat_map(|p| p.labels.iter().map(|l| l.id.clone())).collect();
    for part in parts {
        let copies = std::mem::take(&mut part.inherited_labels);
        part.labels.retain(|l| copies.get(&l.id).is_none_or(|o| !all.contains(o)));
    }
}
