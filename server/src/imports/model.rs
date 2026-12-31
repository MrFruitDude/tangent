//! The normalized shape every source adapter produces. The pipeline (`mod.rs`) only ever sees a
//! `Bundle`, so user mapping, dedupe, scope, numbering and undo live in one place.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// One person in the source tool. `id` is the source's own id (an account id, a login).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Person {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// A login or handle (GitHub login, Shortcut mention name), used for matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// The person's role in the source workspace (`owner`, `admin`, `member` or `guest`), when the
    /// source has roles (Linear). Only guest restrictions carry over to new invitations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// No invitation is suggested: the account is switched off in the source, or it is an app.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inactive: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    #[serde(default)]
    pub author: Option<String>,
    pub body: String,
    #[serde(default)]
    pub created_at: Option<String>,
    /// A reply's top-level comment (source id).
    #[serde(default)]
    pub parent: Option<String>,
}

/// A file on an issue. `file_id` is set when the adapter copied it into Tangent's file storage;
/// otherwise the issue gets a link back to `url`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileRef {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub file_id: Option<String>,
}

/// A line of the source's change history (Linear's issue history).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: String,
    #[serde(default)]
    pub actor: Option<String>,
    /// Source attribution for bots, grouped editors and people absent from the directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_name: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    /// What the source calls it: `ENG-12`, `owner/repo#4`, `sc-81`.
    #[serde(default)]
    pub key: Option<String>,
    /// The source's number, kept when the import keeps source numbering.
    #[serde(default)]
    pub number: Option<i64>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The source status name, matched by name against the team's statuses first.
    #[serde(default)]
    pub state: Option<String>,
    /// backlog, unstarted, started, completed or canceled.
    pub state_type: String,
    /// 0 none, 1 urgent, 2 high, 3 medium, 4 low.
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub estimate: Option<f64>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub creator: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    /// Archived in the source: lands in Tangent's archive too.
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub cycle: Option<String>,
    #[serde(default)]
    pub cycle_added_at: Option<String>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub files: Vec<FileRef>,
    /// The issue in the source tool: becomes a link attachment (the backlink).
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Project {
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub lead: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The one line under the name, when the source keeps it apart from the full text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// When the source archived it: it lands in Tangent's archive, with everything in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    /// A Tangent project status (backlog, planned, started, paused, completed, canceled).
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub target_date: Option<String>,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    #[serde(default)]
    pub updates: Vec<ProjectUpdate>,
    /// The project's discussion (threads with replies).
    #[serde(default)]
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub target_date: Option<String>,
}

