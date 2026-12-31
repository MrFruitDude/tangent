//! CSV sources: Tangent's own template (`tangent-server import-csv`, IMP-20) and a Jira CSV
//! export (IMP-14). Both are static copies: nothing syncs back.

use super::model::{self, Bundle, Comment, FileRef, Issue, Person, Project};

/// The template's columns, in order. `Assignee` takes a member's name or email; `Labels` is
/// comma-separated; `Priority` takes a word (Urgent, High, Medium, Low) or 0-4.
pub const TEMPLATE_COLUMNS: &[&str] = &["Title", "Description", "Status", "Priority", "Assignee", "Labels", "Estimate", "Due Date", "Created", "Completed"];

/// The downloadable template: the header and two example rows.
pub fn template() -> String {
    let mut out = TEMPLATE_COLUMNS.join(",");
    out.push('\n');
    out.push_str("Set up the staging database,\"Provision it and seed **sample data**.\",Todo,High,ada@example.com,\"Infra, Backend\",3,2026-12-31,2026-11-02,\n");
    out.push_str("Write the onboarding guide,,Done,Low,,Docs,1,,2026-10-15,2026-10-20\n");
    out
}

/// Parse RFC 4180 CSV: quoted fields, doubled quotes, newlines inside quotes, CRLF.
pub fn parse(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = vec![];
    let mut row = vec![];
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut field));
                if !(row.len() == 1 && row[0].is_empty()) {
                    rows.push(std::mem::take(&mut row));
                }
                row.clear();
            }
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A parsed sheet with case-insensitive header lookup; repeated headers (Jira's `Labels`,
/// `Comment`, `Attachment`) return every value.
pub struct Sheet {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Sheet {
    pub fn new(text: &str) -> Result<Self, String> {
        let mut rows = parse(text);
        if rows.is_empty() {
            return Err("the CSV file is empty".into());
        }
        let headers = rows.remove(0).into_iter().map(|h| h.trim().to_lowercase()).collect();
        Ok(Sheet { headers, rows })
    }

    pub fn has(&self, name: &str) -> bool {
        self.headers.iter().any(|h| h == name)
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        self.rows.iter().map(|r| Row { sheet: self, cells: r })
    }
}

pub struct Row<'a> {
    sheet: &'a Sheet,
    cells: &'a [String],
}

impl Row<'_> {
    /// The first non-empty value under any of these headers.
    pub fn get(&self, names: &[&str]) -> Option<String> {
        names.iter().find_map(|n| self.all(n).into_iter().next())
    }

    /// Every non-empty value under this header (repeated columns).
    pub fn all(&self, name: &str) -> Vec<String> {
        self.sheet
            .headers
            .iter()
            .enumerate()
            .filter(|(_, h)| *h == name)
            .filter_map(|(i, _)| self.cells.get(i))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect()
    }
}

/// Tangent's template. People are keyed by what the sheet says (a name or an email).
pub fn generic(text: &str, name: Option<&str>) -> Result<Bundle, String> {
    let sheet = Sheet::new(text)?;
    if !sheet.has("title") {
        return Err("the CSV needs a Title column (download the template)".into());
    }
    let mut b = Bundle { source: "csv".into(), scope: format!("csv:{}", name.unwrap_or("upload")), ..Default::default() };
    for (i, row) in sheet.rows().enumerate() {
        let Some(title) = row.get(&["title"]) else { continue };
        let status = row.get(&["status"]);
        let completed = row.get(&["completed"]);
        let state_type = match &status {
            Some(s) => model::state_type_from_name(s).to_string(),
            None if completed.is_some() => "completed".into(),
            None => "unstarted".into(),
        };
        let assignee = row.get(&["assignee"]).map(|a| {
            let email = crate::auth::normalize_email(&a);
            b.add_person(Person { role: None, inactive: false, id: a.to_lowercase(), name: if email.is_some() { a.split('@').next().unwrap_or(&a).to_string() } else { a.clone() }, email, handle: None });
            a.to_lowercase()
        });
        let labels = row.get(&["labels", "label"]).map(|l| l.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
        let created = row.get(&["created", "created at"]).and_then(|c| model::ts(&c));
        b.issues.push(Issue {
            // Re-running the same file skips rows already brought in: the key is the row's title
            // and creation date, so an edited sheet with new rows adds only those.
            id: format!("{}|{}", title.to_lowercase(), created.clone().unwrap_or_else(|| (i + 1).to_string())),
            title,
            description: row.get(&["description"]).unwrap_or_default(),
            state: status,
            state_type,
            priority: row.get(&["priority"]).map(|p| model::priority_from_word(&p)).unwrap_or(0),
            estimate: row.get(&["estimate", "points"]).and_then(|e| e.parse().ok()),
            due_date: row.get(&["due date", "due"]).and_then(|d| model::day(&d)),
            labels,
            assignee,
            created_at: created.clone(),
            updated_at: completed.as_deref().and_then(model::ts).or(created),
            ..Default::default()
        });
    }
    if b.issues.is_empty() {
        return Err("no rows with a Title".into());
    }
    Ok(b)
}

/// `12/Mar/24 10:15 AM` (Jira's export format), or anything `model::ts` reads.
pub fn jira_date(s: &str) -> Option<String> {
    if let Some(t) = model::ts(s) {
        return Some(t);
    }
    let mut parts = s.split_whitespace();
    let date = parts.next()?;
    let time = parts.next().unwrap_or("12:00");
    let ampm = parts.next().unwrap_or("").to_uppercase();
    let d: Vec<&str> = date.split('/').collect();
    if d.len() != 3 {
        return None;
    }
    let day: i64 = d[0].parse().ok()?;
    let month = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|m| d[1].to_lowercase().starts_with(m))? as i64 + 1;
    let mut year: i64 = d[2].parse().ok()?;
    if year < 100 {
        year += 2000;
    }
    let (h, mi) = time.split_once(':').unwrap_or((time, "0"));
    let mut hour: i64 = h.parse().ok()?;
    let minute: i64 = mi.parse().ok()?;
    if ampm == "PM" && hour < 12 {
        hour += 12;
    }
    if ampm == "AM" && hour == 12 {
        hour = 0;
    }
    let ms = (crate::time::days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60) * 1000;
    Some(crate::time::format_ts(ms))
}

