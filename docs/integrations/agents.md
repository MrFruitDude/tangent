# Agents that work in issues

Outside agents join the workspace as their own app user. You hand them work the way you hand it
to a teammate: delegate an issue, pick them as assignee, or @mention them in a comment or a
description. Each run is an agent session on the issue. It shows what the agent is thinking and
doing, its plan, its links, and any question it is waiting on. Its answers are replies in the
session's thread.

This page covers agents that answer, research or change things outside Tangent. Coding agents
that open pull requests use the same protocol (see `docs/integrations/github.md` for how their
pull requests link back).

## Install an agent

1. The vendor registers an OAuth app with Tangent and gives you its install link.
2. A workspace admin opens the link and approves it as an agent. The consent page asks which
   teams the agent can work in, and whether people can delegate issues to it
   (`app:assignable`), mention it (`app:mentionable`), or both.
3. The agent appears in mention and assignee menus for those teams only. It never sees other
   teams' issues.

Admins uninstall an agent in Settings › Agents. Its sessions that are still running end with a note
saying so, its delegations are cleared, and its tokens stop working.

## Agents you mention

Mention the agent in a comment or in the issue's description and ask your question. The agent
reads the issue and its comments and answers in the same thread. Reply in that thread to follow
up or narrow the request; the agent gets each reply.

- **Dash0** queries your monitored systems and replies with what it found and a link to the full
  session in Dash0. It has read-only access: it can't create issues, change status or reassign.
- **Solo** searches your codebase and docs and replies with the answer for you to review.
- **Sentry Agent** asks each person to link their Sentry account once, runs Seer on the Sentry
  issue, and replies with the root cause. Ask it in the thread to open a fix.
- **Minds** proposes a study for the audience you name and waits for you to reply `run`. It then
  replies with a verdict, quotes and a link to the full study. It only reads the issue.
- **Coco by Cotera** picks and runs its tools (search, enrichment, review analysis) and replies
  with a summary.
- **Reflag** creates feature flags named for the work and changes who has access when asked. It
  also posts access changes made in Reflag as comments.
- **Stilla** brings in meeting context, breaks work into sub-issues and drafts pull requests. It
  also files and updates issues from decisions in recorded meetings.

## Agents you delegate to

Delegate the issue, or pick the agent as assignee. You stay the assignee and the agent becomes
the delegate, so the issue stays in your issues. The issue's title and description are the
request.

- **SpecStream** restates the request with a price cap and waits. Reply `yes` to start it. Any
  other reply is a new request with a new price, and a second `yes` starts nothing. Results come
  back with each value linked to the page it was read on.
- **Camber** links its session, posts progress and a completion notice, and carries on in the
  same session when you follow up.
- **POD Benchmark** compares print-on-demand suppliers for the product, cheapest first, and links
  the full comparison. If a product link is ambiguous, it asks which product you mean.
- **ChatPRD** rewrites the issue as a spec, adds sub-issues per discipline with done criteria,
  and points out what is missing.
- **Sanity Content Agent** drafts the change in Sanity and asks before publishing.
- **Pixelesq** builds the website change, shares its plan and progress, and links a preview on
  the issue.
- **TierZero** routes the issue to the runbook for its label (or a general session), investigates,
  and replies with findings and a patch.
- **TerraLab** answers location requests with figures, source and license, a map and download
  links, without editing the issue.
- **CellCog** streams its thinking, asks in the session when something is unclear, and replies
  with the documents, decks or media as links.
- **Panaptico** makes the infrastructure change, records it in a change-record page on the
  issue, and resolves the issue. It also files an issue per exposed instance, each with a
  vulnerability page.

## Agents that follow issue changes

These agents watch issue changes through their webhook and act without being asked.

- **Testifly** starts a session when an issue moves to In Review. It generates and runs
  end-to-end tests, heals broken selectors, and says which tests to update or add. It posts the
  run summary as a project update.
- **Jellyfish Agent** asks the assignee about their experience when an issue moves to Done. It
  sorts the answer into a theme and can file a follow-up issue delegated to a coding agent. It
  keeps a weekly summary page in the project.

## For developers

Agents use the agent API (`agentActivityCreate`, `agentSessionUpdate`,
`agentSessionCreateOnIssue`) and receive signed `AgentSessionEvent` webhooks; see
`docs/sync-protocol.md` (agent sessions) and `server/src/agent_apps/`. Each listing above has a
conformance scenario in `server/tests/directory/agents_task.rs`.

`agentActivityCreate` takes an optional `id` (a UUID) so an agent can retry an
activity safely: the same id again is refused with "an agent activity with this id already
exists" before anything is written (no second thread comment), and `agentActivity(id)` reads
the first one back. Doop's result outbox works this way (`doop.md`).
