# Data export, backups and compliance

Ways to get workspace data out of Tangent on a schedule: a spreadsheet Tangent keeps up to date,
an open-source Airbyte source for warehouses, and the third-party replication, backup,
migration and compliance apps that read the GraphQL API.

For one-off exports (CSV of issues, members, teams, API keys; Markdown; print), see Settings ›
Import / Export.

## Google Sheets

Tangent keeps a spreadsheet of every issue in the workspace's public teams in an admin's Google
Drive, and rewrites it every hour when something changed.

- **Connect** (admins): Settings › Integrations › Google Sheets › Connect Google account. Google
  asks for access to the files Tangent creates (scope `drive.file`, plus the account's address).
  Tangent then creates **Tangent Issues** in that Drive. One Google account per workspace;
  connecting another replaces it and starts new spreadsheets.
- **Projects and initiatives**: switch them on to add **Tangent Projects** and **Tangent
  Initiatives**, created on the next update.
- **Updates**: every hour, but only when something in the workspace changed since the last one.
  Admins update at once with **Update now** in settings or **Update Google Sheets** in the
  command menu (⌘K).
- **What is written**: issues of public teams only, projects linked to at least one public team,
  and every initiative. Nothing that lives only in a private team. Times are UTC (ISO 8601).
  Values are written as plain text, so a cell is never run as a formula.
- Each update clears the first sheet and writes it again: edits made there are lost. Do your
  analysis in another sheet (with `IMPORTRANGE` or lookups). Renaming the file or moving it to a
  shared drive keeps the sync working; a deleted spreadsheet is created again on the next update.
- Share the spreadsheet with teammates from Google Drive. Disconnecting stops the updates; the
  spreadsheets stay in Drive.

Columns:

- **Issues**: ID, Team, Title, Description, Status, Estimate, Priority, Project ID, Project,
  Creator, Assignee, Labels, Cycle Number, Cycle Name, Cycle Start, Cycle End, Due Date, Parent
  issue, Initiatives, Project Milestone ID, Project Milestone, SLA Status, Roadmaps (always empty:
  Tangent has initiatives, not roadmaps), Created, Updated, Started, Triaged (empty: not recorded
  yet), Completed, Canceled, Archived.
- **Projects**: ID, Name, URL, Summary (empty: Tangent projects have one description),
  Description, Status, Priority, Milestones, Creator, Lead, Members, Start Date (Start), Start
  Date (End), Target Date (Start), Target Date (End) (a fuzzy date's first and last day), Created
  At, Started At (the first started issue), Updated At, Completed At, Canceled At, Archived At,
  Teams, Initiatives, Health, Latest Update, Latest Update Date, Customer Count, Customer Revenue.
- **Initiatives**: ID, Parent ID, Name, URL, Description, Details (empty), Status, Creator, Owner,
  Target Date (Start), Target Date (End), Created At, Started At, Updated At, Completed At,
  Archived At (empty), Teams (of its projects), Health, Latest Update, Latest Update Date.

### Server setup

The Google OAuth client is the server operator's:

1. In Google Cloud, create a project, enable the **Google Sheets API**, and create an OAuth
   client of type *Web application*.
2. Add the redirect URI `<your public URL>/api/integrations/google-sheets/callback`.
3. Start Tangent with `TANGENT_GOOGLE_CLIENT_ID` and `TANGENT_GOOGLE_CLIENT_SECRET`.

Without them the section says so, and the directory shows the listing as unavailable.
`TANGENT_GOOGLE_AUTH_URL`, `TANGENT_GOOGLE_TOKEN_URL` and `TANGENT_GOOGLE_SHEETS_URL` point at
other endpoints (used by tests and local mocks). Calls to Google go through the outbound guard
and never follow redirects; a failure is reported by its HTTP status only.

API (admins): `GET /api/integrations/google-sheets`, `POST …/connect` (returns the Google page
to open), `GET …/callback`, `PUT …/settings {projects?, initiatives?}`, `POST …/sync`,
`DELETE /api/integrations/google-sheets`. Audit events: `integration.google_sheets_connected`,
`…_settings_changed`, `…_refreshed`, `…_disconnected`.

## Airbyte

An open-source Airbyte source, in `integrations/airbyte/`, loads the workspace's tables into a
warehouse, lake or database on Airbyte's schedule. It is a declarative manifest
(`manifest.yaml`) over Tangent's GraphQL API, so it runs in Airbyte Open Source
without building an image.

1. **Turn it on** (owners): Settings › Integrations › Airbyte › Turn on. Tangent shows a
   read-only API key once; copy it. Turning it on again replaces the key; turning it off revokes
   it.
2. **Add the source** in Airbyte Open Source: Builder › Import a YAML, pick
   `integrations/airbyte/manifest.yaml`, then Publish to the workspace.
3. **Create a connection**: choose the published Tangent source, enter the server URL and the key,
   pick a destination, then choose the streams and the schedule.

Streams (full refresh; append works too): `organization`, `teams`, `team_keys`,
`team_memberships`, `users`, `workflow_states`, `issue_labels`, `cycles`, `projects`,
`project_milestones`, `project_updates`, `project_links`, `initiatives`, `issues`,
`issue_history` (the 50 most recent changes of each issue), `issue_relations`, `comments`,
`attachments`, `documents`, `document_content` and `audit_entries` (the audit log; the key's
owner is an admin, so it reads it).

The key reads with its owner's access: private teams the owner belongs to are included. It cannot
write. To change a stream, edit the table in `integrations/airbyte/generate.py` and run
`python3 -I integrations/airbyte/generate.py`; `server/tests/airbyte.rs` runs every stream of the
generated manifest against a test server.

API: `GET /api/integrations/airbyte` (people who manage integrations), `POST` (owners: turn on or
regenerate; the answer carries `apiKey` once), `DELETE` (owners). Audit events:
`integration.airbyte_enabled`, `integration.airbyte_disabled`.

## Replication apps

### Fivetran

Fivetran's connector authorizes with OAuth (read) and replicates issues, comments, projects,
cycles, labels, states, users, teams, documents and more into your warehouse. The first sync
reads every table; later syncs read issues and comments with `filter: {updatedAt: {gte:
<cursor>}}` and other tables newest first (`orderBy: updatedAt`) until the cursor. With
`includeArchived: true`, trashed and archived rows arrive marked, so soft deletes replicate.
Proven by `data_export::dir_088_fivetran_replicates_into_a_warehouse`.

### Fibery

Fibery syncs teams, workflow states, cycles, projects and issues into its databases, with each
issue's state, project, cycle, team and parent resolved as relations. A member authorizes it
(OAuth with PKCE). Later syncs read issues changed since the last one. Proven by
`data_export::dir_256_fibery_syncs_tracker_data_into_fibery`.

## Backups

Backup apps read every table with an admin's API key or an OAuth grant, including archived and
trashed rows (`includeArchived: true`), and keep a copy per day.

### BackupLatte

Daily backups of the whole workspace. Proven by `data_export::dir_363_backuplatte_daily_backups`.

### SimpleBackups

Scheduled backups of issues, projects and cycles to storage you choose. Proven by
`data_export::dir_366_simplebackups_issues_projects_and_cycles`.

### ProBackup

Daily backups with restore: an overwritten issue gets its backed-up title, description, priority
and labels back (`issueUpdate`), and a deleted one comes back from the trash
(`issueUnarchive`). Proven by
`data_export::dir_370_probackup_restores_overwritten_and_deleted_issues`.

### Cloudback

Automated daily backups with on-demand restore. An issue that is gone for good is filed again
from the backup with its properties, its comments under their authors' names and a link to the
backup it came from. Install it for the workspace (as its own app) so restored comments keep
their authors. Proven by `data_export::dir_371_cloudback_restores_from_a_backup_on_demand`.

## Migration

### Agiled

Imports teams, projects and issues into Agiled and matches members to Agiled users by email;
issues assigned to someone without an Agiled account come in unassigned. Proven by
`data_export::dir_229_agiled_imports_with_member_matching`.

### Shuttio

Migrates projects, tasks, comments and attachments from another tracker into Tangent. People are
matched by email (unknown ones stay unassigned and are named in the description), comments keep
their authors' names, attachments are uploaded files, and each issue links to its source task
so a second run files nothing. Install it for the workspace as its own app. Proven by
`data_export::dir_350_shuttio_migrates_from_another_tracker`.

## Compliance

### Vanta

Reads people and roles for access reviews and files a remediation task for each failing test
(label "Compliance", due date from the test's deadline, a link to the test). A second run files
nothing; a completed task reads as remediated. Proven by
`data_export::dir_362_vanta_tracks_remediation_tasks`.

### Kawach AI

Checks the workspace against policies (admin ratio, guest accounts, teams visible to everyone)
and files one task per violation, labelled "Policy" and linked to the policy. Proven by
`data_export::dir_364_kawach_policy_checks`.

### Drata

Turns controls without evidence into tasks labelled with each framework that maps to them (SOC 2,
ISO 27001, PCI DSS) and linked to the control; a completed task counts as collected evidence,
a reopened one makes it due again. Proven by
`data_export::dir_365_drata_framework_controls_as_tasks`.
