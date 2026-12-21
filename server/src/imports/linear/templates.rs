//! Team templates (IMP-19). Decode only known presets, with source IDs
//! left unresolved until the destination and member mappings are settled.
use super::{Bundle, Http, Json, copy_uploads, json, model, pages, prosemirror_markdown};
use crate::imports::linear_views::Names;
use std::collections::{HashMap, HashSet};

fn list<'a>(data: &'a Json, key: &str, limit: usize) -> Option<&'a [Json]> {
    if data[key].is_null() {
        return Some(&[]);
    }
    let items = data[key].as_array()?;
    (items.len() <= limit).then_some(items.as_slice())
}

fn known(data: &Json, keys: &[&str]) -> Option<()> {
    data.as_object()?.iter().all(|(k, v)| v.is_null() || keys.contains(&k.as_str())).then_some(())
}

fn text(v: &Json) -> Option<String> {
    match v {
        Json::Null => Some(String::new()),
        Json::String(s) => Some(s.clone()),
        _ if v["type"] == "doc" && v["content"].is_array() => Some(prosemirror_markdown(v)),
        _ => None,
    }
}

fn body(data: &Json, fallback: &Json) -> Option<String> {
    for key in ["description", "descriptionData", "content", "contentData"] {
        if !data[key].is_null() {
            return text(&data[key]);
        }
    }
    text(fallback)
}

fn integer(value: &Json, max: i64) -> Option<Json> {
    let n = value.as_f64()?;
    (n.fract() == 0. && (0.0..=max as f64).contains(&n)).then(|| json!(n as i64))
}

struct Catalog<'a> {
    team: &'a str,
    names: &'a Names,
    groups: HashMap<String, Vec<String>>,
}

