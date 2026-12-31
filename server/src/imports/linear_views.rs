//! CustomView.filterData is opaque on read. Accept the subset of IssueFilter
//! we can express, and never drop one branch of an unknown predicate. The one
//! difference allowed is noted on the review: relative times count whole days.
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

/// Who and what a filter may name besides the team's own statuses and labels.
#[derive(Clone, Copy, Default)]
pub(super) struct Known<'a> {
    /// The team of a team view; none for a workspace view, which keeps source ids.
    pub owner: Option<&'a Names>,
    /// The owner of a personal view: only there does "me" mean one person.
    pub me: Option<&'a str>,
    /// The labels in each label group, by source id.
    pub groups: Option<&'a HashMap<String, Vec<String>>>,
}

/// The values a list or single comparator names, and whether it asks for or excludes them.
fn listed<'a>(cmp: &str, raw: &'a Json) -> Option<(bool, &'a [Json])> {
    let list = match cmp {
        "in" | "nin" => raw.as_array()?.as_slice(),
        "eq" | "neq" => std::slice::from_ref(raw),
        _ => return None,
    };
    (!list.is_empty()).then_some((matches!(cmp, "eq" | "in"), list))
}

fn text(v: &Json) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Priorities are the five numbers 0 to 4, so every comparison is a list of them.
pub(super) fn priorities(cmp: &str, raw: &Json) -> Option<Vec<String>> {
    let bound = || raw.as_f64();
    let keep: Vec<i64> = match cmp {
        "gt" => bound().map(|b| (0..=4).filter(|n| *n as f64 > b).collect()),
        "gte" => bound().map(|b| (0..=4).filter(|n| *n as f64 >= b).collect()),
        "lt" => bound().map(|b| (0..=4).filter(|n| (*n as f64) < b).collect()),
        "lte" => bound().map(|b| (0..=4).filter(|n| *n as f64 <= b).collect()),
        _ => None,
    }?;
    (!keep.is_empty()).then(|| keep.iter().map(i64::to_string).collect())
}

/// The day after `date` (`YYYY-MM-DD`): "until the 5th" is "before the 6th".
pub(super) fn next_day(date: &str) -> Option<String> {
    let day: jiff::civil::Date = date.parse().ok()?;
    Some(day.tomorrow().ok()?.to_string())
}

/// `-P7D`, `P2W`: the durations Tangent's filters share with Linear's, in days. A month has no
/// fixed length, and Tangent has no such value.
fn days(v: &str) -> Option<i64> {
    let (sign, rest) = v.strip_prefix('-').map_or((1, v), |r| (-1, r));
    let body = rest.strip_prefix('P')?;
    let (n, unit) = body.split_at(body.len().checked_sub(1)?);
    let n: i64 = n.parse().ok().filter(|n| (0..=3650).contains(n))?;
    match unit {
        "D" => Some(sign * n),
        "W" => Some(sign * n * 7),
        _ => None,
    }
}

fn duration(days: i64) -> String {
    if days < 0 { format!("-P{}D", -days) } else { format!("P{days}D") }
}

fn date(field: Field, cmp: &str, raw: &Json) -> Option<Condition> {
    let one = |op, v: String| Some(Condition { field, op, values: vec![Some(v)] });
    if cmp == "today" {
        return raw.as_bool()?.then(|| one(Op::On, "today".into()))?;
    }
    let v = raw.as_str()?;
    if field == Field::DueDate {
        let (day, after) = match days(v) {
            Some(n) => (duration(n), duration(n + 1)),
            None if crate::time::is_date(v) => (v.to_owned(), next_day(v)?),
            None => return None,
        };
        return match cmp {
            "eq" => one(Op::On, day),
            "gte" => one(Op::After, day),
            "gt" => one(Op::After, after),
            "lt" => one(Op::Before, day),
            "lte" => one(Op::Before, after),
            _ => None,
        };
    }
    // Relative moments start at midnight in Tangent (`rounds_to_days`).
    if let Some(n) = days(v) {
        return match cmp {
            "gt" | "gte" => one(Op::After, duration(n)),
            "lt" | "lte" => one(Op::Before, duration(n)),
            _ => None,
        };
    }
    let at = super::model::ts(v)?;
    // Timestamps are whole milliseconds: "after t" starts one later.
    let later = || crate::time::parse_ts(&at).map(|ms| crate::time::format_ts(ms + 1));
    match cmp {
        "gte" => one(Op::After, at),
        "gt" => one(Op::After, later()?),
        "lt" => one(Op::Before, at),
        "lte" => one(Op::Before, later()?),
        _ => None,
    }
}

