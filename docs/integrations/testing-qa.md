# Test management, QA and AI code review

Test-management tools, test runners and AI reviewers connect to Tangent with
a member's OAuth grant, an app installed for the workspace (`actor=app`), or a personal
API key pasted into the tool; the GraphQL API (`linear-compat.md`) for issues,
comments, relations, cycles and attachments; uploads through `fileUpload` (`sync-protocol.md`);
and signed webhooks to hear when an issue changes. Nothing on this page needs a Tangent-side
connector: point the tool at your server's address . Every product listed has
a scenario test in `server/tests/directory/testing.rs` or `code_review.rs` that plays its side
over HTTP.

## Linking tests to issues

A test case, run, result or session is linked to an issue with an attachment
(`attachmentCreate`, one per issue and URL). The link back shows on the issue in the app with
its title and subtitle; tools keep it current by sending the same URL again (the attachment is
updated, never duplicated), so the subtitle can carry the last result ("Automated test · passed
· Run #42"). Tools find an issue by its identifier (`issue(id: "TNG-12")`), by keyword
(`searchIssues`), or from a link they made earlier (`attachmentsForURL`), and read statuses back
in bulk with `issues(filter: {id: {in: ["TNG-1", "TNG-7"]}})`.

- **Testomat.io**: a personal API key under Settings › Issue Management. Automated tests tagged
  `@TNG-12` and manual tests or checklists linked with the Plus button get one attachment each,
  updated after every run.
- **Testiny**: OAuth. Issues are attached to test cases, runs and results as requirements or
  defects; the attachment's metadata names the role.
- **Testmo**: link-based. Add a custom issue tracker with the new-issue link
  `https://<your server>/team/<KEY>/new` and the view link `https://<your server>/issue/$(id)`.
  Testmo makes no API calls; both addresses open the Tangent app (the composer in that team, or
  the issue).
- **TestOrchestrator**: OAuth, installed by a workspace admin. Live search links issues to test
  cases, runs and exploratory sessions; when a run closes with its QA Agent on, it posts a run
  summary on each linked issue and may move a regression to In Progress, add a label, or (after
  approval in TestOrchestrator) create a bug sub-issue. The app can also add
  **Generate tests** directly to an issue through the action API below.
- **Test Management by Testsigma**: an admin points a webhook (Cycle and Issue events) at
  Testsigma. When a cycle rolls over, Testsigma reads the active cycle's issues
  (`team.activeCycle.issues`), generates test cases for each and links them; failed tests are
  logged as bugs in the same cycle.

## Defects from failed tests

A failed result becomes an issue with the steps, expected and actual result, environment and a
link back to the run; screenshots, videos and logs are uploaded with `fileUpload` and embedded
in the description. Tangent links an issue that mentions another (for example "Generated from
TNG-4") to it as related, so a tool that also calls `issueRelationCreate` should check
`relations` first.

- **TestLodge**: an API key; each project names the team, assignee, label, priority and status.
  Failed tests create issues automatically; a failure with an existing issue ID adds a comment.
- **QA Sphere**: OAuth. Create or link from a result; the link back to the test case goes into
  the issue description, once.
- **Currents**: OAuth installed workspace-wide by an admin (refreshed tokens; uninstall revokes
  the grant). Failing CI tests become issues with the error, stack and git context, or are
  linked to an existing issue; Currents flags tests that have one.
- **TestDino**: OAuth (`issues:create` is enough). A pre-filled bug form from a flaky or failed
  test; the answer carries the identifier and link.
- **ContextQA**: OAuth. Generates tests from an issue's acceptance criteria and files failures
  as new issues related to it.
- **TestMu AI** (formerly LambdaTest): an API token. "Mark as bug" files the annotated
  screenshot and the test configuration into a team and project.
- **Reflect**: OAuth with a default team. "Create Issue" on a test run files the failing step,
  video and logs.

## Two-way defect sync

- **TestCollab**: OAuth plus an Issue webhook. Defects create or link issues; the defect follows
  the issue's status; a defect reopened after a failed re-test moves the issue back to Todo.
- **Kualitee**: a personal access token. The team's issues are imported as defects, then title,
  description and status are kept in step both ways with a fixed mapping; it polls
  `issues(filter: {updatedAt: {gt: …}})`.

Two-way tools tell their own writes apart by the webhook's `actor` (their app user or the
person who authorized them) so a change never bounces back.

## AI code review

Tusk, Qodo and CodeRabbit read the issue behind a pull request. Connect GitHub to Tangent first
(`github.md`): the GitHub connector links each pull request to its issue as an attachment (by an
identifier in the branch, title or a closing keyword). The reviewer finds the issue by its
identifier (title, branch, description, or the issue's address `https://<your server>/issue/<KEY>`)
and can confirm it with `attachmentsForURL(url: "<pull request URL>")`.

- **Tusk**: OAuth (read). Uses the issue's title and description as context for unit tests.
- **Qodo**: OAuth (read). Checks each requirement in the description: fully compliant,
  partially compliant or needs verification.
- **CodeRabbit**: OAuth (`read`, plus `issues:create` to file issues from review comments).
  Builds a table of the linked issues' objectives and indexes issues page by page.

## Add a test action to an issue

An app owner or workspace admin can replace the app's action list with
`PUT /api/oauth/apps/{client_id}/issue-actions`. Use the same path with GET to read it.

```json
{"actions":[{"key":"generate-tests","label":"Generate tests","description":"Draft test cases from this issue"}]}
```

An app can offer up to five actions. Keys use lowercase ASCII letters, digits and hyphens.
Keys and labels are limited to 40 characters each. Descriptions are optional and limited
to 200 characters. Send an empty list to remove every action.

The issue sidebar loads `GET /api/issues/{id}/app-actions`. A non-guest can trigger
`POST /api/issues/{id}/app-actions/{client_id}/{key}` when both the person and the installed
app have access to the issue and the app has an enabled webhook. HTTP 202 means the action
is queued. The signed `AppIssueAction` event contains `action: "triggered"`, `actionKey`,
`issueId`, issue details and the actor's ID and name. The app can read the issue and post
results using its own authorized API access. The audit event is `oauth.app_issue_action_used`.
