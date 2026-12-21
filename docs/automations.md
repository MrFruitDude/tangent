# Automations

Automations are background agent workflows: a trigger starts a run, and the run is one agent
turn that follows the automation's instructions with Tangent's tools. The code is in
`server/src/automations/` (`mod.rs` for records, checks and HTTP; `runs.rs` for the engine;
`schedule.rs` and `conditions.rs` for triggers). The sync shapes of `automations` and
`automation_runs` are in [sync-protocol.md](sync-protocol.md).

This page covers who an automation acts as, who sees what its runs did, dry runs and the
webhook endpoint. Triggers, limits and the editor are described in the module docs.

## Ownership: an automation runs as its owner

An automation acts with its owner's access (`owner_id`): every tool call reads and writes as
that person. So changing what an automation does is the same as acting with its owner's
access, and Tangent doesn't let someone do that with another person's access:

- Whoever changes an automation's **instructions**, **trigger** or **access** becomes its owner.
  The update's response (the ops `/api/mutate` returns) carries the new `owner_id` and
  `owner_transferred_from` (the previous owner) and `owner_transferred_at`. The change is in the
  audit log as `automation.owner_changed` (`from`, `to`, the fields that changed).
- **Switching it on or off, renaming it, changing its description or icon, deleting and
  restoring it** keep the owner. Anyone who may manage the automation can do these.
- An **admin** may change what it does and keep the owner on purpose by sending
  `keep_owner: true` with the update. That is audited as `automation.edited_keeping_owner`.
  `keep_owner` is never stored. Anyone else who sends it with such a change is refused
  ("only admins can keep the owner…").

Who may manage automations at all is unchanged: the team's `automation_management` (`members`
or `owners`) for team automations, the `manage_automations` workspace permission for workspace
ones, never guests.

## Dry runs act as the person who starts them

`POST /api/automations/{id}/dry-run {target?, instructions?, body?}` rehearses an automation
against live data and answers every write with "not saved".

- A dry run acts as **whoever starts it**, with their access, never as the owner. Unsaved
  instructions in the request are used for that one run only.
- The run row is **private to that person** (its audience is `started_by`): nobody else receives
  it, admins included, and nobody else can ask about it.
- A dry run is **refused while a spend limit blocks** that person or the automation: `429` with
  the limit's message. It never waits as a held run, never keeps its unsaved instructions
  around and never pauses the automation. If the limit is reached during the run, the run fails
  with the limit's message.

## Who sees a run's details

Each run records whom it acted as (`run_as`: the owner when it started, or for a dry run the
person who started it).

- **In full** (trigger data such as a webhook body or the item, every step, the summary of
  changes and messages, the agent's answer, the error, the session): the person in `run_as`
  and workspace admins.
- **Everyone else who sees the automation** (its team's members for a team automation; all
  members for a workspace automation) gets a redacted run: `status`, `created_at`,
  `started_at`, `finished_at`, `trigger_kind`, `trigger` with only `kind` and `label`, `dry_run`,
  `started_by`, `run_as`, and `redacted: true`. `actions` is `[]`, `summary` is `{}`, and
  `target_id`, `outcome`, `error` and `session_id` are null.

The same projection applies on every read path: bootstrap, `/api/ops`, the WebSocket, the ops
`/api/mutate` returns, and the run rows the HTTP endpoints return (`/run`, `/dry-run`,
`/automation-runs/{id}/cancel`). Follow-up chats about a run
(`POST /api/automation-runs/{id}/chat`) are only for people who see its details; everyone else
gets 404.

Runs from before this change act as their automation's owner at upgrade time.

## Access limited to some teams

`access.teams` limits which teams' work an automation may change. Workspace-level records
(initiatives, a personal skill) belong to no team, so they stay writable; the tool runs as the
run's person, whose own access decides what they may see and change. Writes this check can't
place in a team are refused rather than guessed.

## Webhook endpoint

`POST /api/automations/{id}/webhook` with `Authorization: Bearer <secret>` and a JSON body
queues a run and answers `202 {accepted, run_id}`. A `Webhook-Id` header makes retries answer
the first run again.

- The secret is checked first, as a constant-time compare of SHA-256 hashes. An unknown
  automation id, an automation without a secret, a missing secret and a wrong one all answer the
  same `401`, after the same work, so the endpoint never tells whether an id exists.
- After the secret: `409` when the automation is off, a draft, deleted or no longer
  webhook-triggered, or automations are switched off; `413` over 256 KB; `400` when the body
  isn't JSON.

## Purging

An automation that sat in Recently deleted for 30 days is purged with its runs, and so are a
team's automations when the team is purged. Each removed row is recorded as a delete op (a dry
run's goes only to its one viewer), so replicas drop them.
