//! Resolve source ids while reviewing. Attach only teams created by this run,
//! once their workflows, rosters and labels exist, in one native nesting batch.
use super::{Json, json, model::Bundle, workflow::Workflow};
use crate::{
    Store, access,
    imports::{CLIENT_ID, m},
    subteams,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Hierarchy {
    pub(super) parent_key: Option<String>,
    pub(super) note: Option<String>,
    pub(super) workflow: bool,
    pub(super) estimates: bool,
    depth: usize,
}

pub(super) fn prepare(parts: &mut [Bundle], teams: &[Json]) -> Result<(), String> {
    let selected: HashMap<_, _> = teams
        .iter()
        .enumerate()
        .map(|(i, t)| (t["id"].as_str().unwrap(), i))
        .collect();
    for (i, team) in teams.iter().enumerate() {
        if team["parent"].is_null() {
            continue;
        }
        let mut seen = HashSet::from([i]);
        let mut node = team;
        let mut parent = None;
        while !node["parent"].is_null() {
            let id = node["parent"]["id"]
                .as_str()
                .ok_or("Missing Linear parent team ID.")?;
            let Some(&next) = selected.get(id) else { break };
            if !seen.insert(next) {
                return Err("Linear returned a cycle in the team hierarchy.".into());
            }
            if seen.len() > subteams::MAX_LEVELS {
                return Err(format!(
                    "Teams can nest at most {} levels deep.",
                    subteams::MAX_LEVELS
                ));
            }
            parent.get_or_insert(next);
            node = &teams[next];
        }
        let child = parts[i].workflow.as_ref().unwrap();
        let mut h = Hierarchy::default();
        if let Some(p) = parent {
            let above = parts[p].workflow.as_ref().unwrap();
            if above.private() && (!child.private() || !child.members.is_subset(&above.members)) {
                h.note = Some("The private parent has a different membership list".into());
            } else if !above.private() && team["visibility"] == "restricted" {
                h.note = Some("Restricted access requires a private parent".into());
            } else {
                h.parent_key = parts[p].team_key.clone();
                h.depth = seen.len();
                h.estimates = team["inheritIssueEstimation"] == true;
                if team["inheritWorkflowStatuses"] == true {
                    if !child.same_statuses(above) {
                        return Err(format!(
                            "The inherited statuses for {} differ from its parent. Reload the import.",
                            team["key"]
                        ));
                    }
                    h.workflow = true;
                }
            }
        } else {
            h.note = Some("Parent outside this import".into());
        }
        parts[i].workflow.as_mut().unwrap().hierarchy = h;
    }
    Ok(())
}

struct Link<'a> {
    child: &'a str,
    parent: &'a str,
    flow: &'a Workflow,
    private_parent: bool,
}

pub(in crate::imports) fn attach(
    store: &Store,
    actor: &str,
    import: &str,
    root: &Bundle,
    destinations: &HashMap<String, String>,
    created: &HashSet<&str>,
) -> Result<usize, String> {
    let flows: HashMap<_, _> = std::iter::once(root)
        .chain(&root.more_teams)
        .filter_map(|part| Some((part.team_key.as_ref()?, part.workflow.as_ref()?)))
        .collect();
    let mut links = vec![];
    for (&key, &flow) in &flows {
        let Some(above) = &flow.hierarchy.parent_key else {
            continue;
        };
        let child = destinations[key].as_str();
        let parent = destinations[above].as_str();
        if created.contains(child) && created.contains(parent) {
            links.push(Link {
                child,
                parent,
                flow,
                private_parent: flows[above].private(),
            });
        }
    }
    if links.is_empty() {
        return Ok(0);
    }
    links.sort_by_key(|l| l.flow.hierarchy.depth);
    let now = store.now_ms();
    let ops = store
        .mutate_computed(actor, Some(CLIENT_ID), |c| {
            nesting_batch(c, &links, actor, import, now)
        })
        .map_err(|e| e.message)?;
    if ops.is_empty() {
        return Err("Team access or hierarchy changed during import.".into());
    }
    Ok(links.len())
}

