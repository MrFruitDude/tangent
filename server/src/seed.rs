//! Default workspace setup and optional demo data (Tangent's own roadmap).

use crate::store::{Mutation, Store};
use serde_json::{Map, Value, json};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    let data: Map<String, Value> = match data {
        Value::Object(o) => o,
        _ => Map::new(),
    };
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data }
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The default workflow every new team gets. (name, type, color)
pub const DEFAULT_STATES: &[(&str, &str, &str)] = &[
    ("Triage", "triage", "#FC7840"),
    ("Backlog", "backlog", "#8A8F98"),
    ("Todo", "unstarted", "#C9CBD1"),
    ("In Progress", "started", "#F0BF00"),
    ("In Review", "started", "#4CB782"),
    ("Done", "completed", "#6E79D6"),
    ("Canceled", "canceled", "#8A8F98"),
    ("Duplicate", "canceled", "#8A8F98"),
];

/// Create a team with the default workflow. Returns (team_id, state ids by name).
pub fn create_team(store: &Store, actor: &str, key: &str, name: &str, color: &str) -> anyhow::Result<(String, Vec<(String, String)>)> {
    let team_id = uid();
    let mut muts = vec![m("teams", &team_id, "create", json!({"key": key, "name": name, "color": color}))];
    let mut states = vec![];
    for (i, (sname, stype, scolor)) in DEFAULT_STATES.iter().enumerate() {
        let sid = uid();
        muts.push(m("workflow_states", &sid, "create", json!({"team_id": team_id, "name": sname, "type": stype, "color": scolor, "position": i as f64})));
        states.push((sname.to_string(), sid));
    }
    store.mutate(actor, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    Ok((team_id, states))
}

pub fn demo(store: &Store, admin: &str) -> anyhow::Result<()> {
    let people = [
        ("Maya Chen", "maya@tangent.local", "#E5484D"),
        ("Jonas Weber", "jonas@tangent.local", "#30A46C"),
        ("Priya Raman", "priya@tangent.local", "#8E4EC6"),
        ("Leo Martins", "leo@tangent.local", "#0091FF"),
    ];
    let mut users = vec![admin.to_string()];
    for (name, email, color) in people {
        users.push(store.create_user(name, Some(email), color)?);
    }

    let (eng, eng_states) = create_team(store, admin, "TNG", "Tangent Core", "#6E79D6")?;
    let (app, app_states) = create_team(store, admin, "APP", "Apple Apps", "#30A46C")?;
    // Estimates: Fibonacci points for the core team, T-shirt sizes for the apps team.
    store
        .mutate(admin, None, &[
            m("teams", &eng, "update", json!({"estimates_enabled": true, "estimate_scale": "fibonacci"})),
            m("teams", &app, "update", json!({"estimates_enabled": true, "estimate_scale": "tshirt"})),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;
    // Due dates relative to today, so the list shows late, soon and later badges.
    let today = store.now_ms().div_euclid(crate::time::DAY_MS);
    let day = |offset: i64| {
        let (y, mo, d) = crate::time::civil_from_days(today + offset);
        format!("{y:04}-{mo:02}-{d:02}")
    };

    let labels = [("Bug", "#EB5757"), ("Feature", "#BB87FC"), ("Improvement", "#4EA7FC"), ("Performance", "#F2994A"), ("Design", "#F7C8C1"), ("Docs", "#8A8F98")];
    let mut label_ids = vec![];
    let mut muts = vec![];
    for (name, color) in labels {
        let id = uid();
        muts.push(m("labels", &id, "create", json!({"name": name, "color": color})));
        label_ids.push(id);
    }
    store.mutate(admin, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;

    let state = |states: &[(String, String)], name: &str| states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap_or_default();

    // Two-week cycles for the core team: the server generates the current and upcoming ones.
    let ops = store
        .mutate(admin, None, &[m("teams", &eng, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 2}))])
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let cycle = |n: i64| {
        ops.iter()
            .find(|o| o.entity == "cycles" && o.data.as_ref().and_then(|d| d["number"].as_i64()) == Some(n))
            .map(|o| o.id.clone())
    };
    let (current, next) = (cycle(1), cycle(2));

    // Project labels are separate from issue labels.
    let (platform, client) = (uid(), uid());
    store
        .mutate(admin, None, &[
            m("project_labels", &platform, "create", json!({"name": "Platform", "color": "#6E79D6"})),
            m("project_labels", &client, "create", json!({"name": "Client", "color": "#30A46C"})),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;

    // (name, colour, status, teams, icon, project labels)
    let projects = [
        ("Sync engine v1", "#6E79D6", "started", vec![&eng], "refresh-cw", vec![&platform]),
        ("Native apps beta", "#30A46C", "started", vec![&app], "monitor-smartphone", vec![&client]),
        ("Integrations", "#F2994A", "planned", vec![&eng, &app], "puzzle", vec![&platform, &client]),
    ];
    let mut project_ids = vec![];
    let mut muts = vec![];
    for (i, (name, color, status, teams, icon, plabels)) in projects.iter().enumerate() {
        let id = uid();
        muts.push(m(
            "projects",
            &id,
            "create",
            json!({"name": name, "color": color, "status": status, "team_ids": teams, "icon": icon, "label_ids": plabels, "sort_order": (projects.len() - i) as f64}),
        ));
        project_ids.push(id);
    }
    store.mutate(admin, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    // Priority, lead, members, fuzzy dates and a lead team (Integrations is shared by both
    // teams and owned by Apple Apps).
    store
        .mutate(admin, None, &[
            m("projects", &project_ids[0], "update", json!({"priority": 2, "lead_id": users[1], "member_ids": [users[2], users[3]], "start_date": "2026-10-01", "target_date": "2027-03-01", "target_date_resolution": "quarter"})),
            m("projects", &project_ids[1], "update", json!({"priority": 3, "lead_id": users[0], "member_ids": [users[4]], "target_date": "2027-01-01", "target_date_resolution": "half"})),
            m("projects", &project_ids[2], "update", json!({"priority": 1, "lead_id": users[4], "lead_team_id": app, "start_date": "2027-01-01", "start_date_resolution": "month", "target_date": "2027-02-01", "target_date_resolution": "month"})),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;

    // Two milestones and a resource link on the sync engine project.
    let (protocol, beta) = (uid(), uid());
    store
        .mutate(admin, None, &[
            m("milestones", &protocol, "create", json!({"project_id": project_ids[0], "name": "Protocol frozen", "description": "The v1 wire format stops changing.", "target_date": "2026-12-18", "sort_order": 1.0})),
            m("milestones", &beta, "create", json!({"project_id": project_ids[0], "name": "Public beta", "target_date": "2027-02-15", "sort_order": 2.0})),
            m("project_links", &uid(), "create", json!({"project_id": project_ids[0], "label": "Sync protocol spec", "url": "https://tangent.local/docs/sync-protocol"})),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;

    // (team, state, title, priority, assignee index, labels, estimate)
    let issues: &[(&str, &str, &str, i64, usize, &[usize], i64)] = &[
        ("eng", "In Progress", "Op log compaction for workspaces over 1M ops", 2, 1, &[3], 5),
        ("eng", "In Review", "WebSocket resume after laptop sleep", 1, 0, &[0], 3),
        ("eng", "Todo", "Postgres storage backend", 3, 2, &[1], 8),
        ("eng", "Todo", "Webhooks: sign payloads with HMAC-SHA256", 2, 3, &[1], 3),
        ("eng", "Backlog", "GitHub connection: link PRs to issues by branch name", 2, 0, &[1], 5),
        ("eng", "Backlog", "Automation rules engine (when X, do Y)", 3, 1, &[1], 8),
        ("eng", "Backlog", "MCP server so agents can triage issues", 2, 0, &[1], 5),
        ("eng", "Done", "Ordered op log with server-assigned seq", 1, 0, &[1], 3),
        ("eng", "Done", "Token authentication", 2, 2, &[1], 2),
        ("eng", "Canceled", "Evaluate CRDT text for descriptions", 4, 1, &[2], 0),
        ("eng", "Triage", "Bootstrap is slow on a 50k issue workspace", 1, 0, &[0, 3], 0),
        ("eng", "Todo", "Docker image and docker-compose example", 3, 3, &[5], 2),
        ("eng", "Backlog", "Bring-your-own AI: run agents on your Claude or Codex login", 2, 0, &[1], 8),
        ("eng", "In Progress", "Cycles with automatic rollover", 2, 2, &[1], 5),
        ("app", "In Progress", "Issue list: 60 fps scrolling with 10k rows", 1, 4, &[3], 5),
        ("app", "In Progress", "Command palette with fuzzy search", 2, 0, &[1], 3),
        ("app", "Todo", "Board view with drag and drop between statuses", 2, 4, &[1], 5),
        ("app", "Todo", "iOS: swipe actions on issue rows", 3, 3, &[1, 4], 2),
        ("app", "In Review", "Keyboard shortcuts: S status, P priority, A assignee", 2, 0, &[2], 2),
        ("app", "Backlog", "Multi-window support on macOS", 4, 4, &[1], 3),
        ("app", "Backlog", "Markdown editor for issue descriptions", 3, 2, &[1], 5),
        ("app", "Done", "Local SQLite replica with outbox", 1, 0, &[1], 5),
        ("app", "Todo", "Dark and light themes that follow the system", 3, 3, &[4], 2),
        ("app", "Triage", "Sidebar collapses when the window is narrow", 3, 4, &[0, 4], 0),
        ("app", "Backlog", "iOS share extension: create an issue from anywhere", 4, 3, &[1], 3),
        ("app", "Done", "Inter as the interface typeface", 4, 2, &[4], 1),
    ];

    let mut muts = vec![];
    for (i, (team, sname, title, prio, who, labs, est)) in issues.iter().enumerate() {
        let (team_id, states) = if *team == "eng" { (&eng, &eng_states) } else { (&app, &app_states) };
        let lids: Vec<&String> = labs.iter().map(|l| &label_ids[*l]).collect();
        let mut data = json!({
            "team_id": team_id,
            "title": title,
            "state_id": state(states, sname),
            "priority": prio,
            "assignee_id": users[*who % users.len()],
            "label_ids": lids,
            "sort_order": (issues.len() - i) as f64,
            "description": format!("{title}.\n\nThis is demo data from Tangent's own roadmap. Edit or delete it freely."),
        });
        if *est > 0 {
            data["estimate"] = json!(est);
        }
        let due = match i {
            0 => Some(-2),
            2 => Some(3),
            3 => Some(20),
            15 => Some(1),
            _ => None,
        };
        if let Some(offset) = due {
            data["due_date"] = json!(day(offset));
        }
        // Project by roadmap row; the core team's active work sits in the current cycle.
        let project = match i {
            0 | 1 | 2 | 7 | 13 => Some(0),
            14..=17 | 21 | 22 => Some(1),
            3 | 4 | 6 | 12 | 24 => Some(2),
            _ => None,
        };
        if let Some(p) = project {
            data["project_id"] = json!(project_ids[p]);
        }
        match i {
            1 | 7 => data["milestone_id"] = json!(protocol),
            0 | 2 | 13 => data["milestone_id"] = json!(beta),
            _ => {}
        }
        let in_cycle = match (*team, *sname) {
            ("eng", "In Progress" | "In Review" | "Done") => current.clone(),
            ("eng", "Todo") => next.clone(),
            _ => None,
        };
        if let Some(c) = in_cycle {
            data["cycle_id"] = json!(c);
        }
        muts.push(m("issues", &uid(), "create", data));
    }
    let ops = store.mutate(admin, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;

    // A couple of comments so the activity feed is not empty.
    let first_issue = ops.iter().find(|o| o.entity == "issues").map(|o| o.id.clone()).unwrap_or_default();
    let thread = uid();
    let comments = vec![
        m("comments", &thread, "create", json!({"issue_id": first_issue, "body": "Compaction can keep the latest op per row and drop the rest past a horizon."})),
    ];
    store.mutate(&users[1], None, &comments).map_err(|e| anyhow::anyhow!(e.message))?;
    // ...and a reply in its thread.
    store
        .mutate(&users[2], None, &[m("comments", &uid(), "create", json!({"issue_id": first_issue, "parent_id": thread, "body": "Agreed. Deletes need a tombstone past the horizon too, or offline clients resurrect rows."}))])
        .map_err(|e| anyhow::anyhow!(e.message))?;

    // Teammates' activity, so the admin's inbox has something in it: an assignment, a
    // mention and a comment on an issue the admin follows.
    let issue_ids: Vec<String> = ops.iter().filter(|o| o.entity == "issues").map(|o| o.id.clone()).collect();
    if issue_ids.len() > 15 {
        // Compaction has to land before the slow-bootstrap fix.
        store
            .mutate(admin, None, &[
                m("issue_relations", &uid(), "create", json!({"issue_id": issue_ids[0], "related_issue_id": issue_ids[10], "type": "blocks"})),
                // Postgres waits on the WebSocket resume work.
                m("issue_relations", &uid(), "create", json!({"issue_id": issue_ids[1], "related_issue_id": issue_ids[2], "type": "blocks"})),
                m("issue_relations", &uid(), "create", json!({"issue_id": issue_ids[3], "related_issue_id": issue_ids[4], "type": "related"})),
                m("issue_relations", &uid(), "create", json!({"issue_id": issue_ids[9], "related_issue_id": issue_ids[0], "type": "duplicate"})),
            ])
            .map_err(|e| anyhow::anyhow!(e.message))?;
        // Customer reports linked from a support desk and chat (external links, INT-52).
        if issue_ids.len() > 23 {
            for (i, source, external_id, url, title) in [
                (1, "zendesk", "4512", "https://tangent-demo.zendesk.com/agent/tickets/4512", "Sync stops after my laptop wakes up"),
                (1, "zendesk", "4519", "https://tangent-demo.zendesk.com/agent/tickets/4519", "Changes missing until I restart the app"),
                (1, "intercom", "215", "https://app.intercom.com/a/inbox/demo/inbox/conversation/215", "Chat: edits lost overnight"),
                (10, "front", "cnv_8f2k", "https://app.frontapp.com/open/cnv_8f2k", "Large workspace takes a minute to open"),
                (10, "discord", "1188", "https://discord.com/channels/9001/9002/1188", "#help: first sync is very slow"),
                (23, "discord", "1203", "https://discord.com/channels/9001/9002/1203", "#feedback: sidebar disappears on a small window"),
            ] {
                let link = crate::store::external_links::ExternalLink {
                    issue_id: issue_ids[i].clone(),
                    source: source.into(),
                    external_id: external_id.into(),
                    url: url.into(),
                    title: Some(title.into()),
                    ..Default::default()
                };
                crate::store::external_links::upsert(store, admin, None, &link).map_err(|e| anyhow::anyhow!(e.message))?;
            }
        }
        store
            .mutate(&users[3], None, &[m("issues", &issue_ids[2], "update", json!({"assignee_id": admin}))])
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let mention = format!("[@Admin](tangent://user/{admin}) can you check the token scopes before we ship this?");
        store
            .mutate(&users[2], None, &[m("comments", &uid(), "create", json!({"issue_id": issue_ids[6], "body": mention}))])
            .map_err(|e| anyhow::anyhow!(e.message))?;
        store
            .mutate(&users[4], None, &[m("comments", &uid(), "create", json!({"issue_id": issue_ids[15], "body": "Fuzzy matching feels right now. Ranking identifiers first helps a lot."}))])
            .map_err(|e| anyhow::anyhow!(e.message))?;
    }
    demo_templates(store, admin, &eng, &eng_states, &label_ids)?;
    // Project and page templates (project_templates.rs).
    crate::store::project_templates::demo(store, admin, &eng, admin)?;
    // The apps team's three weeks of work count toward the apps beta project, so its progress
    // graph has a history to draw and predict from (project_page.rs).
    cycle_history(store, admin, &users, &app, &app_states, &project_ids[1])?;
    // Initiatives on, with three of them over the demo projects (initiatives.rs).
    crate::initiatives::demo(store, admin, &project_ids, &users, &app)?;
    // Customers on, with three customers and their requests (customers.rs).
    crate::customers::demo(store, admin, &issue_ids, &project_ids)?;
    Ok(())
}

/// Issue templates (templates.rs): a team bug report with placeholder text, presets and a
/// sub-issue, a workspace feature request, and an intake form. No team default is set, so new
/// issues in the demo start blank.
fn demo_templates(store: &Store, admin: &str, team: &str, states: &[(String, String)], labels: &[String]) -> anyhow::Result<()> {
    let todo = states.iter().find(|(n, _)| n == "Todo").map(|(_, id)| id.clone()).unwrap_or_default();
    let bug_body = "## What happened\n{{Describe what you saw, and where}}\n\n## Steps to reproduce\n1. {{First step}}\n\n## Expected\n{{What should have happened instead}}";
    let feature_body = "## Problem\n{{Who is blocked, and by what?}}\n\n## Proposal\n{{What should Tangent do about it?}}";
    let form = json!([
        {"id": "intro", "label": "Tell us what went wrong. Someone from the core team answers within a day.", "type": "instructions"},
        {"id": "summary", "label": "Summary", "type": "text", "required": true, "maps_to": "title"},
        {"id": "details", "label": "What happened?", "type": "textarea", "required": true, "maps_to": "description"},
        {"id": "severity", "label": "How bad is it?", "type": "dropdown", "options": ["Urgent", "High", "Medium", "Low"], "required": true, "maps_to": "priority"},
        {"id": "platform", "label": "Platform", "type": "dropdown", "options": ["macOS", "iOS", "Server"], "required": true},
        {"id": "area", "label": "Area", "type": "checkboxes", "options": ["Bug", "Performance"], "maps_to": "label_ids"},
        {"id": "needed", "label": "Needed by", "type": "date", "maps_to": "due_date"}
    ]);
    store
        .mutate(admin, None, &[
            m("templates", &uid(), "create", json!({
                "name": "Bug report", "description": "Something is broken", "team_id": team, "title": "Bug: ", "body": bug_body,
                "fields": {"state_id": todo, "priority": 2, "label_ids": [labels[0]], "estimate": 2},
                "children": [{"title": "Write a regression test"}], "sort_order": 1.0
            })),
            m("templates", &uid(), "create", json!({
                "name": "Feature request", "description": "An idea for any team", "body": feature_body,
                "fields": {"priority": 3, "label_ids": [labels[1]]}, "sort_order": 2.0
            })),
            m("templates", &uid(), "create", json!({
                "name": "Support intake", "description": "Form for reports from outside the team", "team_id": team, "kind": "form",
                "form": form, "sort_order": 3.0
            })),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}

/// Three weeks of one-week cycles for the apps team, played forward a day at a time on the
/// store's clock, so the history (daily progress, rollover, frozen snapshots, work added
/// after a cycle started) comes from the same code that runs live.
fn cycle_history(store: &Store, admin: &str, users: &[String], team: &str, states: &[(String, String)], project: &str) -> anyhow::Result<()> {
    use crate::time::{DAY_MS, parse_ts};
    let state = |name: &str| states.iter().find(|(n, _)| n == name).map(|(_, id)| id.clone()).unwrap_or_default();
    let run = |muts: Vec<Mutation>| store.mutate(admin, None, &muts).map(|_| ()).map_err(|e| anyhow::anyhow!(e.message));
    let running = |now: i64| -> anyhow::Result<Option<String>> {
        let boot = store.bootstrap()?;
        Ok(boot["entities"]["cycles"].as_array().into_iter().flatten().find(|c| {
            let at = |k: &str| c[k].as_str().and_then(parse_ts).unwrap_or(0);
            c["team_id"] == team && at("starts_at") <= now && now < at("ends_at")
        }).and_then(|c| c["id"].as_str().map(str::to_string)))
    };
    // (title, estimate) planned at each cycle's start; one more is added on its third day.
    let plans: [&[(&str, i64)]; 4] = [
        &[("Issue rows: render labels without layout passes", 3), ("Sidebar: remember collapsed teams", 1), ("Offline banner while the replica catches up", 2), ("Settings: team picker on iPad", 2)],
        &[("Board: keyboard focus ring on cards", 2), ("Image paste into descriptions", 5), ("Sync status in the window toolbar", 1)],
        &[("Filter chips: edit a value in place", 3), ("iOS: pull to refresh the inbox", 2), ("Mac: open an issue in a new window", 5)],
        &[("Notification settings per team", 3), ("Faster cold start on large replicas", 5)],
    ];
    let added = ["Crash when a label is deleted while selected", "Duplicate rows after a reconnect", "Wrong due date in the week view", "Typing lag in long comments"];

    let fixed = store.fixed_now();
    let now = store.now_ms();
    let first = now - 22 * DAY_MS;
    store.set_now(Some(first));
    run(vec![m("teams", team, "update", json!({"cycles_enabled": true, "cycle_duration_weeks": 1}))])?;
    let (mut cycle, mut k, mut day, mut open): (Option<String>, usize, i64, Vec<String>) = (None, 0, 0, vec![]);
    let mut t = first;
    while t < now {
        store.set_now(Some(t));
        store.tick()?;
        let current = running(t)?;
        if current != cycle && current.is_some() {
            // A new cycle: plan its work.
            cycle = current.clone();
            day = 0;
            let mut muts = vec![];
            for (i, (title, est)) in plans[k.min(plans.len() - 1)].iter().enumerate() {
                let id = uid();
                muts.push(m("issues", &id, "create", json!({"team_id": team, "title": title, "state_id": state("Todo"), "estimate": est, "cycle_id": cycle, "project_id": project, "priority": 2 + (i % 2) as i64, "assignee_id": users[(k + i) % users.len()]})));
                open.push(id);
            }
            run(muts)?;
            k += 1;
        }
        // Work through the open issues, oldest first: one starts, one finishes.
        let mut muts = vec![];
        if day == 0 && k == 1 && let Some(first) = open.first() {
            // The first planned issue needs a start event too. Otherwise the first
            // completion jumps from Todo to Done and short opening weeks lack history.
            muts.push(m("issues", first, "update", json!({"state_id": state("In Progress")})));
        } else if day == 2 {
            let id = uid();
            muts.push(m("issues", &id, "create", json!({"team_id": team, "title": added[(k - 1) % added.len()], "state_id": state("In Progress"), "estimate": 1, "cycle_id": cycle, "project_id": project, "priority": 1})));
            open.insert(0, id);
        } else if day >= 1 && day % 2 == 1 && !open.is_empty() {
            muts.push(m("issues", &open[0], "update", json!({"state_id": state("Done")})));
            open.remove(0);
            if let Some(next) = open.first() {
                muts.push(m("issues", next, "update", json!({"state_id": state("In Progress")})));
            }
        }
        if !muts.is_empty() {
            run(muts)?;
        }
        // Snapshot the day after its planning and work, as the live ticker does within the day,
        // so the app's cycle graph agrees with `Cycle.scopeHistory` (an end-of-day replay).
        store.tick()?;
        day += 1;
        t += DAY_MS;
    }
    store.set_now(fixed);
    store.tick()?;
    // Some work already planned for the next cycle, so its capacity dial has something to show.
    let now = store.now_ms();
    let boot = store.bootstrap()?;
    let next = boot["entities"]["cycles"].as_array().into_iter().flatten()
        .filter(|c| c["team_id"] == team && c["starts_at"].as_str().and_then(parse_ts).is_some_and(|s| s > now))
        .min_by_key(|c| c["starts_at"].as_str().and_then(parse_ts).unwrap_or(i64::MAX))
        .and_then(|c| c["id"].as_str().map(str::to_string));
    if let Some(next) = next {
        run(vec![
            m("issues", &uid(), "create", json!({"team_id": team, "title": "Widgets: today's issues on the home screen", "state_id": state("Todo"), "estimate": 3, "cycle_id": next, "priority": 3})),
            m("issues", &uid(), "create", json!({"team_id": team, "title": "Haptics on status change", "state_id": state("Todo"), "estimate": 2, "cycle_id": next, "priority": 4})),
        ])?;
    }
    Ok(())
}

/// Add `n` generated issues with descriptions and comments, and a page for every 50, across the
/// existing teams (for performance testing).
pub fn scale(store: &Store, admin: &str, n: usize) -> anyhow::Result<()> {
    let boot = store.bootstrap()?;
    let e = &boot["entities"];
    let ids = |name: &str| -> Vec<String> { e[name].as_array().map(|a| a.iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let users = ids("users");
    let labels = ids("labels");
    let teams = ids("teams");
    let states: Vec<(String, String)> = e["workflow_states"].as_array().cloned().unwrap_or_default().iter()
        .filter_map(|s| Some((s["team_id"].as_str()?.to_string(), s["id"].as_str()?.to_string()))).collect();
    let verbs = ["Fix", "Add", "Improve", "Refactor", "Investigate", "Polish", "Document", "Speed up", "Remove", "Test"];
    let things = ["sync engine", "issue list", "command menu", "board view", "webhooks", "GitHub link", "cycle rollover", "search index", "inbox", "label picker", "project page", "iOS widget", "Markdown editor", "triage queue", "API tokens"];
    let tails = ["on slow networks", "for large teams", "after sleep", "in dark mode", "with VoiceOver", "on first launch", "when offline", "for sub-issues"];
    let mut done = 0;
    while done < n {
        let (mut muts, mut replies) = (vec![], vec![]);
        for k in 0..500.min(n - done) {
            let i = done + k;
            let team = &teams[i % teams.len()];
            let team_states: Vec<&String> = states.iter().filter(|(t, _)| t == team).map(|(_, s)| s).collect();
            let title = format!("{} {} {}", verbs[i % verbs.len()], things[(i / 10) % things.len()], tails[(i / 150) % tails.len()]);
            let mut data = json!({
                "team_id": team, "title": title, "priority": (i % 5) as i64,
                "state_id": team_states[(i * 7) % team_states.len()],
                "assignee_id": users[i % users.len()],
            });
            if !labels.is_empty() { data["label_ids"] = json!([labels[i % labels.len()]]); }
            data["description"] = json!(filler(i, 2 + i % 9));
            let id = uid();
            for c in 0..i % 4 { replies.push(m("comments", &uid(), "create", json!({ "issue_id": id, "body": filler(i + c, 1 + (i + c) % 3) }))); }
            if i % 50 == 0 { replies.push(m("documents", &uid(), "create", json!({ "title": format!("Notes {i}"), "workspace": true, "body": filler(i, 40) }))); }
            muts.push(m("issues", &id, "create", data));
        }
        done += muts.len();
        for batch in std::iter::once(&muts[..]).chain(replies.chunks(500)) {
            store.mutate(admin, None, batch).map_err(|e| anyhow::anyhow!(e.message))?;
        }
    }
    Ok(())
}

/// Paragraphs of plausible text, so a scaled workspace weighs what a real one does.
fn filler(seed: usize, paragraphs: usize) -> String {
    let parts = [
        "Opening the list right after waking the machine shows the previous rows for a moment, then everything jumps.",
        "We should measure this with a large workspace before deciding whether a cache is worth the extra state.",
        "Steps: open the page, change the status of two issues, go back, and compare the counts in the header.",
        "The server accepts the write, but the client keeps the old value until the next full refresh.",
        "Nothing here is urgent, although three people ran into it this week and one of them lost a draft.",
        "- [ ] Reproduce on a clean profile\n- [ ] Add a regression test\n- [ ] Check the phone layout",
    ];
    (0..paragraphs).map(|p| parts[(seed + p * 5) % parts.len()]).collect::<Vec<_>>().join("\n\n")
}
