# GitHub connector

## Connect your own GitHub

For Reviews and the pull request view, each person connects with a sign-in they already have. It
needs no GitHub App, no webhook and no setting, so it also works on a server GitHub can't reach
(a loopback address behind an SSH tunnel).

- **On a Mac signed in with the GitHub CLI:** Settings, GitHub, **Connect as @you**. The app asks
  `gh auth token` for the token and sends it to your Tangent server once, only over https,
  loopback or Tailscale. With several `gh` accounts, pick one.
- **Anywhere else:** paste a token with the `repo` and `read:org` scopes. A fine-grained token with
  read and write access to pull requests and contents works too, for the repositories it names.
- **In the browser:** through your workspace's GitHub App (below), if it has one.

`POST /api/account/identities/github/token` `{token, via: gh|token}` checks the token with GitHub and
seals it with the server's key. No route, log or audit entry shows it. Disconnecting deletes it with
the person's pull requests. When GitHub stops accepting it, `GET /api/account/identities` says
`status: reconnect`, the list stays readable, and the Mac app hands over a newer `gh` sign-in for
the same account by itself.

The sign-in can do on GitHub what the person can. Tangent uses it for that person's own requests:
their lists, the pull request view and, where an admin also opened the repository to code access,
their agents.

## The workspace's GitHub App

Tangent links pull requests to issues by itself. You install your own GitHub App on your GitHub
organization, and that app sends webhooks to your Tangent server. Tangent never calls GitHub,
so the app only needs read permissions and no private key is stored.

IDs such as `GIT-09` name a feature; the tests use the same IDs.

## What it does

**Installations (GIT-01).** When the app is installed, Tangent records the GitHub account and
which repositories it covers: either every repository or a chosen subset. Adding or removing
repositories in GitHub updates the record. Uninstalling the app removes it. An installation is
identified by its host and its installation id together: the same id on github.com and on an
organization's ghe.com domain are two installations (databases from before are rebuilt on
upgrade, with github.com filled in as the host). The record is the synced
`github_installations` entity, so the apps can show it in settings: admins get every
repository, members (not guests) only the public ones. Only the connector writes it.

**Linking pull requests (GIT-09).** A pull request is linked to an issue when the issue's
identifier appears in:

- the branch name, for example `sam/tng-12-fix-sync`; or
- the title, for example `TNG-12: Fix sync` or `Fix sync [TNG-12]`; or
- the title or description after a closing keyword (see below).

Matching ignores case. An identifier counts only when no letter or digit touches it: `TNG-12`
in `[TNG-12]` or `tng-12_fix` counts, but `TNG-12a` does not. Identifiers that use a team's old
key still link after the team is renamed. Identifiers of issues that do not exist are skipped.
An identifier that is only mentioned in the description, without a closing keyword, does not
link.

**Closing keywords (GIT-10).** `close`, `fix`, `resolve` and `complete`, in any of their forms
(`closes`, `closed`, `closing`, `fixes`, `fixed` and so on), written before an identifier or an
issue URL, mean "complete this issue when the pull request merges":

```text
Fixes TNG-12
Closes: TNG-12, TNG-14 and TNG-15
Resolves https://tangent.example.com/issue/TNG-12
```

A plain mention (branch or title, no keyword) only links. It never completes the issue.

**Attachment on the issue (GIT-20).** Each linked issue gets one `pull_request` attachment per
pull request. Later events update it in place; sending the same event again, or an older
one, changes nothing.
Its fields:

| Field | Value |
|---|---|
| `kind` | `pull_request` |
| `url` | the pull request's page on GitHub |
| `title` | the pull request's title |
| `subtitle` | `owner/repo #123` |
| `metadata.state` | `draft`, `open`, `review_requested`, `approved`, `merged` or `closed` |
| `metadata.repo`, `metadata.number`, `metadata.author`, `metadata.branch` | as on GitHub |
| `metadata.link` | `closes` (closing keyword) or `mentions` (branch or title only) |
| `metadata.merged_at`, `metadata.closed_at`, `metadata.updated_at` | timestamps from GitHub |
| `metadata.provider` | `github` |
| `metadata.pr_id`, `metadata.installation_id` | GitHub's ids |

A pushed commit or an edit keeps an approved pull request `approved`. Asking for review again,
or turning it back into a draft, resets it.

