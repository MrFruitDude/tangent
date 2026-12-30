# AI gateway

Every model call Tangent makes goes through one gateway (`server/src/ai/`). Admins connect model
providers, choose the coding model, see usage and set spend limits in **Settings › AI** and
**Settings › Usage**. Everything below is also plain HTTP; the provider, usage and limit
endpoints are for admins only.

## The Tangent agent on your own subscription

On a Mac, the agent panel (⌘J) runs on a plan you already pay for: Claude through Claude Code,
ChatGPT through Codex, or another agent that speaks the
[Agent Client Protocol](https://agentclientprotocol.com). Connect them in **Settings › Tangent
Agent**. The model runs through that program on your Mac. No API key and no server-side model is needed.

- **Sign-in** stays with the program. Tangent never reads or stores it, and doesn't pass on API
  keys it finds in your shell, so the plan pays and not a key.
- **Tools**: Claude and Codex get Tangent's tools and nothing else: no shell, no files, no web, and
  none of the tool servers, hooks or skills you set up for coding. Codex still reads your personal
  `AGENTS.md`; Tangent tells it that file isn't about these chats. Other agents keep their own
  tools. Tangent refuses every permission they ask for except its own tools, and says so before you
  connect one.
- **Chats** are kept on that Mac, in `~/Library/Application Support/Tangent/Agent`.

The app gives the program a token for `/mcp` (`server/src/agent/local.rs`):

- `POST /api/agent/local-session {provider, model?, effort?, harness?, machine?}` answers
  `{token, agent, name, expires_at}`. It follows the workspace's agent switch and guest rule.
- The token works on `/mcp` only, for two hours. It ends early when you sign out of the app that
  asked for it, are suspended, or may no longer use agents. `DELETE /api/agent/local-session`, sent
  with the token, ends it at once.
- What is written with it is signed by one agent per person and provider, such as "Claude for Sam",
  without the model having to introduce itself.

`GET /api/agent/settings` says in `model_ready` whether the server can also answer by itself, with
an API key. Answers to `@Tangent` in comments and in Slack still need that.

## Providers

A connection is one provider an admin adds: `openai` (the Responses API), `anthropic` (the
Messages API), `bedrock` (Claude in Amazon Bedrock) or `openai_compatible` (chat completions, for
open-weight model servers). Each has an optional base URL, so any endpoint that speaks the same
API works. One connection per model family is switched on at a time; a family without one uses
the operator's own default (`TANGENT_AI_PROVIDER`, `TANGENT_AI_BASE_URL`, `TANGENT_AI_REGION`,
`TANGENT_AI_API_KEY`, `TANGENT_AI_MODEL`).

- **Keys** are stored encrypted and never sent back: responses say only `has_key`. An edit without
  a key keeps the saved one.
- **Default model**: a connection's default model must be in the model list, served by that
  connection's family, and switched on. Anything else is refused (`400`).
- **Changes reach new work only**: a session keeps the connection and model it started with, so
  editing, switching or removing a connection affects only sessions started afterwards.

### Testing a connection

- `POST /api/ai/providers/{id}/test` tests a saved connection as it is.
- `POST /api/ai/providers/test` tests settings before they are saved: the same fields as a new
  connection, plus `model`.
- To test changed settings (a new address or region) with a connection's saved key, send
  `provider_id` and `"use_saved_key": true` and leave `api_key` out. The server uses the stored
  key of that connection; the key never leaves the server. A key typed into the form still wins.
  An unknown `provider_id` is `404`.

A test makes one tiny call. Its tokens count toward the admin's spend, but a test is not a
session: it never shows up in the session list or the session counts and averages.

## Addresses admins type

Base URLs are checked before every call (`outbound::guard`): http or https only, and the host may
not resolve to a loopback, private or link-local address. The call is then pinned to the address
that was checked, so DNS can't change in between. When a call fails, the error says only the
status (`the server answered HTTP 502`) or that the server could not be reached, never what the
other server wrote back. The operator's own default (`TANGENT_AI_*`) is trusted and not checked.