/// Whether a translated filter counts days where Linear counts from the present moment.
pub(super) fn rounds_to_days(filter: &Json) -> bool {
    let relative = |c: &Json| {
        c["field"].as_str().is_some_and(|f| f != "dueDate" && f.ends_with("At"))
            && matches!(c["op"].as_str(), Some("before" | "after"))
            && c["values"][0].as_str().and_then(days).is_some()
    };
    filter["conditions"].as_array().into_iter().flatten().any(relative) || filter["groups"].as_array().into_iter().flatten().any(rounds_to_days)
}

/// The labels one side of a collection condition names. `some` lists labels asked for, `every`
/// labels excluded; the other two pairings have no equivalent ("some label is not x" also
/// accepts an issue with x and another label).
fn label_ids(v: &Json, wanted: bool, known: Known<'_>) -> Option<Vec<String>> {
    let is_group = |id: &str| known.groups.is_some_and(|g| g.contains_key(id));
    let (key, val) = single(v)?;
    match key {
        "id" => {
            let (cmp, raw) = single(val)?;
            let (positive, list) = listed(cmp, raw)?;
            if positive != wanted {
                return None;
            }
            // A group is never on an issue itself, so naming one adds nothing.
            list.iter().map(text).collect::<Option<Vec<_>>>().map(|l| l.into_iter().filter(|id| !is_group(id)).map(str::to_owned).collect())
        }
        "parent" if wanted => {
            let ("id", val) = single(val)? else { return None };
            let (cmp, raw) = single(val)?;
            let (true, list) = listed(cmp, raw)? else { return None };
            let mut out = vec![];
            for id in list {
                out.extend(known.groups?.get(text(id)?)?.iter().cloned());
            }
            Some(out)
        }
        "or" | "and" => {
            let list = val.as_array()?;
            if list.is_empty() || (list.len() > 1 && (key == "or") != wanted) {
                return None;
            }
            let mut out = vec![];
            for v in list {
                out.extend(label_ids(v, wanted, known)?);
            }
            Some(out)
        }
        _ => None,
    }
}