/// A status report on a project. `health` is on_track, at_risk or off_track.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProjectUpdate {
    pub id: String,
    pub body: String,
    #[serde(default)]
    pub health: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    /// Comments on the update.
    #[serde(default)]
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Cycle {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub progress: Vec<[f64; 3]>,
    #[serde(default)]
    pub number: Option<i64>,
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub starts_at: String,
    pub ends_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub project: Option<String>,
    /// The initiative the page belongs to, when it isn't a project's.
    #[serde(default)]
    pub initiative: Option<String>,
    /// The issue the page belongs to (source id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// The key of the source team whose page this is, and its cycle there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<String>,
    /// A page of the whole workspace.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workspace: bool,
    /// The page this one is nested under (source id). It still names its own place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Earlier versions of the page, oldest first (the last one is `body` or older).
    #[serde(default)]
    pub revisions: Vec<DocRevision>,
    /// Comments on the page.
    #[serde(default)]
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ViewNames {
    pub team: String,
    pub states: std::collections::HashMap<String, String>,
    pub labels: std::collections::HashMap<String, String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct View {
    #[serde(default)]
    pub project_view: bool,
    #[serde(default)]
    pub initiative_view: bool,
    #[serde(default)]
    pub display: Json,
    #[serde(default)]
    pub workspace: bool,
    /// Source user ID for a personal view. Absent on shared and pre-upgrade imports.
    #[serde(default)]
    pub private_owner: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Native filter structure with source IDs or names until run_into.
    #[serde(default)]
    pub filters: Json,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Initiative {
    /// The source team that restricts access to this initiative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_lead_key: Option<String>,
    #[serde(default)]
    pub public_lead_key: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub target_date: Option<String>,
    #[serde(default)]
    pub target_resolution: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    /// Updates posted on the initiative (with their comments), any order.
    #[serde(default)]
    pub updates: Vec<ProjectUpdate>,
    /// The initiative's discussion.
    #[serde(default)]
    pub comments: Vec<Comment>,
}

/// `from` blocks / relates to / duplicates `to` (`schema::RELATION_TYPES`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Relation {
    pub from: String,
    pub to: String,
    pub kind: String,
}

/// A label or label group of the source, whether or not an issue uses it. Issues, templates and
/// views name labels; this carries what the name alone does not.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Label {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// The group it is in (source id).
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub group: bool,
    /// A group that allows one of its labels per issue.
    #[serde(default)]
    pub exclusive: bool,
    /// A label of the whole source workspace rather than of one team.
    #[serde(default)]
    pub workspace: bool,
    /// Retired: it stays where it is used, and cannot be newly applied.
    #[serde(default)]
    pub archived: bool,
}

/// Things of one kind the source has and the import leaves there, with the reason in words.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LeftOut {
    /// `documents`, `projects`, `labels`, ... (`coverage::KINDS`).
    pub kind: String,
    pub reason: String,
    /// Source ids, so nothing is counted twice. Never shown.
    pub ids: std::collections::BTreeSet<String>,
}

/// One saved version of a page in the source.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DocRevision {
    pub at: String,
    #[serde(default)]
    pub author: Option<String>,
    pub body: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TemplateKind {
    Issue,
    Project,
    Document,
}

/// Validated template data before resolving references into a destination.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamTemplate {
    pub id: String,
    pub kind: TemplateKind,
    pub data: Json,
    pub labels: Vec<String>,
    pub estimates: bool,
}

/// Everything one fetch brought back.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Bundle {
    /// `SOURCES` id.
    pub source: String,
    /// What was imported, for skip-already-imported: `jira:https://acme.atlassian.net/ENG`,
    /// `github:acme/api`. A re-run from the same scope into the same team skips what is there.
    pub scope: String,
    /// A suggested name and key for a new team.
    #[serde(default)]
    pub team_name: Option<String>,
    #[serde(default)]
    pub team_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<super::linear::workflow::Workflow>,
    #[serde(default)]
    pub people: Vec<Person>,
    #[serde(default)]
    pub issues: Vec<Issue>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub cycles: Vec<Cycle>,
    #[serde(default)]
    pub docs: Vec<Doc>,
    #[serde(default)]
    pub views: Vec<View>,
    /// Shared Linear tabs awaiting explicit destination choices at review.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<View>,
    /// Source names local to this team, for cross-team issue filters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_names: Option<ViewNames>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<TeamTemplate>,
    #[serde(default)]
    pub initiatives: Vec<Initiative>,
    #[serde(default)]
    pub relations: Vec<Relation>,
    /// Every label and group of this team; the workspace's are on the first bundle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Label>,
    /// While fetching: projects from the source's trash, and sub-team copies of labels, by copy id, with the original's id.
    #[serde(skip)]
    pub binned_projects: Vec<String>,
    #[serde(skip)]
    pub inherited_labels: std::collections::HashMap<String, String>,
    /// Label colours the source knows, by name.
    #[serde(default)]
    pub label_colors: std::collections::BTreeMap<String, String>,
    /// What did not come over and why (shown on the review step).
    #[serde(default)]
    pub warnings: Vec<String>,
    /// What stays in the source, by kind and reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    /// More teams brought in by the same run (Linear: whole teams at once). Each part has its
    /// own team, issues, cycles, projects, pages and views; people live in the first bundle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_teams: Vec<Bundle>,
}