People can remove an attachment from an issue like any other. Note that the next event for that
pull request will add it again while the identifier is still in the branch or title.

**Status rules (GIT-25).** Each team can move its issues when a linked pull request changes.
The setting is `teams.github_pr_states`, an object that maps a pull request stage to a workflow
state id of that team, or to `null` for "do nothing":

```json
{
  "draft": null,
  "open": "<id of In Progress>",
  "review_requested": "<id of In Review>",
  "ready_to_merge": null,
  "merged": "<id of Done>"
}
```

| Stage | When |
|---|---|
| `draft` | a draft pull request is opened or converted to draft |
| `open` | it is opened or marked ready, with no reviewer requested |
| `review_requested` | a reviewer or team is asked to review |
| `ready_to_merge` | a reviewer approves it (needs the `pull_request_review` event) |
| `merged` | it is merged |

Rules:

- `draft`, `open`, `review_requested` and `ready_to_merge` move every linked issue.
- `merged` moves only issues linked with a closing keyword.
- If `merged` is missing from the setting, a merge moves closing-keyword issues to the team's
  first `completed` state. Set `"merged": null` to turn that off.
- An issue that is already completed or canceled is never moved, so a late event cannot reopen
  it.
- A closed pull request that was not merged moves nothing.
- A rule that points at a deleted state is skipped.

**Who made the change.** The connector's changes are made by a system user called "GitHub"
(id `system-github`, `users.kind = "system"`). The server creates it on the first webhook
event. It has no email and no token, cannot sign in, and is not counted as a member. The
server refuses to assign it or subscribe it to an issue, from any client, and never notifies
it. People who follow an
issue are notified as usual when GitHub moves it.

## Server setup

In **Settings › Connectors**, choose **Connect GitHub**. On a new server
a workspace admin registers a private GitHub App using GitHub’s
[manifest flow](https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest).

1. Enter the GitHub organization that owns the repositories, or leave it blank for personal repositories.
2. On GitHub, confirm the app and authorize your account.
3. Choose repositories on GitHub. Return to Tangent and click **Refresh** under **Repository access**.

Registration belongs to this workspace. Other members authorize their own accounts.
The default app requests read access to repository metadata, issues, pull requests and checks.
Use **Manual setup** for an existing app, Enterprise hosts or features requiring broader permissions.
The server encrypts the private key and secrets. Back up its encryption key with the database.

A loopback server disables webhook delivery. **Refresh** fetches installations and their
repository lists. Live PR and issue events require a GitHub-reachable HTTPS server.
Set `TANGENT_PUBLIC_URL` before registration on a hosted server. The generated app registers
`/account/identities/github/callback` for personal access and `/api/agent/connectors/callback`
for [agent access](mcp-connectors.md). Grant each separately.

Without a registered app, a server-wide secret still works for github.com webhooks:

```sh
export TANGENT_GITHUB_WEBHOOK_SECRET='<a long random string>'
export TANGENT_PUBLIC_URL='https://tangent.example.com'
tangent-server
```

Generate the secret with, for example, `openssl rand -hex 32`. Keep it out of the repository.

`POST /api/github/webhook` then:

- answers 503 to every request if no secret is set; it never accepts unsigned deliveries;
- answers 401 if `X-Hub-Signature-256` is missing or does not match the HMAC-SHA256 of the body;
- handles `installation`, `installation_repositories`, `pull_request` and
  `pull_request_review`, and answers 200 to `ping` and to any other event (ignored);
- answers 500 if applying the event failed. GitHub shows this in the app's delivery log and
  you can redeliver from there. Redelivery is safe: the same event again changes nothing, and
  an event older than the last one applied for that pull request (by its `updated_at`) is
  ignored, so it cannot roll an attachment back from `merged` to `open`.

## Register the GitHub App manually

1. In GitHub, open your organization's **Settings → Developer settings → GitHub Apps → New
   GitHub App**. (For a personal account: your own **Settings → Developer settings**.)
2. **Name:** for example "Tangent (example.com)". **Homepage URL:** your Tangent URL.
3. **Webhook:** turn it on.
   - **Webhook URL:** `https://<your-tangent>/api/github/webhook`. It must be reachable from
     the internet. For local testing, a tunnel such as `cloudflared` or `ngrok` works.
   - **Webhook secret:** the same value as `TANGENT_GITHUB_WEBHOOK_SECRET`.