// Runs inside the nesting transaction. Returning an empty plan rolls back
// any changes to invitations as well as leaving the teams independent.
fn nesting_batch(
    c: &Connection,
    links: &[Link<'_>],
    actor: &str,
    import: &str,
    now: i64,
) -> rusqlite::Result<Vec<crate::store::Mutation>> {
    let mut updates = vec![];
    let mut inherited = HashMap::new();
    for link in links {
        let Link {
            child,
            parent,
            flow,
            private_parent,
        } = *link;
        // Never rely on automatic parent enrollment to cross a privacy boundary.
        if access::team_is_private(c, parent)? != private_parent
            || access::team_is_private(c, child)? != flow.private()
            || subteams::parent_of(c, child)?.is_some()
            || subteams::parent_of(c, parent)?.is_some()
            || (private_parent
                && c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM team_members a WHERE a.team_id=?1 AND NOT EXISTS
                    (SELECT 1 FROM team_members b WHERE b.team_id=?2 AND b.user_id=a.user_id))",
                    [child, parent],
                    |r| r.get::<_, bool>(0),
                )?)
        {
            return Ok(vec![]);
        }
        let mut data = json!({"parent_team_id":parent,"inherit_workflow":flow.hierarchy.workflow,
                "inherit_estimates":flow.hierarchy.estimates, "nest_plan":{"labels":label_plan(c,child,parent,&mut inherited)?}});
        if flow.private() {
            data["subteam_access"] = json!(flow.visibility);
            if flow.visibility.as_deref() == Some("restricted") {
                data["join_policy"] = json!("open");
            }
        }
        updates.push(m("teams", child, "update", data));
    }
    // Pending users are absent from team_members. Carry only this run's
    // invitations up public branches, from the leaves towards the root.
    for link in links.iter().rev() {
        let mut stmt = c.prepare("SELECT id FROM invites WHERE accepted_at IS NULL AND revoked_at IS NULL
                AND EXISTS (SELECT 1 FROM json_each(team_ids) WHERE value=?1)
                AND NOT EXISTS (SELECT 1 FROM json_each(team_ids) WHERE value=?2)
                AND id IN (SELECT entity_id FROM import_items WHERE entity='invites' AND import_id=?3)")?;
        for id in stmt
            .query_map(params![link.child, link.parent, import], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        {
            if link.private_parent {
                return Ok(vec![]);
            }
            c.execute(
                "UPDATE invites SET team_ids=json_insert(team_ids,'$[#]',?1) WHERE id=?2",
                [link.parent, &id],
            )?;
            crate::audit::log(
                c,
                &crate::audit::Origin::default(),
                now,
                "member.invite_team_added",
                Some(actor),
                Some(("invite", &id)),
                json!({"team_id":link.parent,"import":import}),
            )?;
        }
    }
    Ok(updates)
}

// The interactive default merges identical names, deleting the child's ID.
// Keep the IDs already referenced by imported views, templates and issues.
fn label_plan(
    c: &Connection,
    child: &str,
    parent: &str,
    inherited: &mut HashMap<String, HashSet<String>>,
) -> rusqlite::Result<Json> {
    let mut stmt =
        c.prepare_cached("SELECT id,name FROM labels WHERE team_id=?1 ORDER BY name,id")?;
    let above = match inherited.get(parent) {
        Some(names) => names.clone(),
        None => stmt
            .query_map([parent], |r| Ok(r.get::<_, String>(1)?.to_lowercase()))?
            .collect::<rusqlite::Result<HashSet<_>>>()?,
    };
    let key: String = c.query_row("SELECT key FROM teams WHERE id=?1", [child], |r| r.get(0))?;
    let labels = stmt
        .query_map([child], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut used = above.clone();
    used.extend(labels.iter().map(|(_, name)| name.to_lowercase()));
    let mut plan = json!({});
    for (id, name) in labels {
        if !above.contains(&name.to_lowercase()) {
            continue;
        }
        let mut rename = format!("{name} ({key})");
        let mut n = 1;
        while !used.insert(rename.to_lowercase()) {
            n += 1;
            rename = format!("{name} ({key} {n})");
        }
        plan[id] = json!({"rename":rename});
    }
    inherited.insert(child.to_string(), used);
    Ok(plan)
}
