//! Documents of the imported projects, initiatives, issues, teams and the workspace, archived
//! ones included, with their nesting, comments and saved versions. A document that stays in
//! Linear is counted with its reason; its title never enters the bundle.
use super::super::{coverage::leave, model::{self, Bundle, Doc, DocRevision}};
use super::{DOCUMENT_HISTORY, Http, Json, Map, comments_of, copy_uploads, gql, json, pages, prosemirror_markdown};
use std::collections::{HashMap, HashSet};

const PERSONAL: &str = "Personal documents stay private in Linear";
const TRASH: &str = "They are in Linear’s trash";
pub(super) const OTHER_TEAM: &str = "They belong to a team you are not importing";
const INITIATIVE: &str = "Their initiative is not part of this import";
const RELEASE: &str = "They belong to a release, and releases do not come over";
const HIDDEN: &str = "Linear does not say where they belong";

/// What the run brings, to place documents in: source ids, and the team key by team id.
#[derive(Default)]
struct Hosts {
    projects: HashSet<String>,
    initiatives: HashSet<String>,
    issues: HashSet<String>,
    teams: HashMap<String, String>,
    /// Hosts that land in the archive, so their documents need no note of their own.
    archived: HashSet<String>,
}

/// A bundle page with only its place filled in, or why the document stays in Linear.
fn place(row: &Json, rows: &HashMap<&str, &Json>, hosts: &Hosts) -> Result<Doc, &'static str> {
    // A sub-page lives where its top page lives. Look at every page above it: one in someone's
    // personal space makes everything below it personal, whatever the page itself says.
    let mut chain = vec![row];
    let mut seen = HashSet::from([row["id"].as_str().unwrap_or_default()]);
    let mut complete = true;
    while let Some(id) = chain[chain.len() - 1]["parentDocument"]["id"].as_str() {
        match rows.get(id) {
            Some(parent) if seen.insert(id) => chain.push(parent),
            _ => {
                complete = false;
                break;
            }
        }
    }
    if chain.iter().any(|d| !d["personalUser"].is_null()) {
        return Err(PERSONAL);
    }
    if row["trashed"] == true {
        return Err(TRASH);
    }
    let id = |v: &Json| v["id"].as_str().map(str::to_owned);
    let mut doc = Doc { parent: id(&row["parentDocument"]), ..Default::default() };
    for d in chain {
        if let Some(cycle) = id(&d["cycle"]) {
            doc.team = Some(d["cycle"]["team"]["id"].as_str().and_then(|t| hosts.teams.get(t)).ok_or(OTHER_TEAM)?.clone());
            doc.cycle = Some(cycle);
        } else if let Some(project) = id(&d["project"]) {
            doc.project = Some(hosts.projects.get(&project).ok_or(OTHER_TEAM)?.clone());
        } else if let Some(initiative) = id(&d["initiative"]) {
            doc.initiative = Some(hosts.initiatives.get(&initiative).ok_or(INITIATIVE)?.clone());
        } else if let Some(issue) = id(&d["issue"]) {
            doc.issue = Some(hosts.issues.get(&issue).ok_or(OTHER_TEAM)?.clone());
        } else if let Some(team) = id(&d["team"]) {
            doc.team = Some(hosts.teams.get(&team).ok_or(OTHER_TEAM)?.clone());
        } else if id(&d["release"]).is_some() {
            return Err(RELEASE);
        } else if d["isWorkspaceLevel"] == true && complete {
            doc.workspace = true;
        } else {
            continue;
        }
        return Ok(doc);
    }
    // No place, or one the key cannot read. Never guess: it could widen who sees the page.
    Err(HIDDEN)
}

