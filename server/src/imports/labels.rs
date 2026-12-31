//! Labels and label groups of a run. Issues, templates and views name labels, so every label a
//! team can use must resolve by its source name, also after Tangent had to change the name.
//!
//! A run into one team makes every label a label of that team. A run of several teams keeps the
//! source's workspace labels as workspace labels, so nobody ends up with a copy per team. If a
//! destination already has its own label of that name, the label and its group stay with the
//! teams that have or use them instead: a second one would only sit beside it.

use super::coverage::Outcome;
use super::model::{Bundle, Issue, Label};
use super::{CLIENT_ID, Refusal, bad, internal, m, uuid};
use crate::Store;
use crate::store::{Mutation, labels as rules};
use rusqlite::{Connection, params};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const PALETTE: [&str; 8] = ["#6E79D6", "#26B5CE", "#4CB782", "#F2C94C", "#F2994A", "#EB5757", "#BB87FC", "#95A2B3"];

pub fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The name Tangent accepts for a source label: no "/", at most `NAME_MAX` characters, and none
/// of the built-in property names.
pub fn accepted(name: &str) -> String {
    let name = name.replace('/', "-").split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = name.chars().take(rules::NAME_MAX).collect();
    let short = short.trim_end();
    if rules::RESERVED.iter().any(|r| r.eq_ignore_ascii_case(short)) { format!("{short} (imported)") } else { short.to_string() }
}

/// Groups whose labels some issue carries two of, against the group's own rule. They come over
/// as groups that allow several, because Tangent would refuse those issues otherwise.
fn crowded<'a>(issues: impl Iterator<Item = &'a Issue>, labels: &[&Label]) -> HashSet<String> {
    let group_of: HashMap<String, &str> = labels.iter().filter_map(|l| Some((key(&l.name), l.parent.as_deref()?))).collect();
    let mut out = HashSet::new();
    for issue in issues {
        let mut seen: HashMap<&str, String> = HashMap::new();
        for name in &issue.labels {
            let name = key(name);
            if let Some(group) = group_of.get(&name)
                && seen.insert(group, name.clone()).is_some_and(|other| other != name)
            {
                out.insert(group.to_string());
            }
        }
    }
    out
}

/// Labels to write in one scope (a team, or the workspace), and where each source name leads.
pub struct Plan<'a> {
    scope: Option<&'a str>,
    /// Source name, in lower case -> label id: what issues, templates and views look up.
    pub by_name: HashMap<String, String>,
    groups: HashMap<String, String>,
    /// Workspace groups, whose names a team's groups may not repeat and whose labels it can't join.
    above: HashMap<String, String>,
    /// Labels that cannot be applied as they are -> what to unarchive first (itself, its group).
    asleep: HashMap<String, Vec<String>>,
    crowded: HashSet<String>,
    source: Vec<&'a Label>,
    /// One of several teams: it takes the source's workspace labels only where it has a part of
    /// them already or an issue needs them. Another team of the run has the rest.
    one_of_several: bool,
    pub muts: Vec<Mutation>,
    /// (external id, label id) for `import_items`.
    pub items: Vec<(String, String)>,
    /// Retired in the source: archived once the issues that carry them are written.
    pub archive: Vec<String>,
    pub created: usize,
}

impl<'a> Plan<'a> {
    /// `by_name`: labels this scope can use already. `earlier`: those an earlier import made.
    pub fn new(c: &Connection, scope: Option<&'a str>, source: Vec<&'a Label>, by_name: HashMap<String, String>, issues: impl Iterator<Item = &'a Issue>, earlier: &HashSet<String>, one_of_several: bool) -> rusqlite::Result<Self> {
        let mut crowded = crowded(issues, &source);
        let (mut groups, mut above, mut by_name, mut asleep) = (HashMap::new(), HashMap::new(), by_name, HashMap::new());
        // Retired labels and groups count: their names are taken, and an earlier import made some.
        let mut stmt = c.prepare(
            "SELECT l.name, l.id, l.is_group, l.team_id IS ?1, l.archived_at IS NOT NULL, g.id, g.archived_at IS NOT NULL
             FROM labels l LEFT JOIN labels g ON g.id = l.parent_id WHERE l.team_id IS ?1 OR l.team_id IS NULL ORDER BY l.team_id IS NULL",
        )?;
        let mut rows = stmt.query([scope])?;
        while let Some(row) = rows.next()? {
            let (name, id, group, here): (String, String, bool, bool) = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
            let (archived, parent, parent_archived): (bool, Option<String>, bool) = (row.get(4)?, row.get(5)?, row.get(6)?);
            if group {
                let names = if here { &mut groups } else { &mut above };
                names.insert(key(&name), id);
                continue;
            }
            let wake: Vec<String> = archived.then(|| id.clone()).into_iter().chain(parent.filter(|_| parent_archived)).collect();
            if !wake.is_empty() {
                asleep.insert(id.clone(), wake);
            }
            by_name.entry(key(&name)).or_insert(id);
        }
        drop(rows);
        let mut plan = Plan { scope, by_name, groups, above, asleep, crowded: HashSet::new(), source, one_of_several, muts: vec![], items: vec![], archive: vec![], created: 0 };
        // A new group takes in the loose labels an earlier import made of its members.
        let new: Vec<&Label> = plan.source.iter().copied().filter(|l| l.group && plan.belongs(l) && !plan.groups.contains_key(&key(&accepted(&l.name)))).collect();
        for g in new {
            let mut loose = vec![];
            for l in plan.source.iter().filter(|l| l.parent.as_ref() == Some(&g.id)) {
                if let Some(id) = plan.by_name.get(&key(&l.name)).filter(|id| earlier.contains(*id))
                    && c.query_row("SELECT parent_id IS NULL AND team_id IS ?2 FROM labels WHERE id = ?1", params![id, scope], |r| r.get::<_, bool>(0))?
                {
                    loose.push(id.clone());
                }
            }
            let ids = json!(loose).to_string();
            if c.query_row(
                "SELECT EXISTS (SELECT 1 FROM issues i WHERE (SELECT COUNT(*) FROM json_each(i.label_ids) j WHERE j.value IN (SELECT value FROM json_each(?1))) > 1)",
                [&ids],
                |r| r.get::<_, bool>(0),
            )? {
                crowded.insert(g.id.clone());
            }
            plan.crowded = crowded.clone();
            let Some(group) = plan.group(&g.id) else { continue };
            for id in loose {
                plan.muts.push(m("labels", &id, "update", json!({ "parent_id": group })));
            }
        }
        plan.crowded = crowded;
        Ok(plan)
    }

