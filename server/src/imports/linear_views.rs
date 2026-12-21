//! CustomView.filterData is opaque on read. Accept the subset of IssueFilter
//! we can express exactly, and never drop one branch of an unknown predicate.
use crate::viewfilter::{Condition, Field, Match, Op, ViewFilter};
use serde_json::Value as Json;
use std::collections::HashMap;

pub(super) use super::model::ViewNames as Names;

fn single(v: &Json) -> Option<(&str, &Json)> {
    let obj = v.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.iter().next().map(|(k, v)| (k.as_str(), v))
}

fn predicate(key: &str, value: &Json, owner: Option<&Names>) -> Option<Condition> {
    use Field::*;
    let field = match key {
        "state" => Status,
        "labels" => Label,
        "priority" => Priority,
        "estimate" => Estimate,
        "assignee" => Assignee,
        "creator" => Creator,
        "team" => Team,
        "project" => Project,
        "projectMilestone" => Milestone,
        "cycle" => Cycle,
        "parent" => Parent,
        "title" => Title,
        "dueDate" => DueDate,
        "completedAt" => CompletedAt,
        "startedAt" => StartedAt,
        "canceledAt" => CanceledAt,
        "createdAt" => CreatedAt,
        "updatedAt" => UpdatedAt,
        _ => return None,
    };
    let (key, val) = single(value)?;
    if key == "null" && !matches!(field, Title | Priority | Label | Status | Team) {
        return Some(Condition { field, op: if val.as_bool()? { Op::Empty } else { Op::NotEmpty }, values: vec![] });
    }
    let one = |op, text: &str| Some(Condition { field, op, values: vec![Some(text.to_owned())] });
    let (field, (cmp, raw)) = match field {
        Status if key == "type" => (StatusType, single(val)?),
        Status if key == "name" => (Status, single(val)?),
        Label if matches!(key, "some" | "every") => {
            let (by, comparison) = single(val)?;
            if by != "id" {
                return None;
            }
            (Label, single(comparison)?)
        }
        Estimate if matches!(key, "gt" | "gte" | "lt" | "lte") => {
            let op = match key {
                "gt" => Op::Gt,
                "gte" => Op::Gte,
                "lt" => Op::Lt,
                _ => Op::Lte,
            };
            return one(op, &val.as_f64()?.to_string());
        }
        Estimate | Priority => (field, (key, val)),
        Title if key == "containsIgnoreCase" && !val.as_str()?.is_empty() => {
            return one(Op::Contains, val.as_str()?);
        }
        DueDate | CompletedAt | StartedAt | CanceledAt | CreatedAt | UpdatedAt => {
            let date = val.as_str()?;
            let date = if field == DueDate && crate::time::is_date(date) {
                date.to_owned()
            } else if field != DueDate {
                super::model::ts(date)?
            } else {
                return None;
            };
            return one(
                match key {
                    "eq" if field == DueDate => Op::On,
                    "gte" => Op::After,
                    "lt" => Op::Before,
                    _ => return None,
                },
                &date,
            );
        }
        Status | Team | Project | Milestone | Parent | Cycle | Assignee | Creator if key == "id" => (field, single(val)?),
        _ => return None,
    };
    let op = match cmp {
        "eq" | "in" => Op::In,
        "neq" | "nin" => Op::NotIn,
        _ => return None,
    };
    // "some id != x" also accepts issues carrying both x and another
    // label. Only "every id != x" means "does not have x".
    if field == Label && (key == "some") != (op == Op::In) {
        return None;
    }
    let list = match cmp {
        "in" | "nin" => raw.as_array()?.as_slice(),
        _ => std::slice::from_ref(raw),
    };
    if list.is_empty() {
        return None;
    }
    let mut values = vec![];
    for v in list {
        let text = if field == Estimate {
            // Tangent estimates are integer points. Never truncate a fractional equality.
            let n = v.as_f64()?;
            if n.fract() != 0.0 || !(0.0..=i32::MAX as f64).contains(&n) {
                return None;
            }
            (n as i32).to_string()
        } else if field == Priority {
            let n = v.as_f64()?;
            if n.fract() != 0.0 || !(0.0..=4.0).contains(&n) {
                return None;
            }
            n.to_string()
        } else {
            let s = v.as_str()?.trim();
            if s.is_empty() {
                return None;
            }
            match field {
                Label if owner.is_some() => owner?.labels.get(s)?.clone(),
                Status if owner.is_none() => format!("{key}:{s}"),
                Status if key == "id" => owner?.states.get(s)?.clone(),
                Team if owner.is_some_and(|names| s != names.team) => return None,
                StatusType if !matches!(s, "unstarted" | "started" | "completed" | "canceled" | "backlog") => {
                    return None;
                }
                _ => s.to_owned(),
            }
        };
        values.push(Some(text));
    }
    Some(Condition { field, op, values })
}