4. **Repository permissions:**
   - **Pull requests:** Read-only
   - **Contents:** Read-only (for `push`, commit linking)
   - **Checks:** Read-only (for `check_suite`, ready to merge)
   - **Deployments:** Read-only (for `deployment_status`, deploy previews)
   - **Issues:** Read-only (for `issue_comment`, previews that deploy bots post on pull requests)
   - **Metadata:** Read-only (GitHub requires it)
   - Nothing else. Each extra permission is optional: without it, that feature stays off.
5. **Subscribe to events:**
   - **Pull request**
   - **Pull request review.** This is needed for reviewers, the `approved` and
     `changes_requested` states and the `ready_to_merge` rule. Without it, everything else
     still works.
   - **Push** (commit linking), **Check suite** and **Check run** (ready to merge; with Checks
     read, `pending` comes from `check_run` created, because `check_suite` requested goes only
     to the app that owns the suite), **Deployment status** and
     **Issue comment** (deploy previews), each optional.
   - **Member**, **Membership**, **Organization**, **Team** and **Repository** (Reviews on
     private repositories): each drops the cached answers about who can read a repository
     that it touches, so someone removed on GitHub loses its pull requests at once instead of
     when the answer expires. Membership, Organization and Team need the organization
     permission **Members: Read-only**; Member and Repository come with Metadata.
   - `installation` and `installation_repositories` are sent to every app automatically; there
     is no box to tick for them.
6. **Where can this app be installed:** "Only on this account" is enough for one organization.
7. Create the app. Then, on the app's page:
   - **Private keys → Generate a private key**: paste the downloaded `.pem` into Tangent.
   - **Client secrets → Generate a new client secret** (github.com): with the client ID, it lets
     members connect their GitHub accounts in the browser. Add
     `<your-tangent>/account/identities/github/callback` as the app's callback URL.
   - For linkbacks, closing pull requests and autolinks, raise these permissions: **Pull
     requests: Read and write**, **Contents: Read and write** (commit comments), **Issues: Read
     and write**, and **Administration: Read and write** only if you want Tangent to create
     autolinks for you. Code access (diffs, files) needs Contents and Pull requests read.
8. Open **Install App**, choose the organization, and pick **All repositories** or **Only
   select repositories**. The installation then appears in Tangent.
9. Open a pull request whose branch contains an issue identifier, for example
   `you/tng-1-test`, and check that the issue shows it. The app's **Advanced → Recent
   Deliveries** page shows each delivery and Tangent's answer.

## Linking rules (codehost.rs)

The rules below are host-independent (`server/src/codehost.rs`), so a GitLab connector can reuse
them.

- **Keywords (GIT-10, GIT-11).** Closing words (`fixes`, `closes`, `resolves`, `completes` and
  their forms) link and complete on merge. Contributing words (`part of`, `contributes to`,
  `towards`, `implements`, `addresses`) link and follow the pre-merge rules but never complete.
  Reference words (`ref`, `refs`, `references`, `relates to`, `related to`, `see also`) link
  with no status change at all. Keywords count in the title and description; a bare identifier
  counts in the branch and title. `metadata.link` is `closes`, `contributes`, `mentions` or
  `references`.
- **Skip (GIT-12).** `skip TNG-12` or `ignore TNG-12` in the title or description blocks linking
  and automation for that issue, even when the branch names it, and removes a link made before.
- **Several pull requests (GIT-14).** An issue follows the least advanced of its open and merged
  pull requests (draft < open < review requested < ready to merge < merged), so it completes
  only when the last one merges, and only if one of them closes it.