impl Catalog<'_> {
    fn form(&self, data: &Json, labels: &mut Vec<String>) -> Option<Vec<Json>> {
        let mut inputs: Vec<_> = list(data, "formFields", 50)?.iter().collect();
        inputs.sort_by(|a, b| a["sortOrder"].as_f64().unwrap_or_default().total_cmp(&b["sortOrder"].as_f64().unwrap_or_default()));
        let mut ids = HashSet::new();
        let mut targets = HashSet::new();
        let mut out = vec![];
        for f in inputs {
            known(f, &["id", "type", "label", "sortOrder", "required", "description", "descriptionData", "groupId", "options"])?;
            let id = f["id"].as_str().filter(|s| !s.is_empty() && s.len() <= 40 && ids.insert(*s))?;
            let label = f["label"].as_str().filter(|s| !s.trim().is_empty())?;
            let mut options = vec![];
            let (kind, target) = match f["type"].as_str()? {
                "title" => ("text", Some("title")),
                "description" => ("textarea", Some("description")),
                "dueDate" => ("date", Some("due_date")),
                "labelGroup" => {
                    options = self.groups.get(f["groupId"].as_str()?)?.clone();
                    labels.extend(options.iter().cloned());
                    ("dropdown", Some("label_ids"))
                }
                "dropdown" | "checkboxes" => {
                    for option in list(f, "options", 250)? {
                        options.push(option.as_str().or(option["label"].as_str())?.trim().to_owned());
                    }
                    (f["type"].as_str()?, None)
                }
                k @ ("text" | "textarea" | "date" | "instructions" | "upload") => (k, None),
                _ => return None,
            };
            if matches!(kind, "dropdown" | "checkboxes") && (options.is_empty() || options.iter().any(String::is_empty)) {
                return None;
            }
            if target.is_some_and(|t| !targets.insert(t)) {
                return None;
            }
            let required = if f["required"].is_null() { false } else { f["required"].as_bool()? };
            if kind == "instructions" && required {
                return None;
            }
            out.push(json!({"id":id,"label":label,"type":kind,"required":required,"maps_to":target,"options":options,"help":body(f, &Json::Null)?}));
        }
        out.iter().any(|i| i["type"] != "instructions").then_some(out)
    }

    fn issue(&self, data: &Json, root: bool, in_project: bool, labels: &mut Vec<String>, estimates: &mut bool) -> Option<Json> {
        known(
            data,
            &[
                "id",
                "teamId",
                "title",
                "description",
                "descriptionData",
                "priority",
                "estimate",
                "labelIds",
                "stateId",
                "projectId",
                "projectMilestoneId",
                "assigneeId",
                "cycleId",
                "dueDate",
                "children",
                "formFields",
                "milestone",
                "templateId",
                "sortOrder",
            ],
        )?;
        if !data["teamId"].is_null() && data["teamId"] != self.team {
            return None;
        }
        if (!root || in_project) && !list(data, "formFields", 50)?.is_empty() {
            return None;
        }
        if !root && !list(data, "children", 50)?.is_empty() {
            return None;
        }
        if !(root && in_project) && (!data["milestone"].is_null() || !data["templateId"].is_null()) {
            return None;
        }
        if in_project && (!data["projectId"].is_null() || !data["projectMilestoneId"].is_null()) {
            return None;
        }
        if !data["projectMilestoneId"].is_null() && data["projectId"].is_null() {
            return None;
        }
        let title = if data["title"].is_null() { "" } else { data["title"].as_str()? };
        if title.chars().count() > 255 || ((!root || in_project) && title.trim().is_empty() && !data["templateId"].is_string()) {
            return None;
        }
        let mut fields = json!({});
        for (source, dest) in [("projectId", "project_id"), ("projectMilestoneId", "milestone_id"), ("assigneeId", "assignee_id"), ("cycleId", "cycle_id")] {
            if !data[source].is_null() {
                fields[dest] = json!(data[source].as_str()?);
            }
        }
        if !data["stateId"].is_null() {
            fields["state_id"] = json!(self.names.states.get(data["stateId"].as_str()?)?);
        }
        if !data["dueDate"].is_null() {
            fields["due_date"] = json!(model::day(data["dueDate"].as_str()?)?);
        }
        if !data["priority"].is_null() {
            fields["priority"] = integer(&data["priority"], 4)?;
        }
        if !data["estimate"].is_null() {
            *estimates = true;
            fields["estimate"] = integer(&data["estimate"], i32::MAX as i64)?;
        }
        let mut names = vec![];
        for id in list(data, "labelIds", 250)? {
            let name = self.names.labels.get(id.as_str()?)?.clone();
            names.push(name.clone());
            labels.push(name);
        }
        if !names.is_empty() {
            fields["label_ids"] = json!(names);
        }
        let mut out = json!({"fields":fields});
        if !title.is_empty() {
            out["title"] = json!(title);
        }
        let desc = body(data, &Json::Null)?;
        if !desc.is_empty() {
            out["description"] = json!(desc);
        }
        if root {
            let mut children = vec![];
            for child in list(data, "children", 50)? {
                children.push(self.issue(child, false, in_project, labels, estimates)?);
            }
            if !children.is_empty() {
                out["children"] = Json::Array(children);
            }
        }
        Some(out)
    }

    fn project(&self, data: &Json, out: &mut Json, labels: &mut Vec<String>, estimates: &mut bool) -> Option<()> {
        known(
            data,
            &["name", "description", "descriptionData", "color", "icon", "state", "priority", "teamIds", "teamId", "leadId", "memberIds", "initiativeIds", "milestones", "issues"],
        )?;
        if (!data["teamId"].is_null() && data["teamId"] != self.team) || list(data, "teamIds", 1)?.iter().any(|id| id != self.team) {
            return None;
        }
        let mut project = json!({"description":body(data, &Json::Null)?});
        for key in ["name", "color", "icon"] {
            if !data[key].is_null() {
                project[key] = json!(data[key].as_str()?);
            }
        }
        if !data["state"].is_null() {
            let status = data["state"].as_str()?.to_lowercase();
            if !crate::schema::PROJECT_STATUSES.contains(&status.as_str()) {
                return None;
            }
            project["status"] = json!(status);
        }
        if !data["priority"].is_null() {
            project["priority"] = integer(&data["priority"], 4)?;
        }
        if !data["leadId"].is_null() {
            project["lead_id"] = json!(data["leadId"].as_str()?);
        }
        for (key, dest) in [("memberIds", "member_ids"), ("initiativeIds", "initiative_ids")] {
            if !data[key].is_null() {
                project[dest] = json!(list(data, key, 250)?);
            }
        }
        let mut milestones = vec![];
        let mut names = HashSet::new();
        for ms in list(data, "milestones", 50)? {
            known(ms, &["id", "name", "description", "descriptionData", "sortOrder"])?;
            let name = ms["name"].as_str()?.trim();
            if name.is_empty() || !names.insert(name.to_lowercase()) {
                return None;
            }
            milestones.push(json!({"name":name,"description":body(ms, &Json::Null)?}));
        }
        let mut issues = vec![];
        for entry in list(data, "issues", 100)? {
            let mut issue = self.issue(entry, true, true, labels, estimates)?;
            if !entry["milestone"].is_null() {
                let ms = entry["milestone"].as_str()?.trim();
                if !names.contains(&ms.to_lowercase()) {
                    return None;
                }
                issue["milestone"] = json!(ms);
            }
            if !entry["templateId"].is_null() {
                issue["template_id"] = json!(entry["templateId"].as_str()?);
            }
            issues.push(issue);
        }
        out["project"] = project;
        out["milestones"] = Json::Array(milestones);
        out["issues"] = Json::Array(issues);
        Some(())
    }

    fn translate(&self, row: &Json) -> Option<model::TeamTemplate> {
        let source = &row["templateData"];
        let data = match source.as_str() {
            Some(s) => serde_json::from_str(s).ok()?,
            None => source.clone(),
        };
        let name = row["name"].as_str()?.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return None;
        }
        let mut out = json!({"name":name, "description":row["description"], "sort_order":row["sortOrder"].as_f64()?});
        let mut labels = vec![];
        let mut estimates = false;
        let kind = match row["type"].as_str()? {
            "issue" => {
                let issue = self.issue(&data, true, false, &mut labels, &mut estimates)?;
                for k in ["fields", "title", "children"] {
                    if !issue[k].is_null() {
                        out[k] = issue[k].clone();
                    }
                }
                let form = row["hasFormFields"] == true || !list(&data, "formFields", 50)?.is_empty();
                if form {
                    out["kind"] = json!("form");
                    out["form"] = Json::Array(self.form(&data, &mut labels)?);
                }
                // A form's content preview already includes its form fields.
                out["body"] = json!(body(&data, if form { &Json::Null } else { &row["content"] })?);
                model::TemplateKind::Issue
            }
            "project" if row["hasFormFields"] == false => {
                self.project(&data, &mut out, &mut labels, &mut estimates)?;
                model::TemplateKind::Project
            }
            "document" if row["hasFormFields"] == false => {
                known(&data, &["title", "icon", "content", "contentData", "description", "descriptionData"])?;
                if !data["title"].is_null() {
                    out["title"] = json!(data["title"].as_str().filter(|s| s.chars().count() <= 255)?);
                }
                out["icon"] = json!(data["icon"].as_str().or(row["icon"].as_str()));
                out["body"] = json!(body(&data, &row["content"])?);
                model::TemplateKind::Document
            }
            _ => return None,
        };
        Some(model::TeamTemplate { id: row["id"].as_str()?.to_string(), kind, data: out, labels, estimates })
    }
}