/// One comparison on one field: `{ key: { by: val } }`.
fn predicate(key: &str, by: &str, val: &Json, known: Known<'_>) -> Option<Condition> {
    use Field::*;
    let owner = known.owner;
    let field = match key {
        "state" => Status,
        "labels" => Label,
        "priority" => Priority,
        "estimate" => Estimate,
        "assignee" => Assignee,
        "creator" => Creator,
        "delegate" => Delegate,
        "subscribers" => Subscriber,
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
        // Both count only links between open issues, as Tangent does.
        "hasBlockedByRelations" | "hasBlockingRelations" => {
            let yes = match by {
                "eq" => val.as_bool()?,
                "neq" => !val.as_bool()?,
                _ => return None,
            };
            let side = if key == "hasBlockingRelations" { "blocking" } else { "blocked" };
            return Some(Condition { field: Relation, op: if yes { Op::In } else { Op::NotIn }, values: vec![Some(side.into())] });
        }
        _ => return None,
    };
    if by == "null" && !matches!(field, Title | Priority | Label | Status | Team | Subscriber) {
        return Some(Condition { field, op: if val.as_bool()? { Op::Empty } else { Op::NotEmpty }, values: vec![] });
    }
    let listing = |field, positive: bool, values: Vec<String>| {
        (!values.is_empty()).then(|| Condition { field, op: if positive { Op::In } else { Op::NotIn }, values: values.into_iter().map(Some).collect() })
    };
    let texts = |list: &[Json]| list.iter().map(|v| text(v).map(str::to_owned)).collect::<Option<Vec<_>>>();
    match field {
        DueDate | CompletedAt | StartedAt | CanceledAt | CreatedAt | UpdatedAt => date(field, by, val),
        Title => (by == "containsIgnoreCase" && !val.as_str()?.is_empty()).then(|| Condition { field, op: Op::Contains, values: vec![Some(val.as_str().unwrap().to_owned())] }),
        Label | Subscriber if by == "length" => {
            let (cmp, n) = single(val)?;
            let op = match (cmp, n.as_f64()?) {
                ("eq", 0.0) | ("lt", 1.0) | ("lte", 0.0) => Op::Empty,
                ("gt" | "neq", 0.0) | ("gte", 1.0) => Op::NotEmpty,
                _ => return None,
            };
            Some(Condition { field, op, values: vec![] })
        }
        Label => {
            let wanted = match by {
                "some" => true,
                "every" => false,
                _ => return None,
            };
            let ids = label_ids(val, wanted, known)?;
            let ids = match owner {
                Some(names) => ids.iter().map(|id| names.labels.get(id).cloned()).collect::<Option<Vec<_>>>()?,
                None => ids,
            };
            listing(Label, wanted, ids)
        }
        Subscriber => {
            let wanted = match by {
                "some" => true,
                "every" => false,
                _ => return None,
            };
            let person = person(val, known)?;
            (person.0 == wanted).then(|| listing(Subscriber, wanted, person.1))?
        }
        Assignee | Creator => {
            let (positive, ids) = person(&Json::Object([(by.to_owned(), val.clone())].into_iter().collect()), known)?;
            listing(field, positive, ids)
        }
        Estimate if matches!(by, "gt" | "gte" | "lt" | "lte") => {
            let op = match by {
                "gt" => Op::Gt,
                "gte" => Op::Gte,
                "lt" => Op::Lt,
                _ => Op::Lte,
            };
            Some(Condition { field, op, values: vec![Some(val.as_f64()?.to_string())] })
        }
        Priority if matches!(by, "gt" | "gte" | "lt" | "lte") => listing(Priority, true, priorities(by, val)?),
        Estimate | Priority => {
            let (positive, list) = listed(by, val)?;
            // Tangent keeps whole points. Never truncate a fractional equality.
            let max = if field == Priority { 4.0 } else { i32::MAX as f64 };
            let values = list.iter().map(|v| v.as_f64().filter(|n| n.fract() == 0.0 && (0.0..=max).contains(n)).map(|n| (n as i64).to_string())).collect::<Option<_>>()?;
            listing(field, positive, values)
        }
        Status if by == "type" => {
            let (cmp, raw) = single(val)?;
            let (positive, list) = listed(cmp, raw)?;
            let mut types = texts(list)?;
            // Tangent keeps duplicates as a locked status in the canceled category.
            if types.iter().any(|t| t == "canceled") {
                types.retain(|t| t != "duplicate");
            }
            types.iter().all(|t| crate::schema::STATE_TYPES.contains(&t.as_str())).then(|| listing(StatusType, positive, types))?
        }
        Status if matches!(by, "id" | "name") => {
            let (cmp, raw) = single(val)?;
            let (positive, list) = listed(cmp, raw)?;
            let values = texts(list)?;
            let values = match owner {
                None => values.iter().map(|s| format!("{by}:{s}")).collect(),
                Some(names) if by == "id" => values.iter().map(|s| names.states.get(s).cloned()).collect::<Option<_>>()?,
                Some(_) => values,
            };
            listing(Status, positive, values)
        }
        Team | Project | Milestone | Parent | Cycle if by == "id" => {
            let (cmp, raw) = single(val)?;
            let (positive, list) = listed(cmp, raw)?;
            let values = texts(list)?;
            if field == Team && owner.is_some_and(|names| values.iter().any(|v| *v != names.team)) {
                return None;
            }
            listing(field, positive, values)
        }
        _ => None,
    }
}

/// The people a user condition asks for or excludes: `{ id: … }`, or `{ isMe: … }` in the
/// personal view of one owner.
fn person(v: &Json, known: Known<'_>) -> Option<(bool, Vec<String>)> {
    let (by, val) = single(v)?;
    let (cmp, raw) = single(val)?;
    match by {
        "id" => {
            let (positive, list) = listed(cmp, raw)?;
            Some((positive, list.iter().map(|v| text(v).map(str::to_owned)).collect::<Option<_>>()?))
        }
        "isMe" if (cmp == "eq" && raw == true) || (cmp == "neq" && raw == false) => Some((true, vec![known.me?.to_owned()])),
        _ => None,
    }
}

