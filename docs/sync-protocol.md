# Tangent sync protocol (v1)

The server has the one full copy of a workspace. Clients keep the rows that lists, boards and
counts need, borrow the text and comments of what is opened (see [Lean sync](#lean-sync)), apply
their own edits instantly, and sync them through one ordered **op log** that the server owns.
That is why the UI doesn't wait on the network, and why nothing is lost when a client's files are.

## Model

- Every record has a string `id` (UUID v4, client-generated) and lives in one **entity**
  (`users`, `teams`, `workflow_states`, `labels`, `project_labels`, `cycles`, `projects`,
  `milestones`, `project_links`, `issues`, `issue_relations`, `comments`,
  `issue_subscriptions`, `thread_subscriptions`, `attachments`, `views`, `favorites`,
  `user_preferences`, `reminders`, `notifications`, `github_installations`;
  later `documents`,
  `webhooks`, `automations`).
- The server assigns each accepted change a strictly increasing integer **seq**.
- An **op** is `{seq, entity, id, kind, data, actor_id, client_id, mutation_id, created_at}`.
  An op a person's agent made also has `agent_id` (see `agent_identities`).
  `kind` is `upsert` or `delete`. For `upsert`, `data` is the **full row after the change**,
  so a client applies an op by replacing its row; it never merges.

## Endpoints

All endpoints need `Authorization: Bearer <token>` (WebSocket: `?token=`).

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/health` | Liveness, no auth |
| GET | `/api/me` | The signed-in user |
| GET | `/api/bootstrap` | `{seq, entities: {name: [rows]}}`: every row at `seq`; with `?lean=true` without the heavy parts |
| POST | `/api/details` | The heavy parts of named issues and pages (see [Lean sync](#lean-sync)) |
| POST | `/api/lookup` | Finds text in descriptions, comments, captions and pages (see [Lean sync](#lean-sync)) |
| GET | `/api/ops?since=N&limit=M` | Ops after `N` (catch-up without a socket) |
| POST | `/api/mutate` | Apply a batch of mutations; returns ops it produced |
| GET | `/api/sync?since=N` | WebSocket; server pushes `{"type":"ops","ops":[…]}` |
| POST | `/api/archive/issues` | Full archived issues for [archive readers](#archive-readers) |
| POST | `/api/files` | Upload one file (raw body); see [Files](#files) |
| GET | `/api/files/<id>` | Download a file (`Authorization` header or `?token=`) |
| GET | `/api/issues/<id>/history` | An issue's history from the op log (see Issue lifecycle) |
| GET | `/api/issues/<id>/description-versions` | `{versions: [{at, actor_id, agent_id, description, current}]}`, newest first |
| POST | `/api/insights/state-history` | `{issue_ids: [...]}` (at most 5000) → `{issues: {<id>: [{at, state_id}]}}`: each visible issue's status when created and every later change, oldest first, from the op log (Insights burn-up and time in triage, `server/src/insights.rs`) |
| GET | `/api/documents/<id>/revisions` | A page's versions, newest first (see [Pages: live co-editing](#pages-live-co-editing-history-and-authorship)) |
| GET | `/api/documents/<id>/authorship` | `{revision, spans: [{start, length, actor_id, agent_id?, actor_kind}]}`: who wrote each part of the body |

Integration endpoints, documented in `docs/integrations/`: `POST /mcp` (MCP, `mcp.md`),
`POST /api/github/webhook` (signed by GitHub, `github.md`), `POST /api/inbound/<token>` and
`/api/inbound-tokens` (`inbound.md`), and imports from other tools, `/api/imports` (admins,
`imports.md`). Their writes are ordinary ops.

Bootstrap, `/api/ops`, the WebSocket and the `/api/mutate` response carry only what the
signed-in user may see; see [Private rows](#private-rows).

With `agents=true` on `/api/sync` the server also sends `{"type": "agents"}` when the board of agents
may look different, at most every two seconds. The frame says only that. Read
[`GET /api/agent-board`](integrations/mcp.md#the-board-of-agents) for what the user may see.

## Lean sync

Text, comments and agent activity are most of a workspace's bytes and matter only for what is
open. A lean client leaves them on the server until they are needed. It asks with a query
parameter, so nothing changes for a client that doesn't.

**`GET /api/bootstrap?lean=true`** answers `"lean": true` next to `seq` and `entities`, with:

| Entity | In a lean bootstrap |
|---|---|
| `issues` | without `description`, marked `body_ref: true` (archived ones as [archive references](#archive-readers)) |
| `documents` | without `body`, marked `body_ref: true` |
| `comments` | only those on projects, initiatives and updates |
| `reactions` | only those on updates and on the comments above |
| `thread_subscriptions` | only those on the comments above |
| `media_captions` | none |
| `agent_activities` | only those of sessions without an issue |
| everything else | whole |

Fields that are null are left out. `body_ref` says that the text exists and was not sent; it is
never "empty", and a client must not write an absent text back. A server that doesn't know the
parameter answers in full, without `lean`, and the client then works as it did before lean sync.

**`POST /api/details {"issues": [ids], "documents": [ids]}`** (at most 64 together) answers
`{seq, details: [{entity, id, rows: {name: [rows]}}], missing: [{entity, id}], later: [{entity, id}]}`.
`comments: [ids]` asks for the issue or page those comments are on, for links that name only a comment.
`rows` is everything left out of that issue or page, and its own row, as of `seq`. `missing` are
gone or not the caller's to see. `later` did not fit in the reply: ask again for them. An empty
request is how a client learns whether a server can do this: an older one answers 404.

**`POST /api/lookup`** takes `{"terms": [words], "phrases": [[words]]}` or `{"contains": text}`
and answers `{issues: [hit], documents: [hit]}`, latest first. A hit has `id`, the positions of
the `terms` and `phrases` its text has, and for the latest 200 a `snippet: {source, text}`. Words
match as in the apps: a word that starts with the term or shares its stem, without case or
accents. Titles and labels are the client's part, so a query can match partly here and partly there.

All three read under the caller's own access. Ops are the same for every client and always carry
full rows.

### What a client keeps

- **The index**: the bootstrap's rows, on disk and in memory. An op for an issue updates its row
  and drops the text, unless the issue's details are kept.
- **Details**: on disk, at most 48 MB (`Workspace.detailLimit`), least recently used out first; in
  memory, only what is open and the last twelve. Ops keep the ones on disk current; an op for any
  other issue's comment is dropped, since the details will bring it.
- **Unsent edits**: in a file of their own (`<replica>.outbox`), with the composer's draft and
  recents. Eviction, a new bootstrap, a damaged or deleted cache never touch it. They belong to a
  person on a server: signed in as someone else, they wait, neither shown nor sent.

The cache file can be deleted at any time.

### Keeping details right

A reply is read at one moment and arrives at another, so:

1. While details are being fetched, the client keeps the ops that touch them. When the reply
   arrives it applies the ones with a `seq` above the reply's.
2. The reply can be ahead of the op stream. The client stores its `seq` with the details and
   skips older ops for them.
3. A bootstrap discards the details and refuses replies read before it. What is open is fetched
   along with the bootstrap and shown in one step.
4. Unsent edits are laid on top each time.

### Opening without waiting

The client fetches ahead: the rows on screen once scrolling settles, the row under the pointer or
the keyboard, unread inbox items, recents and favorites. Those go to disk only. Opening one reads
it from there before the first frame. Otherwise the page opens with what the index has, and faint
lines stand in for the text.

### Switching

- **Old client, new server**: unchanged.
- **New client, old server**: `lean` is ignored and `/api/details` is unknown, so it keeps every
  row, as before. It asks again on each connection and switches once the server can.
- **An existing full replica** stays in use, offline too, until the first lean bootstrap replaces
  it. Its outbox is copied to the durable file and committed there before it is removed.
- **A server that goes back** to an older version: the first 404 from `/api/details` makes the
  client bootstrap in full.
- **An older app on a lean file** finds its `records` table empty and bootstraps. It doesn't see
  edits left in the durable file; they send when the newer app runs again.

- **An updated server whose rows have new fields**: `GET /api/me` answers with a header
  `x-tangent-rows`, a fingerprint of every field a row can have. A column added by an update makes
  no op, so rows from before it would lack the field for good. When the fingerprint is not the one
  of the last bootstrap, the client bootstraps again. Until then an absent field means "not known",
  never "empty" (`Workspace.rowsAreCurrent`).

`lean` belongs to the bootstrap, `agents` and `archive_index` to the socket; a client can use all.

### Limits

- The index grows with the workspace: about 1 KB on disk per issue. There is no cap on it, because
  counts, boards and reports read every issue. Closed issues stay in it until they are archived.
- Offline, an issue or page that was never opened or fetched ahead shows its row, but says that it
  can't load its text. Search offline covers titles and labels only.
- `/api/lookup` reads every description, comment and page on each search. There is no index for it.
- An export of many issues fetches their text first, 64 at a time.

## Archive readers

The native client opts into `archive_index=true` on bootstrap, ops, sync and mutate.
With this option the server replaces each archived issue with a compact row marked
`archive_ref: true` under the same visibility rules. It carries the identifier,
title, prior identifiers, team, status, timestamps and reporting dimensions. Absent
fields include the description. A missing description on a reference must never be
written back as empty text. Other clients keep the original full-row protocol.

`POST /api/archive/issues` accepts one of two JSON bodies.

- `{"ids":["i1","i2"]}` reads up to 64 named issues. A missing, restored, trashed
  or inaccessible issue contributes no row.
- `{"prefixes":["run","cafe"]}` finds description candidates that match any of
  up to 64 word prefixes. `after` is the last visible ID from the previous page.
  The server uses a [SQLite FTS5](https://www.sqlite.org/fts5.html) index with
  Unicode tokenization and no second copy of the description. Triggers keep it
  current as issues enter and leave the archive. Client search combines the
  matches with titles, labels and comments and applies phrase and stem matching.

The reply is `{"issues":[...],"next":null}` or includes a string `next` for
another search page. Each page contains at most 64 accessible issues. Reading
does not advance the client's sequence. The client checks the account, team,
archive timestamp and update timestamp before showing a response. Only the
compact row persists in SQLite. Closing the last reader releases the full issue.
Restoring sends an ordinary full upsert, so a restored issue is editable offline
with its description intact after acknowledgment.

## Mutations

```json
{
  "client_id": "c-7f…",
  "mutations": [
    {"mutation_id": "m-1", "entity": "issues", "id": "uuid", "kind": "create",
     "data": {"team_id": "…", "title": "Crash on launch", "priority": 1}},
    {"mutation_id": "m-2", "entity": "issues", "id": "uuid", "kind": "update",
     "data": {"state_id": "…"}},
    {"mutation_id": "m-3", "entity": "comments", "id": "uuid", "kind": "delete"}
  ]
}
```

- `create` inserts; unknown or read-only fields are rejected. `update` changes only the
  fields sent (field-level last-writer-wins by arrival order). `delete` removes the row.
- The batch is one transaction: all mutations apply or none do. The response is
  `{"seq": N, "ops": […]}` or `{"error": {"mutation_id", "message"}}` with HTTP 422.
- The server fills derived fields: issue `number` (per-team counter), default `state_id`,
  `creator_id`, `created_at`, `updated_at`, `started_at`, `completed_at`, `canceled_at`.
- A write can produce more ops than mutations: cascades (deleting an issue deletes its
  comments, relations, subscriptions, attachments and notifications; children lose
  `parent_id`), default states for a new team, auto-subscriptions and notifications. Each is a
  normal op.
- Boolean fields (`teams.cycles_enabled`, `views.shared`) are JSON booleans.

## Client algorithm

1. First launch: `GET /api/bootstrap?lean=true`, write every row and `last_seq` into the cache.
2. Open `/api/sync?since=last_seq`. Apply each op in seq order; store `last_seq`.
3. On a local edit: write the row optimistically, append the mutation to a durable
   **outbox**, and `POST /api/mutate`. On success drop the mutation from the outbox (the
   authoritative op arrives through the socket or the response, whichever is first; applying
   it twice is harmless because ops are full rows). On a 422, roll the row back by
   re-reading it from the server op stream, and tell the user.
4. Offline: keep queueing; flush the outbox in order on reconnect, then catch up with
   `/api/ops?since=last_seq` if the socket was down.

## Entities

Fields marked *ro* are set by the server and rejected in mutations.

| Entity | Fields |
|---|---|
| users | id, name (your own row only), email *ro* (changed by confirming both addresses, `docs/auth.md`), handle (your own; unique, lower-case `a-z 0-9 . _ -`, 1-32), avatar_url? (your own; `/api/files/<id>` of an image you uploaded), color, created_at, kind *ro* (`person`, or `system` for integration actors), role *ro* (`admin` `member` `guest`; changed with `PATCH /api/users/{id}`, see `docs/auth.md`), active *ro* (bool), agent? *ro* (JSON, only for an installed agent app's user, else null: `{client_id, mentionable, assignable, teams}`. `mentionable` (scope `app:mentionable`): an @mention starts or prompts a session; `assignable` (scope `app:assignable`): issues can be delegated to it (`issues.delegate_id`), and the server refuses delegating to an agent without it. Offer each action only for agents that have it. `teams`: null for every team its install sees, else the team ids of its reach, redacted per reader: see Redacted rows. `only_for`: the id of the one person who may delegate to it, absent when everyone may; `paused`: true while it takes no work) |
| teams | id, key, name, color, icon? (a name from the apps' icon pack, Lucide, such as `rocket`; none, or one the app doesn't have: the first letter), description? (what the team is for), timezone (IANA name, default `UTC`), issue_seq *ro*, created_at *ro*, cycles_enabled (bool), cycles_off *ro* (bool: someone switched cycles off here, so apps hide the Cycles page; false on a team that never had them, whose Cycles page offers to start them), cycle_duration_weeks (1-8, default 2), cycle_start_day (0 Sunday … 6 Saturday, default 1), cycle_cooldown_weeks (0-4, default 0), upcoming_cycle_count (1-15, default 2), previous_keys *ro* (JSON array), github_pr_states (JSON object, default `{}`; see GitHub below), auto_close_parent, auto_close_children (bools, default false; see Sub-issue status sync), default_project_template_id? (the project template a team's New project starts from: a workspace one or the team's own; cleared when it is deleted), automation_management, skill_management (`members` default or `owners`: who creates, changes and deletes the team's automations and shared agent skills; only owners and admins change them; `skill_management` is the one setting for team skills, admins always may), agent_skills_owner_only *ro* (replaced by `skill_management`: on upgrade, teams that had it on got `skill_management = owners`, once; writes are refused), project_statuses_custom (bool: the team has its own project statuses), label_management, template_management, view_management (`members` default or `owners`: who creates, edits and removes the team's labels, its issue/project/page templates, and the views pinned to or shared with the team; `owner_only_config` covers the team's other settings, statuses, recurring issues and triage rules; on upgrade, teams with `owner_only_config` on got all three `owners`, once), issue_sharing (`off` default, `owners` or `members`: who may share single issues outside the team, see Shared issues). Only owners and admins change these. A team row read only because one of its issues is shared with the reader carries just id, key, name, color, icon, description, previous_keys, private, retired_at, deleted_at, issue_seq and the estimate settings, plus `shared_only: true`, idp_group? *ro* (the directory group this team's members come from while SCIM is on; set by the server, `docs/identity.md`; apps offer no Join, Leave, Add or Remove while it is set) resolved_thread_summaries (bool, default false: an AI recap is written when a thread on the team's issues is resolved, ISS-30; guests can't change it). |
| team_members | id, team_id, user_id, created_at *ro*. One row per (team, user); deleted with its team. In bootstrap between `teams` and `workflow_states`. |
| issue_shares | id, issue_id, user_id (a person who cannot see the issue's team), creator_id *ro*, created_at *ro*. One per (issue, person); covers the issue's sub-issue tree; deleted with its issue. See Shared issues. |
| workflow_states | id, team_id, name, type (`triage` `backlog` `unstarted` `started` `completed` `canceled`), color, position |
| labels | id, team_id?, name, color |
| cycles | id, team_id, number *ro* (per team), name?, starts_at, ends_at, completed_at? *ro*, created_at *ro* |
| project_labels | id, name, color?, created_at *ro*, description?, team_id? (null: the workspace's; a team's follows the team's visibility; fixed at create), is_group, exclusive (bools; a group is single-choice unless created with `exclusive: false`), parent_id? (a group in the same scope, one level). Labels for projects, separate from issue `labels`; see Project statuses, labels and dependencies. |
| project_statuses | id, team_id? (null: the workspace's set; fixed), name (unique in its set), type (`backlog` `planned` `started` `paused` `completed` `canceled`; fixed), color?, description?, position, created_at *ro*. |
| project_relations | id, project_id (blocks), related_project_id (is blocked), type (`blocks`, the default), creator_id *ro*, created_at *ro*. Never updated; delete and create. |
| projects | id, name, description (Markdown), icon? (the name of a Lucide icon such as `package`; older rows can hold an SF Symbol name, which the apps draw as its Lucide match, or a single emoji; blank clears it), label_ids (JSON array of `project_labels` ids, default `[]`), color?, status (`backlog` `planned` `started` `paused` `completed` `canceled`, default `backlog`: the type of `status_id`), status_id? (a `project_statuses` row of the project's set; written alone it sets `status`), lead_id?, team_ids (JSON array), start_date?, target_date? (`YYYY-MM-DD`), sort_order, created_at *ro*, updated_at *ro*, completed_at? *ro*, canceled_at? *ro*, archived_at? (only `null` may be written: it restores; see Projects are archived), auto_archived_at? *ro*, template_id? (set on create only: the project template it was made from; see Project templates), summary (one line, at most 255 characters), agent_ids (JSON array: agents that joined, as `agent_identities` ids or installed agents' user ids, never people), agent_instructions (Markdown, `AGENTS.md`; see Agent instructions) |
| project_templates | id, name (1-80), description?, team_id? (null: the workspace's; a team's is offered only for that team's projects), project (JSON presets: name, description, icon, color, status, priority, lead_id, member_ids, team_ids, label_ids, initiative_ids), milestones (JSON `[{name, description?}]`), issues (JSON `[{title?, description?, template_id? (an issue template it reuses), team_id?, milestone? (a milestone's name), fields? (issue presets), children? (sub-issues)}]`), sort_order, creator_id *ro*, created_at *ro*, updated_at *ro*. A project create with `template_id` takes the presets for every field it leaves out and gets the milestones, initiative links, issues and sub-issues in the same batch (`server/src/project_templates.rs`). |
| document_templates | id, name (1-80), description?, team_id?, title?, icon?, body (Markdown), sort_order, creator_id *ro*, created_at *ro*, updated_at *ro*. Page templates; clients copy one into a new, empty page. |
| milestones | id, project_id, name, description?, target_date? (`YYYY-MM-DD`), sort_order (default: last in the project), created_at *ro* |
| project_links | id, exactly one of project_id? or initiative_id? (an initiative's resources, INIT-11), label (defaults to the URL), url, sort_order (default: last in its project or initiative), created_at *ro*. The owner never changes. |
| documents | id, title, icon?, color?, body (Markdown), parent_id? (a sub-page; at most five levels), workspace (bool), team_id?, project_id?, initiative_id?, issue_id? (a top page's place: at most one; none means private), cycle_id? (a top team page attached to one of its team's cycles; cleared when the page leaves the team, CYC-23), location *ro* (`personal` `workspace` `team` `project` `initiative` `issue`, or `child` for a sub-page; derived by the database), sort_order, creator_id *ro*, created_at *ro*, updated_at *ro*, updated_by *ro*, revision *ro* (the body's revision), base_revision and restore_revision (commands, never stored: see "Pages: live co-editing"). See "Pages" below and `server/src/documents.rs` |
| document_shares | id, document_id, user_id (a person), access (`edit` default, or `view`), creator_id *ro*, created_at *ro*. One per (page, person); covers the page's sub-pages. |
| document_subscriptions | id, document_id, user_id (defaults to the caller; must see the page), created_at *ro*. One per (page, person); the creator follows automatically. |
| home_sections | id, team_id? (a team's home; none: the workspace home), name, sort_order (default: last on its home), creator_id *ro*, created_at *ro*. A section never moves to another home; deleting one keeps its resources, outside any section. Seen like the home: the team's audience, or everyone but guests (`server/src/team_home.rs`). |
| home_resources | id, team_id? (a team's home; none: the workspace home), cycle_id? (a cycle's link; team_id is set to the cycle's team), section_id? (a section of the same home), exactly one of document_id?, issue_id?, project_id?, view_id? (a shared view) or url (label defaults to the URL), pinned (bool), pin_order (pinning puts it last among the home's pins; unpinning clears it), sort_order, creator_id *ro*, created_at *ro*. Once per home. The workspace home takes what every member can open; a team home the pages of the team, its projects, its issues and the workspace, and issues, projects and views the team can open. On the workspace home an issue's or project's row follows that issue or project. Never moves home or changes what it points at. A page that leaves the place that put it on a home leaves that home, with delete ops: the page or a page above it moving elsewhere, its project dropping the team from `team_ids`, or its issue moving to another team; deleting the thing, the cycle or the team removes it. |
| home_layouts | id (`home` for the workspace's, `home-<team id>` for a team's), team_id?, widgets (JSON array of `{kind, width}`, width `half` or `full`, each kind once, at most 24), updated_by *ro*, updated_at *ro*. How everyone sees that home. Without a row it has the standard layout, so deleting it resets the page. Written by admins (the workspace's) and by team owners and admins (a team's). Clients skip kinds they don't know and keep them when they write (`server/src/home/layout.rs`). What the widgets show comes from `GET /api/home?team=<id>&time_zone=<IANA name>` (`server/src/home/page.rs`). |
| issues | id, team_id, number, title, description, state_id, priority (0 none, 1 urgent, 2 high, 3 medium, 4 low), assignee_id?, creator_id, delegate_id? (the installed agent it is delegated to), delegate_agent_id? (or one of a person's own agents, an `agent_identities` id: see below), estimate?, due_date?, parent_id?, cycle_id?, project_id?, milestone_id?, label_ids (JSON array), sort_order, priority_sort_order (shared rank inside priority-ordered views; defaults to sort_order on create), created_at, updated_at, started_at?, completed_at?, canceled_at?, archived_at? (set by `issueArchive` in the Linear-compatible API, which hides it unless `includeArchived`) |
| issue_relations | id, issue_id, related_issue_id, type (`blocks` `related` `duplicate`), creator_id *ro*, created_at *ro* |
| comments | id, issue_id, user_id, body (Markdown), parent_id? (the top-level comment a reply answers), created_at, updated_at, resolved_at? (a top-level comment's thread is resolved; anyone who sees it sends `resolved_at` alone, any value to resolve or null to reopen, and the server stamps the time; a new reply reopens it), resolved_by? *ro*, resolving_comment_id? (the reply shown as the answer; a reply in this thread), anchor_quote?, anchor_offset? (an inline comment: the description text it was left on and where it started, in UTF-16 units; set only on a new top-level issue comment, the quote must be in the description, and never changes). See `server/src/comments.rs` thread_summary? *ro* (ISS-30: `{status: pending\|ready\|failed, text?, model?, at?, error?}` on a resolved thread's first comment when its team writes summaries; cleared when the thread reopens; written by the server, `server/src/thread_summaries.rs`). |
| agent_identities | id, owner_id (the person it works for), name, about?, color, avatar? (how the agent designed its avatar: `{eyes, mouth, background, tilt, look, eye_spacing}`, choices in [integrations/mcp.md](integrations/mcp.md#who-wrote-it); null for a stand-in; an unknown choice is drawn plainly), model?, harness?, machine?, parent_id? (the agent that started it, same owner), introduced (false: it chose no name, so it is a numbered agent such as "Ada's agent #7", or the stand-in for agents nobody can tell apart, which has no avatar), created_at, updated_at; all *ro*. The profile an agent makes with the MCP tool `introduce_yourself` ([integrations/mcp.md](integrations/mcp.md#who-wrote-it)). Not sent to guests. `issues`, `comments`, `documents`, `project_updates`, `initiative_updates` and `notifications` carry `agent_id?` *ro* when that person's agent wrote them: `user_id`, `creator_id` and `actor_id` stay the person, who decides what is allowed. `documents` also has updated_by_agent_id? *ro*; `comments` has resolved_by_agent_id? *ro* and edited_by? *ro* (`{agent_id}`: the text was last changed by another hand than its author's, by that agent, or by the person when it is null). A client that doesn't have the profile shows "An agent", never the person. See `server/src/agent_identity.rs`. |
| agent_teams | id, agent_id (an `agent_identities` row), team_id, role? (what it does there, in its own words), created_at (when it joined); all *ro*. One row per (agent, team), written by the MCP tools `create_team`, `join_team` and `leave_team` ([integrations/mcp.md](integrations/mcp.md#agents-in-teams)). It gives no access and never changes `team_members`. Seen by those who see the team, except guests. Goes with its team, and when the agent's person no longer sees the team. See `server/src/agent_teams.rs`. |
| custom_emoji | id, name (2-32 of a-z 0-9 _ + -, unique, stored without colons; used as `:name:`), file_id (a PNG, JPEG or GIF of at most 512 KB uploaded to `/api/files`, judged by its bytes), url *ro*, creator_id *ro*, created_at *ro*. Only admins add or rename; admins or the creator remove. A `:name:` reaction must name one. |
| issue_subscriptions | id, issue_id, user_id (defaults to the caller), created_at *ro*. One row per (issue, user). |
| thread_subscriptions | id, comment_id (a top-level comment), user_id (defaults to, and must be, the caller), created_at *ro*. Private. One row per (thread, user). |
| attachments | id, issue_id, kind (`file` `link` `pull_request`), title?, subtitle?, url?, file_id?, metadata (JSON object), icon_url?, source?, external_id?, creator_id *ro*, created_at *ro* |
| media_captions | id (one row per video and issue; rows from before wave 31's fix use the video's file id), issue_id, file_id (the video), vtt_file_id (the WebVTT sidecar, `/api/files/<id>`), language, cues (JSON `[{start, end, text}]`, seconds), text (the cues' words, what search reads), created_by, created_at, updated_at; all *ro*. Captions for a video embedded in the issue's description or comments, made on the uploader's Mac with on-device speech recognition and sent with `PUT /api/files/{video}/captions {issue_id, language, vtt}` (non-guests who see the issue; sending again replaces that issue's captions and deletes the old sidecar; `DELETE …/captions[?issue_id=]` removes that issue's, or every issue's the caller may change, sidecars too). The same video in another issue gets its own row. Follows its issue. Search reads `text` like comments (EDIT-26, `server/src/captions.rs`). |
| views | id, name, description?, icon?, color?, team_id? (null: a workspace view), owner_id (set to the creator; reassignable on a shared view, `saved_views.rs`), shared (bool, default false), filters (JSON), display (JSON), created_at *ro*, updated_at *ro*, kind (`issues` default, `projects` or `initiatives`; fixed at create), project_id? (an issue view that is a tab of this project), pinned (bool; a project-list view on its team’s Projects page or the workspace Projects page, or a team's issue view shown next to the team's issue tabs), sort_order? (order among one page's tabs) |
| favorites | id, user_id (defaults to, and must be, the caller), kind (`issue` `project` `view` `cycle` `team` `label` `customer` `page` `folder` `document` `initiative` `dashboard` `release` `pull_request`), target_id, sort_order (default: last of the user's), folder_id (one of the owner's folders), name (folders only), created_at *ro*. Private. One row per (user, kind, target). A document, initiative, dashboard, release or pull request must be one the caller sees. |
| user_preferences | id, user_id (defaults to, and must be, the caller), key (1-64 characters, such as `sub_issue_list`), value (the client's JSON), created_at *ro*, updated_at *ro*. Private. One row per (user, key); owner and key cannot change. |
| user_settings | id, user_id (defaults to, and must be, the caller), default_home? (`inbox` `mine` `projects` `views` `team:<id>` `project:<id>` `view:<id>`, a place the owner can open), name_display (`full_name` `handle`), week_start? (0 Sunday … 6 Saturday; null: the device's calendar), emoji_convert (bool, default true), submit_key (`enter` `cmd_enter`), font_size (`smaller` `small` `default` `large` `larger`), pointer_cursor, underline_links (bools), theme (`system`, `custom`, or a preset: `light` `paper` `frost` `dark` `midnight` `graphite`), light_theme, dark_theme (the presets `system` follows), custom_theme? (`tangent-theme:1:<light\|dark>:<base hex>:<accent hex>:<contrast 0-100>`), spell_check (default true), assign_on_create, assign_on_start (bools), merge_method (`squash` default, `merge`, `rebase`, `ask`; bounded per repository by GitHub, `pr_detail.rs`), git_attachment_format (`title_repo` default, `title`: whether pull request attachments name their repository, GIT-21), start_on_branch_copy, start_on_open_in_tool (bools, default true: copying the branch name, or opening the issue in a coding tool or copying it as a prompt, moves an issue that hasn't started to its team's first started status; the apps skip it once when ⌥ is held, GIT-30, REV-30), pr_open_in (`tangent` default, `github`, `graphite`: where a pull request opens, REV-31), coding_tools (JSON list of at most 20 `{id, name, url}` custom tool links; the url is `https`, `http` or an app scheme with `{{prompt}}` `{{issue.identifier}}` `{{issue.title}}` `{{issue.url}}` `{{issue.branchName}}` `{{project.name}}` `{{workDir}}`, REV-28), coding_builtin (JSON list of the built-in coding tools I switched on: `cursor`, `claude_code`, `codex`, ISS-39), coding_prompt? (my standing prompt template, at most 4,000 characters, with `{{issue.context}}` `{{issue.identifier}}` `{{issue.title}}` `{{issue.url}}` `{{issue.description}}` `{{issue.branchName}}` `{{project.name}}`; null is the default, the issue context alone; a template without `{{issue.context}}` gets it first), coding_terminal (`default` `ghostty` `warp` `iterm`: where Claude Code and Codex open on the Mac), code_light_theme, code_dark_theme (`tangent` default, `quartz`, `ember`, `colorblind`: the diff syntax theme per appearance, REV-25), code_font_size (`small` `default` `large` `larger`), code_line_spacing (`compact` `default` `relaxed`), code_theme_background, code_diagonal_lines (bools, default false: the theme's own background, and diagonal lines on added and removed lines, REV-26), diff_layout (`unified` default, `split`, REV-17), diff_structural (bool, default true: structural highlighting, REV-19), created_at *ro*, updated_at *ro*. Private. One row per person (`server/src/account.rs`). |
| reminders | id, user_id *ro* (the caller), exactly one of issue_id? or project_id?, remind_at (timestamp), created_at *ro*, updated_at *ro*. Private. One per (user, target); the target cannot change. Reschedule by updating `remind_at`, cancel by deleting. When `remind_at` passes, the server tick sends its owner a `reminder` notification (no actor, `data.remind_at`) and deletes the row. |
| automations | id, name (1-64), description? (up to 255), team_id? (null: the workspace's; changing it moves the automation, checked like a create in the new place plus the right to manage where it was: its runs follow, and people who no longer see it get delete ops; a schedule that already started isn't refused for its past start), icon?, enabled (bool), draft (bool, default true: never runs), trigger (JSON: `{type: schedule, schedule}`, `{type: event, entity, event, conditions}`, `{type: triage, conditions}`, `{type: webhook}`, `{type: pull_request, events, repos, labels, filters: {labels?, authors?, base_branches?}}` (events include team reviewers, checks passed or failed, new and resolved comments; filters check the pull request after the change) or `{type: slack, event: message_posted|reaction_added, workspace_id, channels, channel_names (ro), reactions?}`; event entities also include `customers` (created, updated), `documents` (content_changed) and `teams` (created, member_joined, member_left, issue_moved_in), which take no conditions; at most 8 conditions), instructions, access (JSON `{write, teams}`), deleted_at? (any value moves it to Recently deleted and cancels its runs; null restores; the server purges after 30 days), keep_owner (write-only bool, admins: see below), owner_id *ro* (it runs as its owner; whoever changes instructions, trigger or access becomes the owner unless an admin sends `keep_owner: true`), owner_transferred_from? *ro*, owner_transferred_at? *ro*, next_run_at? *ro*, last_run_at? *ro*, run_count *ro*, paused_reason? *ro* (`spend_limit`), paused_until? *ro*, created_at *ro*, updated_at *ro*, updated_by *ro*. Needs the workspace switch (`/api/automations/settings`) and the team's `automation_management` or the `manage_automations` permission; limits 100 per team, 500 workspace-level, 100 drafts per person. Authoring over HTTP (`server/src/automations/authoring.rs`): `POST /api/automations/draft` (from a prompt), `GET /api/automations/templates`, `POST /api/automations/from-template`, `POST /api/automations/<id>/save-as-template`, `PATCH`/`DELETE /api/automation-templates/<id>` (the `manage_automation_templates` permission), `POST /api/automations/<id>/duplicate`, `GET /api/automations/<id>/versions` (published versions; never synced). See `server/src/automations/`. |
| automation_runs | id, automation_id, team_id?, trigger_kind (`schedule` `event` `triage` `webhook` `pull_request` `slack` `manual`), trigger (JSON: what started it), target_kind?, target_id?, dry_run (bool), status (`queued` `running` `succeeded` `failed` `cancelled` `blocked` `needs_approval`), actions (JSON: one step per tool call; a connector call carries `connector`, `connector_tool`, `args` and, when it waits for approval, `approval: {id, status}` with status `pending` `approved` `denied` `expired`), summary (JSON `{changed, posted}`), outcome?, error?, session_id?, started_by?, run_as? (whom it acted as: the owner, or for a dry run whoever started it), created_at, started_at?, finished_at?, redacted? (only on redacted rows, see Private rows). All *ro*: written by the server only. See [automations.md](automations.md). Webhooks (`POST /api/automations/<id>/webhook`, bearer secret or a Standard Webhooks signature, 202; a `Webhook-Id` seen in the last 30 days returns the same run; `DELETE /api/automations/<id>/webhook/secret` revokes the secret until `/webhook/rotate` makes a new one), run now on one target or on a selection (`targets`, up to 50 issues, one run each), run now and dry runs (`POST /api/automations/<id>/run`, `/dry-run`), cancel and follow-up chats (`/api/automation-runs/<id>/cancel`, `/chat`) are HTTP calls. A run whose MCP connector calls wait for approval ends its turn as `needs_approval` (no `finished_at`); `POST /api/automation-runs/<id>/approvals/<approval> {decision: approve|deny}` (only the person in `run_as`) decides one, and once none is pending the approved calls run and the run continues to `succeeded` or `failed`; a decision made while the turn is still running is kept and run when it ends. Cancel works on `needs_approval` runs too: their calls become `expired` and their steps `cancelled`. `automations.capabilities.slack` names the Slack workspace of the Slack connector (Slack tools; a Slack trigger sets it); per Slack workspace admins switch on "Enable the agent in Slack" and "Allow automations" with `GET`/`PUT /api/automations/slack` (`GET /api/automations/slack/channels?workspace_id=` lists the channels for the picker). Triage rule actions also take `delegate_id` (an agent; see `server/src/automations/handoff.rs`). `automations.capabilities.connectors` lists `{id, tools (null: all), auto_approve, approved_tools}`; see [integrations/mcp-connectors.md](integrations/mcp-connectors.md). Connectors and accounts themselves are server rows read through `/api/agent/connectors`, not sync entities. |
| agent_sessions | id, app_user_id, issue_id, team_id, comment_id? (the session's thread), source_comment_id?, creator_id?, source (`mention` `delegation` `api`), status (`pending` `active` `awaitingInput` `complete` `error` `stale` `stopping`), summary?, plan? (`{entries: [{content, status}], updatedAt}`), external_links (`[{label, url}]`), created_at, updated_at, started_at?, ended_at?, dismissed_at?, dismissed_by?, unresponsive_at?. All *ro*: people act through `/api/agent-sessions/{id}/prompt`, `/select`, `/stop`, `/dismiss`; agents through the GraphQL API. **Timing**: a session waiting on its agent (`pending` after it started or after a prompt, or `stopping`) with no activity from the agent for 10 seconds gets `unresponsive_at` (a soft state: show "unresponsive"; `status` is unchanged); any activity clears it. A delegation starts a session whoever makes it: a person, or another app acting as itself
(an integration handing a follow-up to a coding agent; the session's `creator_id` is then the
issue's assignee); mentions and replies written by apps start nothing. A `pending`, `active` or `stopping` session nothing happened in for 30 minutes goes `stale` with `ended_at` null; the agent's next activity revives it (`active` for a thought or action) and a person's prompt still reaches it. `stale` with `ended_at` set means the agent can no longer work on the issue (uninstalled, or the team left its reach): it stays ended. The server checks every two seconds and on its minute tick. |
| agent_activities | id, session_id, team_id, user_id, type (`thought` `action` `elicitation` `response` `error` `prompt`), body?, action?, parameter?, result?, reason_code?, ephemeral (bool), signal? (`stop` `auth` `select` `continue`), signal_metadata?, source_comment_id?, comment_id?, created_at, updated_at. All *ro*. |
| notifications | id, user_id *ro*, actor_id? *ro*, kind *ro*, issue_id? *ro*, comment_id? *ro*, data *ro* (JSON), created_at *ro*, read_at?, snoozed_until? (a timestamp, stored in UTC), deleted_at?. When `snoozed_until` passes, the server tick clears it and `read_at`, and sets `data.woke_at`: the notification is back in the inbox, unread. Each person keeps at most 2,000 open (not deleted) notifications; a new one drops the oldest beyond that, each as a delete op for them. |
| recurring_issues | id, team_id (fixed), title, description, priority, assignee_id?, state_id?, label_ids (JSON array), estimate?, project_id?, starts_on (`YYYY-MM-DD`), every (1-365, default 1), unit (`day` `week` `month` `year`, default `week`), due_in_days? (0-365), paused (bool), source_issue_id? (set on create only: the issue turned into the series), next_on *ro*, last_issue_id *ro*, spawned_count *ro*, creator_id *ro*, created_at *ro*, updated_at *ro*. Follows its team's visibility. |
| github_installations | id, installation_id *ro* (GitHub's), account_login *ro*, account_type? *ro* (`Organization` or `User`), repository_selection *ro* (`all` or `selected`), repositories *ro* (JSON array of `{id, full_name, private}`), suspended_at? *ro*, created_at *ro*, updated_at *ro*, host? *ro* (`github.com`, a `*.ghe.com` domain or an Enterprise Server host; null on rows from before: github.com). Every field is read-only and clients cannot create or delete rows: only the GitHub connector writes them. |

### Rules the server enforces

- **Delegates** (`server/src/agent_apps/`, `server/src/agent_delegate.rs`). A person stays the assignee
  while an agent works on the issue: an installed agent (`delegate_id`, a user id) or one of a
  person's own (`delegate_agent_id`, an `agent_identities` id).
  - An issue has one of them at most. Setting either clears the other. Both in one write are refused.
  - `delegate_id` starts a session. `delegate_agent_id` starts, sends and prompts nothing: no session,
    notification, webhook or automation.
  - Only the person an agent works for (or their agents) can delegate to it, in teams that person
    sees. Anyone who may edit the issue can clear it.
  - The server clears `delegate_agent_id` when the agent's person leaves the workspace, becomes a
    guest or can't see the issue's team any more. The history keeps who it was.
- **Project statuses, labels and dependencies** (`server/src/project_taxonomy.rs`).
  - *Statuses*: the workspace starts with Backlog, Planned, In Progress, Paused, Completed and
    Canceled. A project uses its lead team's set when `teams.project_statuses_custom` is on,
    else the workspace's (inheriting from a parent team waits on sub-teams). Switching it on
    copies the workspace's set into the team and moves the team's projects to the copies;
    switching it off deletes the team's set and moves them to the workspace status of the same
    name and type (else the first of the type). Changing a project's lead team moves it into the
    new set the same way. Writing `status` alone picks the first status of that type in the set
    (keeping the current one if it has that type); a `status_id` from another set is refused, and
    `status` and `status_id` must agree. Deleting a status moves its projects to the first other
    status of its type; the last status of a type in a set cannot be deleted. Only admins change
    the workspace's set; a team's follows the team's configuration rights (`owner_only_config`).
  - *Project labels*: names are unique per scope (ignoring case) and per kind (group or label).
    A group is never applied to a project, groups do not nest, a label and its group share a
    scope, and a single-choice group allows one label per project (making a group single-choice,
    or moving a label into one, is refused while a project would carry two). A team label can be
    added only to a project that includes the team; when the team leaves the project its labels
    come off, replaced by a remaining team's ungrouped label of the same name. A label carried by
    projects cannot become a group. Labels never move between the workspace and a team.
    Deleting a group leaves its labels ungrouped.
  - *Dependencies*: no self links, one link per pair (either direction), no loops (following
    `blocks` from the blocked project never returns to the blocker), both projects must exist
    and not be in Recently deleted. Deleting a project for good deletes its dependencies. A
    dependency is seen by people who see both projects' lead teams. It is violated when the
    blocker's `target_date` is after the blocked project's `start_date` (else `target_date`).
  - *Filters*: project views accept `dependency` conditions (`any`, `blocking`, `blockedBy`,
    `violated`) and the groupings `label` and `labelGroup` (with display `groupLabelGroupId`;
    `labelGroupColumns` lists label groups shown as list columns). Issue filters accept
    `projectLabel` (the labels of the issue's project; same-named ungrouped labels match as one).

- **Reviews** (`server/src/reviews.rs`). Entities `review_settings` and `pull_requests`, both
  private to `user_id` (below).
  - *Settings* (one per person; `user_id` is the writer): `enabled` (personal reviews; turned on by
    connecting GitHub, refused without it), `tab_order` (`["awaiting","authored"]` in either
    order), `team_requests` (GitHub team requests in the list and the badge), `auto_ready`
    (mark my drafts ready once review is requested or approved), `notify_comments` (`all`,
    `no_bots`, `none`), `notify_requests`, `notify_team_requests`, `notify_checks`,
    `notify_queue`.
  - *Pull requests* are written by the server only, one row per person with personal reviews
    on and a linked GitHub account, for pull requests they wrote, were asked to review
    (themselves or through one of their GitHub teams) or joined, found with their own GitHub
    sign-in in any repository, or in repositories open to code access (private ones only for people
    whose GitHub account can read them). *ro*:
    `pr_key`, `host`, `repo`, `number`, `title`, `preview`, `url`, `state` (`open`, `closed`,
    `merged`), `draft`, `private`, `author_login`, `author_id`, `author_avatar`, `author_bot`,
    `reviewers` (`[{login, user_id, state}]`, state `requested`, `approved`,
    `changes_requested`, `commented` or `dismissed`), `team_requests` (`[{slug, name, mine}]`),
    `checks` (`{state, failing, total}`), `labels` (`[{name, color}]`), `additions`,
    `deletions`, `changed_files`, `issue_ids` (linked issues I see), `authored`, `requested`,
    `team_requested`, `participant`, `my_review`, `queued`, `merge_state`
    (`clean`, `conflicts`, `behind`, `blocked`, `unstable` or null), `review_decision` (`approved`,
    `changes_requested`, `review_required` or null), `branch`, `base`, `created_at`,
    `updated_at`, `merged_at`, `closed_at`, `last_comment_at`. Writable: the snooze only,
    `snooze_mode` (`time` with `snoozed_until`, `comment`, `rerequest`, or null to wake) and
    `snoozed_until`; the server sets `snoozed_at` and wakes them (the tick for `time`, someone
    else commenting or reviewing for `comment`, a new request for me for `rerequest`).
    Creating or deleting one is refused.
  - *Notifications*: kinds `pr_review_requested`, `pr_team_review_requested`, `pr_comment`,
    `pr_review`, `pr_checks` and `pr_queue`, with `data` `{pull_request, pr_key, repo, number,
    title, url, host, actor, …}` and no issue; the notification group `reviews`.
  - *Addresses*: `GET /<owner>/<repo>/pull/<n>` redirects to `tangent://review/<owner>/<repo>/<n>`.
    `GET /api/reviews/setup`, `POST /api/reviews/refresh`, `GET`/`POST
    /api/reviews/{id}/reviewers` (suggestions, people inside working hours first; asking them
    on GitHub as the person, see [integrations/github.md](integrations/github.md#reviews-reviewsrs)).
  - *Private repositories*: a person's rows for a private repository last only while GitHub's
    answer that they can read it is current (an hour when allowed, ten minutes when denied,
    and dropped at once by `member`, `membership`, `organization`, `team` and `repository`
    webhooks). When it expires or GitHub says no, the server deletes their rows (delete ops);
    they come back after the next check says yes.

- **Releases** (`server/src/releases.rs`). Entities `release_pipelines`, `release_stages`,
  `releases`, `issue_releases` and `release_notes`, all workspace-wide (guests don't see them).
  - *Pipelines*: `name`, `type` (`continuous` or `scheduled`, fixed once made), `is_production`
    (default true), `auto_changelog`, `team_ids`, `deleted_at`, `branch` and `repository`
    (`owner/name`; the code-host branch the pipeline follows, below); *ro* `slug_id` (unique,
    from the name), `creator_id`. Deleting is an update setting `deleted_at` (any value; the
    server stamps now); `null` restores. Nothing in a deleted pipeline changes, and the tick
    removes it with its stages, releases, links and notes 30 days later; a delete mutation works
    only on a pipeline already deleted. An admin-set limit (`PUT /api/releases/settings
    {"pipeline_limit": n|null}`) caps active pipelines; creating or restoring past it is refused.
  - *Who manages pipelines* (RLS-04): a pipeline linked to teams (`team_ids`) is
    created, edited, deleted and restored, and its stages changed, by workspace admins and by
    people who own *every* linked team; a write that would leave the pipeline linked to a team
    the writer doesn't own is refused. A pipeline with no teams is for admins, or whoever the
    workspace permission `manage_release_pipelines` (`PUT /api/workspace/permissions`, default
    `admin`) lets. Guests never. Linked teams don't limit which issues join its releases.
    Releases, issue links and release notes stay open to every non-guest.
  - *Carry open issues forward* (RLS-05): `carry_over` (scheduled pipelines only; default true
    for new scheduled pipelines, false for ones made before it existed). When a release of such
    a pipeline reaches a completed stage, its issues that are neither completed nor canceled
    leave it for the next release (the earliest open release in an unfrozen stage, by target
    date) or, when there is none, a new release in the first unfrozen started stage named after
    the shipped one with its last number raised (`4.2` → `4.3`). Status automations run first.
  - *Status automations* (RLS-10): entity `release_status_rules` (`team_id`, `state_id` of that
    team, `pipeline_ids` (empty: any pipeline), `enabled`; *ro* `creator_id`), team
    configuration (members, never guests; owners and admins when the team keeps settings with
    owners). When a release completes, each of its issues that is not completed or canceled
    moves to its team's rule's status (a rule naming the pipeline wins over an any-pipeline
    one), written by the "Tangent" system user, unless its pull requests hold it back: an issue
    with no linked pull request moves; one with linked closing or contributing pull requests
    moves only when a closing one has merged and none is still open; issues linked only by
    contributing pull requests stay. Issues joining a release that already shipped (sync,
    code-host events, RLS-11) get the same treatment.
  - *Pull-request membership* (RLS-11): when a `pull_request` attachment starts linking an issue
    (`metadata.link` closes, contributes or an identifier mention), the issue joins every
    release (of a live pipeline, not canceled) the pull request is in: releases whose
    `commit_sha` is its `merge_sha` or `head_sha`, and releases another issue joined
    automatically through the same pull request.
  - *Path filters* (RLS-16): `path_filters`, a list of globs (`*` within a path segment, `**`
    across segments, `?`, a trailing `/`, `!` excludes; at most 50). A commit counts when one of
    its files matches an include (or there are only excludes) and no exclude. Code-host pushes
    count only matching commits for pipelines with filters (a push matching nothing skips the
    pipeline; commits whose files the payload doesn't list still count); the CI endpoint
    counts only commits sent with a matching file list.
  - *Access keys and CI* (RLS-15, RLS-17, `server/src/release_ci.rs`): `GET/POST
    /api/releases/pipelines/{id}/keys`, `DELETE …/keys/{key}` for people who may edit the
    pipeline; keys (`tangent_rel_…`) are stored hashed, shown once, audited
    (`release_pipeline.key_created`/`key_revoked`). `GET /api/releases/ci/pipeline`, `POST
    /api/releases/ci/sync {commit_sha, name?, version?, commits: [{sha, message, files?}]}`,
    `POST /api/releases/ci/complete {version?, commit_sha?}` and `POST /api/releases/ci/update
    {stage, version?}` take only a pipeline access key (`Authorization: Bearer`): personal
    tokens, API keys and OAuth tokens get 403, unknown or revoked keys 401, a deleted
    pipeline's key 403. The open-source CLI `tangent-release` (`server/src/bin/`) and the
    GitHub Action in `tools/ci/` call them.
  - *Recently deleted*: a deleted pipeline's releases leave issues. Issue-facing reads on the
    server (view filters for rules, SLAs and followed-view alerts, the compatible API's custom
    views and `Release` lists, MCP `get_issue`/`list_releases`) leave them out until it is
    restored. The `issue_releases` rows still sync; clients hide releases whose pipeline has
    `deleted_at` set.
  - *Stages*: every pipeline starts with Planned, In progress, Released and Canceled (types
    `planned`, `started`, `completed`, `canceled`). Only scheduled pipelines add stages, and
    only of type `started`; only started stages are edited, frozen or removed; one started
    stage stays unfrozen; a stage holding releases is not removed.
  - *Releases*: `name`, `version` (unique in the pipeline), `commit_sha`, `description`,
    `stage_id` (of the same pipeline; default the first completed stage for continuous
    pipelines, the first started one for scheduled), `start_date`, `target_date`
    (`YYYY-MM-DD`); *ro* `status` (the stage's type), `started_at`, `completed_at`,
    `canceled_at`, set and cleared as the stage changes. A release never changes pipeline.
  - *Issues in releases* (`issue_releases`): `issue_id`, `release_id`, *ro* `source`
    (`manual`, or `sync` for automatic adds); one row per pair, never updated; each row follows
    its issue's team (seen by those who see the issue). Automatic adds skip releases in frozen
    stages unless the version names them, and reuse a release already carrying the commit SHA.
  - *`POST /api/releases/sync {pipeline, version?, commit_sha?, issues}`*: a member (never a
    guest) with a native token, a full API key or a scoped key with the `write` level (read-only
    keys get 403). The pipeline and every issue pass the usual write checks as the caller
    (`access::check_write`); issues the caller can't see or change, and for a team-limited key
    issues outside its teams, are skipped. The answer `{release_id, issues}` counts only the
    release's issues the caller can see.
  - *Code-host events* (`github.rs` → `releases::on_pull_request_merged`/`on_code_event`): a
    merged pull request whose merge commit (`merge_commit_sha`, kept as the PR attachment's
    `metadata.merge_sha`) is a release's `commit_sha` adds the issues it closes or contributes
    to. A push to, or a production deployment of, the `branch` a live pipeline follows (and its
    `repository`, when set) syncs that pipeline with the head SHA: the release built from that
    commit (continuous: made, completed, named after the short SHA) or the current scheduled
    release records it, and takes the issues the pushed commits close or contribute to plus
    those of pull requests merged as one of them. Releases already carrying the SHA take them too.
  - *Release notes*: `pipeline_id`, `title`, `content` (markdown), `release_ids` (releases of
    the same pipeline, at least one); *ro* `generated`, `issues`. With `auto_changelog` on a
    production pipeline, a release reaching a completed stage gets a generated note, refreshed
    as issues join until someone edits it.
  - *AI-written notes* (RLS-13, `server/src/ai_writing/release_notes.rs`): pipelines also carry
    `notes_template` (Markdown the notes follow, at most 4,000 characters; null: the default
    sections) and `ai_notes` (default false). `POST /api/releases/notes/generate` with
    `{release_id}`, `{release_ids}` or `{pipeline_id, from_release_id, to_release_id}` (a range in
    completion order, ends included; non-guests) has the agent write the note → `{note}`. With
    `ai_notes` on, a release reaching a completed stage is queued and written by the server as
    the person who completed it. Notes gain *ro* `ai` (`{model, at, by, template}`) while the
    agent's text stands; a person's edit clears it, and the agent then leaves that note alone
    (a request adds a new one). The model only sees issues of public teams.
  - *Release notes per reader* (RLS-14): a generated note's `content` is the release's
    description only. Its issues are kept by reference in `issues`
    (`[{"id": issue id, "team_id": its team}]`, in the order they joined) and never spelled out
    as text. Every read surface (bootstrap, the op log and WebSocket, `/api/mutate` answers,
    webhooks, GraphQL, MCP) gives each reader only the entries of teams they see, so a private
    team's issues are silently left out for people outside it.
    Clients draw each listed issue (identifier, title, status) from their own replica. When an
    issue moves team, its entries follow. A person's edit stops a note refreshing; its `issues`
    stay as they were. Notes from before this rule were rewritten once at upgrade.

- **Issue lifecycle** (`server/src/lifecycle.rs`, `server/src/recurring.rs`).
  - *Moving teams*: an issue update that changes `team_id` gives the issue the next number of
    the new team (or its old number there, when it moves back), stores the old identifier in
    the server's `issue_aliases` table (lookups, search, MCP and `tangent://issue/<KEY-n>`
    links resolve it) and in `issues.previous_identifiers` *ro* (JSON array). Unless the
    mutation sets them, the status maps to the new team's status of the same type (same name
    first), team labels map to the new team's label of the same name or are dropped, the project
    is dropped unless it includes the new team, and the cycle is dropped. People who could see
    the issue only in its old team get a per-person delete op.
  - *Trash*: `issues.trashed_at` set to any timestamp moves the issue to the trash at the
    server's time (the first stamp stays); `null` restores it. A create cannot start trashed.
    The tick removes trashed issues 30 days later. Clients keep trashed issues out of every list;
    server search leaves them out.
  - *Auto-close*: `teams.auto_close_months` (0 or null: off; 1, 3, 6, 9 or 12 30-day months) closes open
    issues with no change and no comment for that long into `teams.auto_close_state_id` (a
    completed or canceled status of the team; default the first canceled one). Issues in the
    running cycle, in an unfinished project or due in the future are left alone. The write is
    by the system user `Tangent` (`system-tangent`), so history shows it and subscribers get a
    `status` notification.
  - *Auto-archive* is always on (`Team.autoArchivePeriod` is required):
    `teams.auto_archive_months` is 1, 3, 6, 9 or 12 (default 6 for new teams; 0 is refused). A
    one-time upgrade (`applied_upgrades` row `auto_archive_always_on`) moved teams that had it off
    to 6, as ops. It sets `archived_at` on completed and canceled issues idle that long, once
    every sub-issue is closed, the parent goes too (or is archived), the cycle has completed and
    the project is closed. The creator gets an `auto_archived` notification (`data.months`).
  - While an issue is archived, client updates accept only a standalone
    `{"archived_at":null}` to restore it or a standalone `trashed_at` change.
    Send field edits in a separate mutation after restoring the issue. Restoring
    an archived issue from the trash leaves it archived.
  - *Projects are archived* the same way: the tick sets `projects.archived_at` and
    `auto_archived_at` (the same time) on completed and canceled projects closed, and untouched,
    for the lead team's `auto_archive_months` (6 without a lead team), counted from
    `completed_at`/`canceled_at`, as the system user `Tangent`, and gives the lead a
    `project_auto_archived` notification (`project_id`, `data.months`). There is no manual
    archive: writing `archived_at` as a timestamp is refused;
    writing `null` restores the project and clears `auto_archived_at`, and a status change back
    to an open status restores it too. A restore is an update, so a still-closed project waits a
    full period again. Deleting stays separate (`deleted_at`, Recently deleted, purged after 30
    days); deleted projects are never archived. Clients leave archived projects out of project
    lists, views and pickers, keep them reachable by link and in search with a banner, and list
    them on the team Archive page (Projects tab, with Restore). MCP `list_projects` leaves them
    out.
  - *Recurring issues*: the tick files one issue per series when `next_on` (the team's local
    date) has come, as the series' creator, with `recurring_id` *ro* on the issue, a due date
    `due_in_days` after the date, and the team's cycle that covers that due date; then
    `next_on` moves past today.
  - *History*: changes the creator makes within 3 minutes of creating an issue count as part of
    creating it; team moves are listed (`team_id`).

- **Teams.** `key` is 1-7 letters or digits, stored upper-case, and unique across every
  team's current *and former* keys. Creating a team with no workflow states in the same
  batch gives it the default workflow: Triage, Backlog, Todo, In Progress, In Review, Done,
  Canceled, and Duplicate (a `canceled` state). Changing a key appends the old key to
  `previous_keys`, so old identifiers such as `OLD-12` keep resolving (clients should accept
  them too; the GraphQL API does). A team can take back one of its own old keys.
- **Triage** (`server/src/triage.rs`). `teams.triage_enabled` (bool) says whether the team
  has its one `triage` state. Setting it to `true` adds a "Triage" state first in the
  workflow; `false` moves the issues still in triage to the team's default state (their ops
  are in the same batch) and deletes the triage state. Creating a team with
  `triage_enabled: false` leaves Triage out of the default workflow. No other write adds a
  `triage` state to an existing team. A new issue that names no `state_id` starts in triage
  when the team has it and the writer is a system user, sends `source` `inbound`, `email` or
  `github`, or is not a member of the team; otherwise in the default state. With
  `teams.triage_require_priority`, an issue cannot move from triage to any state but a
  `canceled` one while its `priority` is 0. `issues.snoozed_until` (timestamp, future, only
  while in triage) hides it from the triage queue for everyone; the server sets `snoozed_by`.
  Any other change to the issue, a new comment or attachment on it, leaving triage, or the
  tick reaching `snoozed_until` clears both. `{"merge_into": <issue id>}` on an issue update
  (sent on its own; never stored) creates the `duplicate` relation to that issue (which moves
  the copy to its Duplicate state) and moves the copy's attachments to it; an attachment of
  the same outside record (`source`, `external_id`) already there is deleted instead.
- **Rules and SLAs** (`server/src/rules.rs`). `rules` rows (`team_id`, `kind` `triage` or
  `sla`, `name`, `position`, `enabled`, `filters` in the view-filter format, `actions`) run in
  `position` order. Triage rules run when an issue arrives in the team's triage (created
  there, moved into it, or moved into the team by another rule): every match applies, the
  first rule to set a field wins, `label_ids` adds labels; actions are `team_id`, `state_id`,
  `assignee_id`, `label_ids`, `project_id`, `priority`. A team move runs the new team's rules;
  an issue never revisits a team in one chain (at most 8 teams). Rule writes are made by the
  "Tangent" system user (`client_id` `triage-rule`), one write per matching rule in order, within
  the access of the rule's author (`rules.author_id` *ro*: whoever last saved its actions or
  filters). Saving refuses a team, project or label the author can't see with the same message
  as one that doesn't exist, and an assignee who isn't an active member able to see the team the
  issue ends up in. At run time an action the author can no longer perform is skipped, and a
  rule whose changes are refused is skipped as a whole without undoing the others; each skip is
  an issue history entry `{kind: "rule_skipped", field, to: {rule_id, rule_name, reason}}`
  (`GET /api/issues/<id>/history`). Then, still in triage and unassigned,
  triage responsibility: `teams.triage_duty_mode` `assign` (round robin after
  `teams.triage_rotation_last`, server-set) or `alert` (`triage_duty` notifications). Who is on
  duty: people whose `triage_shifts` row (`team_id`, `user_id`, `starts_at`, `ends_at`)
  covers now, else `teams.triage_owner_ids`; suspended people, non-members and people whose
  own `users.away_until` is later than now are skipped (`away_until` is an RFC 3339 timestamp
  with an offset, stored as `YYYY-MM-DDTHH:MM:SS.mmmZ`; anything else is refused). SLA rules (`teams.sla_enabled`)
  run on every create and update of an open issue; the first match's `actions.sla`
  (`{"value": n, "unit": "hours"|"days"|"business_days"|"weeks"}` or `"remove"`) sets or clears
  the server-owned `issues.sla_started_at`, `sla_breaches_at`, `sla_medium_risk_at` (half the
  window), `sla_high_risk_at` (three quarters) and `sla_rule_id`. Business days count only
  `teams.sla_work_week` (`mon_fri`, `sun_thu`) in the team's time zone. The clock starts when
  the issue leaves triage, or at creation with `teams.sla_start_at_creation`. Turning SLAs on
  with no SLA rules adds Urgent 24 hours and High 1 week. Moving an issue into a team with SLAs
  off, turning a team's SLAs off, and creating, editing or deleting an SLA rule clear or work out
  again the rule-set SLAs of the open issues concerned (ops for each). A client writes `sla_breaches_at`
  to set a deadline by hand (`sla_rule_id` `manual`, due date cleared) or `null` to remove it
  (`none`); a due date removes it too, and rules leave `manual` and `none` alone.
- **Agent instructions.** `projects` and `initiatives` have `agent_instructions`: what every agent
  that joins, or takes an issue there, is told. Whoever may edit the row may edit the text. At most
  16,000 characters, and a key or password is refused. The last 50 versions are kept:
  `GET /api/projects/{id}/instructions` and `GET /api/initiatives/{id}/instructions` give
  `{"versions": [{id, body, user_id, agent_id, created_at}], "max_chars"}`, newest first. An agent
  gets the initiatives' texts first, outermost first, then the project's, as far as it may see them
  (`server/src/agent_instructions.rs`). Both also have `summary` and `agent_ids`, and initiatives
  have `member_ids` (people). Initiatives are on until an admin turns them off.
- **Cycles.** With `cycles_enabled`, the server keeps the current cycle (or, during a
  cooldown, the next one) plus `upcoming_cycle_count` future cycles generated. It does this
  when the team's cycle settings change and on a periodic tick (every minute). The first
  cycle starts at 00:00 UTC on the most recent `cycle_start_day`; each lasts
  `cycle_duration_weeks`, followed by `cycle_cooldown_weeks` without a cycle. After
  downtime, cycles that would already be over are skipped, not created. Settings changes
  apply to cycles generated afterwards. When a cycle ends, its issues whose state type is
  not `backlog`, `triage`, `completed` or `canceled` move to the team's next cycle and the
  cycle gets `completed_at`. An issue's `cycle_id` must be a not-completed cycle of its team.
  Cycles can also be created by hand (`team_id`, `starts_at`, `ends_at`). Deleting a cycle
  clears `cycle_id` on its issues.
- **Projects.** `status` must be one of the six values; moving to `completed` or `canceled`
  stamps `completed_at` / `canceled_at`, moving away clears them. Dates are `YYYY-MM-DD` and
  `target_date` is not before `start_date`. `team_ids` must name existing teams. Putting an
  issue into a project adds the issue's team to `team_ids`. Deleting a project clears
  `project_id` on its issues.
- **Relations.** `blocks`: `issue_id` blocks `related_issue_id`. `duplicate`: `issue_id` is a
  duplicate of `related_issue_id`. `related` has no direction. Both issues must exist and
  differ, and the same relation cannot exist twice (for `related`, in either direction; `A
  blocks B` and `B blocks A` are two different relations). `creator_id` is the caller.
  Relations cannot be updated: delete one and create another. Deleting either issue deletes
  the relation. Both issues must be ones the caller can see, and a relation between issues of
  two teams reaches only people who see both teams.
- **Automatic relations** (`server/src/relations.rs`). A description or comment that newly
  mentions another issue (`TNG-12`, a former key, `tangent://issue/<id or identifier>`, or a
  URL ending in `/issue/TNG-12`; not inside code) records a `related` relation from the
  issue, unless the two are already linked any way or the writer cannot see the other issue.
  Only references the edit adds count. When an issue reaches a `completed` or `canceled`
  state (marking it a duplicate included), each `blocks` relation it starts becomes `related`
  (same id, an upsert op), or is deleted when the pair is already related.
- **Sub-issue status sync.** Team settings `auto_close_parent` and `auto_close_children`
  (bools, default off; the parent's team decides). The first closes a parent once all its
  sub-issues are closed: its team's first `completed` state if any child was completed,
  else its first non-Duplicate `canceled` state. The second moves a closing parent's open
  sub-issues to the first state of the same type in their team. Both cascade, in the same
  batch, with the triggering mutation's id on every op.
- **Inherited properties.** A new sub-issue that leaves them out takes its parent's
  `priority` and `project_id`, its `cycle_id` when that cycle is in the same team and not
  completed, and `assignee_id` when the parent is assigned to the caller. Labels are not
  copied. Sending a field (even `null`) keeps it.
- **Milestones.** A milestone belongs to one project and cannot move to another.
  `target_date` is `YYYY-MM-DD`. An issue's `milestone_id` must be a milestone of the issue's
  project, so set `project_id` first or in the same mutation. When an issue's `project_id`
  changes or is cleared and its milestone does not belong to the new project, the server
  clears `milestone_id` in the same write (the issue's op shows both). Deleting a milestone
  clears `milestone_id` on its issues; deleting a project deletes its milestones and links.
- **Project links.** `url` must be an absolute URL (`scheme:…`, no spaces). A blank or
  missing `label` becomes the URL. Links cannot move between projects.
- **Labels.** Project `label_ids` must name existing project labels (duplicates are
  dropped). Deleting a project label removes its id from every project's `label_ids`, and
  deleting an issue label removes its id from every issue's `label_ids`; each changed row is
  an op.
- **Favorites.** Private to their owner. `target_id` must be an existing row of the kind's
  entity (`label` accepts issue and project labels; `view` only views the caller can see).
  For `page` it names a built-in screen, such as `inbox`, `mine` or `views`: clients define
  the names, the server only checks 1-64 characters. Only `sort_order` can change. Deleting
  the target deletes its favorites. A favorite of a view that later stops being shared stays
  with its owner; clients should hide favorites whose target they do not have.
- **Sub-issues.** `parent_id` must be an existing issue and must not create a loop (an issue
  cannot be its own ancestor). Deleting a parent keeps its children; their `parent_id`
  becomes null.
- **Views.** Only the owner may delete a view or change `shared`. Anyone may edit a shared
  view.
- **System users.** Users with `kind = "system"` are actors for integrations: `GitHub`
  (`system-github`) and `Inbound` (`system-inbound`). The server creates them on first use.
  They have no email and cannot sign in. The server rejects them as `assignee_id` and as an
  `issue_subscriptions.user_id`, never notifies them, and leaves them out of member lists
  (the `users`, MCP `list_users`). Clients should show them as
  authors of changes but not offer them as assignees or count them as members.
- **GitHub.** `teams.github_pr_states` maps pull request stages (`draft`, `open`,
  `review_requested`, `ready_to_merge`, `merged`) to a workflow state id of the same team, or
  `null` for "do nothing". Other keys, other teams' states and non-string values are
  rejected; sending `null` for the whole field resets it to `{}`. A missing `merged` key means
  "the team's first completed state, for issues linked with a closing keyword". Pull request
  attachments written by the connector have `kind: "pull_request"` and the metadata described
  in `docs/integrations/github.md`.

## Private rows

Most rows are visible to everyone in the workspace. These are private to one user:

| Row | Visible to |
|---|---|
| `notifications` | `user_id`, its recipient |
| `favorites` | `user_id`, its owner |
| `user_preferences` | `user_id`, its owner (the inbox's display options are the `inbox` key) |
| `reminders` | `user_id`, its owner |
| `user_settings` | `user_id`, its owner |
| `thread_subscriptions` | `user_id`, the follower |
| `views` with `shared = false` | `owner_id` |
| `view_subscriptions` | `user_id`, the follower |
| `view_preferences` with `user_id` | `user_id`, its owner (without one: the workspace default, everyone but guests) |
| `automation_runs` with `dry_run = true` | `started_by`, who started the dry run (it acts as them) |
| `pull_requests` | `user_id`, whose review list it is (`server/src/reviews.rs`) |
| `review_settings` | `user_id`, its owner |

The server stores each op with an **audience** (the one user who may see it, or nobody
special), computed from the row. The audience never appears on the wire. Every read path
filters by the signed-in user: bootstrap (`WHERE user_id = me` for notifications,
favorites and thread subscriptions, `shared OR owner_id = me` for views), `/api/ops`, the WebSocket's catch-up and live
fan-out, and the ops returned by `/api/mutate` (a comment can create notifications for
other people; the response leaves them out). Consequences for clients:

- `seq` can jump: ops you may not see still consume numbers.
- When a shared view becomes private, everyone receives a `delete` op for it first, then
  the owner receives the private upsert. When it is shared again, everyone receives an upsert.
- Clients cannot create notifications. A user can update (`read_at`, `snoozed_until`,
  `deleted_at`) and delete only their own; other people's notifications behave as if they
  did not exist. "Mark all read" and "delete all read" are a batch of per-row mutations.

### Redacted rows

Some rows reach more people than may read all of them. Every read path (bootstrap, `/api/ops`,
the WebSocket, `/api/mutate`'s ops, the HTTP endpoints that return them) sends those people a
redacted copy:

- **`issues`** for guests: `delegate_agent_id` is null. Guests don't learn which agents work here.
- **`automation_runs`** (not dry runs): in full to the person in `run_as` and to workspace
  admins. Everyone else who sees the automation gets `status`, the timestamps, `trigger_kind`,
  `trigger` with only `kind` and `label`, `dry_run`, `started_by`, `run_as` and
  `redacted: true`; `actions` is `[]`, `summary` `{}`, and `target_id`, `outcome`, `error` and
  `session_id` are null. A row's redaction can change when someone becomes or stops being an
  admin; clients replace a row with whatever the latest op carries.
- **`github_installations`**: admins get every repository in `repositories`; members get the
  public ones only (private repository names stay with admins; `GET /api/github/app` also lists
  the private ones the workspace opened to code access).
- **`users`** (an agent app's user): `agent.teams` lists only the teams the reader sees, so a
  private team in an agent's reach is never named to people outside it (an empty list: the
  agent works in none of the reader's teams). `null` (every team) is sent as it is. To ask
  "can this agent work in team T", check that T is in the list (or the list is null).

## Shared issues

A team's owners pick who may share its issues (`teams.issue_sharing`). An `issue_shares` row
gives one person outside the team (outside a private team, or a guest outside any team) the
issue and every sub-issue below it; a sub-issue can be shared on its own. Only someone who sees
the team and whom the setting allows creates or removes a share; the person it was shared with
may remove their own. A new share sends its person an `issue_shared` alert.

The issue's scope is then `Scope::Users { base: <team>, users: <people> }`, so the tree, its
comments, attachments, reactions and subscriptions reach those people through every read path,
and so do the team's statuses and labels and a trimmed team row (`shared_only: true`). Their
copy of each issue has `project_id`, `cycle_id` and `milestone_id` set to null and carries
`shared_only: true`; customer requests and the project itself never reach them. They may change
title, description, status, priority, assignee, estimate, due date, labels and order, and
comment; anything else, new issues in the team, deleting, and sharing again are refused. They
also cannot put issues of their own teams under a shared issue (`parent_id`, on create or
update) or relate their issues to it: people an issue is shared with view it and
comment. Someone who cannot see an issue at all is told a `parent_id` naming it does not
exist. Its history (`GET /api/issues/{id}/history`, GraphQL `Issue.history`) reaches them with
every version trimmed the same way, so no project, cycle or milestone ids, and without the
team's triage-rule notes. Adding or removing a share (or moving an issue under or out of a
shared one) sends that person per-person upserts or deletes, like any change of access; an
Ask on the issue follows it to people who are not guests.

## Sub-teams

A team may nest under a parent (`teams.parent_team_id`, `server/src/subteams.rs`): at most five
teams in one chain, never a loop. Only the team's owners and admins change the parent (it is an
owner field), and only someone who manages the new parent nests a team there (or creates a
sub-team under it). A team with sub-teams is not retired or deleted until they move out.

- Members: a sub-team's members are members of its parent. The server adds people up the chain
  when they join a sub-team (and when their team is nested), and removes them from the sub-teams
  when they leave a parent. These writes arrive as ordinary `team_members` ops.
- Cycles: a sub-team takes its parent's `cycles_enabled`, `cycle_duration_weeks`,
  `cycle_start_day`, `cycle_cooldown_weeks`, `upcoming_cycle_count`, `cycle_first_start` and
  `timezone`; the server copies them on nesting and whenever the parent changes them, and refuses
  other values on the sub-team.
- `inherit_estimates` (bool): the sub-team takes the parent's estimate settings the same way.
- `inherit_workflow` (bool): the sub-team's statuses mirror the parent's one to one;
  `workflow_states.inherited_from` *ro* names the parent status a mirror follows. The parent's
  status writes reach the mirrors (a deleted status's issues move to the next status of its
  category); writes to the sub-team's statuses are refused. Turning it on (or nesting with it on)
  maps each own status onto a parent status: the first mapped to a parent status becomes its
  mirror, the others move their issues there and are deleted.
- Labels and issue templates of every team above are usable in a sub-team (applied, preset,
  default template). A team label may not share its name with a label above or below it.
- `nest_plan` (JSON, a command never stored) goes with a `parent_team_id` or `inherit_workflow`
  change: `{"statuses": {own status id: parent status id}, "labels": {label id: {"merge": true} |
  {"rename": "name"}}}`. Missing entries take the defaults: same name and category, else same
  name, else the first status of the category; labels merge into the parent's label of the same
  name (groups are renamed "Name (KEY)").
- Un-nesting (clearing or changing the parent) keeps copies of what the team's issues use: used
  mirrors become own statuses (with one per category, the default and Duplicate kept), labels
  from teams above that its issues carry are copied into the team and the issues carry the
  copies; template defaults pointing above are cleared. Turning `inherit_workflow` off detaches
  the statuses the same way.
- `subteam_access` (`restricted` default, or `private`): a sub-team of a private parent is always
  private. Restricted: members of the parent receive the team's row (in full) and may join it,
  not its issues until they do. Private: hidden from them; people are added by its owners. The
  server sends the team row (or its delete) to people who start or stop finding it.

## Pages: set visibility

A page (`documents`) and the rows hanging off it (`document_shares`,
`document_subscriptions`, comments with `document_id`, reactions on those comments, alerts
with `document_id`) are seen by a **set of people** rather than by a team or one user:

- the people of its top page's place: a team's audience, a project's teams' audience, an
  issue's team, everyone but guests for `workspace`, an initiative's audience (its private
  lead team's members, else everyone but guests), nobody for a private page;
- plus the creators of the page and of its ancestors;
- plus everyone the page or an ancestor is shared with.

The server stores this on each op as its scope (`access::Scope::Users { base, users }`,
encoded `users:{"base": <place scope>, "users": [...]}`), so every read path that already
filters by scope (bootstrap, `/api/ops`, the WebSocket, `/api/mutate` answers, GraphQL, MCP,
webhooks) filters pages too. The set is checked even for people who see every team: an admin
does not see someone's private page. The scope never appears on the wire.

When a write changes who sees a page (moving it to another place or under another page,
detaching it, sharing it, removing a share), or its host's audience changes (the issue moves to
another team, the project's `team_ids` change, the host is deleted), the page, its sub-pages and their rows are recorded
again in the new scope, so new viewers receive upserts, and everyone who lost the page receives
per-person `delete` ops (children first), stops following it and loses its alerts about it. Consequences for clients:

- A page can disappear from your replica at any time (a `delete` op), as can its comments.
- A sub-page has no place of its own (`location: child`); ask its top page where it lives.
- Edit rights are not in the row: creators and `edit` shares always edit; the place's
  people edit by default; `view` shares only read and comment. The server refuses the rest.

## Recovering deleted team pages

Deleting a team page or one of its subpages sends the usual deletes. The server
retains a recovery copy of that subtree for 30 days. This copy stays out of the
replica. The server checks current access to the original team on both calls.

- `GET /api/teams/{team}/deleted-documents` returns `{"pages":[...]}`, newest first.
  Each entry contains a one-use recovery ticket in `id`, the root `title`,
  `deleted_at` and `page_count` including the root. A team the caller cannot see
  returns an empty list.
- `POST /api/teams/{team}/deleted-documents/{ticket}/restore` takes no body and
  returns the restored root's `id`. The page tree reappears via ordinary upserts.
  Missing, expired and inaccessible tickets return 404. A conflict returns 409
  and rolls back the entire restore, including ticket consumption.

Restored pages retain their IDs and current text. They are created by the restoring
user with fresh revision histories, without reviving old shares, subscriptions or
comments. A missing parent or one moved outside the team puts the recovered subtree
at the original team's root. Deleting a page in another location creates no team
recovery entry.

## Pages: live co-editing, history and authorship

`server/src/doc_collab.rs` (DOC-07, 08, 09). Field-level last-writer-wins would drop a
co-editor's typing, so page bodies merge instead:

- A body write may carry `base_revision`: the `documents.revision` its text was built on. The
  server three-way merges the incoming text into the current body (character level, Unicode
  scalars; the same algorithm as TangentKit's `TextMerge`), stores the result as the next
  `revision` and sends the full row like any op. Changes to different places both apply; where
  both sides changed the same characters the current text stays and the incoming side's typing
  follows it; an identical change applies once.
- The base is this client's own latest write after `base_revision` (by `client_id`) when it has
  one, else the body at `base_revision`: a client that sends again before its first write was
  answered builds on its own text, not on a revision it has not seen. A `base_revision` above
  the current revision is refused; a body without `base_revision` replaces (API callers).
- Clients save as the user types (TangentKit `DocumentBodySync`): they send the editor's text
  with the revision they last took in, and while a body write of theirs is in flight they take
  in nothing (their pending edit lies on top of the row). Any other row that arrives is merged
  into the editor's unsent text, so co-editors see each other's changes live.
- Every body change is a server-only `document_revisions` row (body, writer, `actor_kind`
  `person`, `agent` for an installed app's actor, or `automation` for the server and other
  system users, client, submitted text, `restored_from`). `GET /api/documents/<id>/revisions`
  lists versions newest first, one per burst of one writer's typing (10 minutes), with
  `{revision, first_revision, at, actor_id, actor_kind, body, restored_from, current}`; only
  people who see the page get them (404 otherwise).
- `{"restore_revision": n}` (alone) rolls the body back to revision n: a new revision that names
  the one it restored.
- `GET /api/documents/<id>/authorship` attributes each character of the current body to the
  revision that inserted it (a restore brings back the attribution it restored), as runs in
  UTF-16 offsets.
- Apps and agents read, create and edit pages over the GraphQL API: `document(id)`,
  `documents`, `documentCreate(input: {title, content, icon, color, teamId | projectId | issueId,
  parentDocumentId, sortOrder, personalUserId})` (one place at most; a sub-page takes its
  parent's place; no place makes it private to the caller) and
  `documentUpdate(id, input: {title, content, icon, color})`.
- Heading links: `tangent://document/<id>#<anchor>`, the anchor being the heading's words in
  lower case joined by hyphens (`Release & rollback` → `release-rollback`; repeats get `-2`, `-3`).

## The agent as a writer (`server/src/ai_writing/`)

Every call below runs the workspace's own AI connection as the person asking (usage features
`update_draft`, `doc_edit`, `release_notes`), and follows the agent switches: 403 when the agent
is off, or for guests when guests are kept away.

- **Project update drafts** (PROJ-59): `POST /api/projects/{id}/update-draft {instruction?, draft?}`
  → `{body, health, model, since, project, sources: {changes, issues, messages, channels, problems}}`.
  The agent reads what changed since the previous update (progress summary, project activity,
  issues added, started, completed or canceled that the caller sees) and the messages in the
  project's linked Slack channels since then, and suggests a health. Nothing is saved; send
  `draft` with an `instruction` to revise it. The app posts the result as an ordinary update.
- **Agent page edits** (DOC-10): `POST /api/documents/{id}/agent-edit {instruction, selection?,
  base_revision?}` (`selection` is `{start, length}` in UTF-16 or `{text}`) writes the revised
  page or passage as the caller, merged like any edit from `base_revision`; its revision is
  recorded with `actor_kind: "agent"` and actor `tangent-agent`. → `{edit}`. `GET
  /api/documents/{id}/agent-edits` → `{edits}`: pending edits, each with `ranges` (UTF-16, of
  the current body) for the margin, `added`, `removed`, `instruction`, `requested_by`.
  `POST /api/documents/{id}/agent-edits/{edit}/accept` keeps it; `…/reject` takes it out with a
  three-way merge (later writing stays). Anyone who may edit the page decides.
- **Page import** (DOC-16): `POST /api/documents/import {source?, filename, data | file_id,
  destination?}`. `source` is `notion`, `confluence`, `google_docs` or `auto`; `data` is the
  export in base64 (a `.zip`, or one `.md`/`.html` file; at most 40 MB) or `file_id` an upload of
  the caller's. `destination`: `personal` (default), `workspace`, `{kind: "team"|"project"|"page",
  id}`. → `{source, pages: [{id, title, parent_id}], files, not_transferred, moved_up, skipped}`
  (each item `{page, what}`). Pages keep the export's tree up to five levels (deeper pages move
  up to level five and are listed in `moved_up`); files in the export become Tangent files;
  links between imported pages point at the new pages.

## Notifications and subscriptions

The server subscribes users to an issue automatically: its creator, each new assignee, and
anyone mentioned in its description or in a top-level comment (a mention in a reply
follows only that thread; see [Reply threads](#reply-threads)). Users can also subscribe
(`issue_subscriptions` create) and unsubscribe (delete) by hand.

The server creates a notification for a user when:

| `kind` | When | `comment_id` | `data` |
|---|---|---|---|
| `assigned` | the issue is assigned to them | | `{}` |
| `mention` | they are newly mentioned in the description or a comment | the comment, if any | `{}`; for a reply `{"thread_id"}` |
| `comment` | a comment is added to an issue they follow, or a reply to a thread they follow (unless it mentions them) | the comment | `{}`; for a reply `{"thread_id"}` |
| `status` | an issue they follow changes state | | `{"from_state_id", "to_state_id"}` |
| `priority` | an issue they follow changes priority | | `{"from", "to"}` |
| `reminder` | a reminder they set on the issue (or project) comes due; no `actor_id` | | `{"remind_at"}` |
| `project_document` | a page is created in, or moved into, a project they follow (its lead and members follow it); sets `project_id` and `document_id` | | `{"title"}` |

Nobody is ever notified about their own change, and a user assigned by a change does not
also get that change's `status` or `priority` notification. `actor_id` is who made the
change. Server housekeeping (cycle rollover) notifies nobody.

## Reply threads

A comment with `parent_id` is a reply. Its parent must be a top-level comment (no
`parent_id`) on the same issue, so threads are one level deep. `parent_id` cannot change
after creation. Deleting a top-level comment deletes its replies and its thread
subscriptions.

Following a thread is a private `thread_subscriptions` row whose `comment_id` is the
top-level comment. The server keeps them:

- The author of a top-level comment follows its thread, and so does everyone who replies.
- A mention in a **top-level comment** or the description subscribes the mentioned user to
  the whole issue (`issue_subscriptions`), as above.
- A mention in a **reply** makes the mentioned user follow only that thread, unless they
  already follow the issue.
- Users can follow (`thread_subscriptions` create, for themselves only) and unfollow
  (delete their own row). Creating one for a reply follows the reply's thread.

A new reply notifies everyone who follows the issue or the thread, once per user, never the
reply's author. Users newly mentioned in it get `mention` instead of `comment`. Reply
notifications use the same kinds (`comment`, `mention`) with `comment_id` set to the reply,
and add `data.thread_id`, the top-level comment, so a client can open the thread.
Notifications about top-level comments keep `data` as `{}`.

## Mentions

A mention is a Markdown link whose text starts with `@` and whose target is
`tangent://user/<user id>`:

```markdown
Can you take a look, [@Maya Chen](tangent://user/2f1c…)?
```

The server finds mentions in issue descriptions and comment bodies (ignoring code spans and
fenced code blocks) and uses them for subscriptions and notifications. Ids that are not
users are ignored. Clients render the link as a mention chip with the user's current name.

## Files

`POST /api/files` stores one file. Send the bytes as the body, with
`Content-Type: <mime type>` and `X-Filename: <name>` (percent-encode non-ASCII, for example
`r%C3%A9sum%C3%A9.pdf`). The size cap is 25 MB by default (`TANGENT_MAX_UPLOAD_MB`); bigger
bodies get HTTP 413. The response (201) is:

```json
{"id": "…", "url": "/api/files/…", "sha256": "…", "size": 1234,
 "content_type": "image/png", "filename": "shot.png", "created_at": "…"}
```

A `multipart/form-data` body works too (a browser `FormData`, a mobile SDK): the part named
`file`, or else the first part with a filename, is stored with that part's own filename and
type; a form without a file part is 400. Besides a native token, `POST /api/files` takes a
credential for the GraphQL API (a personal API key sent bare, or an OAuth token as `Bearer`) that may
create issues (`write` or `issues:create`), since bug-capture tools upload the evidence for the
issue they file; a read-only key gets 403.

Files are stored content-addressed under a directory next to the database (`tangent.db` →
`tangent-files/<sha[0..2]>/<sha256>`; override with `TANGENT_FILES_DIR`), so identical
uploads take space once. With a database key, each file is encrypted at rest under a keyed name
instead ([security.md](security.md#encryption-at-rest)). `GET /api/files/<id>` needs a token like every endpoint
(`Authorization: Bearer` or `?token=`). Images, video, audio, PDF and plain text are served
`inline`; everything else as an `attachment` download, with `nosniff` and a sandboxing CSP.

**Embedding in Markdown.** Descriptions and comments refer to an upload by its
server-relative URL. Clients resolve it against the server URL and fetch it with their token.

```markdown
![Screenshot](/api/files/7d3e…)          <- images (and video/audio) render inline
[report.pdf](/api/files/91ab…)           <- any other file is a link
```

To list a file on the issue itself as well, create an `attachments` row with
`kind: "file"` and `file_id`; the server fills `url` and, if missing, `title` from the
upload. `link` and `pull_request` attachments need `url`; `metadata` holds anything else.
The GitHub connector fills pull request metadata as `{provider: "github", repo, number,
state, author, branch, link, merged_at, closed_at, updated_at, pr_id, installation_id}`,
where `state` is `draft`, `open`, `review_requested`, `approved`, `merged` or `closed` and
`link` is `closes` or `mentions` (see `docs/integrations/github.md`).

**External links.** `source` names the product a link points into (`zendesk`, `intercom`,
`front`, `discord`, `slack`, `github`, …: lower-case letters, digits, `-` `_` `.`, at most 40).
When a writer leaves it out, the server derives it from the URL's host, matching the
product's own domains and their subdomains only (`acme.zendesk.com` is `zendesk`,
`zendesk.com.evil.io` is nothing); files have none. A URL change re-derives a source that
came from the old URL and keeps one a writer set. `external_id` is the record's id in that
product and needs a `source`; an issue holds any number of external links but each
`(source, external_id)` once, so a second create is refused (connectors update the existing
row; `store::external_links::upsert` does this server-side). The same record may be on many
issues. The host table is `SOURCES` in `server/src/external_links.rs`.

## Saved views: `filters` and `display`

The clients define these formats. The server stores them, checks their outline
(`filters` is an object, `match` is `all` or `any`, each condition has string `field` and
`op` and a `values` list, `groups` is a list of filter objects at most 8 deep, `timeZone`
is a string; `display` is an object). It also has an evaluator for the same filters
(`server/src/viewfilter.rs`), ready for server-side rules (triage, SLAs, subscriptions); no
server feature calls it yet. The app (`TangentKit` `ViewFilter.matches`) and the server run
the same cases in `server/tests/fixtures/viewfilter.json`.

```json
{"match": "all",
 "timeZone": "Europe/Zurich",
 "conditions": [
   {"field": "assignee", "op": "in", "values": [null, "user-id"]},
   {"field": "dueDate", "op": "before", "values": ["P0D"]}
 ],
 "groups": [
   {"match": "any", "conditions": [
     {"field": "label", "op": "includesAll", "values": ["bug", "ui"]},
     {"field": "completedAt", "op": "on", "values": ["yesterday"]}
   ]}
 ]}
```

- `match`: `all` (every condition and group) or `any` (at least one).
- `groups` (optional): nested filters, each with its own `match`, `conditions` and `groups`.
  An empty group is ignored. Filters without groups (version 1) are unchanged: a client
  writes `groups` and `timeZone` only when set.
- `field`: `status` (state id or state name), `statusType`, `priority` (`"0"`-`"4"`), `estimate` (points),
  `assignee`, `creator`, `label`, `team`, `project`, `cycle`, `milestone`, `parent`,
  `subscriber` (user id), `relation` (`blocked`, `blocking`, `related`, `duplicate`),
  `link` (attachment kind `link`, `pull_request`, `file`), `source` (the `source` of the
  issue's external links, such as `zendesk`; multi-value like `link`), `release`,
  `releasePipeline` and `releaseStage` (the releases the issue is in, their pipelines and their
  current stages; multi-value; no value when it is in none), `title`, and the dates
  `dueDate`, `createdAt`, `updatedAt`, `startedAt`, `completedAt`, `canceledAt`.
- `op`: `in` (is any of; for labels, subscribers, relations, links and sources: includes any of),
  `notIn` (is none of / includes none of), `includesAll` (has every value), `empty`,
  `notEmpty`, `before` (strictly before), `after` (on or after), `on` (within that
  calendar day), `contains` (title text, case-insensitive). Numeric conditions compare
  against the first value using `gt`, `gte`, `lt` or `lte`. Missing estimates never satisfy
  these comparisons. Use `empty` for unestimated issues and `in` with `["0"]` for zero points.
- `values`: strings; `null` means "no value" (for example `assignee in [null]` is
  unassigned issues). The team value `"@myTeams"` stands for every team the person
  viewing belongs to.
- Date values are civil dates (`"2026-12-31"`), timestamps, durations relative to today
  (`"P0D"` today, `"-P7D"` a week ago, `"P2W"` two weeks ahead), or `"today"` and
  `"yesterday"`. Days roll forward daily and start at midnight in `timeZone`: the IANA
  zone of the person who created the view, stamped when it is saved. Without it (or with an
  unknown zone) the viewer's zone is used. Nested groups use the outermost zone. A date
  condition on an issue without that date never matches.
- The server's evaluator (`server/src/viewfilter.rs`, for rules that act on issues) refuses a
  filter with an unknown field, operator or key rather than dropping it. Add new keys there
  before a client writes them.

```json
{"layout": "list", "grouping": "status", "ordering": "manual", "completed": "all",
 "showSubIssues": true, "showEmptyGroups": false, "fields": ["priority", "identifier"],
 "reverse": true, "nestSubIssues": true, "groupOrder": ["state:started/In Progress"]}
```

- `layout`: `list` or `board`.
- `grouping`: `status` `assignee` `priority` `label` `team` `parent` `project` `cycle`
  `milestone` `focus` `none`.
- `ordering`: `manual` `status` `priority` `title` `created` `updated` `dueDate`.
  `reverse: true` flips any ordering except `manual`.
- `completed`: `all` `pastDay` `pastWeek` `pastMonth` `none`.
- `showTriage` (VIEW-55): list issues in a `triage` state too. Without it, and without a
  `status` or `statusType` condition naming a triage state, views leave triage issues out;
  the team's Triage page, My issues and search always show them. `showSnoozed` (TRI-07):
  the Triage page lists snoozed issues as well. Both are written only when `true`.
- `showSubIssues`, `showEmptyGroups`: booleans. `nestSubIssues`: in list layout, sub-issues
  sit indented under their parent when both are in the same group.
- `fields`: the properties shown on rows and cards: `priority` `identifier` `status`
  `labels` `assignee` `dueDate` `estimate` `created` `updated` `project` `cycle`
  `milestone` `links` `pullRequests`. Unknown names are skipped.
- `groupOrder`: a custom sequence of group section ids (`state:<type>/<name>`,
  `priority:<n>`, `assignee:<user id>`, `label:<id>`, `project:<id>`, …); groups it does
  not name follow in their default order. Empty or absent means the default order.
- `subGrouping`: a second grouping dimension (same values as `grouping`, never the same
  one): swimlane rows on a board, nested groups in a list. Absent or `none` means off.
- `hiddenGroups`: board columns (section ids, as in `groupOrder`) folded into a strip at
  the end of the board. Dropping a card on a hidden column still moves it there.
- Every key is optional; `reverse`, `nestSubIssues`, `groupOrder`, `subGrouping` and
  `hiddenGroups` are written only when set.
- Ordering by `manual` sorts by the issues' shared `sort_order` (highest first), the board
  default; `priority` sorts by priority (no priority last), then the shared
  `priority_sort_order`, then `sort_order`. Dragging in either ordering rewrites that rank
  for everyone; a drag in priority order that lands among another priority takes it.

### AI filter (`server/src/ai_filter.rs`, VIEW-38)

`POST /api/views/ai-filter {text, team_id?, time_zone?}` turns a plain-language request into a
filter in this format, through the workspace's own AI connection (feature `ai_filter`, metered).
The model sees the format and the statuses, people, labels, projects, cycles and teams the caller
sees, with their ids. The answer must parse as a filter (unknown keys refused); each condition is
then checked: an id the caller can't see, an operator that doesn't fit the field (fields offered:
status, statusType, priority, assignee, creator, delegate, subscriber, label, project, cycle,
team, the six date fields and title) or an unreadable date is dropped and listed in `dropped`.
Answer: `{filter, dropped: [{field?, reason}], model, text}` (reasons are plain words, such as "a project that doesn't exist or you can't see", and never repeat the model's values or ids; `delegate` takes the ids of installed agents and of people's own that have an issue, `assignee`, `creator` and `subscriber` people's); `filter.timeZone` is the
request's zone. 422 when nothing usable is left. Nothing is saved: the app applies the filter.

### View tabs and project-list views (`server/src/project_page.rs`)

An issue view with `project_id` is a tab on that project's page. A pinned
`projects` view with `team_id` belongs on that team's Projects page. Without a team,
it belongs on the workspace Projects page. Each team orders its Issues and Projects
tabs separately. The server sets `shared` for tabs and refuses `shared: false` so
everyone with access to a page can see its tabs. A view that becomes a tab without a
`sort_order` goes last on its page. A project tab is visible to whoever sees the project
(`access.rs`) and is deleted when the project is purged. A `projects` view stores a project
filter in `filters`, in the same outline as above, with these fields: `projectStatus`,
`priority` (`"0"`-`"4"`), `lead`, `member`, `team`, `label` (project label ids), `health`
(`null`: no update yet), `targetDate`, `startDate` (`YYYY-MM-DD`), `name`; and these operators:
`in`, `notIn`, `empty`, `notEmpty`, `before`, `after`, `contains`. Its `display` is
`{"grouping": "none|priority|status|target", "layout": "list|board|timeline"}`. Clients
evaluate it (`TangentKit/ProjectViews.swift`) and skip conditions they do not know.

### Project and initiative views (`server/src/project_views.rs`)

- `kind: "initiatives"` lists initiatives. Such a view lives at workspace level (no `team_id`,
  `project_id`, `initiative_id` or `pinned`), is never seen by guests, and guests cannot make one.
  Its filter fields: `initiativeStatus`, `priority`, `owner`, `team` (lead team), `health`,
  `targetDate`, `name`.
- A `kind: "projects"` view with `initiative_id` is a tab on that initiative (INIT-14): shared,
  last in tab order, no team or pin, and it lists the initiative's projects and those of its
  sub-initiatives. A closed project with no completion or cancel time counts from its `updated_at` in the
  completed window.
- A project filter may also use `initiative`: the project's initiatives and every parent of
  each (`null`: none). The server refuses a project or initiative filter with another kind's
  field, an unknown operator or nested `groups`.
- Customers (CUST-17): both kinds take a `customer` condition (customer ids; `null`: none) and
  the grouping `customer`. A project's customers are those with a request on the project or on
  one of its issues; an initiative's are those of its projects. When the server evaluates a
  followed project view it counts only the requests the follower sees (never for guests, who
  never see views that mention customers).
- `display.properties` of a project view: what list rows and board cards show besides the name
  (`priority`, `identifier`, `lead`, `targetDate`, `status`, `progress`, `health`; absent: all).
  `display.showEmptyGroups: false` hides board columns without projects.
- `display` of both kinds (every key optional; unknown keys are kept): `layout`
  (`list|board|timeline`; initiatives `list|timeline`), `grouping` (projects
  `none|status|priority|lead|member|health|start|target|initiative|team|label|labelGroup|customer`;
  initiatives `none|status|priority|lead|health|target|initiative|customer` (`initiative`: the
  parent)), `ordering` (`manual|status|priority|updated|created`),
  `reverse` (bool; manual is never reversed), `completed` (`all|pastWeek|pastMonth|pastYear|none`:
  finished projects still listed by when they were completed or canceled), `timelineZoom`
  (`week|month|quarter|year`), `timelineProperties` (any of `lead`, `health`, `status`,
  `priority`, `members`, `milestones`, `dependencies`, `progress`) and `cycleTeamId` (a team
  whose cycles are drawn behind the timeline). The server refuses values outside these lists.
- Project views can be followed (`view_subscriptions`). After every project write, project
  update (its health) and initiative link or unlink, the server evaluates each followed project
  view on the project before and after (not deleted, in the view's team, inside its `completed`
  window, matching its filter): `project_view_entered` when it now matches and did not,
  `project_view_changed` when it matched before and its name, status, priority, lead, members,
  teams, labels, start or target date, health or initiatives changed (also when that took it
  out). The notification has `project_id` and `data`: `view_id`, `view_name`, `fields` (changed
  column names, `initiative` for initiatives). The actor and anyone who cannot see the view or
  the project are not notified. Initiative views cannot be followed.
- A `dependency` condition counts, for each follower, only the dependencies they see (both
  projects). Dependencies also move projects in and out of views: when a project's start or
  target date changes (or it is deleted), the projects it blocks and is blocked by are evaluated
  too, and adding or removing a dependency evaluates both projects. Those evaluations only send
  `project_view_entered` (with `fields` empty): the other project itself did not change.

### Following views, owners and display preferences (`server/src/saved_views.rs`)

- `view_subscriptions` (id, view_id, user_id, created_at *ro*): following an issue view you can
  see. After every issue write the server evaluates each followed view (its team or project,
  never archived or triage issues, then its `filters` through `viewfilter.rs`) on the issue
  before and after the change, and sends the follower a `view_entered` notification when the
  issue entered the view, or `view_closed` when it was completed or canceled while in it
  (`data`: `view_id`, `view_name`). The actor is never notified, nor anyone who cannot see the
  view or the issue. Subscriptions cannot be updated; delete and create again.
- Data the server's evaluators load (`saved_views::issue_entities`, used by followed-view
  alerts, triage and SLA rules; the compatible API's `CustomView.issues` likewise, as the
  caller sees them): the issue and the issues it relates to, their statuses, teams, labels,
  cycle, followers, relations and links, their customer requests and those customers (so
  `customer`, `customerCount`, `customerTier` and the other customer fields work, CUST-17), and
  their releases of live pipelines (release fields; a pipeline in Recently deleted counts as no
  release). A change to a customer request alone does not re-evaluate: the issue's next change
  does.
- `view_preferences` (id, user_id?, view_key, display, created_at *ro*, updated_at *ro*): display
  options for one client view key (`team/<id>`, `view/<id>`, `project/<p>/view/<id>`,
  `mine/assigned`, …). With `user_id` (the caller; sent or filled in) they are that person's own;
  with an explicit `user_id: null` they are the workspace default. One row per (owner, key).
  Clients show their own, else the default (a saved view's `display` is its default), else
  their built-in default; "Save as default" writes the default and deletes their own row.
- `owner_id` on a view is set to the creator; the owner or an admin may hand a shared view to an
  active member who is not a guest. Moving a shared view to another team or project first sends
  a `delete` op to the old scope.

### Issue lifecycle (`server/src/lifecycle.rs`, `recurring.rs`)

- **Trash.** `issues.trashed_at` (server-stamped) hides an issue everywhere but the replica's trash
  and the team Archive page: no rollover or auto-add into cycles, no cycle or project progress, no
  parent auto-close, no notifications. Restoring clears it; the tick purges it 30 days after.
- **Team moves.** Changing `team_id` renumbers the issue (old identifiers stay in
  `previous_identifiers` and keep resolving), maps the status to the new team's closest status of
  the same type, keeps labels by name, and drops a project or cycle that doesn't fit. Sub-issues
  still in the old team move with it in the same batch. Moving into a private team clears an
  assignee who isn't a member (naming such an assignee in the same move is refused).
- **History.** Changes the creator makes within 3 minutes of creating an issue fold into
  "created", except team moves, trash, restore, archive and closing, which are always their own
  entries. `trashed_at` and `archived_at` appear in history.
- **Auto-close and auto-archive** (team settings, run by the tick) skip triage issues; auto-close
  skips issues in the running cycle or an active project.
- **Recurring series** (`recurring_issues`) are team configuration: frozen with a retired or
  deleted team, covered by owner-only configuration, and their assignee, labels and project are
  checked on every write. An instance lands in the cycle that covers its due date.

### Sub-initiatives, initiative labels and update changes (`server/src/initiative_tree.rs`)

- `initiative_parents`: id, initiative_id, parent_id, sort_order, creator_id *ro*, created_at *ro*.
  An initiative may have several parents; chains are at most five levels along any path, and
  never loop. The first parent is mirrored in `initiatives.parent_id`: writing it replaces the
  link to the previous first parent, clearing it removes that link, and deleting the first
  parent's link (or the parent) moves the mirror to the earliest remaining parent. A link never
  moves. A link is seen only by people who see both initiatives. A writer must see both ends:
  one they can't see is refused with the same message as one that doesn't exist, and a loop
  or depth limit that only links hidden from them explain is refused with one neutral message
  that names neither.
- `initiative_labels`: id, name, color?, description?, is_group (bool), exclusive (bool; groups
  only, default true for a new group), parent_id? (one level of groups), created_at *ro*.
  `initiatives.label_ids` (JSON) holds labels, never groups, one per single-choice group.
  Deleting a label takes it off initiatives; deleting a group leaves its labels ungrouped.
  Never seen or written by guests.
- `initiative_updates.changes` *ro*: `[{field, from, to}]` for `status`, `owner_id` and
  `target_date` that differ from when the previous update was posted (empty for the first).
- Visibility: initiatives, their updates, parent links, resource links (`project_links` with
  `initiative_id`), discussion threads, comments on updates, reactions on updates and on those
  comments, thread subscriptions on those comments, and view tabs are never seen by guests; an
  initiative led by a private team is seen only by that team's members. A project link
  (`initiative_projects`) needs both the project's visibility and, under a private lead team,
  that team. When the lead team changes, every one of these rows whose visibility changed gets
  an op in its new scope (so people who now see it get an upsert, and later changes and
  deletes reach them), and people who lose sight get a delete for each row they saw and for
  the initiative. Pages placed on an initiative (and their sub-pages and rows) follow it the
  same way: the lead team's members when a private team leads it, else everyone but guests;
  a lead team change re-sends them to new viewers and deletes them for people who lost them.
- An initiative's `parent_id` reads as null for someone who can't see that parent (its lead
  team turned private, or moved to a private team, after the link was made), like the link
  row. When the parent's lead team changes or turns private or public, or a reader joins or
  leaves that team, the child is sent again so each reader holds the value they may read.

### Views on an initiative

`views.initiative_id` puts a view on an initiative; it excludes `team_id`, `project_id` and
`pinned`. Such a view is visible to non-guests and deleted with its initiative; followers are told
about issues in the initiative's projects, sub-initiatives included. Workspace-default display
preferences for `team/<id>`, `triage/<id>` and `project/<id>…` keys reach only people who see that
team or project, and with owner-only configuration only owners and admins write them.

### Project progress replay

`GET /api/projects/{id}/progress` → `{"events": [{"issue_id", "at", "in_scope", "estimate",
"started", "completed", "canceled"}]}`, in op order. It replays the op log of every issue that
was ever in the project and emits an event whenever an issue joins or leaves the scope (moved,
archived, deleted), changes estimate, or is started, completed or canceled. Issues in teams the
caller cannot see are left out; a project the caller cannot see is 404. Clients bucket the
events into weekly scope, started and completed totals (`TangentKit/ProjectGraph.swift`).


## Dashboards (`server/src/dashboards.rs`)

Two synced entities. **`dashboards`**: `name`, `description`, `icon`, `color`, `owner_id`,
`team_id`, `personal`, `filters` (the view filter JSON above), `filters_hidden`, `refreshed_at`,
`sort_order`; the server sets `creator_id`, `created_at` and `updated_at`. **`dashboard_tiles`**:
`dashboard_id`, `title`, `format` (`chart`, `table` or `metric`), `spec` (the client's insight
spec: `measure`, `slice`, `segment`, `archived`, `unprioritized`), `filters`, `sort_order`; the
server keeps `team_id` and `audience_id` as copies of the dashboard's place.

- **Place and audience.** `personal: true` (never with a `team_id`): only the owner receives the
  dashboard and its tiles (audience). With a `team_id`: that team's members, never guests. Else:
  everyone but guests. Only the owner or an admin moves a dashboard, and only to a place its
  owner sees (else it is refused: hand it to someone who sees that team first). A move to another
  team first sends a delete to the old team's people; moving into or out of personal is the
  owner's alone. Deleting a team deletes its dashboards.
- **Owner.** Defaults to the creator. The owner or an admin hands a dashboard (not a personal
  one) to an active member who is not a guest and sees its team. Only the owner or an admin
  deletes a dashboard.
- **Filters resolved when saved.** In `dashboards.filters` and `dashboard_tiles.filters`,
  `@myTeams` (on a team condition) becomes the saver's teams and `@me` the saver's id, as the
  row is written. Invalid filters are refused. Each reader receives the row (and its ops) with
  only the team ids they see in team conditions; the hidden ones could never add data, since a
  dashboard draws only on teams everyone who sees it sees.
- **Refresh.** Any `refreshed_at` sent becomes the server's time.

`GET /api/dashboards/{id}/data` → `{"computed_at", "refreshed_at", "tiles": {"<tile id>":
["<issue id>", …]}}`: each tile's issues, where both the dashboard's and the tile's filters
match. Computed once from the whole workspace (not per viewer) and cached until `refreshed_at`,
the place, the owner, the dashboard's filters, or a tile's filters or spec change (the cache
goes when its dashboard does). The cache holds issue ids only: each read takes every issue's
current team, so an issue moved into a private team or to the trash since drops out at once. Issues come
from public teams only, plus the dashboard's own team when it is private, plus the owner's
private teams for a personal dashboard. Trashed issues never count; archived ones only with the
tile's `archived: true`; triage issues only when a filter names triage; issues without a
priority are left out with `unprioritized: false`. A viewer receives only issues of teams they
see; a dashboard they can't see is 404. Clients draw the chart, table or number from these
issues (`TangentKit/Dashboards.swift`).

## Spreadsheet analytics feed (`server/src/analytics_feed.rs`)

Admins: `GET /api/admin/analytics-feed` → `{enabled, include_projects, urls: {issues_csv,
projects_csv, xlsx} | null, issues, projects, refreshed_at, next_refresh_at}`;
`POST /api/admin/analytics-feed {enabled?, include_projects?}`; `POST …/refresh` (rebuild now);
`POST …/rotate` (a new secret address; the old one answers 404). Turning the feed off forgets
its address; turning it on again makes a new one. The feed itself:
`GET /api/analytics-feed/{token}/issues.csv`, `projects.csv` and `workbook.xlsx` (sheets
"Issues" and "Projects"), no sign-in. It holds the public teams' issues (the workspace export's
columns) and the projects that belong to at least one public team; private-team data never.
The stored copy is rebuilt by the server's tick once an hour has passed and an op was written
since, and at once when turned on or refreshed. Audited: `analytics_feed.enabled`, `.disabled`,
`.refreshed`, `.rotated`.