// Only walk body fields in the normalized schema. Template names, IDs,
// option values and other strings must never be rewritten as file URLs.
async fn copy_bodies(value: &mut Json, http: &Http<'_>, uploads: &str, actor: &str) {
    match value {
        Json::Object(obj) => {
            for (key, v) in obj {
                if matches!(key.as_str(), "description" | "body" | "help")
                    && let Some(s) = v.as_str().filter(|s| s.contains(uploads))
                {
                    *v = json!(copy_uploads(http, uploads, s, actor, &mut vec![]).await);
                } else if v.is_object() || v.is_array() {
                    Box::pin(copy_bodies(v, http, uploads, actor)).await;
                }
            }
        }
        Json::Array(items) => {
            for v in items {
                Box::pin(copy_bodies(v, http, uploads, actor)).await;
            }
        }
        _ => {}
    }
}

pub(super) async fn fetch(http: &Http<'_>, url: &str, uploads: &str, actor: &str, team: &str, b: &mut Bundle, names: &mut Names) -> Result<(), String> {
    let rows = pages::TEMPLATES.fetch(http, url, Some(team)).await?;
    if rows.is_empty() {
        return Ok(());
    }
    // Templates may reference labels unused by any imported issue.
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for label in pages::LABELS.fetch(http, url, Some(team)).await? {
        let (Some(id), Some(name)) = (label["id"].as_str(), label["name"].as_str()) else { continue };
        if label["isGroup"] == true {
            continue;
        }
        names.labels.insert(id.into(), name.into());
        if let Some(color) = label["color"].as_str() {
            b.label_colors.insert(name.into(), color.into());
        }
        if let Some(group) = label["parent"]["id"].as_str() {
            groups.entry(group.to_string()).or_default().push(name.into());
        }
    }
    let catalog = Catalog { team, names, groups };
    for row in rows {
        if row["team"]["id"] != team {
            continue;
        }
        let Some(mut t) = catalog.translate(&row) else {
            b.warnings.push(format!("Skipped the template “{}” because its fields aren’t supported.", row["name"].as_str().unwrap_or("Untitled")));
            continue;
        };
        copy_bodies(&mut t.data, http, uploads, actor).await;
        b.templates.push(t);
    }
    // Project templates can include issue templates from a later page.
    b.templates.sort_by_key(|t| matches!(t.kind, model::TemplateKind::Project));
    Ok(())
}

