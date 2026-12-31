# Importing from other tools

Admins bring a team's issues in from Jira (API or CSV export), GitHub Issues, Asana, Shortcut,
another Linear workspace, or any tool through Tangent's CSV template. The Mac app's
**Settings › Data** walks through it; everything below is also plain HTTP
(`server/src/imports/`).

## Steps

1. **Connect** — `POST /api/imports` with `source` and that source's details. The server fetches
   everything at once and keeps it for review. Credentials are used for this request only and
   never stored; files are copied into Tangent's file storage while they are at hand.
2. **Review** — `GET /api/imports/<id>[?team_id=]`: counts, warnings (what did not come over), the
   people with a suggested mapping, and every issue with its status and whether it is closed,
   stale (open and untouched for 183 days) or archived. With `team_id`, issues an earlier import
   from the same place into that team already brought in are marked `already_imported`.
   `more_teams=KEY:<team id>,…` does the same for the further teams of a Linear import;
   `more_teams[].earlier_team` names the team an earlier import made. For Linear, `coverage` counts
   by kind what the source has, what comes, what is there already and what stays, with the reason.
3. **Run** — `POST /api/imports/<id>/run`:

   | Field | Meaning |
   |---|---|
   | `team_id` or `new_team: {name, key}` | Where the issues go |
   | `issue_ids` | Source IDs to import across all reviewed teams. Omit this field to include all issues. |
   | `more_teams` | Optional map from each additional source team key to a `team_id` or `new_team` choice. By default each additional team gets a new team with its original key. |
   | `include` | `all` (default) or `open` |
   | `stale` | `archive` (default), `skip` or `keep` |
   | `closed` | `keep` (default) or `archive` |
   | `users: {<source person id>: {action, user_id \| email}}` | `member` (an existing member), `invite` (by email; they join the team; their assignments wait for them), `skip` (kept as an outside author: their name stays on what they wrote, nothing is assigned to them). People not listed: a member with the same email, handle or name, else an outside author |
   | `keep_numbers` | Keep the source's numbers (`ENG-12` stays `ENG-12`): only into a new team or a team without issues |
   | `migration_label` | Label every issue **Imported** (default on) |

   Every row is written with `Store::mutate` as the admin (client id `import`), so it is checked
   like any write and reaches every client through the op log. Issues get `source = import`.
   Imports notify nobody. Then the source's creation dates, the mapped authors, outside authors'
   names (`created_as`) and kept numbers are stamped and recorded as ops. Contributors mapped to
   members join the team.

   A run is all or nothing, and only one runs at a time: starting it moves the import from
   `review` to `running`, so a second run of the same import (from another window, or twice at
   once) is refused with `409`. When it finishes the import is `done`; when it fails it goes back
   to `review` with the `error`, nothing it wrote stays (a team it created is removed), and it can
   be run again. Statuses: `review`, `running`, `done`, `undone`.

   People mapped to `invite` get real invites (`docs/auth.md`, "Invites from imports"): emailed,
   listed under pending invites, accepted at `/invite/<code>`. The run's answer has an `invites`
   array, one entry per invite: `email`, `link` (shown only here), `email_sent` and, when sending
   failed, `email_error`. When they accept, the issues and comments the import credited to them
   become theirs.
4. **Undo** — `POST /api/imports/<id>/undo`, for 7 days: removes the issues (with their comments,
   files and relations), the labels, projects (with milestones and updates), cycles, pages and
   views the import created, and revokes its invites. A later import from the same place then
   brings everything in afresh.

`GET /api/imports` lists imports (newest first). `GET /api/imports/template.csv` is the CSV
template. `GET /api/issues/<id>/imported-history` is the source's own history of an issue
(Linear imports). The audit log records `workspace.import` and `workspace.import_undone`.

## Sources

