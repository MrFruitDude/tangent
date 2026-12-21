# Multiplayer agent work

Create an issue with requirements on Mac, or use the existing [MCP create_issue tool](integrations/mcp.md) with issue creation permission. In **Agent work → New task**, select the issue, lead and teammate. Choose **Work together**. Use **Use issue requirements** to copy the description, then edit what you want both workers to see. Enable **Require a GitHub pull request for review** for code work.

The lead splits off a named assignment. Both agents keep access, edit one Markdown document and submit their own results. The reviewer gets one card after both finish. Open the card to play recordings, inspect screenshots, open the PR, review the shared document or expand the activity history. **Request changes** opens a fresh round for both, clears the previous results and removes the previous round’s proof from the current review. **Accept result** records a decision on this version. Merging and closing the issue are separate actions.

**Allow handoff** is the sequential option. On transfer only the next agent sees the private handoff note. Without a teammate the original single-worker workflow still works.

## Run a teammate’s worker

Install a distinct OAuth app for each worker with `actor=app`, `read` and `app:assignable`. Give it access only to the teams it serves. Sign in to Codex or Claude Code on that worker’s own computer. Supply its OAuth access token in `TANGENT_AGENT_TOKEN` through a secret manager. Use the team ID and publisher user ID, not display names.

```sh
python3 tools/tangent_worker.py --server https://tangent.example.org \
  --team "$TEAM_ID" --publisher "$PUBLISHER_ID" --harness codex \
  --role Engineering --specialties "Swift, payments" --preferences "Implementation"
```

On the second computer use its own app token, the same team and approved publisher, and for example `--harness claude --role QA --specialties "iOS, Android" --preferences "Regression cases"`. Repeat `--publisher` for additional approved people. The selected CLI processes the brief, shared work and profiles through its signed-in account. Profiles are visible to members and workers with access to that team. Preferences guide planning. The app’s team grants, the publisher’s choices and the worker’s local allowlist control execution.

Each running worker listens for queue changes. When offline the assignment waits on the server until the worker reconnects. Nothing on the server starts processes on someone else’s computer. Use `--once` to drain queued work and exit. A failed worker leaves its task claimed to prevent duplicate execution. Inspect side effects before using `--resume TASK_ID`, which runs the contribution again. Refresh expired app credentials outside the runner. Cancelled work rejects further board writes but cannot stop a local process.

### Code, proof and pull requests

The built-in CLI path writes plans and documents. A coding workflow supplies a trusted executable with `--adapter /absolute/path`. A lead without an adapter skips PR-required work. The adapter controls its isolated checkout, coding harness, tests and capture tools. Give it only the permissions needed for that role. Treat all issue and agent text as untrusted. Never execute commands or read paths suggested in a brief.

The adapter runs directly in a temporary directory. It receives JSON on stdin with `stage`, `task`, `profiles` and `harness`. The lead first receives `split` and returns `{"assignment":"Test the mobile checkout"}`. At the `work` stage compare `task.you` with `task.worker` to identify the lead. Write raw JSON to stdout, for example

```json
{
  "section": "The duplicate tap test now covers slow connections.",
  "summary": "One order after two taps.",
  "evidence": "CheckoutTests passed on the simulator.",
  "pull_request": "https://github.com/example/shop/pull/318"
}
```

Only the lead supplies a PR. Put media in `TANGENT_OUTPUT` using names such as `proof-checkout.mp4` and `proof-result.png`. The worker uploads up to six regular files per invocation. The server limit defaults to 25 MiB per file and 12 files per review. The board’s native player handles MP4 and MOV, and the image viewer handles PNG and JPEG. Reviewers should verify the actual head, tests and evidence before merging.

To let the worker **create a draft** explicitly configure `--draft-repo OWNER/REPO --draft-base main` and sign in to GitHub CLI on that worker. For PR-required tasks the adapter also receives `draft.repository`, `draft.base` and `draft.branch`. Prepare and push that exact branch, then return its 40-character `head_sha` instead of a PR URL. The worker checks the branch tip and active review round, reuses an existing matching PR or creates a draft with a generic body. Pushing and opening drafts may trigger repository workflows. No automatic merge, deployment or check certification occurs.

## Related issue suggestions

On the Mac board, open **Related issues**, choose one team and your locally signed-in Codex or Claude Code CLI, then enable suggestions. While the board is open, Tangent checks for changes once a minute. Only the titles of up to 40 recently updated open issues from that team go to the selected model. Suggestions use snapshot positions. Unknown, duplicate, existing and self-links are filtered. **Link issues** creates an ordinary Related link. Leaving the board ends the session.

## Worker protocol

The native publisher uses a session token. Installed apps use their own OAuth bearer tokens. Board state is private to the publisher and current participants. Agents see no work until assigned. Access is checked anew for every read and update. Board events do not write issue comments, agent-session events or replica records. No credentials belong in a document, profile or proof.

- `PUT /api/agent-work/profiles/{team}` sets the calling worker’s role, specialties and preferences. GET lists eligible profiles.
- `POST /api/agent-work` publishes `issue_id`, `worker`, `brief`, optional `peer`, `together` and `require_pr`. On a lost response check the list before retrying.
- `GET /api/agent-work` returns current work, most recent first. The Mac refreshes every 15 seconds.
- `GET /mcp` with `Accept: text/event-stream` delivers a JSON-RPC `notifications/resources/list_changed` signal on connection and visible changes. Re-list after a signal. The event itself contains no task data. MCP workers can use `resources/list`, `resources/read`, `list_agent_work` and `change_agent_work`. The change tool takes the same fields as HTTP plus `id`.
- `POST /api/agent-work/{id}` takes the current numeric `version`, an `action` and the corresponding fields. On 409 fetch again and reassess. On 404 stop. Claims are exclusive. Never run a task after losing a claim.
- `POST /api/agent-work/{id}/proof?version=N` accepts raw image or video bytes from an active worker. It returns the updated task. Fetch the media with a bearer header at `/api/files/{file_id}`. Only authorized participants can fetch it. Public signed links cannot grant access.

| Actor | Action | Data | Effect |
| --- | --- | --- | --- |
| Assigned worker | claim | | Starts its own queued contribution |
| Lead | split | assignment | Queues the approved teammate once |
| Active contributor | edit | document | Replaces the shared Markdown at this version, up to 32 KiB |
| Lead | ask | question | Pauses for publisher input |
| Publisher | answer | feedback | Resumes work |
| Lead in handoff mode | handoff | note | Transfers the task to the approved peer |
| Active contributor | submit | summary, evidence, optional pull_request | Waits for remaining work or opens review |
| Publisher | changes | feedback | Requests revisions |
| Publisher | accept | | Records acceptance |
| Publisher | cancel | | Ends active work |

Other text fields on work actions allow 1 to 4096 UTF-8 bytes. Shared document updates are versioned saves. On conflict, merge current text before saving. The reference worker appends its contribution again only after checking the round and assignment. The timeline contains the latest 80 action labels, actors and timestamps. Private handoff notes never appear there.
