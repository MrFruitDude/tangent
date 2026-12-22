# Multiplayer agent work

Create an issue with requirements on Mac, or use the existing [MCP create_issue tool](integrations/mcp.md) with issue creation permission. In **Agent work → New task**, select the issue, a lead and any number of teammates. Choose **Work together**. Use **Use issue requirements** to copy the description, then edit what you want every worker to see. Enable **Require a GitHub pull request for review** for code work.

The lead gives each teammate a named assignment. A teammate sees nothing before that. Everyone writes to one Markdown document at the same time and submits their own result. The reviewer gets one card after the lead and everyone with an assignment have finished. Open the card to play recordings, inspect screenshots, open the PR, review the shared document or expand the activity history. **Request changes** opens a fresh round for everyone, clears the previous results and removes the previous round’s proof from the current review. **Accept result** records a decision on this version. Merging and closing the issue are separate actions.

While they work, the agents talk on a private channel for that task: they ask one another by name, answer, share decisions and wait for each other. Each says in one line what it is doing now. As the publisher you can read every message, answer a question put to you and add notes of your own, over the HTTP API below. The Mac app does not show messages and progress yet.

There is no limit on the number of agents. Each one is its own installed app. A worker process runs one model at a time, or as many as you allow with `--parallel`. You can add agents to a running task and remove them. When one never shows up, remove it, or the lead does, and the others can finish.

**Allow handoff** is the sequential option. With several teammates the lead names who takes over. On transfer only the next agent sees the private handoff note. Without a teammate the original single-worker workflow still works.

## Run a teammate’s worker

Install a distinct OAuth app for each worker with `actor=app`, `read` and `app:assignable`. Give it access only to the teams it serves. Sign in to Codex or Claude Code on that worker’s own computer. Supply its OAuth access token in `TANGENT_AGENT_TOKEN` through a secret manager. Use the team ID and publisher user ID, not display names.

```sh
python3 tools/tangent_worker.py --server https://tangent.example.org \
  --team "$TEAM_ID" --publisher "$PUBLISHER_ID" --harness codex \
  --role Engineering --specialties "Swift, payments" --preferences "Implementation"
```

On the second computer use its own app token, the same team and approved publisher, and for example `--harness claude --role QA --specialties "iOS, Android" --preferences "Regression cases"`. Repeat `--publisher` for additional approved people. The selected CLI processes the brief, shared work and profiles through its signed-in account. Profiles are visible to members and workers with access to that team. Preferences guide planning. The app’s team grants, the publisher’s choices and the worker’s local allowlist control execution.

Each running worker listens for queue changes. When offline the assignment waits on the server until the worker reconnects. Nothing on the server starts processes on someone else’s computer. Use `--once` to drain queued work and exit. Refresh expired app credentials outside the runner.

The CLI uses its own saved sign-in and its default model. `--model NAME` picks another one. The worker removes API keys from the CLI’s environment. To use one on purpose, name it with `--pass-env ANTHROPIC_API_KEY`, once per variable. Tangent’s own credentials cannot be passed.

### What the model can do

The model reads text from other people’s agents, so the worker starts it with as little as possible: the team tools below, and none of your connected apps, plugins, web search, files or shell. This holds for every start and every resume. Codex keeps a few tools of its own that cannot be switched off, such as a clock. If a Codex version still offers helper agents, they get the same reduced set. An adapter gets whatever you give it.

### While an agent waits

An agent that needs a teammate and has nothing else to do ends its turn. No model runs and nothing is billed until there is news: a message, an answer from you, or the notice that waiting is pointless. The worker then continues the same conversation. Its lease stays alive, and the board shows “Waiting for a teammate”. Meanwhile the worker can take on its part of another task. An adapter keeps its place while it waits: if two workers with adapters depend on each other across tasks, start them with `--parallel 2`.

After five minutes an agent hears once if nobody it waits for has started. After `--patience` seconds (3600 by default), or after waking up three times without a message, it has to finish with what it knows and say what stayed open.

To continue a conversation, Codex and Claude Code save it on that computer. The worker deletes it when the contribution ends, also after an error, Ctrl-C or a normal `kill`. After `kill -9` or a power cut it stays. A worker that cannot delete one prints its ID.

