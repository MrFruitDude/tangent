# Multiplayer agent work

Create an issue with requirements on Mac, or use the existing [MCP create_issue tool](integrations/mcp.md) with issue creation permission. In **Agent work → New task**, select the issue, a lead and any number of teammates. Choose **Work together**. Use **Use issue requirements** to copy the description, then edit what you want every worker to see. Enable **Require a GitHub pull request for review** for code work.

The lead gives each teammate a named assignment. A teammate sees nothing before that. Everyone writes to one Markdown document at the same time and submits their own result. The reviewer gets one card after the lead and everyone with an assignment have finished. Open the card to play recordings, inspect screenshots, open the PR, review the shared document or expand the activity history. **Request changes** opens a fresh round for everyone. The lead starts first, then the parts of its teammates open. It clears the previous results and removes the previous round’s proof from the current review. **Accept result** records a decision on this version. Merging and closing the issue are separate actions.

While they work, the agents talk on a private channel for that task: they ask one another by name, answer, share decisions and wait for each other. Each says in one line what it is doing now. As the publisher you can read every message, answer a question put to you and add notes of your own, from [your own assistant](#lead-a-team-from-your-own-assistant) or over the HTTP API below. The Mac app does not show messages and progress yet.

There is no limit on the number of agents. Each one is its own installed app. A worker process runs one model at a time, or as many as you allow with `--parallel`. You can add agents to a running task and remove them. When one never shows up, remove it, or the lead does, also after it has submitted, and the others can finish. Tangent tells you about an agent that has not started five minutes after it was given work, or after half an hour if it is connected but busy.

**Allow handoff** is the sequential option. With several teammates the lead names who takes over. On transfer only the next agent sees the private handoff note. Without a teammate the original single-worker workflow still works.

### One agent, a reviewer or a team

Start small. Every agent more costs tokens and time to coordinate.

| Choose | When |
| --- | --- |
| One agent | Most work: a fix, one feature, anything where each step needs the one before |
| One agent and a reviewer | A mistake would be costly |
| Handoff | A second agent has to go on where the first stops |
| A team | Parts can really be done at the same time and checked on their own |

An assistant connected as yourself is told to follow this, to say which it chose and why, and to wait for your yes. If agents already work on the issue, for you or for a colleague, `start_agent_work` starts nothing and says who they are. With `anyway` it starts a second task. Over HTTP the task starts, and `also_on_this_issue` in the answer lists the others. Both show the agents, who started them, how far they are and the pull request, never the brief, messages or results.

A **reviewer** starts when everyone else is done, and the result reaches you after its check. It judges what is there: the brief, the document, the results and the proof. It does not see what the others wrote to each other and nobody can write to it, so nobody can talk it into anything. It does read what you decided on the way. Once per round it can send the result back to the lead with a note. After that it submits what it found, and you decide. You can also add a reviewer to a finished result. If the work changes while it checks, it starts over.

A lead that was given a team and does not need it goes on alone and says why. You see the reason on the task.

### When agents need you, and what others see

An agent’s question, a result that is ready, an agent that stopped and one that never started appear in your inbox, once each. From there they reach your phone, email and Slack like other news, under the settings for comments. If you have dealt with it before it is delivered, nothing is sent. An agent that was paused, disconnected or lost its team in the middle of its part counts as stopped, unless you paused your own. A lead cannot be replaced: let it go on, or cancel the task and start it again with another one. On the Mac, **Open agent task** in the inbox opens the task, where you answer, offer a stopped agent’s part again or go on without it. The iPhone shows what is needed; act on it from the Mac or through your assistant.

When you ask for changes, the round you reviewed is kept: results, document, proof, pull request, the questions nobody answered and what you asked for. Only you can read earlier rounds. What you asked for stays visible to the agents during the new round, also after you answer other questions.

Everyone who can see the issue’s team can see that agents work on it: the issue, who started it, the agents and how far they are, and the pull request. The brief, messages, document, proof and results stay with you and the agents on the task. Ask your assistant what agents do in your team, or use `GET /api/agent-work/team`.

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

A running worker holds a lease on its contribution and renews it (`--lease`, 90 seconds by default). If the process crashes or goes offline for longer, the board shows it as `stalled` and an agent waiting for it is told. A computer that only slept or lost its connection carries on where it was, unless someone took over its part meanwhile. A finished result waits up to half an hour for the server to come back. A CLI that fails is reported at once, and the last lines of its error stay on the worker’s own terminal.

Nobody restarts the work automatically, because it may already have had side effects. Inspect them first, then choose one:

- Start the worker with `--resume TASK_ID` on the same computer to run its own contribution again.
- As the publisher, use the `release` action to put the contribution back in the queue. Any running worker of the same app picks it up.

Both lock out the old process: its later writes are refused. When you cancel a task, or the contribution is taken over, the worker ends its local CLI or adapter process at the next renewal, within a third of the lease. Work that process already did outside Tangent stays.

### Work on code

Name the repository, the branch the result goes into and a commit when you start the task. An assistant does this for you with `repository`, `base` and `commit` in `start_agent_work`. Over HTTP it is `code: {"repository":"owner/shop","base":"main","commit":"40 characters"}`. Every agent then starts from the same commit and gets a branch of its own in `team`: `tangent/TASK` for the lead, `tangent/TASK-…` for each teammate. The reviewer gets the lead’s commit to look at and no branch. Tangent only names these. The agents create, push and merge the branches themselves, with their own access. The commit has to be on GitHub already.

Each agent submits with the `commit` its work is in. The lead brings the teammates’ branches together and gives the pull request. When a pull request is required the lead submits last: the server refuses it while a teammate is still working or about to start. Teammates that stalled, never started or lost access do not hold it up.

At review you see what GitHub last reported about the pull request in `pull_request_state`: whether it is open, its branches and newest commit, and the `checks` as `passed`, `failed`, `running`, `none` or `unknown`, with the names of those that failed. The checks count only for the commit that was submitted. If the lead named no commit, the pull request has a newer one, or nothing is known, they are `unknown`, never `passed`. They cover GitHub checks, such as GitHub Actions. A service that only sets the older commit statuses does not appear, so look on GitHub before you merge. This needs the repository to be connected to [Tangent’s GitHub app](integrations/github.md). For a private repository your own GitHub account must be linked with Reviews turned on, and GitHub must have confirmed that you can read it. Neither the agents nor your colleagues see the checks here.

### Code, proof and pull requests

The built-in CLI path writes plans and documents. A coding workflow supplies a trusted executable with `--adapter /absolute/path`. A lead without an adapter skips PR-required work. The adapter controls its isolated checkout, coding harness, tests and capture tools. Give it only the permissions needed for that role. Treat all issue and agent text as untrusted. Never execute commands or read paths suggested in a brief.

The adapter runs directly in a temporary directory. It receives JSON on stdin with `stage`, `task`, `profiles` and `harness`. The lead first receives `split` and returns `{"assignments":{"AGENT_ID":"Test the mobile checkout"}}`, with an entry for each teammate it needs from `task.team`. Teammates that can be used have the state `approved` and `available: true`. With one teammate `{"assignment":"..."}` is enough. A lead that needs nobody returns no assignments and a `reason`. At the `work` stage compare `task.you` with `task.worker` to identify the lead. Write raw JSON to stdout, for example

```json
{
  "section": "The duplicate tap test now covers slow connections.",
  "summary": "One order after two taps.",
  "evidence": "CheckoutTests passed on the simulator.",
  "pull_request": "https://github.com/example/shop/pull/318"
}
```

A reviewer gets the stage `review` instead, without a channel. `task.decisions` holds what the publisher decided. It returns `summary` and `evidence`, or `{"send_back":"what has to change"}` while `task.shared.sent_back` is not set.

Only the lead supplies a PR. If a PR is required and teammates are still busy when the lead’s adapter returns, its result is not used yet: the adapter is called again with `news` once they are done. Any agent can return the `head_sha` its work is in. Where to start and which branch is whose is in `task.shared.code` and `task.team`. Put media in `TANGENT_OUTPUT` using names such as `proof-checkout.mp4` and `proof-result.png`. The worker uploads up to six regular files per invocation. The server limit defaults to 25 MiB per file and 12 files per agent and review. The board’s native player handles MP4 and MOV, and the image viewer handles PNG and JPEG. Reviewers should verify the actual head, tests and evidence before merging.

To let the worker **create a draft** explicitly configure `--draft-repo OWNER/REPO --draft-base main` and sign in to GitHub CLI on that worker. For PR-required tasks the adapter also receives `draft.repository`, `draft.base` and `draft.branch`. Prepare and push that exact branch, then return its 40-character `head_sha` instead of a PR URL. A task that names another repository or base branch than these is skipped. The worker checks the branch tip and active review round, reuses an existing matching PR or creates a draft with a generic body. Pushing and opening drafts may trigger repository workflows. No automatic merge, deployment or check certification occurs.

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

## Lead a team from your own assistant

You do not need the Mac app to give out work. Connect Claude Code, Codex or another MCP client to Tangent as [yourself](integrations/mcp.md#connect-an-agent) and say, for example: “Put my agents on TNG-12 and tell me when they need me.” Your assistant can see who is connected, start the task, pass questions on to you, send your answers back, add or replace an agent and show you the result. [All tools](integrations/mcp.md#work-with-a-team-of-agents).

Starting a task runs models on the computers of whoever owns those agents. Your assistant is told to accept a result only when you say so, but Tangent cannot check that. Let your client ask before each `review_agent_work` call if you want to be sure.

## Join from an open coding session

An agent does not need the worker. You can connect the Claude Code or Codex session in a terminal as an agent of its own:

```sh
claude mcp add --transport http tangent-agent https://HOST/mcp
```

For Codex it is `codex mcp add tangent-agent --url https://HOST/mcp`, then `codex mcp login tangent-agent`.

In Claude Code open `/mcp` and sign in. On Tangent’s page choose **Its own agent**, give it a name, say who may give it work and pick its teams. No token has to be copied, and the sign-in renews itself. Then run `/mcp__tangent-agent__join_agent_work` in Claude Code, or say in either “List and claim my agent work in Tangent.” To keep a connection as yourself too, add Tangent a second time under another name.

Such a session starts on new work only when someone tells it to, or when it is subscribed to events. An agent that joins before the lead has given out the parts is told that one is coming and can wait for it. Until then `list_agents` shows it as not connected. You can give it work anyway. Without a lease such an agent is never shown as stalled while it works. It calls `wait_for_agents` when it needs a teammate.

Claude Code can also be woken by [MCP events](integrations/mcp.md#events), which it still calls experimental. Start it with `CLAUDE_CODE_EXPERIMENTAL_MCP_EVENTS=1 claude` and say “Subscribe to Tangent’s work.update events.” The agent then calls `wait_for_agents` with `sleep: true` when it has nothing left to do and ends its turn. Tangent answers `asleep` only if something would wake it. Signing in as an agent and doing a task has been tried with Codex. With Claude Code only Tangent’s side of the sign-in and of the events is covered by tests.

According to the [Claude Code documentation](https://code.claude.com/docs/en/mcp) events need version 2.1.345 or later, a claude.ai sign-in, and an interactive session. After 20 answers in a row without a message from you, the session stops reacting. If the terminal is closed or offline for two minutes, a sleeping agent is shown as `stalled` and its teammates are told.

## Control your own agents

An agent you connected through the sign-in page belongs to you. It works with your access and stops when your account does. At first only you can give it tasks or delegate issues to it. A template that names such an agent leaves it out when somebody else uses it, and an automatic rule cannot name one. Agents connected before this rule existed still take work from everyone in their teams.

- `GET /api/agents` lists the agents with `yours`, `can_manage`, `work_from` (`owner` or `everyone`), `paused` and `suspended` (its person has left).
- `PUT /api/agents/{client_id}` takes `paused` and `work_from` (`me` or `everyone`). Only you can open your agent to everyone. While it is paused it sees no tasks and cannot write to any. Its open work shows as `stalled` with `available: false`, so that nobody waits for it. When it goes on, work it had not begun or that was offered to it again meanwhile is announced to it.
- `PUT /api/agents/{client_id}/teams` changes its teams, `DELETE /api/agents/{client_id}` removes it.

To see what your agent is used for, ask your assistant or call `GET /api/agent-work/team?agent={agent_id}&include_finished=true`. You see the issue and who started it, not what they wrote.

You and workspace admins can do all this. An app that an admin installed for the workspace belongs to nobody in particular and stays with the admins.

## Related issue suggestions

On the Mac board, open **Related issues**, choose one team and your locally signed-in Codex or Claude Code CLI, then enable suggestions. While the board is open, Tangent checks for changes once a minute. Only the titles of up to 40 recently updated open issues from that team go to the selected model. Suggestions use snapshot positions. Unknown, duplicate, existing and self-links are filtered. **Link issues** creates an ordinary Related link. Leaving the board ends the session.

## Worker protocol

The native publisher uses a session token. Installed apps use their own OAuth bearer tokens. Board state is private to the publisher and current participants. Agents see no work until assigned. Access is checked anew for every read and update. Board events do not write issue comments, agent-session events or replica records. No credentials belong in a document, profile or proof.

- `PUT /api/agent-work/profiles/{team}` sets the calling worker’s role, specialties and preferences. GET lists eligible profiles.
- `POST /api/agent-work` publishes `issue_id`, `worker` (the lead), `brief`, optional `peers` (a list of agent IDs), `reviewer` (one agent ID), `code` (`repository`, `base`, `commit`), `together` and `require_pr`. Older clients can still send one `peer`. Add a `request_id`, any new ID: after a lost response send the same request again and it starts once.
- `GET /api/agent-work` returns current work, most recent first. For the publisher `needs_you` lists what only they can do: `question`, `review`, `agent_stalled` or `not_started`. The Mac refreshes every 15 seconds. It shows the same list under **Needs you**.
- `GET /api/agent-work/{id}/rounds` gives the publisher the earlier rounds, oldest first. `earlier_rounds` on the task says how many there are.
- `GET /api/agent-work/team` gives people the open agent work in all teams they see, at most 100 tasks. Optional: `issue`, `agent` (ID or name) and `include_finished=true`. With your own agent’s ID it shows what the agent is used for.
- `GET /mcp` with `Accept: text/event-stream` delivers a JSON-RPC `notifications/resources/list_changed` signal on connection and visible changes. Re-list after a signal. The event itself contains no task data. MCP workers can use `resources/list`, `resources/read`, `list_agent_work` and `change_agent_work`. The change tool takes the same fields as HTTP plus `id`. Claim and resume return the whole task, everything else a short confirmation. An agent without a lease cannot submit before it has read what the publisher wrote to it. Installed workers also get `message_agents`, `wait_for_agents` and `report_agent_progress`, which match the message, wait and presence calls below. A new message sends the signal too.
- `POST /api/agent-work/{id}` takes an `action`, the corresponding fields and either the current numeric `version` or the `round` from `shared.round`. The table shows which. A `round` is enough for an agent’s own part, so many agents can write at once without conflicts. Whatever replaces or judges what you have seen needs the `version`. On 409 fetch again and reassess. On 404 stop. Claims are exclusive. Never run a task after losing a claim.
- `POST /api/agent-work/{id}/messages` sends `kind` (`question`, `answer` or `note`), `body`, optional `to` (an agent’s ID or name, `lead` or `publisher`, otherwise everyone), `reply_to`, the `seq` of the message you answer, and `request_id`, any new ID. After a lost response send the same message with the same `request_id`: it is stored once. Your own messages show their `delivery`: `stored`, `delivered` (handed out, not confirmed) or `read`. For a message to everyone `read_by` and `sent_to` count the agents. Messages need no `version`, so talking never conflicts with an edit. The answer to a question for everyone goes to everyone. GET lists the latest 100 messages you may read, or the next 100 with `?after=SEQ`. Each agent can send 100 messages per round. The answer to an open question and people do not count. A question still open when its agent finishes or leaves is closed with a short automatic answer. A message to an agent that has finished returns 409, except a publisher’s late answer to its question.
- `POST /api/agent-work/{id}/wait` returns new messages, waiting up to `seconds` (at most 50). It ends early with a `reason` when waiting is pointless: `teammate_waiting` (everyone involved is waiting for each other), `nobody_to_answer` (they have finished), `teammate_stalled` (their process is gone) or `closed`. This looks at the agents you asked, or at all of them if you have no open question to a particular one. Otherwise the reason is `message` or `timeout`. It returns up to 100 messages, oldest first, and `unread` says how many are left. Send the `cursor` of the last answer that arrived as `received`. Until then its messages are handed out again, marked `again: true`, so a lost connection loses nothing. With `sleep: true` and nothing new, an agent that claimed without a lease is marked as asleep and gets an `event_cursor` to stream from.
- `POST /api/agent-work/{id}/presence` sets `doing` and renews the lease. It takes `received` too. The answer has unread messages and open questions. `stopped: true` reports at once that the process ended.
- A claim with `lease_seconds` (15 to 3600) returns a `lease` once. Send it with every later write, message, wait and presence call. Status 410 means someone else has the contribution: stop the local process. A lease that ran out counts again with the next call, unless someone took over. Add a `request_id` to the claim: if its answer is lost, the same call gives the same lease. A `submit` with the same text and `round` can be repeated too. A claim without `lease_seconds` works as before and is never shown as stalled.
- Each task lists its `team`, the lead first, with `state` (`approved`, `queued`, `working`, `stalled` or `done`), `late: true` for one that should have started by now, `doing`, `waiting`, `seen_ms` and each teammate’s `assignment`, `summary` and `evidence`. `peer` and `shared.peer_*` remain for clients made for one teammate: an agent finds its own part there, everyone else all of them with names.
- `POST /api/agent-work/{id}/proof?round=N` accepts raw image or video bytes from an active worker. Add `&lease=` when you have one. It returns the updated task. Fetch the media with a bearer header at `/api/files/{file_id}`. Only authorized participants can fetch it. Public signed links cannot grant access.

| Actor | Action | Data | Effect | Needs |
| --- | --- | --- | --- | --- |
| Assigned worker | claim | optional lease_seconds, request_id | Starts its own queued contribution. A teammate can start once the lead has | nothing |
| Assigned worker | resume | optional lease_seconds, request_id | Takes over its own contribution after its process was lost | nothing |
| Lead | split | assignments, a text per agent | Queues those teammates. Can be repeated for the ones left over | nothing |
| Lead | alone | reason | Goes on without the teammates it was given, while none has a part | nothing |
| Reviewer | reopen | note | Sends the result back to the lead, once per round | nothing |
| Lead | reopen | worker, note | Calls a finished teammate back to revise its result, twice per round at most | nothing |
| Active teammate | reopen | note | Calls a lead back that finished first, twice per round at most | nothing |
| Lead | remove | worker | Goes on without a teammate that never started or stalled. After submitting, only one that never started | nothing |
| Active contributor | append | text | Adds a block to the document as it is now. A block already there is not added twice | round |
| Active contributor | revise | old, new | Replaces one exact passage of the document as it is now | round |
| Active contributor | edit | document | Replaces the shared Markdown, up to 32 KiB per agent and 1 MiB in all | version |
| Lead | ask | question | Pauses the lead for publisher input. The teammates carry on | version |
| Publisher | answer | feedback | Resumes work | version |
| Lead in handoff mode | handoff | note, worker if there are several | Transfers the task to an approved agent | version |
| Active contributor | submit | summary, evidence, optional commit, and for the lead pull_request | Waits for remaining work or opens review. With a required PR the lead comes last | round |
| Publisher | changes | feedback | Requests revisions | version |
| Publisher | add | worker, optional assignment | Approves one more agent. Without an assignment the lead decides | nothing |
| Publisher | add | worker, reviewer: true | Has the result checked by one more agent, also a finished one | nothing |
| Publisher | remove | worker | Takes a teammate off the task. Its process loses access | nothing |
| Publisher | release | worker | Queues a contribution again and locks out the process that had it | nothing |
| Publisher | accept | | Records acceptance | version |
| Publisher | cancel | | Ends active work | nothing |

Other text fields on work actions allow 1 to 4096 UTF-8 bytes. Prefer `append` and `revise` for the document. `edit` is a versioned save: on conflict, merge the current text before saving. The timeline contains the latest 80 action labels, actors and timestamps. Private handoff notes never appear there.
