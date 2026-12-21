# Workflow bots, estimation tools and two-way sync apps

These products connect to Tangent with OAuth (an admin installing the
app for the workspace with `actor=app`, or a person authorizing it for themselves), the
GraphQL API (`linear-compat.md`) or the MCP server for their writes, and
webhooks for what they react to. Nothing on this page needs Tangent-specific code in the product.
Each product has a scenario test that plays its side over HTTP and runs its webhook handler until
the deliveries stop, so a product that answered its own writes would fail its test instead of
looping:

| Test file | Products |
|---|---|
| `server/tests/directory/bots.rs` | LineGuard, Required, SnoozeThis, SuperDuty, Pagerly, SpecBot, SaaSCity, Approveit |
| `server/tests/directory/code_bots.rs` | Warestack, Livecycle, Axolo, Todo comments, Runway, Delvyn Studio, Screenwise, NudgeHost |
| `server/tests/directory/estimation.rs` | Kollabe, PlanningPoker.live, Spades |
| `server/tests/directory/sync_apps.rs` | Unito, Capybara, Secoda, Vindaris, Coffee |

## Avoiding loops

A bot's own write fires a webhook like anyone else's. Three ways to recognise it, all of which
work with Tangent:

- **Installed as an app** (`actor=app`): every delivery carries `actor.id`; compare it with the
  app's own user (`viewer { id }`). The app webhook set at install (issues, comments, labels,
  projects, cycles in all public teams) is signed with the app's signing secret.
- **Authorized as a person**: the person's own edits carry the same actor, so remember the ids of
  what you wrote, or compare the delivery's changed fields (`updatedFrom`) with the values you
  last synced.
- **Two-way sync**: keep the other product's id on the issue as a link attachment
  (`attachmentCreate` is idempotent per URL; `metadata` holds the external id) and find the issue
  again with `attachmentsForURL(url)`. Skip the other product's events that you caused.

## Triage responsibility

Rotation tools write the person on duty into the team's triage responsibility, the
`TriageResponsibility`:

```graphql
mutation { triageResponsibilityCreate(input: { teamId: "TNG", action: "assign", manualSelection: { userIds: ["<user id>"] } }) { triageResponsibility { id currentUser { name } } } }
mutation { triageResponsibilityUpdate(id: "<id>", input: { manualSelection: { userIds: ["<next user id>"] } }) { success } }
query { team(id: "TNG") { triageResponsibility { action manualSelection { userIds } currentUser { name } } } }
```

It is the same setting as Team settings › Triage › Triage duty: `assign` hands new triage
issues to the people listed in turn, `notify` (Tangent's "alert") notifies them. The
responsibility's id is the team's id; a team has one while someone is on duty, and
`triageResponsibilityDelete` empties the list. Only active members of the team can be chosen.
On-call schedules (`timeScheduleId`, `TimeSchedule`) are not served yet; use `manualSelection`
and update it at each shift change.

## Authorization events

An app with a webhook URL hears `OAuthApp` `revoked` when it is uninstalled, and also when a
person revokes the authorization they gave it in Settings › Authorized applications (the payload
then names them in `userId`). NudgeHost uses this to know a connection is gone.

## Workflow bots

### LineGuard

An admin installs it (one workspace webhook). Rules have a trigger (entering or leaving a status,
a field change, creation), conditions (status, priority, assignee, estimate, labels) and actions.
A change that breaks a rule is moved back to the status it came from, with a comment naming the
missing fields and mentioning who made the change.

### Required

An admin connects the workspace and picks, per status, the fields an issue needs. A move into a
status with a field missing is reverted with a comment.

### SnoozeThis

Installed once by an admin. Write "@SnoozeThis …" in a comment naming the blocker (an issue, or
a GitHub issue URL). The issue is unassigned, moved to a "Snoozed" status (add one in team
settings) and comes back, reassigned and in its old status, when the blocker is resolved.

### SuperDuty

A rotation tool: it sets the team's triage responsibility to whoever is on duty and updates it at
each shift change or absence (see Triage responsibility).

### Pagerly

Rotations run from Slack. Connect a team inside Slack (OAuth by an admin); the rotation is synced
into the team's triage responsibility and moves on at each handoff.

### SpecBot

A workspace admin authorizes it; it creates a webhook on the first team and posts a review comment
(score, missing context, next action, cycle readiness) on every new issue, labelling the ones
below its threshold.

### SaaSCity

Connect it for the workspace. A listing gets a project with Review, Payment and Launch milestones,
and an issue per failed homepage check, due the day before launch week. Passing checks close their
issue with a comment; an issue marked Done while still failing is reopened once.

### Approveit

Connects through the MCP server with OAuth. An approved request creates an issue; a scheduled
query turns matching issues into approval requests (never twice) and writes the decision back.

## Code, release and spec bots

### Warestack

Post Actions pick a repository, GitHub event types, conditions and a team; matching pull requests,
workflow runs, deployments and protection rule violations become comments on the issue the branch
names (`issueVcsBranchSearch`).

### Livecycle

A new PR playground is linked to the issue its branch names and gets a comment with the playground
link; review feedback sent to the tracker becomes a new issue linked to the comment thread.

### Axolo

One Slack channel per pull request, with the issue (found from the branch) bookmarked. It only
reads from Tangent.

### Todo comments for Linear

An editor extension using a personal API key: a `// TODO:` becomes an issue with the code attached,
the issue ID is written into the comment and the issue links back to the line.

### Runway

Connect with its OAuth app and pick the teams and release labels. Runway labels the issues that
ship in a release, treats an urgent bug labelled for a release as pending work, and moves the
release's issues to Done when it ships.

### Delvyn Studio

Authorize it with read and write. A spec becomes a parent issue with a sub-issue per bet (context,
acceptance criteria, out of scope), discovery learnings become comments, and status flows back.

### Screenwise

Any member connects with `read` and `issues:create`. It files one parent issue with a sub-issue per
integration step, and daily follow-ups only when there is something to do.

### NudgeHost

A person connects once. The send button files a new issue for a file or adds the link to an
existing one; the link attachment shows the file's name, type and size and changes when the file
is replaced, expires or is deleted.

## Estimation

### Kollabe

From a planning-poker session, authorize with OAuth, pick a team and project, import issues, vote;
the story points are written to the issues. Votes off the team's scale are snapped to the next
value (Tangent refuses estimates outside `Team.issueEstimationType`).

### PlanningPoker.live

Connect the topic editor with OAuth; issues show up in its autocomplete (`searchIssues`). The
room's result is written as the estimate, with the summary as a comment.

### Spades

Log in with the tracker account; Spades fetches unestimated issues (`estimate: { null: true }`)
with descriptions and comments and saves the final estimate.

## Two-way sync

### Unito

Installed by an admin. Title and status sync both ways, the due date one way, and comments both
ways (outside authors shown by name through `createAsUser`).

### Capybara

A Jira app: from the panel on a Jira task, connect, then create or link an issue. Jira comments are
mirrored as comments; comments and status changes go back to Jira.

### Secoda

Escalated data requests become issues; the assignee is matched by email; status and assignee
changes in the tracker go back to the request.

### Vindaris

Any member authorizes it; it reads only what they can see. Status, due date, title and description
stay in step both ways, notes post back as comments, and issues and projects link to their goal.

### Coffee

A Coffee project maps to a team, in the direction you choose. Titles, descriptions, due dates and
new comments sync; statuses, assignees and labels stay separate. Pause a mapping or disconnect at
any time; existing tasks and issues stay.
