//! What the source has, what comes over and what stays there, by kind. An adapter notes every
//! item it drops (`leave`), the run notes every item it cannot place, and whatever is still
//! unaccounted for afterwards is reported as such, so nothing goes missing without a line.

use super::model::{Bundle, LeftOut};
use serde_json::{Value as Json, json};
use std::collections::{BTreeSet, HashSet};

/// The kinds a coverage report counts, in the order it lists them.
pub const KINDS: &[&str] = &["issues", "projects", "initiatives", "cycles", "documents", "labels", "views", "templates", "relations"];

/// Issues the person running the import chose to leave out.
pub const NOT_CHOSEN: &str = "You chose to leave them out";
/// The residue: a gap here is a fault in the importer, and is shown rather than hidden.
const UNEXPLAINED: &str = "Tangent could not place them";

/// Note that `id` stays in the source. The same reason is one line, however many there are.
pub fn leave(list: &mut Vec<LeftOut>, kind: &str, reason: &str, id: impl Into<String>) {
    let id = id.into();
    match list.iter_mut().find(|l| l.kind == kind && l.reason == reason) {
        Some(l) => {
            l.ids.insert(id);
        }
        None => list.push(LeftOut { kind: kind.into(), reason: reason.into(), ids: BTreeSet::from([id]) }),
    }
}

/// A relation has no row of its own in a bundle; its two ends and kind name it.
pub fn relation_id(r: &super::model::Relation) -> String {
    format!("{}>{}:{}", r.from, r.to, r.kind)
}

/// The source ids of `kind` in the bundle, once each (a project of two teams is one project).
fn carried(b: &Bundle, kind: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for part in std::iter::once(b).chain(&b.more_teams) {
        match kind {
            "issues" => out.extend(part.issues.iter().map(|x| x.id.clone())),
            "projects" => out.extend(part.projects.iter().map(|x| x.id.clone())),
            "initiatives" => out.extend(part.initiatives.iter().map(|x| x.id.clone())),
            "cycles" => out.extend(part.cycles.iter().map(|x| x.id.clone())),
            "documents" => out.extend(part.docs.iter().map(|x| x.id.clone())),
            "labels" => out.extend(part.labels.iter().map(|x| x.id.clone())),
            "views" => out.extend(part.views.iter().chain(&part.tabs).map(|x| x.id.clone())),
            "templates" => out.extend(part.templates.iter().map(|x| x.id.clone())),
            "relations" => out.extend(part.relations.iter().map(relation_id)),
            _ => {}
        }
    }
    out
}

fn reasons<'a>(list: impl Iterator<Item = &'a LeftOut>, kind: &str, except: impl Fn(&str) -> bool) -> (BTreeSet<String>, Vec<Json>) {
    let mut all = BTreeSet::new();
    let mut lines = vec![];
    for l in list.filter(|l| l.kind == kind) {
        let n = l.ids.iter().filter(|id| !except(id) && all.insert((*id).clone())).count();
        if n > 0 {
            lines.push(json!({ "count": n, "reason": l.reason }));
        }
    }
    (all, lines)
}

/// Before the run: per kind, how many the source has, how many come and how many are there
/// from an earlier import (`before`), with the reasons for the rest.
pub fn preview(b: &Bundle, before: &HashSet<(String, String)>) -> Json {
    let mut out = vec![];
    for kind in KINDS {
        let carried = carried(b, kind);
        let (left, lines) = reasons(b.left_out.iter(), kind, |id| carried.contains(id));
        if carried.is_empty() && left.is_empty() {
            continue;
        }
        let already = carried.iter().filter(|id| before.contains(&(kind.to_string(), (*id).clone()))).count();
        out.push(json!({ "kind": kind, "found": carried.len() + left.len(), "coming": carried.len() - already, "already": already, "left_out": lines }));
    }
    json!(out)
}

/// What one run did with each source item, collected over all its teams.
#[derive(Default)]
pub struct Outcome {
    /// Written by this run.
    pub brought: HashSet<(String, String)>,
    /// There already, from an earlier import.
    pub kept: HashSet<(String, String)>,
    pub left: Vec<LeftOut>,
}

impl Outcome {
    pub fn brought(&mut self, kind: &str, id: impl Into<String>) {
        self.brought.insert((kind.into(), id.into()));
    }

    pub fn kept(&mut self, kind: &str, id: impl Into<String>) {
        self.kept.insert((kind.into(), id.into()));
    }

    pub fn leave(&mut self, kind: &str, reason: &str, id: impl Into<String>) {
        leave(&mut self.left, kind, reason, id);
    }

    /// After the run, in the shape of `preview` with `imported` for `coming`.
    pub fn report(&self, b: &Bundle) -> Json {
        let mut out = vec![];
        for kind in KINDS {
            let carried = carried(b, kind);
            let has = |set: &HashSet<(String, String)>, id: &str| set.contains(&(kind.to_string(), id.to_string()));
            let placed = |id: &str| has(&self.brought, id) || has(&self.kept, id);
            let (left, mut lines) = reasons(b.left_out.iter().chain(&self.left), kind, placed);
            let found: BTreeSet<&String> = carried.iter().chain(&left).collect();
            if found.is_empty() {
                continue;
            }
            let imported = found.iter().filter(|id| has(&self.brought, id)).count();
            let already = found.iter().filter(|id| has(&self.kept, id) && !has(&self.brought, id)).count();
            let lost = found.len() - imported - already - left.len();
            if lost > 0 {
                lines.push(json!({ "count": lost, "reason": UNEXPLAINED }));
            }
            out.push(json!({ "kind": kind, "found": found.len(), "imported": imported, "already": already, "left_out": lines }));
        }
        json!(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{Doc, Project};
    use super::*;

    #[test]
    fn every_item_is_counted_once_and_a_gap_is_never_hidden() {
        let project = |id: &str| Project { id: id.into(), ..Default::default() };
        let doc = |id: &str| Doc { id: id.into(), ..Default::default() };
        let mut b = Bundle { projects: vec![project("p")], docs: vec![doc("a"), doc("b"), doc("c")], ..Default::default() };
        b.more_teams.push(Bundle { projects: vec![project("p")], ..Default::default() });
        leave(&mut b.left_out, "documents", "Personal", "x");
        leave(&mut b.left_out, "documents", "Personal", "x");
        leave(&mut b.left_out, "documents", "Personal", "y");
        let before = HashSet::from([("documents".to_string(), "a".to_string())]);
        assert_eq!(preview(&b, &before), json!([
            {"kind":"projects","found":1,"coming":1,"already":0,"left_out":[]},
            {"kind":"documents","found":5,"coming":2,"already":1,"left_out":[{"count":2,"reason":"Personal"}]},
        ]));
        let mut run = Outcome::default();
        run.kept("documents", "a");
        run.brought("documents", "b");
        run.brought("projects", "p");
        assert_eq!(run.report(&b), json!([
            {"kind":"projects","found":1,"imported":1,"already":0,"left_out":[]},
            {"kind":"documents","found":5,"imported":1,"already":1,"left_out":[{"count":2,"reason":"Personal"},{"count":1,"reason":UNEXPLAINED}]},
        ]));
        run.leave("documents", "Their issue is not part of this import", "c");
        assert_eq!(run.report(&b)[1]["left_out"][1], json!({"count":1,"reason":"Their issue is not part of this import"}));
    }
}