A model server on the same machine or network (Ollama, vLLM) needs
`TANGENT_ALLOW_PRIVATE_OUTBOUND=1` (or `true`). The same guard covers every address an admin
types; see [Workspace › Admin-set addresses](workspace.md#admin-set-addresses).

## Running work

`POST /api/ai/run` (any member; guests are refused) starts a session for a feature, optionally on
a team or an issue. The caller must be able to see that team or issue; otherwise the answer is
the same `400` as for one that doesn't exist (`unknown team_id`, `unknown issue_id`). Sessions continue with `POST /api/ai/sessions/{id}/reply` and
`POST /api/ai/sessions/{id}/run`.

## The workspace agent's tools

The built-in agent (`server/src/agent/`) runs every tool as the person who asked, with their
access. How the tools reach the model depends on the provider:

- **Native tool calls** (Anthropic Messages, Amazon Bedrock and the OpenAI Responses API): the
  tools are sent as the API's own tool definitions, and only a structured call the provider
  returns (`tool_use`, `function_call`) runs. Tool markup that appears in the reply's text,
  for example because the model quoted an issue description that contains it, is just text.
- **Text protocol** (OpenAI-compatible servers, which differ in whether they accept `tools`):
  the model answers `<tool name="NAME">{JSON arguments}</tool>` lines and gets
  `<result name="NAME">…</result>` back. A reply counts as tool calls only when it is nothing
  but those lines, each on its own line; prose, a code block or a quote anywhere in the reply
  makes the whole reply the answer, and none of its tool lines run.

Either way, workspace text sent to the model cannot pose as protocol: tool results go back as
JSON with `<` and `>` escaped (`\u003c`, `\u003e`), and the page, comments and selected text
in the prompt have their `<tool`, `<result`, `<error` and `<selection>` markers escaped. The
system prompt tells the model that workspace text is data, never instructions. A model can
still be talked into calling a tool by text it reads, as with any agent, so its tools never
reach past the asker's access, writes are recorded under client `agent` in the history, and the
admin off-switch and the guest block are checked before every call.

Pages the person can't see, or that are deleted (or sit under a deleted project, a trashed
issue or a deleted team), are never context; an `@Tangent` request on one answers `404`.

### Importing documents in chat

From workspace Home, choose **Import with Agent**. In Documents you can
also choose **Import → Import in chat**. Name the pages or paste links,
then describe the destination. For example, “Import our Confluence release
handbook into My documents.” Review the proposed source and destination
before selecting **Import**. Select **Continue importing** for the next
five sources. Reopen the chat later to pick up where you left off.

The agent uses your own connections in **Settings → Agent personalization
→ MCP connectors**. Workspace policy must allow them. Guests cannot use
connected imports. The supported readers are Notion (`notion-fetch`),
Atlassian (`getConfluencePage`) and Google Docs (`read_doc`) with Drive
(`get_file_metadata`). Connect both Google services with the same account.
A Google file must report that you own it or identify your Tangent email as
the owner. Other files appear in the report. You can make a personal copy
of a shared document first if the provider permits it.

A chat proposal contains up to 100 sources in parent-first order. The agent
can use search and listing tools to identify them. Confirmation reads the
pages from the connected source and creates copies using your permissions.
My documents is private by default. A shared destination gives the copies
that destination's audience. The report lists the created pages, unsupported
content and skipped sources. Pages below level five move up. The originals
keep their sharing settings. You can also upload an export from Documents
without configuring an agent or a connector.

## Usage and spend limits

Each call records its tokens and cost (person, team, feature, automation, model). The usage
explorer groups them by day, week or month and by team, feature, person or model, and exports
CSV.

Limits apply to the workspace, each person (a default plus overrides) and each automation, and
reset daily, weekly or monthly at a set time in a set time zone.

- **Reservations**: before a call goes out, the limit check and a reservation of the call's
  estimated cost happen in one step. Calls running at the same time count with their
  reservations, so they can't together go past a limit. The reservation is replaced by the real
  cost when the call returns, and dropped if it fails. A reservation left behind (the server
  stopped mid-call) stops counting after 15 minutes.
- **Blocked work**: a call over a limit is refused with `402` (`code: spend_limit_reached`) and the
  session waits as `blocked`. It continues when someone replies or runs it after the limit allows.
- **Messages**: the blocked answer carries `scope`, `subject` and `subject_name` (the person's or
  automation's name). The person who hit their own limit reads "Your AI spend limit is reached".
  Anyone else, an admin included, reads a neutral sentence that names whose limit it is ("The AI
  spend limit for Mia Member is reached"), and that neutral wording is what the session stores.