/// A Jira CSV export ("all fields"). Epics become projects, `Parent` links become sub-issues,
/// issue types and components become labels, each issue links back to `site`/browse/KEY.
/// Attachments arrive as links (they are copied when the import has Jira credentials).
pub fn jira(text: &str, site: Option<&str>) -> Result<Bundle, String> {
    let sheet = Sheet::new(text)?;
    if !sheet.has("summary") || !sheet.has("issue key") {
        return Err("this does not look like a Jira export: it needs Summary and Issue key columns".into());
    }
    let site = site.map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty());
    let mut b = Bundle { source: "jira_csv".into(), ..Default::default() };
    let mut projects_keys = std::collections::BTreeSet::new();
    // Issue id -> key, and which ids are epics (their children join the epic's project).
    let mut epics = std::collections::HashSet::new();
    for row in sheet.rows() {
        if row.get(&["issue type"]).is_some_and(|t| t.eq_ignore_ascii_case("epic")) {
            let id = row.get(&["issue id"]).or_else(|| row.get(&["issue key"])).unwrap_or_default();
            epics.insert(id.clone());
            b.projects.push(Project {
                id,
                name: row.get(&["summary"]).unwrap_or_default(),
                description: row.get(&["description"]).map(|d| super::jira::wiki_to_markdown(&d)).unwrap_or_default(),
                status: Some(match row.get(&["status category"]).or(row.get(&["status"])).map(|s| model::state_type_from_name(&s)) {
                    Some("completed") => "completed".into(),
                    Some("started") => "started".into(),
                    _ => "planned".into(),
                }),
                ..Default::default()
            });
        }
    }
    for row in sheet.rows() {
        let Some(key) = row.get(&["issue key"]) else { continue };
        if let Some(p) = key.rsplit_once('-').map(|(p, _)| p.to_string()) {
            projects_keys.insert(p);
        }
        let id = row.get(&["issue id"]).unwrap_or_else(|| key.clone());
        if epics.contains(&id) {
            continue;
        }
        let person = |b: &mut Bundle, name_cols: &[&str], id_cols: &[&str]| -> Option<String> {
            let name = row.get(name_cols)?;
            let pid = row.get(id_cols).unwrap_or_else(|| name.to_lowercase());
            b.add_person(Person { role: None, inactive: false, id: pid.clone(), name, email: None, handle: None });
            Some(pid)
        };
        let assignee = person(&mut b, &["assignee"], &["assignee id"]);
        let creator = person(&mut b, &["reporter", "creator"], &["reporter id", "creator id"]);
        let status = row.get(&["status"]);
        let category = row.get(&["status category"]);
        let resolution = row.get(&["resolution"]).unwrap_or_default().to_lowercase();
        let state_type = match category.as_deref().map(str::to_lowercase).as_deref() {
            Some("done") if resolution.contains("won") || resolution.contains("duplicate") || resolution.contains("cancel") => "canceled".to_string(),
            Some("done") => "completed".into(),
            Some("in progress") => "started".into(),
            Some("to do") => "unstarted".into(),
            _ => model::state_type_from_name(status.as_deref().unwrap_or("")).to_string(),
        };
        let mut labels = row.all("labels");
        labels.extend(row.all("component/s"));
        if let Some(t) = row.get(&["issue type"]) {
            labels.push(t);
        }
        let estimate = row
            .get(&["custom field (story points)", "custom field (story point estimate)"])
            .and_then(|v| v.parse::<f64>().ok())
            .or_else(|| row.get(&["original estimate"]).and_then(|s| s.parse::<f64>().ok()).map(|secs| (secs / 3600.0).round()));
        let comments = row
            .all("comment")
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                // `date;author id;body` (the body may contain more semicolons).
                let mut parts = c.splitn(3, ';');
                let (date, author, body) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next());
                match body {
                    Some(body) => {
                        if !author.is_empty() {
                            b.add_person(Person { role: None, inactive: false, id: author.to_string(), name: author.to_string(), email: None, handle: None });
                        }
                        Comment { id: format!("{id}-c{i}"), author: Some(author.to_string()).filter(|a| !a.is_empty()), body: super::jira::wiki_to_markdown(body), created_at: jira_date(date), parent: None }
                    }
                    None => Comment { id: format!("{id}-c{i}"), body: c.clone(), ..Default::default() },
                }
            })
            .collect();
        let files = row
            .all("attachment")
            .into_iter()
            .filter_map(|a| {
                // `date;author id;filename;url`
                let parts: Vec<&str> = a.splitn(4, ';').collect();
                (parts.len() == 4).then(|| FileRef { name: parts[2].to_string(), url: parts[3].to_string(), file_id: None })
            })
            .collect();
        let parent = row.get(&["parent", "parent id"]);
        let (parent, project) = match parent {
            Some(p) if epics.contains(&p) => (None, Some(p)),
            p => (p, None),
        };
        b.issues.push(Issue {
            id,
            number: model::number_of(&key),
            url: site.as_ref().map(|s| format!("{s}/browse/{key}")),
            key: Some(key),
            title: row.get(&["summary"]).unwrap_or_default(),
            description: row.get(&["description"]).map(|d| super::jira::wiki_to_markdown(&d)).unwrap_or_default(),
            state: status,
            state_type,
            priority: row.get(&["priority"]).map(|p| model::priority_from_word(&p)).unwrap_or(0),
            estimate,
            due_date: row.get(&["due date"]).and_then(|d| jira_date(&d)).and_then(|t| model::day(&t)),
            labels,
            assignee,
            creator,
            created_at: row.get(&["created"]).and_then(|d| jira_date(&d)),
            updated_at: row.get(&["updated"]).and_then(|d| jira_date(&d)),
            parent,
            project,
            comments,
            files,
            ..Default::default()
        });
    }
    // Parents named by key rather than id resolve to ids.
    let by_key: std::collections::HashMap<String, String> = b.issues.iter().filter_map(|i| i.key.clone().map(|k| (k, i.id.clone()))).collect();
    for i in &mut b.issues {
        if let Some(p) = i.parent.clone().and_then(|p| by_key.get(&p).cloned()) {
            i.parent = Some(p);
        }
    }
    let keys: Vec<String> = projects_keys.into_iter().collect();
    b.scope = format!("jira:{}/{}", site.as_deref().unwrap_or("csv"), keys.join(","));
    if keys.len() == 1 {
        b.team_key = Some(keys[0].clone());
        b.team_name = Some(keys[0].clone());
    } else {
        b.warnings.push("This file has issues from several Jira projects, so their numbers cannot be kept.".into());
    }
    if b.issues.iter().any(|i| !i.files.is_empty()) {
        b.warnings.push("Attachments arrive as links to Jira; add Jira credentials to copy the files.".into());
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes_newlines_and_repeats() {
        let rows = parse("a,b\n\"x, y\",\"line1\nline2 \"\"q\"\"\"\r\n");
        assert_eq!(rows, vec![vec!["a", "b"], vec!["x, y", "line1\nline2 \"q\""]]);
    }

    #[test]
    fn jira_dates() {
        assert_eq!(jira_date("12/Mar/24 1:05 PM").as_deref(), Some("2024-03-12T13:05:00.000Z"));
        assert_eq!(jira_date("2024-03-12T10:00:00.000+0100").as_deref(), Some("2024-03-12T09:00:00.000Z"));
    }
}