pub(super) async fn fetch(http: &Http<'_>, url: &str, uploads: &str, actor: &str, archive: &Map<String, Json>, b: &mut Bundle, parts: &[Bundle], teams: &[Json]) -> Result<(), String> {
    let mut hosts = Hosts::default();
    for part in std::iter::once(&*b).chain(parts) {
        hosts.projects.extend(part.projects.iter().map(|p| p.id.clone()));
        hosts.issues.extend(part.issues.iter().map(|i| i.id.clone()));
        hosts.archived.extend(part.projects.iter().filter(|p| p.archived_at.is_some()).map(|p| p.id.clone()));
        hosts.archived.extend(part.issues.iter().filter(|i| i.archived).map(|i| i.id.clone()));
    }
    hosts.initiatives = b.initiatives.iter().map(|i| i.id.clone()).collect();
    hosts.archived.extend(b.initiatives.iter().filter(|i| i.archived_at.is_some()).map(|i| i.id.clone()));
    hosts.teams = teams.iter().filter_map(|t| Some((t["id"].as_str()?.to_owned(), t["key"].as_str()?.to_owned()))).collect();

    let rows = pages::DOCUMENTS.fetch(http, url, None).await?;
    let by_id: HashMap<&str, &Json> = rows.iter().filter_map(|d| Some((d["id"].as_str()?, d))).collect();
    let mut loose_archived = 0;
    for d in &rows {
        let id = d["id"].as_str().filter(|s| !s.is_empty()).ok_or("Linear omitted a document ID")?.to_owned();
        let place = match place(d, &by_id, &hosts) {
            Ok(place) => place,
            Err(reason) => {
                leave(&mut b.left_out, "documents", reason, id);
                continue;
            }
        };
        let host = place.project.as_ref().or(place.initiative.as_ref()).or(place.issue.as_ref());
        if d["archivedAt"].is_string() && host.is_none_or(|h| !hosts.archived.contains(h)) {
            loose_archived += 1;
        }
        let title = d["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Untitled");
        let mut files = vec![];
        let body = copy_uploads(http, uploads, d["content"].as_str().unwrap_or(""), actor, &mut files).await;
        let comments = comments_of(http, uploads, &d["comments"], actor, &mut files).await;
        // Earlier versions, oldest first.
        let mut revisions = vec![];
        if let Some(content_id) = d["documentContentId"].as_str() {
            match gql(http, url, DOCUMENT_HISTORY, json!({ "id": content_id })).await {
                Ok(h) => {
                    let versions = h["documentContentHistory"]["history"].as_array().ok_or("Linear omitted document history")?;
                    for v in versions {
                        if v["documentContentId"] != content_id {
                            return Err("Linear returned history for a different document".into());
                        }
                        let Some(saved) = v["id"].as_str().and_then(|key| archive.get(key)) else { continue };
                        let at = v["contentDataSnapshotAt"].as_str().and_then(model::ts).ok_or("Linear returned an invalid revision date")?;
                        let body = saved.as_str().map(str::to_owned).unwrap_or_else(|| prosemirror_markdown(saved));
                        let body = copy_uploads(http, uploads, &body, actor, &mut files).await;
                        revisions.push(DocRevision { at, author: v["actorIds"][0].as_str().map(str::to_string), body });
                    }
                    revisions.sort_by(|a, c| a.at.cmp(&c.at));
                    let missing = versions.len() - revisions.len();
                    if missing > 0 {
                        let noun = if missing == 1 { "version" } else { "versions" };
                        b.warnings.push(format!("“{title}” is missing {missing} earlier {noun}. Go back and attach saved revisions to include them."));
                    }
                }
                Err(e) => b.warnings.push(format!("The earlier versions of “{title}” could not be read ({e}).")),
            }
        }
        b.docs.push(Doc { id, title: title.chars().take(255).collect(), body, revisions, comments, ..place });
    }
    // Nesting survives only between pages that both come.
    let coming: HashSet<String> = b.docs.iter().map(|d| d.id.clone()).collect();
    for d in &mut b.docs {
        d.parent = d.parent.take().filter(|p| coming.contains(p));
    }
    if loose_archived > 0 {
        let docs = super::super::count(loose_archived, "archived document becomes an ordinary page", "archived documents become ordinary pages");
        b.warnings.push(format!("{docs}. Tangent has no archive for pages."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_placed_exactly_or_left_out_with_its_reason() {
        let hosts = Hosts {
            projects: HashSet::from(["p".into()]),
            initiatives: HashSet::from(["n".into()]),
            issues: HashSet::from(["i".into()]),
            teams: HashMap::from([("t".into(), "ENG".into())]),
            ..Default::default()
        };
        let all = json!([
            {"id":"on-issue","issue":{"id":"i"}},
            {"id":"on-team","team":{"id":"t"}},
            {"id":"on-cycle","cycle":{"id":"c","team":{"id":"t"}}},
            {"id":"shared","isWorkspaceLevel":true},
            {"id":"child","parentDocument":{"id":"on-issue"}},
            {"id":"mine","personalUser":{"id":"u"}},
            // The API may name a place on a page inside a personal space. It is still personal.
            {"id":"mine-below","parentDocument":{"id":"mine"},"project":{"id":"p"}},
            {"id":"elsewhere","issue":{"id":"other"}},
            {"id":"other-team","team":{"id":"x"}},
            {"id":"other-cycle","cycle":{"id":"c","team":{"id":"x"}}},
            {"id":"no-initiative","initiative":{"id":"x"}},
            {"id":"binned","team":{"id":"t"},"trashed":true},
            {"id":"released","release":{"id":"r"}},
            {"id":"hidden","isWorkspaceLevel":false},
            {"id":"orphan","parentDocument":{"id":"not-readable"},"isWorkspaceLevel":true},
            {"id":"loop","parentDocument":{"id":"loop"}},
        ]);
        let rows: HashMap<&str, &Json> = all.as_array().unwrap().iter().map(|d| (d["id"].as_str().unwrap(), d)).collect();
        let at = |id: &str| place(rows[id], &rows, &hosts);
        assert_eq!(at("on-issue").unwrap().issue.as_deref(), Some("i"));
        assert_eq!(at("on-team").unwrap().team.as_deref(), Some("ENG"));
        let cycle = at("on-cycle").unwrap();
        assert_eq!((cycle.team.as_deref(), cycle.cycle.as_deref()), (Some("ENG"), Some("c")));
        assert!(at("shared").unwrap().workspace);
        let child = at("child").unwrap();
        assert_eq!((child.issue.as_deref(), child.parent.as_deref()), (Some("i"), Some("on-issue")));
        for (id, reason) in [
            ("mine", PERSONAL), ("mine-below", PERSONAL), ("elsewhere", OTHER_TEAM), ("other-team", OTHER_TEAM), ("other-cycle", OTHER_TEAM),
            ("no-initiative", INITIATIVE), ("binned", TRASH), ("released", RELEASE), ("hidden", HIDDEN), ("orphan", HIDDEN), ("loop", HIDDEN),
        ] {
            assert_eq!(at(id).err(), Some(reason), "{id}");
        }
    }
}
