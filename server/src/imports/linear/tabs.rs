//! The public CustomView filter can select attached tabs, but it cannot return
//! the owning page. Keep them separate until the importer chooses a reviewed page.
use super::{
    Json, json, leave,
    model::{Bundle, View},
};
use std::collections::{HashMap, HashSet};

fn teams(b: &Bundle) -> impl Iterator<Item = &Bundle> {
    std::iter::once(b).chain(&b.more_teams)
}

fn kind(v: &View) -> &'static str {
    if !v.workspace && v.project_view {
        "team_projects"
    } else if !v.workspace {
        "team"
    } else if v.project_view {
        "projects"
    } else {
        "issues"
    }
}

// A multi-team project may map to more than one destination. Never silently
// pick the first copy. Use the same candidate set for review and validation.
fn pages(b: &Bundle) -> Vec<(&'static str, String, String)> {
    let mut out = vec![];
    let mut counts = HashMap::new();
    for project in teams(b).flat_map(|part| &part.projects) {
        *counts.entry(&project.id).or_insert(0) += 1;
    }
    for part in teams(b) {
        for project in &part.projects {
            if counts[&project.id] == 1 && !project.id.is_empty() {
                let label = format!(
                    "{} · {}",
                    project.name,
                    part.team_key.as_deref().unwrap_or_default()
                );
                out.push(("issues", format!("project:{}", project.id), label));
            }
        }
    }
    for i in &b.initiatives {
        if !i.id.is_empty() {
            out.push(("projects", format!("initiative:{}", i.id), i.name.clone()));
        }
    }
    out.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)));
    out.insert(
        0,
        ("projects", "projects".into(), "Workspace projects".into()),
    );
    out
}

pub(crate) fn review(b: &Bundle) -> Json {
    if teams(b).all(|part| part.tabs.is_empty()) {
        return Json::Null;
    }
    let tabs = teams(b)
        .flat_map(|part| {
            part.tabs.iter().map(move |v| {
                json!({
                    "id": v.id, "name": v.name, "kind": kind(v),
                    "team": (!v.workspace).then_some(&part.team_key),
                    "description": v.description, "board": v.display["layout"] == "board"
                })
            })
        })
        .collect::<Vec<_>>();
    let targets = pages(b)
        .into_iter()
        .map(|(kind, id, name)| json!({"kind":kind,"id":id,"name":name}))
        .collect::<Vec<_>>();
    json!({"tabs": tabs, "pages":targets})
}

const UNPLACED: &str = "You did not choose a page for them";

fn leave_unplaced(b: &mut Bundle) {
    let tabs: Vec<String> = std::iter::once(&mut b.tabs).chain(b.more_teams.iter_mut().map(|t| &mut t.tabs)).flat_map(|t| t.drain(..)).map(|v| v.id).collect();
    for id in tabs {
        leave(&mut b.left_out, "views", UNPLACED, id);
    }
}

/// Validate against the exact review before claiming the run or creating any teams.
/// Only selected tabs join the ordinary view mapping and deduplication pipeline.
pub(crate) fn select(
    b: &mut Bundle,
    targets: &HashMap<String, String>,
) -> Result<(), &'static str> {
    if targets.is_empty() {
        leave_unplaced(b);
        return Ok(());
    }
    let pages: HashSet<_> = pages(b).into_iter().map(|(k, id, _)| (k, id)).collect();
    let mut found = 0;
    let mut unplaced = vec![];
    // Check the primary team and the additional teams using disjoint field borrows.
    for (tabs, views) in std::iter::once((&mut b.tabs, &mut b.views)).chain(
        b.more_teams
            .iter_mut()
            .map(|team| (&mut team.tabs, &mut team.views)),
    ) {
        for v in tabs.drain(..) {
            let Some(target) = targets.get(&v.id) else {
                unplaced.push(v.id);
                continue;
            };
            let valid = if !v.workspace {
                target == kind(&v)
            } else {
                pages.contains(&(kind(&v), target.clone()))
            };
            if !valid || v.private_owner.is_some() || v.initiative_view {
                return Err("Choose a compatible destination from this tab’s review.");
            }
            views.push(v);
            found += 1;
        }
    }
    if found != targets.len() {
        return Err("Choose only shared tabs from this import review.");
    }
    for id in unplaced {
        leave(&mut b.left_out, "views", UNPLACED, id);
    }
    Ok(())
}