impl Bundle {
    pub fn person(&self, id: &str) -> Option<&Person> {
        self.people.iter().find(|p| p.id == id)
    }

    /// Add a person once (by id); the first name seen wins, a later email fills a gap.
    pub fn add_person(&mut self, p: Person) {
        if p.id.is_empty() {
            return;
        }
        match self.people.iter_mut().find(|x| x.id == p.id) {
            Some(x) => {
                if x.email.is_none() {
                    x.email = p.email;
                }
                if x.handle.is_none() {
                    x.handle = p.handle;
                }
            }
            None => self.people.push(p),
        }
    }
}

/// Map a priority word from any source to Tangent's 0-4.
pub fn priority_from_word(word: &str) -> i64 {
    match word.trim().to_lowercase().as_str() {
        "urgent" | "highest" | "critical" | "blocker" | "p0" | "1" => 1,
        "high" | "major" | "p1" | "2" => 2,
        "medium" | "normal" | "p2" | "3" => 3,
        "low" | "lowest" | "minor" | "trivial" | "p3" | "p4" | "4" => 4,
        _ => 0,
    }
}

/// Best-effort status type from a status name, for sources that only give a name.
pub fn state_type_from_name(name: &str) -> &'static str {
    let n = name.trim().to_lowercase();
    if ["done", "closed", "complete", "completed", "resolved", "shipped", "released", "fixed"].iter().any(|w| n == *w || n.starts_with(&format!("{w} "))) {
        "completed"
    } else if n.contains("cancel") || n.contains("won't") || n.contains("wont") || n.contains("duplicate") || n.contains("rejected") {
        "canceled"
    } else if n.contains("progress") || n.contains("review") || n.contains("doing") || n.contains("started") || n.contains("testing") || n.contains("qa") {
        "started"
    } else if n.contains("backlog") || n.contains("icebox") {
        "backlog"
    } else {
        "unstarted"
    }
}

/// `YYYY-MM-DD` from a date or timestamp string.
pub fn day(s: &str) -> Option<String> {
    let s = s.trim();
    s.get(..10).filter(|d| crate::time::is_date(d)).map(str::to_string)
}

/// A source timestamp in Tangent's format (`YYYY-MM-DDTHH:MM:SS.mmmZ`), when it parses.
pub fn ts(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(ms) = crate::time::parse_ts(s) {
        return Some(crate::time::format_ts(ms));
    }
    // `2024-03-01T10:00:00.000+0000` (Jira): add the colon to the offset.
    if s.len() > 5 && s.is_char_boundary(s.len() - 5) {
        let (head, tail) = s.split_at(s.len() - 5);
        if (tail.starts_with('+') || tail.starts_with('-')) && tail[1..].chars().all(|c| c.is_ascii_digit()) {
            let fixed = format!("{head}{}:{}", &tail[..3], &tail[3..]);
            if let Some(ms) = crate::time::parse_ts(&fixed) {
                return Some(crate::time::format_ts(ms));
            }
        }
    }
    if crate::time::is_date(s) {
        return crate::time::parse_ts(&format!("{s}T00:00:00.000Z")).map(crate::time::format_ts);
    }
    None
}

/// The number at the end of a key such as `ENG-12` or `sc-81`.
pub fn number_of(key: &str) -> Option<i64> {
    key.rsplit(['-', '#']).next().and_then(|n| n.parse().ok())
}

#[cfg(test)]
mod multibyte_tests {
    /// Wave 28 fix: imported dates with multibyte text near byte 10, or near the offset, panicked.
    #[test]
    fn dates_with_multibyte_text_do_not_panic() {
        assert_eq!(super::day("2026-12-1日本"), None);
        assert_eq!(super::day("2026-12-10日本"), Some("2026-12-10".into()));
        assert_eq!(super::ts("abc日本"), None);
        assert_eq!(super::ts("2024-03-01T10:00:00.000+0000").as_deref(), Some("2024-03-01T10:00:00.000Z"));
    }
}