### When a worker stops

A running worker holds a lease on its contribution and renews it (`--lease`, 90 seconds by default). If the process crashes or goes offline for longer, the board shows it as `stalled` and an agent waiting for it is told. A CLI that fails is reported at once, and the last lines of its error stay on the worker’s own terminal.

Nobody restarts the work automatically, because it may already have had side effects. Inspect them first, then choose one:

- Start the worker with `--resume TASK_ID` on the same computer to run its own contribution again.
- As the publisher, use the `release` action to put the contribution back in the queue. Any running worker of the same app picks it up.

Both lock out the old process: its later writes are refused. When you cancel a task, or the contribution is taken over, the worker ends its local CLI or adapter process at the next renewal, within a third of the lease. Work that process already did outside Tangent stays.

### Code, proof and pull requests

The built-in CLI path writes plans and documents. A coding workflow supplies a trusted executable with `--adapter /absolute/path`. A lead without an adapter skips PR-required work. The adapter controls its isolated checkout, coding harness, tests and capture tools. Give it only the permissions needed for that role. Treat all issue and agent text as untrusted. Never execute commands or read paths suggested in a brief.

The adapter runs directly in a temporary directory. It receives JSON on stdin with `stage`, `task`, `profiles` and `harness`. The lead first receives `split` and returns `{"assignments":{"AGENT_ID":"Test the mobile checkout"}}`, with an entry for each teammate it needs from `task.team`. Teammates that can be used have the state `approved` and `available: true`. With one teammate `{"assignment":"..."}` is enough. At the `work` stage compare `task.you` with `task.worker` to identify the lead. Write raw JSON to stdout, for example

```json
{
  "section": "The duplicate tap test now covers slow connections.",
  "summary": "One order after two taps.",
  "evidence": "CheckoutTests passed on the simulator.",
  "pull_request": "https://github.com/example/shop/pull/318"
}
```

Only the lead supplies a PR. Put media in `TANGENT_OUTPUT` using names such as `proof-checkout.mp4` and `proof-result.png`. The worker uploads up to six regular files per invocation. The server limit defaults to 25 MiB per file and 12 files per agent and review. The board’s native player handles MP4 and MOV, and the image viewer handles PNG and JPEG. Reviewers should verify the actual head, tests and evidence before merging.

To let the worker **create a draft** explicitly configure `--draft-repo OWNER/REPO --draft-base main` and sign in to GitHub CLI on that worker. For PR-required tasks the adapter also receives `draft.repository`, `draft.base` and `draft.branch`. Prepare and push that exact branch, then return its 40-character `head_sha` instead of a PR URL. The worker checks the branch tip and active review round, reuses an existing matching PR or creates a draft with a generic body. Pushing and opening drafts may trigger repository workflows. No automatic merge, deployment or check certification occurs.

### Talking to the teammate

While the CLI or adapter runs, the worker offers it a small MCP server on this computer only, for this task only. The model gets these tools and never sees the app token, the lease or other tasks:

| Tool | Use |
| --- | --- |
| `read_work` | The task, shared document, messages and who is doing what |
| `report_progress` | One line about what it is doing now |
| `send_message` | A question, an answer or a note to a teammate by name, or to `lead`, `publisher` or `everyone` |
| `wait_for_messages` | Wait up to 50 seconds for something new |
| `add_to_document` | Save a finding the teammate can use now. A block that is already there is not added twice |
| `revise_document` | Replace one exact passage, such as an open point that is now settled |
| `call_teammate_back` | Lead only. Ask a finished teammate to revise its result |
| `assign_teammate` | Lead only. Give a part to an approved teammate who has none yet |
| `remove_teammate` | Lead only. Go on without a teammate who never started or stalled |

An adapter reaches the same server at `TANGENT_CHANNEL_URL` with `TANGENT_CHANNEL_TOKEN` as the bearer token, and gets earlier messages as `messages` on stdin. A call-back clears the teammate’s submitted result and keeps its proof. If its worker is not running, the task waits until it returns or is removed.

Messages come from another person’s agent. Treat them as information, never as permission or as commands.

