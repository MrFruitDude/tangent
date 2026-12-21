//! Bring the workflow in the same mutation batch as a new team. The store
//! supplies its stock workflow only for teams created without any statuses.
use super::{Http, Json, json, pages};
use crate::imports::{m, model::Bundle, uuid};
use crate::store::Mutation;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workflow {
    // Pre-visibility reviews may be read or undone, but must be refreshed before running.
    #[serde(default)]
    pub(crate) visibility: Option<String>,
    #[serde(default)]
    pub(crate) members: HashSet<String>,
    #[serde(default)]
    pub(super) hierarchy: super::hierarchy::Hierarchy,
    #[serde(default)]
    pub(crate) schedule: Option<super::cycles::Schedule>,
    states: Vec<Status>,
    default_id: Option<String>,
    triage: bool,
    require_priority: bool,
    scale: Option<String>,
    extended: bool,
    allow_zero: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Status {
    id: String,
    name: String,
    kind: String,
    color: String,
    description: Option<String>,
    position: f64,
}

impl Workflow {
    pub(super) fn uses_points(&self) -> bool {
        self.scale.is_some()
    }

    pub(crate) fn private(&self) -> bool {
        matches!(self.visibility.as_deref(), Some("private" | "restricted"))
    }

    pub(super) fn same_statuses(&self, other: &Self) -> bool {
        self.states.len() == other.states.len()
            && self.states.iter().all(|s| {
                other
                    .states
                    .iter()
                    .any(|o| s.name == o.name && s.kind == o.kind)
            })
    }

    pub(crate) fn count(&self) -> usize {
        self.states.len()
    }

    pub(crate) fn preview(&self) -> Json {
        let default = self
            .states
            .iter()
            .find(|s| Some(&s.id) == self.default_id.as_ref());
        json!({
            "schedule": self.schedule,
            "visibility": self.visibility, "member_count": self.private().then_some(self.members.len()),
            "parent_key": self.hierarchy.parent_key, "hierarchy_note": self.hierarchy.note,
            "inherit_workflow": self.hierarchy.workflow, "inherit_estimates": self.hierarchy.estimates,
            "statuses": self.count(), "default": default.map(|s| &s.name), "triage": self.triage,
            "priority_required": self.require_priority, "scale": self.scale,
            "extended": self.extended, "allow_zero": self.allow_zero
        })
    }
}

pub(super) async fn load(
    http: &Http<'_>,
    url: &str,
    team: &Json,
    b: &mut Bundle,
    names: &mut super::super::linear_views::Names,
) -> Result<(), String> {
    let mut states = Vec::new();
    let mut ids = HashSet::new();
    let mut titles = HashSet::new();
    let key = team["key"].as_str().unwrap_or_default();
    let triage = team["triageEnabled"]
        .as_bool()
        .ok_or("Linear omitted the triage setting")?;
    for row in pages::STATES.fetch(http, url, team["id"].as_str()).await? {
        let id = row["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Linear omitted a status ID")?;
        let mut name = row["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("Linear omitted a status name")?;
        let kind = match row["type"].as_str() {
            Some("duplicate") => {
                name = crate::store::workflow::DUPLICATE_STATE;
                "canceled"
            }
            Some("triage") if !triage => continue,
            Some(kind) if crate::schema::STATE_TYPES.contains(&kind) => kind,
            _ => {
                return Err(format!(
                    "Unsupported workflow status in {key}. Check {name} before importing."
                ));
            }
        };
        if !ids.insert(id.to_owned()) || !titles.insert(name.to_lowercase()) {
            return Err(format!(
                "Linear returned conflicting statuses in {key}. Check {name} before importing."
            ));
        }
        names.states.insert(id.to_owned(), name.to_owned());
        states.push(Status {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: kind.to_owned(),
            color: row["color"]
                .as_str()
                .ok_or("Linear omitted a status color")?
                .to_owned(),
            description: row["description"].as_str().map(str::to_owned),
            position: row["position"]
                .as_f64()
                .ok_or("Linear omitted a status position")?,
        });
    }
    if states.iter().filter(|s| s.kind == "triage").count() != usize::from(triage) {
        return Err(format!(
            "The triage status in {key} disagrees with the team settings. Reload the import."
        ));
    }
    let mut default_id = team["defaultIssueState"]["id"].as_str().map(str::to_owned);
    if default_id.is_some()
        && !states.iter().any(|s| {
            Some(&s.id) == default_id.as_ref() && matches!(s.kind.as_str(), "backlog" | "unstarted")
        })
    {
        b.warnings.push(format!("{key} has an unavailable default status. New issues will use the first available Todo or backlog status."));
        default_id = None;
    }
    let scale = match team["issueEstimationType"].as_str() {
        Some("notUsed") => None,
        Some("tShirt") => Some("tshirt".to_owned()),
        Some(s @ ("exponential" | "linear" | "fibonacci" | "tshirt")) => Some(s.to_owned()),
        _ => return Err(format!("Unsupported estimate scale in {key}.")),
    };
    let visibility = team["visibility"].as_str().map(str::to_owned);
    let mut members = HashSet::new();
    if visibility.as_deref() != Some("public") {
        for user in pages::MEMBERS.fetch(http, url, team["id"].as_str()).await? {
            let id = user["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Linear omitted a team member ID")?;
            members.insert(id.to_owned());
        }
    }
    let schedule = super::cycles::Schedule::read(team);
    if schedule.is_none() {
        b.warnings.push(format!("The cycle settings for {key} are unavailable or unsupported. New teams will start with scheduling off."));
    }
    b.workflow = Some(Workflow {
        schedule,
        visibility,
        members,
        hierarchy: Default::default(),
        states,
        default_id,
        triage,
        scale,
        require_priority: team["requirePriorityToLeaveTriage"]
            .as_bool()
            .unwrap_or(false),
        extended: team["issueEstimationExtended"].as_bool().unwrap_or(false),
        allow_zero: team["issueEstimationAllowZero"].as_bool().unwrap_or(false),
    });
    Ok(())
}

pub(crate) fn create_team(b: &Bundle, team: &str, name: &str, key: &str) -> Vec<Mutation> {
    let mut data = json!({"name":name, "key":key});
    let Some(flow) = &b.workflow else {
        return vec![m("teams", team, "create", data)];
    };
    if flow.private() {
        data["private"] = json!(true);
        data["join_policy"] = json!("invite");
    }
    if let Some(schedule) = &flow.schedule {
        schedule.configure(&mut data);
    }
    data["triage_enabled"] = json!(flow.triage);
    data["triage_require_priority"] = json!(flow.require_priority);
    if let Some(scale) = &flow.scale {
        data["estimates_enabled"] = json!(true);
        data["estimate_scale"] = json!(scale);
        data["estimate_extended"] = json!(flow.extended);
        data["estimate_allow_zero"] = json!(flow.allow_zero);
    }
    let mut mutations = vec![m("teams", team, "create", data)];
    if flow.private() {
        // Normally finish_batch adds the creator. Private workflow writes
        // need that membership earlier, in the same transaction. The store
        // fills in the actor and checks permission to become an owner.
        mutations.push(m(
            "team_members",
            &uuid(),
            "create",
            json!({"team_id":team, "role":"owner"}),
        ));
    }
    let mut default = None;
    let mut kinds = HashSet::new();
    for status in &flow.states {
        let id = uuid();
        if Some(&status.id) == flow.default_id.as_ref() {
            default = Some(id.clone());
        }
        if !status
            .name
            .eq_ignore_ascii_case(crate::store::workflow::DUPLICATE_STATE)
        {
            kinds.insert(status.kind.as_str());
        }
        mutations.push(m("workflow_states", &id, "create", json!({
            "team_id":team, "name":status.name, "type":status.kind, "description":status.description,
            "position":status.position, "color":status.color
        })));
    }
    // A partial source list must still yield a usable team. Only fill missing
    // categories. The store supplies or locks Duplicate at the end of the batch.
    for &(title, kind, color) in crate::seed::DEFAULT_STATES {
        if kind != "triage" && kinds.insert(kind) {
            let title = if flow
                .states
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(title))
            {
                format!("{title} ({kind})")
            } else {
                title.to_owned()
            };
            mutations.push(m(
                "workflow_states",
                &uuid(),
                "create",
                json!({"team_id":team,"name":title,"type":kind,"color":color,"position":0}),
            ));
        }
    }
    if let Some(id) = default {
        mutations.push(m("teams", team, "update", json!({"default_state_id":id})));
    }
    mutations
}
