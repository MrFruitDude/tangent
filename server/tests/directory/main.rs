//! Directory conformance suite: one scenario test per integration-directory (DIR) row,
//! driven through the reusable client kit in `kit.rs`. `docs/integrations/directory.json`
//! names the test for each row; `manifest.rs` checks that every row marked `have` there points
//! to a test in this suite. Run: `cargo test --release --test directory`.

mod agents;
mod agents_kit;
mod agents_task;
mod alert_betterstack;
mod alert_clients;
mod alert_fixes;
mod alert_templates;
mod alert_triage;
mod alerts;
mod analytics;
mod announce;
mod asks;
mod automation;
mod bug_capture;
mod bug_kit;
mod bots;
mod bots_kit;
#[path = "../slack_kit/mod.rs"]
mod slack_kit;
#[path = "../shared/agents.rs"]
mod template_agents;
mod clients;
mod code_bots;
mod code_review;
mod data_export;
mod doop;
mod embeds;
mod estimation;
mod feedback;
mod gong;
mod intake;
mod kit;
mod knowledge;
mod knowledge_kit;
mod manifest;
mod meetings;
mod meetings_kit;
mod monitoring;
mod monitoring_kit;
mod mcp_agents;
mod mcp_connectors;
mod mcp_editors;
#[path = "../mcp_fixture/mod.rs"]
mod mcp_fixture;
mod mcp_kit;
mod mcp_oauth_clients;
mod mcp_oauth_kit;
mod personal;
mod portals;
mod preview;
mod sentry;
mod support_desks;
mod sync_apps;
mod testing;