impl model::TeamTemplate {
    pub(crate) fn entity(&self) -> &'static str {
        match self.kind {
            model::TemplateKind::Issue => "templates",
            model::TemplateKind::Document => "document_templates",
            model::TemplateKind::Project => "project_templates",
        }
    }

    pub(crate) fn resolve(&self, team: &str, allowed: &[i64], lookup: impl Fn(&str, &str) -> Option<String>) -> Option<Json> {
        // The adapter generates these keys, never the source. Any missing
        // reference rejects the whole preset, including its nested defaults.
        fn visit(data: &mut Json, allowed: &[i64], lookup: &impl Fn(&str, &str) -> Option<String>) -> Option<()> {
            if let Some(obj) = data.as_object_mut() {
                for (key, v) in obj {
                    let entity = match key.as_str() {
                        "assignee_id" | "lead_id" | "member_ids" => "users",
                        "state_id" => "workflow_states",
                        "label_ids" => "labels",
                        "project_id" => "projects",
                        "milestone_id" => "milestones",
                        "template_id" => "templates",
                        "cycle_id" => "cycles",
                        "initiative_ids" => "initiatives",
                        "estimate" => {
                            if !allowed.contains(&v.as_i64()?) {
                                return None;
                            }
                            continue;
                        }
                        _ => {
                            visit(v, allowed, lookup)?;
                            continue;
                        }
                    };
                    let resolve = |id: &mut Json| -> Option<()> {
                        *id = Json::String(lookup(entity, id.as_str()?)?);
                        Some(())
                    };
                    if let Some(items) = v.as_array_mut() {
                        for item in items {
                            resolve(item)?;
                        }
                    } else {
                        resolve(v)?;
                    }
                }
            } else if let Some(items) = data.as_array_mut() {
                for item in items {
                    visit(item, allowed, lookup)?;
                }
            }
            Some(())
        }
        let mut data = self.data.clone();
        visit(&mut data, allowed, &lookup)?;
        data["team_id"] = json!(team);
        if matches!(self.kind, model::TemplateKind::Project) {
            data["project"]["team_ids"] = json!([team]);
        }
        Some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(data: Json) -> Json {
        json!({"id":"source","type":"issue","name":"Request","sortOrder":0,"templateData":data})
    }

    #[test]
    fn unsupported_defaults_reject_the_entire_template() {
        let catalog = Catalog { team: "eng", names: &Names::default(), groups: HashMap::new() };
        for data in [
            json!({"teamId":"other"}),
            json!({"stateId":"unavailable"}),
            json!({"priority":2.5}),
            json!({"children":[{"title":"Check","unknownPreset":true}]}),
            json!({"children":[{"title":"Check","children":[{"title":"Grandchild"}]}]}),
            json!({"formFields":[{"id":"a","type":"title","label":"A"},{"id":"b","type":"title","label":"B"}]}),
        ] {
            assert!(catalog.translate(&row(data.clone())).is_none(), "{data}");
        }
        let template = catalog.translate(&row(json!({"children":[{"title":"Test","estimate":3,"assigneeId":"source-user"}]}))).unwrap();
        assert!(template.resolve("team", &[3], |_, _| None).is_none());
        assert!(template.resolve("team", &[1], |_, _| Some("member".into())).is_none());
        let resolved = template.resolve("team", &[3], |_, _| Some("member".into())).unwrap();
        assert_eq!(resolved["children"][0]["fields"]["assignee_id"], "member");
    }

    #[test]
    fn label_group_options_are_names_in_form_order() {
        let groups = HashMap::from([("category".into(), vec!["Bug".into(), "Feature".into()])]);
        let catalog = Catalog { team: "eng", names: &Names::default(), groups };
        let template = catalog.translate(&row(json!({"formFields":[
            {"id":"b","sortOrder":1,"type":"labelGroup","groupId":"category","label":"Category"},
            {"id":"a","sortOrder":0,"type":"title","label":"Summary","required":true}
        ]}))).unwrap();
        assert_eq!(template.data["form"][0]["maps_to"], "title");
        assert_eq!(template.data["form"][1]["maps_to"], "label_ids");
        assert_eq!(template.data["form"][1]["options"], json!(["Bug","Feature"]));
        assert_eq!(template.labels, ["Bug","Feature"]);
    }
}