| `source` | Details | What comes over |
|---|---|---|
| `jira` | `site`, `email`, `token` (Atlassian API token), `project` (key), `jql` (optional, narrows this import) | Epics as projects, issues, statuses (by name, else status category), priorities, labels, components and issue types as labels, story points or original estimate as estimates, due and created dates, parents as sub-issues, links as relations, comments, attachments (copied), a link back to Jira |
| `jira_csv` | `csv` (an "all fields" export), `site` (for links back), `email`/`token` (optional, to copy attachments) | The same from the spreadsheet; a static copy, attachments as links unless credentials are given |
| `github` | `repos` (`owner/name`, several allowed); through the installed GitHub App (`TANGENT_GITHUB_APP_ID`, `TANGENT_GITHUB_APP_PRIVATE_KEY` or `_FILE`), or a personal `token` | Issues (not pull requests), labels with their colours, comments, sub-issues, the repositories' projects; closed as done, "not planned" as canceled |
| `asana` | `token`, `workspace` (optional), `projects` (optional ids) | Projects, tasks, tags as labels, sections as statuses, subtasks, comments, dependencies as blocking relations, due dates |
| `shortcut` | `token` | Stories, workflow states, epics as projects, story types and labels as labels, estimates, deadlines as due dates, owners, requesters, comments, blocking links, archived stories to the archive |
| `linear` | `token` (API key of the source workspace), `team` (one key, comma-separated keys or `all`) | New team hierarchies, workflows and estimates, issues (archived included) with their history, comments and replies, labels, estimates, due dates, sub-issues, relations, cycles, projects with milestones and updates, initiatives with updates, archived projects and initiatives (to the archive), documents of projects, initiatives, issues, teams, cycles and the workspace with their nesting and optional saved revisions, every label and label group, discussions, shared and optional private team and workspace issue views, shared and optional private team and workspace project views, shared and optional private workspace initiative views, uploaded files (copied, links rewritten) |
| `csv` | `csv`, `filename` | Tangent's template: Title, Description, Status, Priority, Assignee, Labels, Estimate, Due Date, Created, Completed |

