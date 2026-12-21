# Automation platforms

Zapier, Make, n8n, Pipedream, IFTTT and other workflow tools connect to Tangent with
OAuth or a personal API key, the GraphQL API for actions
(`linear-compat.md`), and webhooks for instant triggers. This page covers what Tangent adds for
them, REST hooks, and how each listed platform is set up. Every platform below has a scenario
test in `server/tests/directory/automation.rs` that plays the platform's side over HTTP.

## REST hooks

A platform's instant trigger subscribes when someone turns a workflow on and unsubscribes when
they turn it off. Workspace webhooks (`webhookCreate`) need an admin; REST hooks let any member
(or an app installed for the workspace) do this for themselves.

| Call | What it does |
|---|---|
| `POST /api/hooks` | Subscribe. Body: `url`, and either `event` (`issue.created`, `issue.updated`, `issue.removed`, `comment.created`, `project.created`, `project.updated`, `project_update.created`, `project_update.updated`) or `resourceTypes` (`Issue`, `Comment`, `Project`, `ProjectUpdate`) with optional `actions` (`create`, `update`, `remove`). Optional `teamId` (id or key) and `label`. Answers 201 with `id` and the signing `secret`. |
| `GET /api/hooks` | Your subscriptions. |
| `DELETE /api/hooks/{id}` | Unsubscribe (yours, or any as a workspace admin). |
| `GET /api/hooks/sample?event=…&teamId=…&limit=…` | Recent records in the shape a delivery's `data` carries, newest first: a platform's "load sample" step and polling fallback. |

Authenticate with a personal API key (`Authorization: <key>`) or an OAuth token
(`Authorization: Bearer <token>`, `read` scope). Deliveries are ordinary Tangent webhooks: the
Linear payload shape, `Linear-Signature` (HMAC-SHA256 of the body with the secret), a fresh
`webhookTimestamp`, retries and auto-disable. They differ in these ways:

- A subscription sees what its subscriber sees: their teams (private teams included), narrowed
  to the teams their key or connection was limited to and to its own `teamId`. A workspace
  webhook sees only public teams (and its own team). Every delivery attempt checks again, so
  someone who leaves a private team stops receiving its events at once.
- A subscription belongs to the credential that made it: the personal API key (or session
  token), the OAuth grant (it survives token refreshes) or, for an app acting as itself, the app's
  install. Revoking or deleting that key, revoking the grant (`POST /oauth/revoke`, or
  Settings › Connected apps), uninstalling the app, or suspending, removing or making the
  subscriber a guest deletes the subscription, and nothing more is delivered. This is what Zapier
  expects of REST hooks, and how OAuth webhooks stop when the app is revoked.
- `actions` filters by what happened, so a "New issue" trigger never fires for an edit.
- REST hooks have their own quota: 25 per person and 500 in the workspace. They don't count
  against the admin webhook list's (30 per team, 50 in all), so members can't use it up.

Subscriptions are listed with every other webhook in Settings › API › Webhooks, with their label
(`Zapier: New Issue`), so an admin sees and can turn off what each platform listens to. A member's
subscription reads "Follows <name>'s teams" there (GraphQL `Webhook.followsCreator`, a Tangent
field, with `creator`), not "All public teams".

## Zapier

Tangent's own Zapier app is in `integrations/zapier` (zapier-platform-core 19). A Zap connects
with OAuth to the person's own server: it asks for the server address, then sends them to that
server's consent page, installing the app for the workspace (`actor=app`) so what Zaps create
shows Zapier as its creator.

- Triggers (instant, REST hooks): New Issue, Updated Issue, New Issue Comment, New Project,
  Updated Project, New Project Update, Updated Project Update, New Project Update Comment. Each
  can be limited to one team, and loads samples from `/api/hooks/sample`.
- Actions: Create Issue, Update Issue, Create Comment, Create Issue Attachment, Create Project.
  Descriptions and comments take this mention syntax: `@Sam Lee` (the name), `@sam` (the
  start of the email) or a profile link become real mentions that notify the person
  (`server/src/compat/mentions.rs`; any GraphQL client gets the same).
- Search: Find Issue (identifier or words).

Register the app on your server (Settings › API › OAuth applications) with Zapier's redirect
URL, then set `CLIENT_ID` and `CLIENT_SECRET` in the Zapier app's environment. Publishing to
Zapier needs a Zapier developer account. `npm test` in `integrations/zapier` runs the whole app
against a local server.

## n8n

The trigger node creates a webhook for one team and its chosen resources when a
workflow is activated (`webhooks`, then `webhookCreate`), and deletes it when deactivated. Its
credential needs the `admin` scope for that. The action node creates, gets, updates, deletes and
lists issues and adds comments over GraphQL.

## Make

Make's instant "Watch" modules create a workspace webhook through `webhookCreate` (admin) and
its modules call GraphQL; "Make an API Call" sends any GraphQL query.

## Pipedream

Instant sources (new issue created, issue updated) register a team webhook and filter by
action; actions create, search, get and update issues and list teams.

## IFTTT

Applets poll over an OAuth connection: new issues in a team, issues moved into a status,
issues assigned to you, new comments and approaching due dates; plus Find an issue, Create an
issue and Update an issue.

## Workflow builders

viaSocket, Integrately, Monkedo, Latenode and SureTriggers connect with OAuth or a personal API
key, subscribe a REST hook for their instant triggers, and create, update, search and comment on
issues and projects, or link records back as attachments.

## Developer platforms

Trigger.dev jobs use a personal API key, verify webhook signatures before running, and create
and update issues, projects and cycles. Retool and Jet Admin use GraphQL as a resource (a shared
key, or OAuth so each person keeps their own access), with paged and filtered lists.

## Unified APIs

Truto and Merge act for each end customer (a confidential OAuth app, or a pasted API key), read
issues, users, teams, labels, projects, states and comments page by page, sync changes with
`updatedAt` filters after a webhook arrives, and write issues and comments. A revoked key shows
up as an `authentication error`.

## AI assistants

CubeLV connects its agents to the MCP endpoint with OAuth and creates, searches and updates
issues and projects. Lindy calls GraphQL to create issues and look up teams, statuses, projects
and people. AgentTeams' AI employees each sign in with their own account (OAuth), follow issue
and comment events with a REST hook, and file, assign, comment, archive, attach and plan.
