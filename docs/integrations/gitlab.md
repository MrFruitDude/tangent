# GitLab

Tangent links merge requests on gitlab.com, or on your own GitLab (15.6 or later), to the issues
they name, moves those issues with your teams' pull request rules, and comments back on the merge
request. Server code: `server/src/gitlab.rs`; linkbacks: `server/src/codehost_out.rs`; the linking
engine shared with GitHub and Origin: `server/src/codehost.rs`.

## Connect

1. In GitLab, create an access token: a personal access token (User settings › Access tokens) or a
   project access token (Project › Settings › Access tokens, role Reporter or higher).
   - Scope `api`: everything, including linkbacks.
   - Scope `read_api`: linking and status rules only; Tangent posts nothing back.
   - GitLab has no bot accounts, so linkbacks show under the token owner's name. A dedicated GitLab
     user for Tangent keeps that clear.
2. In Tangent, Settings › Integrations › GitLab (admins): pick GitLab.com or Self-hosted, enter the
   instance address for a self-hosted GitLab (no path, like `https://gitlab.example.com`), paste
   the token and press Connect. Tangent checks the token, its scopes and GitLab's version. The
   instance must be reachable from your Tangent server.
3. Copy the webhook URL and the secret token Tangent shows, and add a webhook in GitLab:
   - a **group** webhook (Group › Settings › Webhooks; GitLab Premium or Ultimate) covers every
     project in the group, or
   - a **project** webhook (Project › Settings › Webhooks) covers one project.
   Turn on **Push events**, **Comments**, **Merge request events** and **Pipeline events**, keep
   **Enable SSL verification** on, and save. GitLab's Test button sends a sample event.

One GitLab instance per workspace. `PUT /api/gitlab/connection`, `DELETE /api/gitlab/connection`
and `GET /api/gitlab` are the API behind the settings.

## Linking

- The issue key in the merge request's **source branch** (`maya/tng-12-resume-sync`) or **title**.
- A keyword before the key in the title or **description**: closing (`Fixes TNG-12`), contributing
  (`Part of TNG-12`), reference (`Relates to TNG-12`), or `skip TNG-12` to keep one out. Several
  issues may be listed: `Fixes TNG-1, TNG-2 and TNG-3`.
- Comments and commit messages are **not** read for links.
- Editing a merge request's title or description links it later.

## Status rules

Each team's Settings › Pull request automation applies to GitLab merge requests as it does to
GitHub pull requests: draft, opened, review requested, ready to merge, merged, with target-branch
overrides. Ready to merge means every required approval is given and the merge request pipeline
passed, as GitLab reports it (`detailed_merge_status`). For it to work:

- run your pipelines as **merge request pipelines** and enable Pipeline events on the webhook,
- check **Pipelines must succeed** in the project's merge request settings,
- make approvals **required** (Project › Settings › Merge requests) so they are captured,
- and set a status for "Review requested" too: ready to merge only applies with one.

A custom merge queue that merges outside GitLab adds the merge-queue label (Settings ›
Integrations › Pull request linking, `tangent-merged` by default) before closing the merge
request; it then counts as merged.

## Linkbacks and reviewers

With an `api` token, Tangent comments on a linked merge request once with the issue's key, title
and description (`POST /projects/:id/merge_requests/:iid/notes`). Issues of private teams are
skipped unless an admin allows them, and then the comment carries only the key. Both switches are
under Settings › Integrations › GitLab. The issue's merge request row shows the three most recent
reviewers with their states (approved, changes requested, reviewed, requested).

The token is also used to read what webhooks leave out: reviewers, approvals, and mergeability
after a pipeline finishes.

Tangent answers each delivery as soon as it has checked the secret token and recorded it, and
reads GitLab and applies the delivery afterwards, one at a time in the order they arrived, so a
slow GitLab never makes the webhook time out (GitLab turns off webhooks that keep failing).
Deliveries survive a restart, and a retried delivery (same `Idempotency-Key`) is applied once.
Comments from bots add deploy previews: GitLab's project, group and service-account bot users
(`project_12_bot_…`, `group_3_bot_…`, `service_account_…`), not anyone whose name contains
"bot".

## Autolinks

GitLab's **YouTrack** issue tracker integration makes issue keys in GitLab (`TNG-12`, `DES-4`,
any team's) link to Tangent. In GitLab, Project › Settings › Integrations › YouTrack, enter the
values Settings › Integrations › GitLab shows:

- Project URL: your Tangent address
- Issue URL: `<your Tangent address>/issue/:id`

GitLab puts the whole key in place of `:id` (it matches `[A-Za-z][A-Za-z0-9_]*-<number>` on a
word boundary), so `DES-4` opens `/issue/DES-4`. Tangent doesn't use GitLab's *custom issue
tracker*: it drops the prefix and puts only the number in `:id`, so `TNG-12` and `DES-12` would
both open `/issue/12`. A word shaped like a key that isn't one (`COVID-19`) also becomes a link, to an issue that
doesn't exist.

GitLab keeps one issue tracker per project: turn off another one first. "Set it up for me" turns
the YouTrack integration on for one project through the API (an `api` token with Maintainer
access to the project).