`base_url` overrides a source's API address (self-hosted Jira or GitHub Enterprise, and the
recorded servers tests use). An address typed this way, and Jira's `site`, may not point inside
the server's network unless the operator sets `TANGENT_ALLOW_PRIVATE_OUTBOUND=1`
([admin-set addresses](../workspace.md#admin-set-addresses)); otherwise connecting is refused
with `400` and nothing is fetched. A source's failures are reported by status only (a refused
token, a missing page, or `the server answered HTTP 500`), never with the source's own text.

Jira credentials go only to the Jira site itself, over https: an attachment on another host (or
the site over plain http) is fetched without them, and only when that host is not inside the
server's network.

Tests never call out: `server/tests/imports.rs` runs every source
against recorded responses in `server/tests/fixtures/import/<source>/`
(`standin.py` serves the same files for Mac evidence runs).

## Choose Linear teams

In **Settings → Connectors → Linear**, choose **Connect Linear**, enter the
source API key and click **Load teams**. Search by name or key. Selecting
all teams includes shared workspace issue and project views. You can also type team keys
directly, separated by commas, or enter `all`. The picker shows only
teams the source API key can read. **Reload** keeps selected teams that
are still accessible. If the team list changes after you select all,
Tangent asks you to confirm the new list before fetching issues.

On **Team**, check the suggested destination names and identifiers.
You can edit every new team. A suffix keeps a suggested key distinct
from existing keys, up to seven letters or digits. The first team can
also use an existing destination. The confirmation step shows the final
names and keys for new teams. Keeping issue numbers uses those keys.

For more than ten issues, search by source identifier or title on
**Issues**. Searching changes which rows are visible. Selections and
exclusions apply to the full list, even when a row is hidden.

For API clients, an admin can send `POST /api/imports/linear/teams` with
the source `token` to list team IDs, names, keys and visibility. This request
creates no import. On `POST /api/imports`, pass the selected IDs in
`team_ids` in destination order. The first ID becomes the primary team.
Include `team: "all"` with the complete ID list for workspace views.
Missing or repeated IDs fail before any issue fetch. Key-only requests
still work without `team_ids`.

## What stays in Linear

The **Review** step lists what stays behind by kind, with the reason. After the import, the same
list shows what happened. If nothing stays behind, one line says so. The run's `summary.coverage`
has the counts: `found` equals `imported` plus `already` plus everything under `left_out`.

- **Documents** come from the imported projects, initiatives, issues, teams and cycles, and from
  the workspace. Sub-pages stay under their page. Documents of other teams, of releases and in
  Linear’s trash stay. Personal documents and all pages below them stay too, and are only counted.
  Tangent has no archive for pages, so an archived document becomes an ordinary page.
- **Archived projects and initiatives** go to Tangent’s archive with their issues, milestones,
  updates, comments and documents. A project from Linear’s trash goes there as well, so its issues
  keep their project. An update that someone removed in Linear stays removed.
- **Labels** come whether or not an issue uses them, with groups, colors and descriptions. When
  you import several teams, Linear’s workspace labels stay workspace labels. When you import one,
  they become labels of that team. A retired label arrives archived. If Tangent reserves a name,
  such as “Estimate”, the label gets “(imported)” added.
- **Views** come when Tangent can express every condition. That includes empty filters, comparisons
  of priorities and dates, label groups, blocked and blocking issues, followers and project
  statuses. Relative times such as “updated in the last two weeks” count whole days in Tangent.
  Months, issue age and cycle position have no equivalent. A filter that names a person who is not
  a member yet cannot be kept either.
- Private views and shared tabs are read only if you select them on the first step.

## Import a Linear workspace again

Connect again and choose the team the first import made. Further teams continue in theirs unless
you clear the checkbox. Tangent adds what is not there yet: new items, and what an earlier version
of the importer left out. Issues that came without their archived project join it, also when the
issues are archived. Undo takes back only what that run added.

## Invitations

People who match no member are suggested for an invitation, except closed accounts and apps.
**People** and **Confirm** show how many people will be invited at most, and **Invite nobody**
switches all invitations off. Invitations go out when the import starts, and only to people named
in what you import. An API run without `users` invites nobody.

## Private Linear teams

The picker marks **Private** and **Restricted** teams. Both require
a private destination. If you choose an existing team, everyone already
on that team can see the imported work. Check its member list before
continuing.

You own each new team. For a new private team, Tangent reads the source
membership list, including members with no issues. Only a unique email
match can add a source member or give them access through an invitation.
A matching name, a comment or a manual mapping to another email address
cannot grant access. Unmatched authors keep their source names and
ineligible assignments stay empty. Existing private teams retain their
membership. An unrelated pending invitation does not gain access.

Only the importing admin can see or run a review that includes a private
or restricted team, or undo that import. Reconnect to refresh a review
saved before Tangent could check visibility. If the source omits visibility
or the member list cannot be read, the import stops before review.

An initiative with a private lead team stays with that team, even if you
rename the destination. If the lead team is outside the selection, the
initiative is skipped. Its pages also stay out of the import when
initiatives are disabled.

## Linear sub-teams

Select the parent and child together and create new destinations for
both. The **Team** and **Confirm** steps show the parent under its new
name and key, even if you selected the child first. Tangent links new
teams after importing their work. Existing teams keep their hierarchy.

- Sub-teams follow the parent's cycle schedule. Linear's inheritance
  settings determine whether statuses and estimates also follow the
  parent. If inherited status names or categories disagree, refresh the
  review. Cycles in the hierarchy and chains over five teams stop review.
- A restricted child of a private parent appears in the directory for
  non-guest parent members. They can join to see its issues. A private
  child stays invite-only. Leaving the parent removes child access.
- All child members must belong to the parent. An invitation created
  by the import also covers a new public parent. Tangent never grants
  private parent access on the strength of a child membership. If the
  private parent roster omits a child member, including a guest, the
  teams stay separate.
- A missing parent, an existing destination or incompatible visibility
  also leaves the child separate. A new restricted team without an
  eligible parent becomes invite-only. If access changes during the
  final linking step, the result warns that teams stayed separate.
- When label names collide, the child's label gains its destination
  key, such as **Imported (CLI)**. Issues, views and templates keep
  their label references. Undo leaves teams and their hierarchy in place.

## Linear team workflows

On **Team**, each new destination shows the source status count, default
when available, triage rules and active estimate scale. After import,
click **View … workflow** to check that team's settings.

- New teams keep status names, categories, colors, descriptions and
  order within each category. This includes statuses with no issues.
  Issues, template presets and saved views can use the same custom status.
- Tangent accepts a backlog or unstarted status as the default. If the
  source default is unavailable or in another category, the review shows
  a warning. Tangent fills missing standard categories and locks the
  **Duplicate** status. These extra statuses do not increase the imported
  count.
- New teams keep the triage switch, the priority requirement for leaving
  triage and the estimate scale, including extended ranges and zero.
  If estimates are off and selected issues or templates contain points,
  the import enables extended Fibonacci estimates with zero.
- Existing teams keep their statuses and default. Issues match by name
  within the same category, then fall back by category. For example, an
  issue with a completed status named “Todo” stays completed
  even if the destination uses “Todo” for unstarted work.

Undo leaves the team and its workflow in place so issues created after
the import can still use those statuses.

## Linear cycle schedules

On **Team**, review the start day, duration, cooldown, upcoming count,
time zone and automatic assignment rules. A new team keeps these settings.
A nested team follows its parent’s schedule. An existing destination keeps
its own schedule. If a setting is missing or outside Tangent’s supported
range, review warns you and a new standalone team starts with cycles off.

The importer reads archived cycles as well as current, past and upcoming
ones. It keeps cycle names, descriptions, dates, completion times and
daily progress. When the history arrays disagree, review warns you and
Tangent skips that series. For a completed cycle without a usable series,
Tangent calculates one final point from the imported issues.

The source’s last move into the assigned cycle determines whether work
was planned or added later. When no move is available, Tangent uses the
issue’s creation time. Automatic assignment applies to subsequent changes.
A second import can add an omitted issue to a closed cycle without
changing its recorded progress.

After import, use **View [team] cycles** to check a newly enabled
schedule. The server fills the upcoming dates after the imported cycles.
Undo removes the imported cycles and their chart data. It keeps the team,
its settings and any cycles generated by its schedule.

## Linear history and saved versions

The importer follows [Linear’s pagination](https://linear.app/developers/pagination)
for teams, issues, issue history, comments, users, planning records, views and
nested lists. If a page cannot advance, the importer reports an error. The
review warns about unavailable initiatives, skipped filters and missing page
versions. Check the completion summary for references that could not be
resolved after mapping. Shared team views with unsupported filter conditions
are skipped as a whole. Personal pages stay out of the import.

Cycle numbers are independent of the issue numbering option. Tangent keeps
each source number when it is greater than the last destination number.
Otherwise the cycle takes the next free number above it. Existing and
archived cycles keep their numbers.

On an imported issue, **Activity** shows the three most recent source
changes in time order alongside comments and later edits. Use **Before
import** to reveal up to 25 earlier changes at a time. **Comments only**
keeps replies with their parent comments. **Show all activity** restores
the previous level of detail. Historical changes load from the server
and do not trigger rules or notifications. When Linear omits the name
of a deleted resource, the entry marks it as unavailable.

During review, check the destination role beside each invitation.
Following [Linear’s import rules](https://linear.app/docs/linear-to-linear),
newly invited admins and owners join as members. Guests join as guests.
Existing accounts keep their roles. If work in several newly created
teams references the same invitee, one invitation covers those teams.
Tangent leaves earlier pending invitations unchanged. Accepting the
invitation connects the imported work to the new account.

The [public schema](https://github.com/linear/linear/blob/master/packages/sdk/src/schema.graphql)
provides the current page body and metadata for earlier versions. If you
already have those bodies, choose **Saved document revisions** on the
connection screen. The optional UTF-8 JSON file maps history entry IDs to
Markdown strings or ProseMirror documents. For example, a file with two
versions could contain

```json
{
  "revision-id-1": "First draft",
  "revision-id-2": {"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Second draft"}]}]}
}
```

For the HTTP API, pass the file contents as a string in `revision_bodies`.
The importer looks up each page’s `documentContentId` and matches supplied
keys against the IDs in `documentContentHistory(id: ...).history`. It uses
the snapshot dates and first recorded contributor, where mapped. Unmatched
file entries are ignored. Missing versions produce a warning, and Tangent
never creates a blank version to stand in for unavailable text. Supply the
file before starting the import, since repeat runs skip existing pages.

## Linear saved views

Choose one or more teams to bring their shared issue and project views. Use
**Select all** or enter `all` to also include standalone shared workspace
issue, project and initiative views. The review shows how many candidate views belong to the
workspace. **Open views** on the completion screen opens the directory
when the import created shared views.

A shared workspace view stays shared at workspace level. Its name and description
will be visible to workspace members. Issue and project views are limited to the
destination teams, including their existing and future issues or projects, subject
to the reader’s access. An explicit team filter can narrow that set.
For issue views, status IDs are mapped within their source team. A status name such as
Todo can map to several destination IDs. A single shared label can map
to separate team labels. The importer preserves nested AND and OR groups.

The Connect step offers four separate choices for personal views visible
to the source API key. All are off by default.

- **Include private issue views** (`private_views`) imports personal
  issue views for selected teams. Selecting all also includes personal
  workspace issue views.
- **Include private team project views** (`private_team_project_views`)
  imports personal project lists, boards and timelines for the selected
  teams. The owner must have access to the destination team and any
  other teams or initiatives named in the filters.
- **Include private workspace project views** (`private_project_views`)
  requires all teams. It imports standalone personal workspace project
  views. Existing clients keep their original scope.
- **Include private initiative views** (`private_initiative_views`)
  requires all teams. Enable Initiatives in the destination before
  importing. The review shows counts only. The owner sees a lock on
  the Initiatives page and **Only you** in the Views directory.

[Linear’s migration guide](https://linear.app/docs/linear-to-linear)
requires the same owner in both workspaces. Tangent uses a unique
matching email address and checks the member’s access to the destination
teams. A name, handle or manual mapping to a different account cannot
transfer a private view. Guests cannot receive one. If you invite the
owner at that address, Tangent holds the view on the server until they
accept and checks their access again. Undo cancels pending delivery and
removes delivered views.

The import shows counts for private views imported, awaiting sign-up
and skipped. The counts describe the time of import. The owner sees
**Only you** in the Views directory. Keep server backups private because
the source bundle includes view names and filters. Opening a private
project view keeps it personal. Pinning shares its name and filters.
The confirmation names the team for a team view and the workspace
for a workspace view. Each person still sees only the projects they
can access. Unpinning restores the previous sharing setting.

The importer skips an entire view when a condition is unsupported or
a reference cannot be mapped. Use separate destination teams to preserve
workspace filters.

### Shared tabs

Turn on **Review shared tabs** when connecting to Linear. The importer
lists supported shared tabs separately from standalone views. Only the
admin who connected the source can review this import. Every tab starts
unselected. Leaving the option off keeps the usual import unchanged.

- Pin a team’s issue or project tab to its **Issues** or **Projects** page.
  The picker names the destination team, including any rename. Selecting
  a single team is enough for both kinds of team tabs.
- Choose **Select all** to include workspace tabs. Choose a project for
  an issue list or board. Choose **Workspace projects** or an initiative
  for a project view. Enable Initiatives before importing initiative tabs.
- Check the audience before sharing. Readers of the chosen page can see
  the tab name and filters. Their existing permissions govern the results.
  Backing up to the team step clears the choices.

Linear’s public custom-view query identifies attached views but omits
the original page and tab order. Tangent cannot restore either automatically. Projects
that appear in multiple team imports are omitted from the picker because
they can produce multiple destinations. Private tabs and dashboards are
outside this import.

API clients can set `shared_tabs` to `true` on connect. At review, read
`tab_review.tabs` and `tab_review.pages`. Send `tab_targets` on the run
request, keyed by source tab ID. Use `team` for a team issue tab and
`team_projects` for a team project tab. For other tabs, send the returned
page ID of the matching kind. The server rejects unknown or incompatible
choices before creating teams. If a page or filter reference cannot be
imported, Tangent skips the tab and reports a warning. The completion
summary lists the new view IDs in `shared_tabs`.

### Shared workspace initiative views

Enable **Initiatives** in the destination and choose **Select all** in
the Linear importer. This brings initiatives even when they have no linked
projects. A selection of individual teams brings only initiatives linked
to their projects and leaves workspace views behind.

Initiatives keep their status, priority, selected lead team, target date
and date precision. Owners need a mapping to an active workspace member
who can access the lead team. Guests cannot own initiatives. The import
reports missing owners and counts those awaiting sign-up. The original
updates and their health remain available even when ownership changes.

A workspace initiative view can match **any existing or future initiative
the reader can access**, including initiatives without a lead team.
Supported filters cover status, priority, health, owner, lead team,
name text and fixed target dates. A filter on the teams of linked projects
has a different meaning and causes the view to be skipped. Grouping by
owner, health, priority or status and ordering by priority, status or
last update carry over. Review flags unsupported display options.

Open a view from the import summary or the **Initiatives** page. If a
temporary filter hides every result, **Clear filters** keeps the saved
view open. **Back to overview** leaves an empty saved view intact.

### Private initiative views and invited owners

The private option imports personal initiative lists with their own
grouping and ordering. A saved owner filter that names the recipient
follows the recipient’s new account. Tangent checks that each lead team
named in a filter is still available to the owner when the view arrives.
An unrelated private team does not block a workspace-wide initiative list.
The reader’s access still determines which initiatives appear.

If you invite an initiative owner at their unique source address, the
initiative stays unassigned until they join. Tangent checks access again
at sign-up. Reassigning the initiative before they join cancels the
transfer, even if you subsequently clear the owner. Removing the imported
initiative or undoing the import also cancels it. This ownership transfer
works independently of the personal view option.

Adding a filter to a private initiative view and saving a copy keeps the
copy private. Undo removes the imported views and leaves copies the owner
created. If a removed view was open, the app returns to the overview.

### Shared team project views

A team’s project lists, boards and timelines travel with that team,
including when you import a single team or rename the destination.
Open one from the import summary or **Team views**. The Projects
page shows the team name. Pinning a team view puts it on that team’s
**Projects** page. The workspace and other teams keep their own tabs.
Opening a pinned view from the import summary or Views takes you to
the team page and applies its saved layout and filters. The summary
sidebar and CSV export follow the filtered results.

The owning team and the saved filters both apply. For example, a Web
view filtered to Engineering shows projects that belong to both teams.
Clearing temporary filters keeps that restriction. To see projects
outside the view, use **Show all projects**. When a referenced team or
initiative is missing, the importer skips the view and reports a warning.

### Shared workspace project views

Choose **Select all** to include shared project lists, boards and timelines.
Review and Confirm show the candidate count. After import, use **Open
project view** for one of the first three available views, or open the
Views directory. Opening a view leaves the
workspace’s pinned tabs unchanged. To keep it on the Projects page,
right-click its name and choose **Pin to Projects**.

Tangent imports each project’s priority and sets its lead when you map
the lead to a member. A lead invited to a team with project access takes
over on acceptance, provided nobody changed the assignment in the meantime.
A pre-existing invitation keeps its original team access. If that access
is insufficient, Tangent leaves the project without a lead and warns
you. A private view filtered to its owner as lead follows that owner
when they join.

Supported filters include status type, priority,
lead, team, initiative, name text and fixed start or target dates. Tangent
combines conditions with AND and supports OR across positive values of
one field. A missing team, initiative or lead reference skips the whole
view. An empty result stays empty until a project matches.

Supported display choices include layout, grouping, ordering, completed
project windows and timeline intervals. Project boards use status columns.
Unsupported display options produce a warning. See
[Linear custom views](https://linear.app/docs/custom-views).

### List and board settings

**Review** counts shared issue boards before destination mapping. **Import
finished** counts the boards actually created and links to the first
three available to you. You can also open them from the Views directory.

Shared issue views start with the workspace’s saved display settings.
Your personal changes to a shared view in Linear stay there. A private
view takes its owner’s effective settings, including when the owner
joins later by invitation. Importing again skips existing views and
keeps subsequent changes.

Tangent brings over supported lists and boards, grouping, sub-grouping,
order and direction, visible fields, completed issue windows, triage
and sub-issue visibility. Lists and boards remember their own settings
for empty groups and sub-groups. On Mac, press **⌘B** to switch layout.
Use **Reset** in Display to return to the imported settings.

An unsupported display choice produces a warning and leaves the other
supported choices intact. Split layout falls back to a list. Nesting
is limited to matching issues. The current-cycle completion cutoff,
custom column order and hidden columns do not transfer. See
[Linear display options](https://linear.app/docs/display-options),
[custom views](https://linear.app/docs/custom-views) and the
[source schema](https://github.com/linear/linear/blob/master/packages/sdk/src/schema.graphql).

## Linear team templates

**Review** shows the number of team templates Tangent can read, including
those from additional teams. **Confirm** shows an upper bound. The final
count depends on the destination and the people you map. After import,
choose **View templates** to open **Settings › Templates**.

- Standard issue templates can keep their title, body, labels, priority,
  estimate, due date, assignee, status, cycle, project, milestone and one
  level of sub-issues. Tangent matches labels and statuses by name.
- Forms keep supported fields in order, including required answers and
  help text. Title, description, due date and label group fields can set
  issue properties. Other answers appear in the description.
- Single-team project templates can include milestones, issues and
  sub-issues. A project can reference a standard issue template from
  another page of the same team's results.
- Document templates supply a title and body when you start a blank page.

Tangent skips the whole template if it encounters an unsupported preset
or cannot resolve a reference. Check the review and completion messages
for skipped names. A preset cannot add someone to the team. Pending
invitees cannot be used as template assignees. Workspace-wide templates
and multi-team project presets are outside this import.

Repeat imports into the same team skip previously imported templates.
Undo removes the templates created by that run.

## Command line

```sh
tangent-server import-csv --template > issues.csv      # the template
tangent-server import-csv issues.csv --team OPS [--db tangent.db] [--user admin@acme.com] [--keep-numbers]
```

A team with that key is used, or created. Running the same file again skips rows already
imported.