pub(super) fn translate(input: &Json, owner: Option<&Names>) -> Option<Json> {
    fn group(input: &Json, owner: Option<&Names>, depth: usize) -> Option<ViewFilter> {
        if depth > 12 {
            return None;
        }
        let mut out = ViewFilter::default();
        for (key, value) in input.as_object()? {
            if key == "and" || key == "or" {
                let mut children = ViewFilter { match_: if key == "or" { Match::Any } else { Match::All }, ..Default::default() };
                let items = value.as_array()?;
                if items.is_empty() {
                    return None;
                }
                for item in items {
                    let child = group(item, owner, depth + 1)?;
                    if child.is_empty() {
                        return None;
                    }
                    if child.conditions.len() == 1 && child.groups.is_empty() {
                        children.conditions.extend(child.conditions);
                    } else {
                        children.groups.push(child);
                    }
                }
                out.groups.push(children);
            } else {
                out.conditions.push(predicate(key, value, owner)?);
            }
        }
        Some(out)
    }
    serde_json::to_value(group(input, owner, 0)?).ok()
}

/// Resolve only after the user has selected a destination and mapped people.
pub(super) fn resolve(input: &Json, lookup: impl Fn(Field, &str) -> Option<String>) -> Option<Json> {
    let mut filter = ViewFilter::parse(input).ok()?;
    visit(&mut filter, &|field, value| Some(vec![lookup(field, value)?]))?;
    serde_json::to_value(filter).ok()
}

fn visit(filter: &mut ViewFilter, lookup: &impl Fn(Field, &str) -> Option<Vec<String>>) -> Option<()> {
    for condition in &mut filter.conditions {
        let mut values = vec![];
        for value in condition.values.iter().flatten() {
            for id in lookup(condition.field, value)? {
                values.push(Some(id));
            }
        }
        condition.values = values;
    }
    for group in &mut filter.groups {
        visit(group, lookup)?;
    }
    Some(())
}

/// Built in destination order. A source label shared by teams can become
/// several team labels. A status ID must never match a namesake in another team.
#[derive(Default)]
pub(super) struct Workspace {
    pub(super) teams: Vec<String>,
    // Team project views may reference other teams and initiatives created in the final batch.
    pub(super) pending_projects: Vec<PendingProjects>,
    pub(super) destinations: HashMap<String, String>,
    ids: HashMap<(Field, String), Option<Vec<String>>>,
}

/// The final batch can map every team and initiative. Only the owning
/// batch knows which people and invitations belong to its destination.
pub(super) struct PendingProjects {
    pub team: String,
    pub views: Vec<super::model::View>,
    pub people: HashMap<String, super::Who>,
    pub invites: HashMap<String, String>,
}

impl Workspace {
    fn add(&mut self, field: Field, source: &str, target: Option<String>) {
        // A missing mapping in any participating team invalidates the whole
        // predicate. In particular, never silently narrow a negative filter.
        let entry = self.ids.entry((field, source.to_owned())).or_insert_with(|| Some(vec![]));
        let Some(target) = target else {
            *entry = None;
            return;
        };
        if let Some(values) = entry && !values.contains(&target) {
            values.push(target);
        }
    }