- **Commits (GIT-15).** `push` events: a commit whose message carries a keyword is attached as a
  `commit` attachment. Closing and contributing commits start an issue that has not started
  (the team's first started status); a closing commit on the default branch completes it.
- **Releases.** A merged pull request whose merge commit is a release's commit SHA adds the
  issues it closes or contributes to to that release. A `push` to the `branch` a release
  pipeline follows (`release_pipelines.branch`, and `repository` when set), or a successful
  production `deployment_status` of that branch, records the head SHA on the pipeline's release
  (a continuous pipeline makes a completed release named after it) and adds the issues the
  pushed commits close or contribute to, and those of pull requests merged as one of them.
  See [sync-protocol](../sync-protocol.md) › Releases.
- **Suggestions (GIT-18).** With `auto_link` on, a pull request that names no issue is compared
  with open issue titles in active public teams. The initial match uses word overlap.
  When a workspace AI provider is available, it also receives the repository, PR number,
  title, branch, up to 4,000 description characters and up to 150 candidate issue identifiers
  and titles. Its matches can replace pending word suggestions. Provider errors leave the
  word suggestions in place. A score of 0.75 or more, 0.15 ahead of the next, links
  as a mention (`matched: "auto"`); scores from 0.4 are attached as `link: "suggested"`. People
  accept (`mentions`) or dismiss (`dismissed`, hidden and never suggested again).
- **Auto-create (GIT-19).** With `auto_create_team_id` set, a merged pull request with no linked
  issue files one in that team, in its merged status, linked as closing (`auto_created: true`).
  Not when the pull request names an issue to skip, and at most once per pull request URL, even
  when deliveries race.
- **Reviewers (GIT-22).** `metadata.reviewers`: `[{login, avatar_url, team, state}]`, state one
  of `requested`, `approved`, `changes_requested`, `commented`, `dismissed`. A later comment
  does not undo an approval or a change request. Any change request makes the pull request
  `changes_requested`; otherwise any approval makes it `approved`.
- **Previews (GIT-23, GIT-24).** `metadata.previews`: `[{label, url, provider, seen_at}]` from
  successful `deployment_status` events, bare URLs on Vercel, Netlify, Cloudflare Pages or
  Amplify hosts in a bot's comment, and Markdown links whose label ends in "Preview" (any host)
  in the description or any comment. A preview nobody refreshed for 30 days is dropped. A
  deployment counts only for a non-production environment (a name with "preview" or "staging"
  always counts; production, prod, live or GitHub's `production_environment` never do), and a
  merged pull request's head commit deployed after the merge is ignored.
- **Ready to merge (GIT-26).** `check_suite`/`check_run` are kept per suite and run in
  `metadata.check_suites` for the head commit (`checks_sha`), and `metadata.checks` sums them:
  `failure` if any fails, `pending` if any is running, `success` only when all pass. A push of a
  new head commit resets `checks`, `check_suites` and `mergeable_state` to null, and results for
  an older commit are ignored. An approved pull
  request counts as ready to merge unless checks are pending or failing (or GitHub reports it
  blocked); the `ready_to_merge` rule applies only while a `review_requested` rule is set.
- **Merge queues (GIT-28).** A pull request closed with the merge label (default
  `tangent-merged`) counts as merged (`merged_by_queue: true`).
- **Target branches (GIT-29).** `github_pr_states.branches`:
  `[{"pattern": "staging", "states": {"merged": "<state id>", "open": null}}]`. The pattern is a
  regular expression matched against the whole target branch; the first matching rule that
  names a stage wins, `null` is "no action", stages it leaves out use the team's rule.
- **Automation events (GIT-32).** Pull request activity in repositories listed in
  `automation_repos` (`owner/name` or `*`) is kept in `codehost_events`, read with
  `GET /api/codehost/events?after=<id>` (admins), and kept for 90 days. Events read like `pull_request.opened`,
  `pull_request.merged`, `pull_request.labeled` (plus `pull_request.labeled.label` with the
  label's name), `review.approved`, `push.commits_linked`. No automation engine consumes them yet.

Workspace settings: `GET`/`PUT /api/codehost/settings` (`auto_link`, `auto_create_team_id`,
`automation_repos`, `merge_label`; admins change them). The Mac app shows them in Settings ›
Integrations › Pull request linking, and the branch rules in each team's settings.

## The app client (github_app.rs)

- **Hosts.** One app per host: github.com, an organization's `*.ghe.com` domain (GitHub
  Enterprise Cloud; set up once per organization; if the organization has an IP allow list, turn
  on "IP allow list configuration for installed GitHub Apps" or allow the server's outgoing
  address) or a GitHub Enterprise Server host (`https://<host>/api/v3`). Enterprise Server gets
  webhook linking and status rules only: commits are not linked and nothing is posted back.
- **Calls.** The app's JWT (RS256, nine minutes) is traded for an installation token
  (`POST /app/installations/{id}/access_tokens`), cached until a minute before it expires. Every
  call goes through the outbound guard and retrying client (`outbound.rs`), and marks the
  host's connection healthy or failing in the integration directory.
- **More organizations.** Each organization that installs the app links pull requests. Commit
  linking follows one organization: the first installed, or the one an admin picks ("Use for
  commits").
- **Who sees the settings.** `GET /api/github/app` and `GET /api/github/settings` are for
  members; guests get 403. Admins see every installed repository (they manage them, as in
  the settings); members see the public repositories and the private ones the workspace
  opened to code access, which is what they need for linking and reading code. Changing anything
  stays admin-only.
- **Code access.** Off for every repository until an admin turns it on
  (`PUT /api/github/code-access {repo, enabled, host?}`); then
  `GET /api/github/code/diff?repo&number` and `/code/file?repo&path&ref` read through the app, and
  a pull request row on an issue can show its changes. Settings name each repository with its
  host: `code_access` is a list of `{host, repo}` (`github.com` or a ghe.com domain), so the same
  `owner/name` on two hosts is two settings. Settings saved before name github.com.
- **Linkbacks.** Once a pull request or commit links an issue, Tangent comments on it with the
  issue's key, title and description, once per link. Private teams' issues are skipped unless an
  admin includes them, and then the comment carries the key only. A link is recorded as posted
  only once GitHub took the comment; a failed POST is tried again by the background loop (every
  minute and after each write) after 1, 4, 16, 64 … minutes, six tries at most, and never twice
  once posted. Nothing is retried while linkbacks are off.
- **Closing pull requests.** A person canceling an issue or marking it a duplicate closes its open
  pull requests linked as closing or contributing, unless one also serves another open issue.
  Completing an issue, references and automatic cancellations close nothing.
- **Autolinks.** Settings lists one autolink reference per team prefix (`TNG-` →
  `<server>/issue/TNG-<num>`, which opens the app); "Create them for me" adds the missing ones to a
  repository (`POST /repos/{repo}/autolinks`).
- **People.** A pull request whose author connected their GitHub account is written as that
  person. Linking an unassigned issue through the pull request's text makes them the assignee.
- **`TEAM-NEW`.** `TNG-NEW` in a pull request's description (with or without a keyword before it:
  `Fixes TNG-NEW`) files a started issue in that team, assigned to the author and linked, when the
  pull request names no issue. With **Draft issues with AI** on and an AI provider connected, the
  workspace's model then writes its title, description, labels, project and milestone. A draft
  that fails (the model is down) is tried again after 1 and 4 minutes, three tries in all.

## Reviews (reviews.rs)

Each member's Reviews list (`pull_requests` rows, `docs/sync-protocol.md`) comes from their own
GitHub sign-in, and from what webhooks and the app's backfill say about repositories opened to code
access.

- **Your own sign-in** (`reviews/personal.rs`). The server lists the open pull requests that wait on
  you, that you wrote and that you reviewed, in every repository you can see, and your last 20
  finished ones: right after connecting, every five minutes, when Reviews is open
  (`POST /api/reviews/refresh?mine=1`), and one at a time after you act on it. GitHub gives up after
  ten seconds, so a search asks for ids only and the details follow in chunks of 15. The rows are
  yours alone. Later reads announce what a webhook would have: a review request, a verdict, a
  comment, checks that failed. `GET /api/reviews/setup` has `sync: {at, code, message}`; a read that
  fails changes nothing on the list.

- **Private repositories and the access cache.** A person sees a private repository's pull
  requests only while GitHub's answer that their account can read it is current. The answer
  comes from `GET /repos/{repo}/collaborators/{login}/permission` through the app and is kept
  in `github_repo_access`:
  - an *allowed* answer counts for **1 hour** and is checked again 10 minutes before it
    expires, so people who keep access see no gap;
  - a *denied* answer (404, or no role) counts for **10 minutes**;
  - an expired answer counts as no: the server tick drops it, deletes the rows it allowed
    (delete ops reach the person's apps) and checks again; the rows come back if GitHub still
    says yes;
  - `member`, `membership`, `organization`, `team` and `repository` webhooks drop the answers
    they touch at once (a repository going private or public also updates its pull requests),
    then check again.
- **Requesting reviewers** (`POST /api/reviews/{id}/reviewers` `{logins}`) acts as the
  person, with their GitHub user-to-server token (as the pull request view does), and only
  when GitHub would let them: the author, or someone with triage, write, maintain or admin on
  the repository (checked through the app first). Otherwise 403, and without a connected
  account 403 "Connect GitHub in Settings …". The
  app's token is never used to ask on someone's behalf. The audit entry records `as: user`.
- **Reviewer suggestions** (`GET /api/reviews/{id}/reviewers`) on a private repository list
  everyone with a linked GitHub account who can read it; people without a current answer
  (for example because they never turned personal reviews on) are checked when asked.
- **Webhook robustness.** The Reviews part runs after the delivery's main handler has
  committed. If it fails, the delivery still answers 200 (with `reviews: {error, retry}`), so
  GitHub doesn't redeliver and run the main handler again; the delivery is queued as a
  `review_jobs` entry and applied by the background jobs, with backoff, once it succeeds.

## The pull request view (pr_detail.rs)

The apps open a pull request (from its row on an issue) in their own view. The server reads it
from GitHub on each open and stores nothing: `GET /api/github/pr/{owner}/{repo}/{number}`
returns the pull request, the conversation (comments and submitted reviews in time order),
inline threads with replies and reactions, checks (overall and each, with whether it is
required), merge readiness, the repository's labels, a native or inferred stack and the risk score.
Writes are `POST …/comments`, `POST …/review-comments` (`{body, in_reply_to}` or `{body, path,
line, side?}`), `POST …/reactions` and `DELETE …/reactions` (`{comment_id, kind, content}` or
`{comment_id, kind, reaction_id}`: takes back my own reaction; `{removed: false}` when I had
none), `POST …/reviews` (`approve`, `request_changes`, `comment`), `PUT …/merge` (`{method?,
bypass?, merge_numbers?}`) and `PUT …/labels` (`{add, remove}`).

- **Stacks.** On a native GitHub stack, show the open PRs up to and including the
  current one. Pass the reviewed `stack.merge_numbers` as `merge_numbers`. A missing
  or changed list returns 409. For a pending merge, poll `GET …/merge-async/{uuid}`
  to check progress. Inferred branch chains support navigation and merge one PR at a time.

- **Paging.** Conversation comments, reviews, review comments and the repository's labels
  follow GitHub's `Link: rel="next"` pages (100 each), up to 1,000 items per list, so busy pull
  requests show everything. Only pages on the same API host are followed.
- **Diff lines.** `GET /api/github/code/diff` also returns `rows`: the diff parsed into
  `{kind, text, path, old_line, new_line, commentable, line, side}`. File headers (`index`,
  `---`/`+++`, mode changes, `rename from`/`to`, `similarity index`, `Binary files … differ`)
  are `header` rows and never `commentable`. A new thread (`POST …/review-comments` with a
  `path` and `line`) is checked against the pull request's changed files first and refused with
  422 and a plain reason when the line isn't in the diff on that side, the file is binary or
  only renamed, or the file isn't in the pull request.

- **As whom.** Connecting GitHub keeps the person's token (a personal connection, provider
  `github_user`, sealed; one from the app's OAuth client is refreshed with its refresh token when
  it expires). Calls then act as that person, so GitHub applies their
  permissions. Without one, Tangent reads as the app installation and only comments and
  review-comment replies are posted, by the app, ending with "— <name> (via Tangent)".
  Verdicts, merges, labels and reactions need the person's own account.
- **Who.** Members, never guests. With their own sign-in, wherever GitHub lets them; otherwise
  repositories with code access (not GitHub Enterprise Server). The guide, which sends the code to
  the workspace's AI, always needs code access.
- **Refusals** say what to do and carry a `code`: `github_not_connected`, `github_sign_in`,
  `github_no_access`, `github_sso`, `github_scope`, `github_rate_limited`, `github_offline`.
- **Merging.** One GraphQL query reads `mergeStateStatus`, `reviewDecision`, the checks and
  `viewerCanMergeAsAdmin`. A blocked pull request answers 409 with the unmet requirements and
  `can_bypass`; the same call with `bypass: true` merges when GitHub lets that person bypass.
  The method is the person's `merge_method` setting when the repository allows it, else the
  repository's default for them, else the first allowed one; `ask` makes them pick.
- **Stacks** are inferred from branches (the pull request whose head is this one's base, and
  the one based on this one's head) and merge one by one.
- **Metadata blocks.** `<!-- tangent:extension {"version":1,"plugins":[…]} -->` (or the
  `linear:extension` form) in a description, review or comment carries `onBehalfOf` (the agent
  that wrote it for a person) and `riskScore` (levels 1-4, up to eight reasons and areas,
  validated strictly). A comment that holds only a block is hidden unless it says
  `"visible": true`.

## The diff tab (pr_changes.rs)

The PR view's **Changes** tab reads a pull request's files from GitHub on each request, with the
same access rules as the PR view (members only, code access on, the person's own token when they
connected one). Nothing is stored.

- `GET /api/github/pr/{owner}/{repo}/{number}/changes[?from=&to=&host=]` answers the unified
  diff (`application/vnd.github.diff`), the pull request's commits, its base and head SHAs, and
  the repository's `.gitattributes` at the head (null when there is none). With `from` and `to`,
  two of the pull request's own commits, the diff covers that run of commits through GitHub's
  compare API, from the first commit's parent to the last. Other commits are refused (400), so
  the endpoint can't compare arbitrary refs. Diffs over 8 MB are cut and marked `truncated`.
- `GET /api/github/pr/{owner}/{repo}/{number}/blob?path=&ref=[&host=]` answers one file's bytes
  at a commit, for previews: at most 10 MB, served as a download with `nosniff` and a content
  type from a short list (images, fonts, PDF, audio, Markdown). Like the changes endpoint, it
  reads only this pull request: `ref` must be its head, its base, one of its commits or a parent
  one starts from (full or short SHA), and `path` a file it changes (or a renamed file's old
  path); anything else is 400 and nothing goes to GitHub. Bodies are read only up to their limit
  (8 MB for diffs, 10 MB for files): what lies past it is never read.

The apps parse the diff themselves (TangentKit `DiffModel.swift`, `GitAttributes.swift`,
`CodeSyntax.swift`):

- **Line totals** count implementation files only. A `[*]` marker beside them opens the full
  count when tests, docs, generated files or assets changed too.
- **File categories** come from `.gitattributes`: `review-implementation`, `review-test`,
  `review-documentation`, `review-generated`, `review-agent-guidance`, `review-localization`,
  `review-assets`, and GitHub's `linguist-generated` and `linguist-documentation`. `attr` or
  `attr=true` adds a category; `-attr` or `attr=false` removes it; later lines win. Built-in rules
  for lock files, test folders, Markdown, strings files and media come first, so a repository's
  own lines override them.
- **Display options**: unified or split (⌘B; split needs a diff area 960 points wide), structural
  highlighting (the tokens that changed inside a line), group files by folder or file type, hide
  tests, hide generated.
- **Commits**: the commit menu narrows the diff to a run of commits. Comments and reviews still
  apply to the whole pull request, and only lines that exist in the whole pull request's diff
  take a new comment.
- **Previews**: images, fonts, PDFs and audio show before and after; Markdown shows rendered, with
  "Show diff" for the text. Symbolic links are listed as files, with where they point.
- **Jumps**: ⌘P lists the files and ⇧⌘E the functions and types the diff touches, in the command
  menu.
- **Code theme** (Settings › Code & reviews): a syntax theme for light mode and one for dark mode
  (Tangent, Quartz, Ember, Colorblind), text size, line spacing, the theme's own background
  (themes that have one) and diagonal lines on added and removed lines (Tangent and Colorblind).

## Branch format and Code & reviews preferences (git_branch.rs, account.rs)

- **Branch format (workspace).** Admins pick the pattern copied branch names follow in Settings ›
  Integrations › GitHub › Branch format (`PATCH /api/workspace {"git_branch_format": "…"}`, null
  for the default). Variables: `{{identifier}}` (`tng-12`), `{{title}}` (a slug) and
  `{{username}}` (the person's handle). The default is `{{username}}/{{identifier}}-{{title}}`.
  Names are lower case and git-safe, separators collapse, and the title is cut at a word so the
  name stays within 60 characters. Include `{{identifier}}` so pull requests on the branch link
  back. The synced `workspace` row carries the format, and the API answers it as
  `Organization.gitBranchFormat`, with `Issue.branchName` following it (the caller's handle).
- **Code & reviews (personal, `user_settings`).** Git attachment format (title, or title and
  repository), moving an issue to its team's first started status when its branch name is
  copied or it is opened in a coding tool or copied as a prompt (hold ⌥ to skip once; already
  started and closed issues never move), where pull requests open (Tangent, GitHub or Graphite)
  and custom tool links (`https`/app URLs with `{{prompt}}`, `{{issue.identifier}}`,
  `{{issue.title}}`, `{{issue.url}}`, `{{issue.branchName}}`, `{{project.name}}`, `{{workDir}}`).
- **Custom script (Mac only, never synced).** The Mac app runs one local command from
  `~/.tangent/coding-tools.json` (`{"openIssue": {"path": "/abs/exe", "args": […], "env": […],
  "workDir": "/abs/dir"}}`). Arguments are an argv array with the same `{{variables}}`, never a
  shell string; only the listed `TANGENT_*` variables are added to the environment
  (`TANGENT_PROMPT`, `TANGENT_ISSUE_IDENTIFIER`, `TANGENT_ISSUE_BRANCH_NAME`,
  `TANGENT_PROJECT_NAME`, `TANGENT_WORK_DIR`, `TANGENT_ISSUE_TITLE`, `TANGENT_ISSUE_URL`).

## GitHub Issues sync (github_issues.rs)

GitHub issues and Tangent issues kept in step through the GitHub App (GIT-35 to GIT-38). Not on
GitHub Enterprise Server; github.com and `*.ghe.com` both work.

- **Linking repositories.** Settings › Integrations › GitHub Issues: an admin (the workspace's
  "manage integrations" permission) links an installed repository to a team, **one-way**
  (issues opened on GitHub get a synced copy in the team) or **two-way** (issues created on
  either side get a synced copy on the other). Several repositories may feed one team one-way;
  a team has one two-way repository, and "Edit link…" moves it to another repository later. A
  repository syncs with one team. Only issues opened after the link sync; older ones come in
  with the GitHub importer.
  `GET /api/github/issue-sync`, `POST /api/github/issue-sync/mappings`
  `{host?, repo, team_id, direction}`, `PUT …/mappings/{id}` `{repo?, direction?}`,
  `DELETE …/mappings/{id}`. Each change is audited as `integration.github_issue_sync_changed`.
- **Fields, both ways** (for both directions; the direction only decides where new issues come
  from): title, description (body), status (open; closed as completed → the team's first
  completed status; closed as not planned → its first canceled one; reopened → its first
  unstarted one), assignee (through each person's connected GitHub account; a GitHub assignee
  with no account is left alone), labels (missing ones are made as team labels), priority (as a
  `priority: urgent|high|medium|low` label) and the sub-issue tree (GitHub's `sub_issues`
  webhook and API; a parent that isn't synced leaves the child without one on the other side).
  Each link keeps the GitHub values last seen, so only what changed on one side is written.
- **Comments.** Every synced issue gets one thread, started by the GitHub user. GitHub comments
  arrive in it (as the person whose GitHub account wrote them, or with the GitHub login); replies
  in it post to GitHub signed with the author's name, and edits and deletes follow. Other
  comments stay in Tangent. Replying in the thread needs a connected GitHub account.
- **Banner.** `GET /api/github/issue-sync/issues/{id}`: the repository and number, the direction,
  and the last sync error (GitHub's refusal), which the issue's banner shows until the next
  change goes through or both sides agree again.
- **Moves and transfers.** A synced issue moved to another team keeps syncing with its
  repository. A GitHub issue transferred to another repository (`issues.transferred`) takes its
  link and attachment along; when the new repository is linked to another team, the issue moves
  to that team.
- **Stopping.** Removing the issue's GitHub link (its attachment, source `github`, external id
  `owner/name#number`) stops the sync both ways.
- **Loops.** The sync writes with the connector client id `github-issues` (only the server can;
  `store::CONNECTOR_IDS`) as the GitHub system user or the matched person, and never sends those
  writes back. Deliveries sent by the app's own bot (`<slug>[bot]`) and comments signed
  "(from Tangent):" by a bot are skipped.
- **Webhook events** to enable on the app: Issues, Issue comments and Sub-issues, and the app
  needs read and write access to Issues.

## Not covered yet

- GitHub Issues sync: GitHub Projects' custom statuses are not read (as on the reference
  product); milestones don't sync.
- A suggestion someone accepts moves the issue from the pull request's next event on, not at once.

## For implementers

The connector is `server/src/github.rs`. `server/tests/github.rs` drives it with the payloads in
`server/tests/fixtures/github/`, signed at test time with a freshly generated secret. Those
payloads are small, hand-written examples, not copies of GitHub's documentation.