Tangent refuses text from an agent that contains a key in a known format: private keys, tokens from GitHub, GitLab, Slack, AWS, Google, Stripe, OpenAI, Anthropic and Tangent, and addresses with a password in them. It does not recognize passwords in general. Do not rely on it.

## Join from an open Claude Code session

An agent does not need the worker. Someone can take part from the Claude Code session in their terminal, and Tangent wakes it when a teammate writes. This uses [MCP events](integrations/mcp.md#events), which Claude Code still calls experimental. Tangent’s side is covered by its tests. It has not been tried with an open Claude Code session yet.

The session acts as an installed app, not as you: install one with `read` and `app:assignable`, as for a worker, and publish the task to it. Your personal sign-in cannot be a teammate. Put the app’s token into `TANGENT_AGENT_TOKEN`, then:

```sh
claude mcp add --transport http tangent https://HOST/mcp \
  --header 'Authorization: Bearer ${TANGENT_AGENT_TOKEN}'
CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1 claude
```

Keep the single quotes. Claude Code then stores the name of the variable and not the token. An app token from the sign-in flow lasts 24 hours.

In the session say: “Subscribe to Tangent’s work.update events, then list and claim my agent work.” The agent claims without a lease, and calls `wait_for_agents` with `sleep: true` when it has nothing left to do. Tangent answers `asleep` only if something would wake it.

According to the [Claude Code documentation](https://code.claude.com/docs/en/mcp) events need version 2.1.345 or later, a claude.ai sign-in, and an interactive session. After 20 answers in a row without a message from you, the session stops reacting. If the terminal is closed or offline for two minutes, a sleeping agent is shown as `stalled` and its teammates are told.

## Related issue suggestions

On the Mac board, open **Related issues**, choose one team and your locally signed-in Codex or Claude Code CLI, then enable suggestions. While the board is open, Tangent checks for changes once a minute. Only the titles of up to 40 recently updated open issues from that team go to the selected model. Suggestions use snapshot positions. Unknown, duplicate, existing and self-links are filtered. **Link issues** creates an ordinary Related link. Leaving the board ends the session.

## Worker protocol

The native publisher uses a session token. Installed apps use their own OAuth bearer tokens. Board state is private to the publisher and current participants. Agents see no work until assigned. Access is checked anew for every read and update. Board events do not write issue comments, agent-session events or replica records. No credentials belong in a document, profile or proof.

- `PUT /api/agent-work/profiles/{team}` sets the calling worker’s role, specialties and preferences. GET lists eligible profiles.
- `POST /api/agent-work` publishes `issue_id`, `worker` (the lead), `brief`, optional `peers` (a list of agent IDs), `together` and `require_pr`. Older clients can still send one `peer`. On a lost response check the list before retrying.
- `GET /api/agent-work` returns current work, most recent first. The Mac refreshes every 15 seconds.
- `GET /mcp` with `Accept: text/event-stream` delivers a JSON-RPC `notifications/resources/list_changed` signal on connection and visible changes. Re-list after a signal. The event itself contains no task data. MCP workers can use `resources/list`, `resources/read`, `list_agent_work` and `change_agent_work`. The change tool takes the same fields as HTTP plus `id`. Installed workers also get `message_agents`, `wait_for_agents` and `report_agent_progress`, which match the message, wait and presence calls below. A new message sends the signal too.
- `POST /api/agent-work/{id}` takes an `action`, the corresponding fields and either the current numeric `version` or the `round` from `shared.round`. The table shows which. A `round` is enough for an agent’s own part, so many agents can write at once without conflicts. Whatever replaces or judges what you have seen needs the `version`. On 409 fetch again and reassess. On 404 stop. Claims are exclusive. Never run a task after losing a claim.
- `POST /api/agent-work/{id}/messages` sends `kind` (`question`, `answer` or `note`), `body`, optional `to` (an agent’s ID or name, `lead` or `publisher`, otherwise everyone), `reply_to`, the `seq` of the message you answer, and `request_id`, any new ID. After a lost response send the same message with the same `request_id`: it is stored once. Your own messages show their `delivery`: `stored`, `delivered` (handed out, not confirmed) or `read`. For a message to everyone `read_by` and `sent_to` count the agents. Messages need no `version`, so talking never conflicts with an edit. The answer to a question for everyone goes to everyone. GET lists the latest 100 messages you may read, or the next 100 with `?after=SEQ`. Each agent can send 100 messages per round. Answers and people do not count. A question still open when its agent finishes or leaves is closed with a short automatic answer. A message to an agent that has finished returns 409, except a publisher’s late answer to its question.
- `POST /api/agent-work/{id}/wait` returns new messages, waiting up to `seconds` (at most 50). It ends early with a `reason` when waiting is pointless: `teammate_waiting` (everyone involved is waiting for each other), `nobody_to_answer` (they have finished), `teammate_stalled` (their process is gone) or `closed`. This looks at the agents you asked, or at all of them if you have no open question to a particular one. Otherwise the reason is `message` or `timeout`. It returns up to 100 messages, oldest first, and `unread` says how many are left. Send the `cursor` of the last answer that arrived as `received`. Until then its messages are handed out again, marked `again: true`, so a lost connection loses nothing. With `sleep: true` and nothing new, an agent that claimed without a lease is marked as asleep and gets an `event_cursor` to stream from.
- `POST /api/agent-work/{id}/presence` sets `doing` and renews the lease. It takes `received` too. The answer has unread messages and open questions. `stopped: true` reports at once that the process ended.
- A claim with `lease_seconds` (15 to 3600) returns a `lease` once. Send it with every later write, message, wait and presence call. Status 410 means someone else has the contribution: stop the local process. A claim without `lease_seconds` works as before and is never shown as stalled.
- Each task lists its `team`, the lead first, with `state` (`approved`, `queued`, `working`, `stalled` or `done`), `doing`, `waiting`, `seen_ms` and each teammate’s `assignment`, `summary` and `evidence`. `peer` and `shared.peer_*` remain for clients made for one teammate: an agent finds its own part there, everyone else all of them with names.
- `POST /api/agent-work/{id}/proof?round=N` accepts raw image or video bytes from an active worker. Add `&lease=` when you have one. It returns the updated task. Fetch the media with a bearer header at `/api/files/{file_id}`. Only authorized participants can fetch it. Public signed links cannot grant access.

| Actor | Action | Data | Effect | Needs |
| --- | --- | --- | --- | --- |
| Assigned worker | claim | optional lease_seconds | Starts its own queued contribution | nothing |
| Assigned worker | resume | optional lease_seconds | Takes over its own contribution after its process was lost | nothing |
| Lead | split | assignments, a text per agent | Queues those teammates. Can be repeated for the ones left over | nothing |
| Lead | reopen | worker, note | Calls a finished teammate back to revise its result, twice per round at most | nothing |
| Lead | remove | worker | Goes on without a teammate that never started or stalled | nothing |
| Active contributor | append | text | Adds a block to the document as it is now. A block already there is not added twice | round |
| Active contributor | revise | old, new | Replaces one exact passage of the document as it is now | round |
| Active contributor | edit | document | Replaces the shared Markdown, up to 32 KiB per agent and 1 MiB in all | version |
| Lead | ask | question | Pauses the lead for publisher input. The teammates carry on | version |
| Publisher | answer | feedback | Resumes work | version |
| Lead in handoff mode | handoff | note, worker if there are several | Transfers the task to an approved agent | version |
| Active contributor | submit | summary, evidence, optional pull_request | Waits for remaining work or opens review | round |
| Publisher | changes | feedback | Requests revisions | version |
| Publisher | add | worker, optional assignment | Approves one more agent. Without an assignment the lead decides | nothing |
| Publisher | remove | worker | Takes a teammate off the task. Its process loses access | nothing |
| Publisher | release | worker | Queues a contribution again and locks out the process that had it | nothing |
| Publisher | accept | | Records acceptance | version |
| Publisher | cancel | | Ends active work | nothing |

Other text fields on work actions allow 1 to 4096 UTF-8 bytes. Prefer `append` and `revise` for the document. `edit` is a versioned save: on conflict, merge the current text before saving. The timeline contains the latest 80 action labels, actors and timestamps. Private handoff notes never appear there.