    pub fn register(&mut self, part: &super::model::Bundle, team: &str, lookup: impl Fn(Field, &str) -> Option<String>) {
        let Some(names) = &part.view_names else { return };
        self.teams.push(team.to_owned());
        self.add(Field::Team, &names.team, Some(team.to_owned()));
        for (id, name) in &names.states {
            let target = lookup(Field::Status, name);
            self.add(Field::Status, &format!("id:{id}"), target.clone());
            self.add(Field::Status, &format!("name:{name}"), target);
        }
        for (id, name) in &names.labels {
            self.add(Field::Label, id, lookup(Field::Label, name));
        }
        // Previously imported rows aren't in the new run's import_items.
        // Keep each team's own reuse decisions for the workspace view.
        for p in &part.projects {
            self.add(Field::Project, &p.id, lookup(Field::Project, &p.id));
            for m in &p.milestones {
                self.add(Field::Milestone, &m.id, lookup(Field::Milestone, &m.id));
            }
        }
        for c in &part.cycles {
            self.add(Field::Cycle, &c.id, lookup(Field::Cycle, &c.id));
        }
    }

    pub fn mapped_project(&self, source: &str) -> Option<String> {
        let [project] = self.ids.get(&(Field::Project, source.to_owned()))?.as_deref()? else { return None };
        Some(project.clone())
    }

    pub fn mapped_team(&self, source: &str) -> Option<String> {
        let [team] = self.ids.get(&(Field::Team, source.to_owned()))?.as_deref()? else { return None };
        Some(team.clone())
    }