    /// Whether this scope takes `label`. A group and its labels go together.
    fn belongs(&self, label: &Label) -> bool {
        let family = label.parent.as_ref().unwrap_or(&label.id);
        !(label.workspace && self.one_of_several)
            || self.source.iter().any(|l| {
                (l.id == *family || l.parent.as_ref() == Some(family))
                    && if l.group { self.groups.contains_key(&key(&accepted(&l.name))) } else { self.by_name.contains_key(&key(&l.name)) }
            })
    }

    fn external(&self, name: &str) -> String {
        format!("{}/{}", self.scope.unwrap_or("workspace"), key(name))
    }

    /// The group with this source id, made when it is not there.
    fn group(&mut self, id: &str) -> Option<String> {
        let g = *self.source.iter().find(|l| l.group && l.id == id)?;
        let name = accepted(&g.name);
        if name.is_empty() {
            return None;
        }
        if let Some(there) = self.groups.get(&key(&name)) {
            return Some(there.clone());
        }
        if self.above.contains_key(&key(&name)) {
            return None;
        }
        let gid = uuid();
        let exclusive = g.exclusive && !self.crowded.contains(&g.id);
        self.muts.push(m("labels", &gid, "create", json!({
            "team_id": self.scope, "name": name, "color": self.color(g.color.as_deref()), "description": g.description, "is_group": true, "exclusive": exclusive,
        })));
        self.items.push((format!("group/{}", self.external(&g.name)), gid.clone()));
        self.groups.insert(key(&name), gid.clone());
        if g.archived {
            self.archive.push(gid.clone());
        }
        self.created += 1;
        Some(gid)
    }

    fn color(&self, known: Option<&str>) -> String {
        known.map_or_else(|| PALETTE[self.created % PALETTE.len()].to_string(), str::to_string)
    }

    /// Make `name` resolve, for an issue about to be written when `applied`. `color`: for a
    /// label the source's list does not hold.
    pub fn want(&mut self, name: &str, color: Option<&str>, applied: bool) {
        let wanted = key(name);
        let name_here = accepted(name);
        if name_here.is_empty() {
            return;
        }
        if let Some(there) = self.by_name.get(&wanted).or_else(|| self.by_name.get(&key(&name_here))).cloned() {
            if applied {
                // Retired since: open it for this run only.
                for id in self.asleep.remove(&there).unwrap_or_default() {
                    if !self.archive.contains(&id) {
                        self.muts.push(m("labels", &id, "update", json!({ "archived_at": null })));
                        self.archive.push(id);
                    }
                }
            }
            self.by_name.insert(wanted, there);
            return;
        }
        let known = self.source.iter().copied().find(|l| !l.group && key(&l.name) == wanted);
        let parent = known.and_then(|l| l.parent.clone()).and_then(|g| {
            // A group that was there before may allow one label per issue. Never fight it.
            let clash = self.crowded.contains(&g);
            let id = self.group(&g)?;
            (!clash || self.items.iter().any(|(_, made)| *made == id)).then_some(id)
        });
        let lid = uuid();
        let color = self.color(known.and_then(|l| l.color.as_deref()).or(color));
        self.muts.push(m("labels", &lid, "create", json!({
            "team_id": self.scope, "name": name_here, "color": color, "description": known.and_then(|l| l.description.clone()), "parent_id": parent,
        })));
        self.items.push((self.external(name), lid.clone()));
        self.by_name.insert(key(&name_here), lid.clone());
        self.by_name.insert(wanted, lid.clone());
        if known.is_some_and(|l| l.archived) {
            self.archive.push(lid);
        }
        self.created += 1;
    }

