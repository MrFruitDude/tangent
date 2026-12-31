//! The server's integration tests, as one program. A program per file took 15 GB and linked the
//! whole server more than a hundred times.
//!
//!     cargo test --test all                     every file below
//!     cargo test --test all labels::            one file
//!     cargo test --test all labels::groups      the tests of a file whose names start like this
//!     cargo test --test directory               the directory suite, a program of its own
//!
//! A new file `tests/name.rs` needs its line here; `every_test_file_runs` fails without it. All
//! files share one process: no fixed ports, no fixed file names, and a test that sets an
//! environment variable starts with `alone::again` (shared/alone.rs).

mod access;
mod account;
mod agent;
mod agent_activity;
mod agent_apps;
mod agent_board;
mod agent_delegate;
mod agent_identity;
mod agent_instructions;
mod agent_live;
mod agent_local;
mod agent_review;
mod agent_skills;
mod agent_teams;
mod ai_agents;
mod ai_gateway;
mod ai_server_default;
#[path = "ai_writing.rs"] // its `mod` lines name folders beside it
mod ai_writing;
mod airbyte;
mod api_auth;
mod api_key_sign_ins;
mod ask_email_portal;
mod asks;
mod audit_types;
mod auth;
mod automations;
mod automations_access;
mod automations_authoring;
#[path = "automations_triggers.rs"] // its `mod` lines name folders beside it
mod automations_triggers;
mod clean_room_copy;
mod coding_environments;
mod comments_reactions;
mod compat;
mod compat_entities;
mod compat_files;
mod compat_limits;
mod compat_subscriptions;
mod compat_support;
mod compat_webhooks;
mod customers;
mod cycles;
mod dashboards;
mod desktop_shell;
mod diff_viewer;
mod doc_collab;
mod documents;
mod email_push;
mod exports;
mod external_links;
mod first_start;
mod git_dev_prefs;
mod github;
mod github_app;
mod github_issues;
mod github_personal;
mod gitlab_origin;
mod google_sheets;
mod home_page;
mod identity;
mod imports;
mod inbound;
mod inbox_actions;
mod initiative_tree;
mod initiatives;
mod insights;
mod integrations;
mod issue_sharing;
mod jira_sync;
mod keyboard_nav;
mod labels;
mod labels_lookup;
mod launch;
mod lean_sync;
mod lifecycle;
mod mcp;
mod mcp_connectors;
mod mcp_views;
mod ordering;
mod planning;
mod pr_detail;
mod project_page;
mod project_taxonomy;
mod project_templates;
mod project_updates;
mod project_views;
mod projects;
mod pulse;
mod pulse_fixture;
mod relations;
mod release_cli;
mod releases;
mod releases_automation;
mod reviews;
mod rules_sla;
mod salesforce;
mod saved_views;
mod security;
#[path = "slack.rs"] // its `mod` lines name folders beside it
mod slack;
#[path = "slack_asks.rs"] // its `mod` lines name folders beside it
mod slack_asks;
#[path = "slack_extras.rs"] // its `mod` lines name folders beside it
mod slack_extras;
mod structure;
mod subteams;
mod support;
mod sync;
mod team_home;
mod teams_access;
#[path = "teams_discord.rs"] // its `mod` lines name folders beside it
mod teams_discord;
mod team_limited_keys;
mod templates;
mod triage;
mod triage_ai;
mod view_delete;
mod viewfilter;
mod wave12_fixes;
mod wave17_fixes;
mod workflow;
mod workspace;

#[test]
fn every_test_file_runs() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let listed: Vec<&str> = include_str!("all.rs").lines().filter_map(|l| l.strip_prefix("mod ")?.strip_suffix(';')).collect();
    let mut missing = vec![];
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        if path.extension().is_some_and(|e| e == "rs") && name != "all" && !listed.contains(&name.as_str()) {
            missing.push(format!("mod {name};"));
        }
    }
    missing.sort();
    assert!(missing.is_empty(), "these files never run; add them to tests/all.rs:\n{}", missing.join("\n"));
}