pub(super) fn translate(input: &Json, known: Known<'_>) -> Option<Json> {
    const MAX_DEPTH: usize = 12;
    // Everything returned matches all of its conditions and groups; an "any" is always a group.
    fn join(into: &mut ViewFilter, part: ViewFilter) {
        into.conditions.extend(part.conditions);
        into.groups.extend(part.groups);
    }
    /// A list of alternatives (`or`) or of joint conditions (`and`), each read by `read`.
    fn list(key: &str, value: &Json, into: &mut ViewFilter, read: &mut dyn FnMut(&Json) -> Option<ViewFilter>) -> Option<()> {
        // An empty list adds no condition in Linear either.
        let parts = value.as_array()?.iter().map(read).collect::<Option<Vec<_>>>()?;
        if key == "and" {
            parts.into_iter().for_each(|p| join(into, p));
            return Some(());
        }
        let mut any = ViewFilter { match_: Match::Any, ..Default::default() };
        for mut part in parts {
            // An alternative without conditions would match everything. Nobody saves that.
            if part.is_empty() {
                return None;
            }
            match (part.conditions.len(), part.groups.len()) {
                (1, 0) => any.conditions.append(&mut part.conditions),
                (0, 1) if part.groups[0].match_ == Match::Any => {
                    let inner = part.groups.remove(0);
                    join(&mut any, inner);
                }
                _ => any.groups.push(part),
            }
        }
        if !any.is_empty() {
            into.groups.push(any);
        }
        Some(())
    }
    /// The conditions on one issue property. It holds one value, so they can be read apart.
    fn field(key: &str, value: &Json, known: Known<'_>, depth: usize) -> Option<ViewFilter> {
        let conditions = value.as_object()?;
        if depth > MAX_DEPTH || conditions.is_empty() {
            return None;
        }
        let mut out = ViewFilter::default();
        // "No value" overrides what else is said about the value.
        if conditions.len() > 1 && conditions.get("null") == Some(&Json::Bool(true)) {
            return None;
        }
        for (by, val) in conditions {
            if matches!(by.as_str(), "and" | "or") {
                list(by, val, &mut out, &mut |v| field(key, v, known, depth + 1))?;
                continue;
            }
            // `{ id: { in: […], nin: […] } }`: every comparison holds. A label condition is about
            // one label and stays whole.
            let several = val.as_object().filter(|o| o.len() > 1 && !matches!(by.as_str(), "some" | "every"));
            match several {
                Some(o) => {
                    for (cmp, raw) in o {
                        let one = Json::Object([(cmp.clone(), raw.clone())].into_iter().collect());
                        out.conditions.push(predicate(key, by, &one, known)?);
                    }
                }
                None => out.conditions.push(predicate(key, by, val, known)?),
            }
        }
        Some(out)
    }
    fn group(input: &Json, known: Known<'_>, depth: usize) -> Option<ViewFilter> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut out = ViewFilter::default();
        for (key, value) in input.as_object()? {
            if matches!(key.as_str(), "and" | "or") {
                list(key, value, &mut out, &mut |v| group(v, known, depth + 1))?;
            } else {
                join(&mut out, field(key, value, known, 0)?);
            }
        }
        Some(out)
    }
    serde_json::to_value(group(input, known, 0)?).ok()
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
    /// What became of every source item, over all teams of the run.
    pub(super) outcome: super::coverage::Outcome,
    /// Workspace labels each team makes for itself, and labels to retire once all issues are in.
    pub(super) labels: Vec<super::model::Label>,
    pub(super) retire: Vec<String>,
    pub(super) several: bool,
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
        // Every label an issue here carries exists here. One that does not exist is on no issue of
        // this team, so the other teams' labels are the whole answer, for "is" and for "is not".
        for (id, name) in &names.labels {
            if let Some(label) = lookup(Field::Label, name) {
                self.add(Field::Label, id, Some(label));
            }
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

    fn for_team(names: &Names) -> Known<'_> {
        Known { owner: Some(names), ..Default::default() }
    }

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
        let apply = |ws: &Workspace, raw| ws.resolve(&translate(&raw, Known::default())?, |_, _| None);
        let label = json!({"labels":{"every":{"id":{"neq":"l"}}}});
        let filter = apply(&ws, label.clone()).unwrap();
        assert_eq!(filter["conditions"][0], json!({"field":"label","op":"notIn","values":["a-bug","b-bug"]}));
        assert_eq!(filter["conditions"][1]["values"], json!(["a","b"]));
        let scoped = apply(&ws, json!({"team":{"id":{"eq":"y"}}})).unwrap();
        assert_eq!(scoped["conditions"], json!([{"field":"team","op":"in","values":["b"]}]));
        assert_eq!(apply(&ws, json!({"team":{"id":{"neq":"x"}}})).unwrap()["conditions"][1]["values"], json!(["a","b"]));
        assert!(apply(&ws, json!({"team":{"id":{"eq":"unknown"}}})).is_none());
        // A team without the label has no issue with it, and still belongs to the view.
        ws.register(&part("z"), "c", |_, _| None);
        let filter = apply(&ws, label).unwrap();
        assert_eq!(filter["conditions"][0]["values"], json!(["a-bug","b-bug"]));
        assert_eq!(filter["conditions"][1]["values"], json!(["a","b","c"]));
        let mut nowhere = Workspace::default();
        nowhere.register(&part("x"), "a", |_, _| None);
        assert!(apply(&nowhere, json!({"labels":{"some":{"id":{"eq":"l"}}}})).is_none());
        ws.register(&part("w"), "c", |_, _| None);
        assert!(apply(&ws, json!({})).is_none());
    }

    #[test]
    fn rejects_an_entire_unsupported_or_unresolvable_view() {
        let mut names = Names::default();
        names.labels.insert("l".into(), "Bug".into());
        for bad in [
            Json::Null,
            json!({"or":[{},{"priority":{"eq":2}}]}),
            json!({"or":[{"priority":{"eq":2}},{"estimate":{"gte":"unknown"}}]}),
            json!({"priority":{"in":[1,2.5]}}),
            json!({"estimate":{"in":[1,2.5]}}),
            json!({"assignee":{"null":true,"id":{"eq":"a"}}}),
            json!({"assignee":{"isMe":{"eq":true}}}),
            json!({"assignee":{"email":{"eq":"a@example.com"}}}),
            json!({"cycle":{"isActive":{"eq":true}}}),
            json!({"project":{"lead":{"id":{"eq":"a"}}}}),
            json!({"state":{"type":{"eq":"duplicate"}}}),
            json!({"createdAt":{"gte":"-P1M"}}),
            json!({"createdAt":{"today":false}}),
            json!({"hasRelatedRelations":{"eq":true}}),
            json!({"labels":{"null":true}}),
            json!({"labels":{"length":{"gt":2}}}),
            json!({"labels":{"some":{"id":{"eq":"l"},"name":{"eq":"x"}}}}),
            json!({"labels":{"some":{"and":[{"id":{"eq":"l"}},{"id":{"eq":"l"}}]}}}),
            json!({"labels":{"some":{"parent":{"id":{"eq":"unknown"}}}}}),
            json!({"team":{"id":{"eq":"other"}}}),
            json!({"state":{"id":{"eq":"missing"}}}),
            json!({"labels":{"some":{"id":{"neq":"l"}}}}),
            json!({"labels":{"every":{"id":{"eq":"l"}}}}),
        ] {
            assert!(translate(&bad, for_team(&names)).is_none(), "{bad}");
        }
        let source = json!({"or":[{"priority":{"eq":2}},{"assignee":{"id":{"in":["a","b"]}}}]});
        let filters = translate(&source, for_team(&names)).unwrap();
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
            let view = translate(&json!({"estimate":source}), for_team(&Names::default())).unwrap();
            assert_eq!(view["conditions"][0], json!({"field":"estimate","op":op,"values":values}));
        }
    }

    #[test]
    fn handles_grouped_conjunctions_dates_and_label_exclusion() {
        let mut names = Names::default();
        names.labels.insert("l".into(), "Bug".into());
        let source = json!({"or":[{"labels":{"every":{"id":{"nin":["l"]}}},"dueDate":{"lt":"2026-12-21"}},{"assignee":{"null":true}}]});
        let filters = translate(&source, for_team(&names)).unwrap();
        let group = &filters["groups"][0];
        assert_eq!(group["match"], "any");
        assert_eq!(group["conditions"][0]["op"], "empty");
        let and = &group["groups"][0];
        assert_eq!(and["match"], "all");
        assert!(and["conditions"].as_array().unwrap().contains(&json!({"field":"label","op":"notIn","values":["Bug"]})));
        assert!(and["conditions"].as_array().unwrap().contains(&json!({"field":"dueDate","op":"before","values":["2026-12-21"]})));
        assert!(ViewFilter::parse(&translate(&json!({}), for_team(&names)).unwrap()).unwrap().is_empty());
    }

    /// The filters people save most: each means the same in Tangent.
    #[test]
    fn translates_common_saved_filters() {
        let mut names = Names { team: "t".into(), ..Default::default() };
        names.labels.extend([("l".into(), "Bug".into()), ("m".into(), "Chore".into())]);
        let groups = HashMap::from([("g".to_string(), vec!["l".to_string(), "m".to_string()])]);
        let known = Known { owner: Some(&names), me: Some("ada"), groups: Some(&groups) };
        let cond = |field: &str, op: &str, values: Json| json!({"field":field,"op":op,"values":values});
        for (source, conditions) in [
            // No filter at all, however it is spelled.
            (json!({}), json!([])),
            (json!({"and":[]}), json!([])),
            (json!({"and":[{"or":[]}]}), json!([])),
            (json!({"and":[{"priority":{"lte":2,"gt":0}},{"state":{"type":{"in":["triage","backlog"]}}}]}),
                json!([cond("priority","in",json!(["1","2","3","4"])), cond("priority","in",json!(["0","1","2"])), cond("statusType","in",json!(["triage","backlog"]))])),
            (json!({"state":{"type":{"nin":["completed","canceled","duplicate"]}}}), json!([cond("statusType","notIn",json!(["completed","canceled"]))])),
            (json!({"assignee":{"isMe":{"eq":true}}}), json!([cond("assignee","in",json!(["ada"]))])),
            (json!({"assignee":{"id":{"nin":["a"]},"null":false}}), json!([cond("assignee","notIn",json!(["a"])), cond("assignee","notEmpty",json!([]))])),
            (json!({"subscribers":{"some":{"id":{"in":["a","b"]}}}}), json!([cond("subscriber","in",json!(["a","b"]))])),
            (json!({"delegate":{"null":true}}), json!([cond("delegate","empty",json!([]))])),
            (json!({"labels":{"length":{"eq":0}}}), json!([cond("label","empty",json!([]))])),
            (json!({"labels":{"length":{"gt":0}}}), json!([cond("label","notEmpty",json!([]))])),
            (json!({"labels":{"and":[{"some":{"id":{"eq":"l"}}},{"some":{"id":{"eq":"m"}}}]}}), json!([cond("label","in",json!(["Bug"])), cond("label","in",json!(["Chore"]))])),
            (json!({"labels":{"some":{"or":[{"id":{"in":["l"]}},{"id":{"in":["m"]}}]}}}), json!([cond("label","in",json!(["Bug","Chore"]))])),
            // A whole label group, alone or beside the ids it was picked with.
            (json!({"labels":{"some":{"parent":{"id":{"eq":"g"}}}}}), json!([cond("label","in",json!(["Bug","Chore"]))])),
            (json!({"labels":{"some":{"or":[{"id":{"in":["g"]}},{"parent":{"id":{"in":["g"]}}}]}}}), json!([cond("label","in",json!(["Bug","Chore"]))])),
            (json!({"hasBlockedByRelations":{"eq":true}}), json!([cond("relation","in",json!(["blocked"]))])),
            (json!({"hasBlockingRelations":{"eq":false}}), json!([cond("relation","notIn",json!(["blocking"]))])),
            (json!({"dueDate":{"lte":"P1W"}}), json!([cond("dueDate","before",json!(["P8D"]))])),
            (json!({"dueDate":{"lte":"-P1D"}}), json!([cond("dueDate","before",json!(["P0D"]))])),
            (json!({"dueDate":{"gt":"2026-12-31"}}), json!([cond("dueDate","after",json!(["2027-01-01"]))])),
            (json!({"dueDate":{"today":true}}), json!([cond("dueDate","on",json!(["today"]))])),
            (json!({"updatedAt":{"gte":"-P2W"}}), json!([cond("updatedAt","after",json!(["-P14D"]))])),
            (json!({"createdAt":{"gt":"2026-01-01T00:00:00.000Z"}}), json!([cond("createdAt","after",json!(["2026-01-01T00:00:00.001Z"]))])),
        ] {
            let view = translate(&source, known).unwrap_or_else(|| panic!("{source}"));
            let sorted = |v: &Json| { let mut v: Vec<String> = v.as_array().unwrap().iter().map(Json::to_string).collect(); v.sort(); v };
            assert_eq!(sorted(&view["conditions"]), sorted(&conditions), "{source}");
            assert_eq!(rounds_to_days(&view), source.get("updatedAt").is_some(), "{source}");
        }
        // Alternatives inside one property are alternatives of the whole condition.
        let either = translate(&json!({"assignee":{"or":[{"null":true},{"isMe":{"eq":true}}]}}), known).unwrap();
        assert_eq!(either["groups"], json!([{"match":"any","conditions":[cond("assignee","empty",json!([])), cond("assignee","in",json!(["ada"]))]}]));
    }
}