    /// Every label and group of the source, used or not.
    pub fn want_all(&mut self) {
        let all: Vec<&Label> = self.source.iter().copied().filter(|l| self.belongs(l)).collect();
        for l in all {
            if l.group {
                self.group(&l.id);
            } else {
                self.want(&l.name, None, false);
            }
        }
    }

    /// Which of the source's labels are in place, and whether this plan made them.
    pub fn note(&self, outcome: &mut Outcome) {
        let made: HashSet<&str> = self.items.iter().map(|(_, id)| id.as_str()).collect();
        for l in &self.source {
            let id = if l.group { let name = key(&accepted(&l.name)); self.groups.get(&name).or_else(|| self.above.get(&name)) } else { self.by_name.get(&key(&l.name)) };
            match id {
                Some(id) if made.contains(id.as_str()) => outcome.brought("labels", &l.id),
                Some(_) => outcome.kept("labels", &l.id),
                None => {}
            }
        }
    }
}

/// The workspace labels of a run of several teams. Returns those the teams keep for themselves,
/// how many were written, and the ones to archive at the end of the run.
pub fn workspace<'a>(store: &Store, import: &str, actor: &str, b: &'a Bundle, existing: &[&str], outcome: &mut Outcome) -> Result<(Vec<&'a Label>, usize, Vec<String>), Refusal> {
    let source: Vec<&Label> = b.labels.iter().filter(|l| l.workspace).collect();
    if b.more_teams.is_empty() || source.is_empty() {
        return Ok((source, 0, vec![]));
    }
    let plan = store
        .with_conn(|c| -> rusqlite::Result<_> {
            // Names the destinations already have as labels of their own.
            let mut taken = HashSet::new();
            let mut stmt = c.prepare("SELECT name FROM labels WHERE team_id = ?1")?;
            for team in existing {
                for owner in crate::subteams::self_and_ancestors(c, team)? {
                    for name in stmt.query_map([&owner], |r| r.get::<_, String>(0))? {
                        taken.insert(key(&name?));
                    }
                }
            }
            let mut stmt = c.prepare("SELECT name, id FROM labels WHERE team_id IS NULL AND is_group = 0 AND archived_at IS NULL")?;
            let there: HashMap<String, String> = stmt.query_map([], |r| Ok((key(&r.get::<_, String>(0)?), r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            // A group and its labels share one scope, so one taken name moves them all.
            let split: HashSet<&str> = source
                .iter()
                .filter(|l| taken.contains(&key(&accepted(&l.name))) && !there.contains_key(&key(&accepted(&l.name))))
                .map(|l| l.parent.as_deref().unwrap_or(&l.id))
                .collect();
            let (own, shared): (Vec<&Label>, Vec<&Label>) = source.into_iter().partition(|l| split.contains(l.parent.as_deref().unwrap_or(&l.id)));
            let issues = std::iter::once(b).chain(&b.more_teams).flat_map(|p| &p.issues);
            let mut plan = Plan::new(c, None, shared, there, issues, &HashSet::new(), false)?;
            plan.want_all();
            Ok((own, plan))
        })
        .map_err(internal)?;
    let (own, plan) = plan;
    if !plan.muts.is_empty() {
        store.mutate_connector(actor, CLIENT_ID, &plan.muts).map_err(|e| bad(format!("the labels were refused: {}", e.message)))?;
        store
            .with_conn(|c| -> rusqlite::Result<()> {
                for (ext, id) in &plan.items {
                    c.execute("INSERT OR REPLACE INTO import_items (import_id, entity, external_id, entity_id) VALUES (?1, 'labels', ?2, ?3)", params![import, ext, id])?;
                }
                Ok(())
            })
            .map_err(internal)?;
    }
    plan.note(outcome);
    Ok((own, plan.created, plan.archive))
}

/// Retire labels after the issues that carry them are in: a retired label cannot be applied.
pub fn archive(store: &Store, actor: &str, ids: &[String]) -> Result<(), Refusal> {
    if ids.is_empty() {
        return Ok(());
    }
    let ts = crate::time::format_ts(store.now_ms());
    let muts: Vec<Mutation> = ids.iter().map(|id| m("labels", id, "update", json!({ "archived_at": ts }))).collect();
    store.mutate_connector(actor, CLIENT_ID, &muts).map(|_| ()).map_err(|e| bad(e.message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tangent_refuses_are_changed_instead_of_stopping_the_import() {
        assert_eq!(accepted("Bug"), "Bug");
        assert_eq!(accepted("  UI / UX  "), "UI - UX");
        assert_eq!(accepted("Estimate"), "Estimate (imported)");
        assert_eq!(accepted(&"x".repeat(90)).chars().count(), rules::NAME_MAX);
    }
}