    pub fn resolve(&self, input: &Json, lookup: impl Fn(Field, &str) -> Option<String>) -> Option<Json> {
        let mut filter = ViewFilter::parse(input).ok()?;
        // Two source teams merged into one lose their distinct filter identities.
        if self.teams.is_empty() || self.teams.iter().collect::<std::collections::HashSet<_>>().len() != self.teams.len() {
            return None;
        }
        visit(&mut filter, &|field, value| match field {
            Field::Team | Field::Status | Field::Label | Field::Project | Field::Milestone | Field::Cycle => self.ids.get(&(field, value.to_owned()))?.clone(),
            _ => Some(vec![lookup(field, value)?]),
        })?;
        // Translation always puts OR expressions in nested groups.
        if filter.match_ != Match::All {
            return None;
        }
        if !filter.conditions.iter().any(|c| c.field == Field::Team && c.op == Op::In) {
            filter.conditions.push(Condition {
                field: Field::Team, op: Op::In, values: self.teams.iter().cloned().map(Some).collect(),
            });
        }
        serde_json::to_value(filter).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workspace_filters_require_every_mapping_and_a_positive_scope() {
        use super::super::model::Bundle;
        let part = |team: &str| Bundle {
            view_names: Some(Names {
                team: team.into(),
                labels: [("l".into(), "Bug".into())].into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut ws = Workspace::default();
        ws.register(&part("x"), "a", |_, _| Some("a-bug".into()));
        ws.register(&part("y"), "b", |_, _| Some("b-bug".into()));
        let apply = |ws: &Workspace, raw| ws.resolve(&translate(&raw, None)?, |_, _| None);
        let label = json!({"labels":{"every":{"id":{"neq":"l"}}}});
        let filter = apply(&ws, label.clone()).unwrap();
        assert_eq!(filter["conditions"][0], json!({"field":"label","op":"notIn","values":["a-bug","b-bug"]}));
        assert_eq!(filter["conditions"][1]["values"], json!(["a","b"]));
        let scoped = apply(&ws, json!({"team":{"id":{"eq":"y"}}})).unwrap();
        assert_eq!(scoped["conditions"], json!([{"field":"team","op":"in","values":["b"]}]));
        assert_eq!(apply(&ws, json!({"team":{"id":{"neq":"x"}}})).unwrap()["conditions"][1]["values"], json!(["a","b"]));
        assert!(apply(&ws, json!({"team":{"id":{"eq":"unknown"}}})).is_none());
        ws.register(&part("z"), "c", |_, _| None);
        assert!(apply(&ws, label).is_none());
        ws.register(&part("w"), "c", |_, _| None);
        assert!(apply(&ws, json!({})).is_none());
    }

    #[test]
    fn rejects_an_entire_unsupported_or_unresolvable_view() {
        let mut names = Names::default();
        names.labels.insert("l".into(), "Bug".into());
        for bad in [
            Json::Null,
            json!({"or":[]}),
            json!({"or":[{},{"priority":{"eq":2}}]}),
            json!({"or":[{"priority":{"eq":2}},{"estimate":{"gte":"unknown"}}]}),
            json!({"priority":{"in":[1,2.5]}}),
            json!({"estimate":{"in":[1,2.5]}}),
            json!({"priority":{"eq":1,"neq":2}}),
            json!({"team":{"id":{"eq":"other"}}}),
            json!({"state":{"id":{"eq":"missing"}}}),
            json!({"labels":{"some":{"id":{"neq":"l"}}}}),
            json!({"labels":{"every":{"id":{"eq":"l"}}}}),
        ] {
            assert!(translate(&bad, Some(&names)).is_none(), "{bad}");
        }
        let source = json!({"or":[{"priority":{"eq":2}},{"assignee":{"id":{"in":["a","b"]}}}]});
        let filters = translate(&source, Some(&names)).unwrap();
        assert!(resolve(&filters, |_, s| (s != "b").then(|| s.to_owned())).is_none());
        let local = resolve(&filters, |field, s| Some(if field == Field::Assignee { format!("local-{s}") } else { s.into() })).unwrap();
        assert_eq!(local["groups"][0]["conditions"][1]["values"], json!(["local-a", "local-b"]));
    }

    #[test]
    fn translates_estimate_boundaries_and_missing_values() {
        for (source, op, values) in [
            (json!({"gte":3}), "gte", json!(["3"])),
            (json!({"lte":2.5}), "lte", json!(["2.5"])),
            (json!({"gt":0}), "gt", json!(["0"])),
            (json!({"lt":3}), "lt", json!(["3"])),
            (json!({"eq":0.0}), "in", json!(["0"])),
            (json!({"in":[2,3]}), "in", json!(["2","3"])),
            (json!({"null":true}), "empty", json!([])),
        ] {
            let view = translate(&json!({"estimate":source}), Some(&Names::default())).unwrap();
            assert_eq!(view["conditions"][0], json!({"field":"estimate","op":op,"values":values}));
        }
    }

    #[test]
    fn handles_grouped_conjunctions_dates_and_label_exclusion() {
        let mut names = Names::default();
        names.labels.insert("l".into(), "Bug".into());
        let source = json!({"or":[{"labels":{"every":{"id":{"nin":["l"]}}},"dueDate":{"lt":"2026-12-21"}},{"assignee":{"null":true}}]});
        let filters = translate(&source, Some(&names)).unwrap();
        let group = &filters["groups"][0];
        assert_eq!(group["match"], "any");
        assert_eq!(group["conditions"][0]["op"], "empty");
        let and = &group["groups"][0];
        assert_eq!(and["match"], "all");
        assert!(and["conditions"].as_array().unwrap().contains(&json!({"field":"label","op":"notIn","values":["Bug"]})));
        assert!(and["conditions"].as_array().unwrap().contains(&json!({"field":"dueDate","op":"before","values":["2026-12-21"]})));
        assert!(ViewFilter::parse(&translate(&json!({}), Some(&names)).unwrap()).unwrap().is_empty());
    }
}
