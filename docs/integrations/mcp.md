# MCP endpoint

Tangent has a built-in [Model Context Protocol](https://modelcontextprotocol.io) server. AI
agents such as Claude Code, Codex and Cursor can read and change issues through it directly,
with no plug-in or bridge.

- **Address:** `POST https://<your-tangent>/mcp`
- **Transport:** Streamable HTTP. Each request is one JSON-RPC 2.0 message (or a batch); each
  answer is plain JSON. Installed [agent workers](../agent-work.md) can also listen for private queue changes on `GET /mcp` and talk to the other agents on their task.
- **Sign-in:** a Tangent API token in `Authorization: Bearer <token>` (scoped and team-limited
  API keys work within their limits), or an OAuth access token from the MCP authorization flow
  (below).
- **Who acts:** the tools act as the token's user. Issue changes go through the same write path
  as the apps. Private agent work stays out of the issue log, replica and comments.

## Connect an agent

First make a token for yourself:

```sh
tangent-server api-key --label "Claude Code" --user you@example.com
```

Signed-in apps can also make one with `POST /api/api-keys` (see
[linear-compat.md](linear-compat.md)). Both kinds of token work here.

Every client below sends that token as `Authorization: Bearer <token>`. Replace `HOST` with
your server's address and keep the token out of files you share (most clients read it from an
environment variable). Clients that support the MCP authorization spec can leave the header out
and sign in with OAuth instead (next section). Each setup is replayed by a test in
`server/tests/directory/mcp_editors.rs` or `mcp_agents.rs`, named in brackets.

**Claude Code**

```sh
export TANGENT_TOKEN=<token>
claude mcp add --transport http tangent https://HOST/mcp --header 'Authorization: Bearer ${TANGENT_TOKEN}'
```

With single quotes Claude Code saves the name of the variable, not the token.

**Codex** (CLI and app) [`dir_067_codex_closes_the_loop`]

```sh
export TANGENT_TOKEN=<token>
codex mcp add tangent --url https://HOST/mcp --bearer-token-env-var TANGENT_TOKEN
```

or in `~/.codex/config.toml`:

```toml
[mcp_servers.tangent]
url = "https://HOST/mcp"
bearer_token_env_var = "TANGENT_TOKEN"
```

**Cursor** [`dir_042_cursor_works_an_issue_from_the_editor`]: Settings › MCP › Add new MCP server,
or `~/.cursor/mcp.json` (`.cursor/mcp.json` in a project):

```json
{
  "mcpServers": {
    "tangent": {
      "url": "https://HOST/mcp",
      "headers": { "Authorization": "Bearer ${env:TANGENT_TOKEN}" }
    }
  }
}
```

**Windsurf** [`dir_046_windsurf_files_into_a_project`]: Cascade › MCP servers › View raw config
(`~/.codeium/windsurf/mcp_config.json`):

```json
{
  "mcpServers": {
    "tangent": {
      "serverUrl": "https://HOST/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

**VS Code** [`dir_072_vscode_agent_mode`]: run **MCP: Add Server** › HTTP, or `.vscode/mcp.json`
(the token is asked for once and kept in VS Code's secret storage):

```json
{
  "inputs": [{ "type": "promptString", "id": "tangent-token", "description": "Tangent API token", "password": true }],
  "servers": {
    "tangent": {
      "type": "http",
      "url": "https://HOST/mcp",
      "headers": { "Authorization": "Bearer ${input:tangent-token}" }
    }
  }
}
```

**Zed** [`dir_083_zed_reads_and_replies`]: in `settings.json`:

```json
{
  "context_servers": {
    "tangent": {
      "url": "https://HOST/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

**Clients without remote MCP support** use the `mcp-remote` bridge as a local command:
`npx -y mcp-remote https://HOST/mcp --header "Authorization:Bearer ${TANGENT_TOKEN}"` (no space
after the colon; set `TANGENT_TOKEN` in the client's `env`).

**Google ADK** [`dir_049_google_adk_agent_over_mcp`] (Python):

```python
from google.adk.agents import Agent
from google.adk.tools.mcp_tool import McpToolset, StreamableHTTPConnectionParams

root_agent = Agent(
    model="gemini-flash-latest",
    name="tangent_agent",
    instruction="Help the user manage issues in Tangent.",
    tools=[McpToolset(connection_params=StreamableHTTPConnectionParams(
        url="https://HOST/mcp",
        headers={"Authorization": f"Bearer {TANGENT_TOKEN}"},
    ))],
)
```

In TypeScript, put the header under `transportOptions.requestInit.headers` of
`StreamableHTTPConnectionParams`.

**Postman Agent Mode** [`dir_060_postman_agent_mode_over_oauth_mcp`]: Agent Mode › Configure MCP
Server › add `https://HOST/mcp` as a remote server and choose OAuth, or set an
`Authorization: Bearer <token>` header. Postman's callback (`https://oauth.pstmn.io/v1/callback`)
registers itself through dynamic client registration.

**Other clients:** any client that supports Streamable HTTP and a custom header works. Use the
address above and send the token as a bearer header.

### AI products that use the GraphQL API instead

Some products in the AI-clients directory talk to the GraphQL API
([linear-compat.md](linear-compat.md)) rather than MCP. Point their connection at Tangent's
`/graphql` and `/oauth/*` endpoints. Each is replayed in `server/tests/directory/mcp_agents.rs`:

| Product | Sign-in | What the test plays |
|---|---|---|
| Agno (`LinearTools`) | Personal API key, sent bare | user details, issue details, create, update, a user's assigned issues, a state's issues, high-priority issues |
| CleanSlate | OAuth (a person) | list teams; find by title, identifier and `searchIssues`; create; change status, priority and owner; comment |
| Hookshot Proteges | OAuth app install (`actor=app`) with a webhook, or a personal connection | signed Issue and Comment events as triggers; reads with project and comments; comments and status changes as the app; revoke |
| type.com | OAuth (a Space admin) | create with team, project, priority, assignee, labels; move and edit; comment; project with a milestone; relation; PR and doc attachments; Issue and Comment webhooks |
| ContextStream | OAuth, `read` only | viewer probe; `searchIssues`; lists by team, status, priority, assignee and due date; recent activity; writes refused |
| NEXUPIRA | OAuth per person, refresh tokens | a side-effect-free probe; create, move, search across teams and projects, comment; refresh; revoke |
| LangSmith Agent Builder | OAuth (a person) | PRD to issues; update and assign; delete; read for summaries |

## OAuth sign-in

Clients that implement the MCP authorization spec sign in with OAuth instead of a pasted token:

- Without a token, `/mcp` answers 401 with `WWW-Authenticate: Bearer resource_metadata=…`,
  pointing at the protected resource metadata (RFC 9728,
  `/.well-known/oauth-protected-resource`). That names the authorization server metadata (RFC
  8414, `/.well-known/oauth-authorization-server`).
- The person approves the client on Tangent's consent page (PKCE, `resource` = this server's
  `/mcp`, RFC 8707) and picks the teams the connection may see: every team they see, or some.
  Every read and write of that connection stays inside those teams; a project it creates or
  changes must belong only to them (a project with no team belongs to the whole workspace, so
  it is outside a team-limited connection too).

### Dynamic client registration

`POST /oauth/register` (RFC 7591) lets a client register itself without signing in, as the MCP
authorization spec expects. To keep that open door small:

- **Rate limit:** 10 registrations per address per hour. The 11th gets HTTP 429 with
  `Retry-After` and `{"error": "temporarily_unavailable"}`.
- **Cap:** at most 200 registered clients may be waiting for anyone to authorize them; past that,
  registration gets 429 until some are authorized or pruned.
- **Not the workspace's apps:** registered clients are marked `dynamic`. Settings › API never
  lists them with the workspace's OAuth apps (`GET /api/oauth/apps`). One appears under a
  person's Authorized apps (`GET /api/oauth/authorizations`, with `dynamic: true`) once they
  authorize it, and they can revoke it there.
- **Pruning:** a registered client nobody authorized within 24 hours is removed, and so is one
  unused for 90 days (no token issued or used), with its grants and tokens. The server checks
  every minute.
- Registered clients are public (no owner). They may ask for `read`, `write`, `issues:create`
  and `comments:create`; people still consent on the usual page under the workspace's rules for
  installing apps. A registered client that asks for no scope on the consent page gets the
  scopes it registered (`read write` when it registered none).
- **Issuer identification (RFC 9207):** every redirect back to a client (`code`, or `error`)
  carries `iss`, equal to the metadata's `issuer`, and the metadata says so
  (`authorization_response_iss_parameter_supported: true`). ChatGPT and Codex then use their
  stable callback.

### Hosted AI clients

Hosted products add Tangent by its address alone and find the rest through discovery:
ChatGPT, Claude, v0, Lovable, Notion Custom Agents, Figma Make, Builder.io, 11.ai, Canva,
Systemprompt.io, Attio Agents and Gemini Enterprise. Each one's connection is replayed in
`server/tests/directory/mcp_oauth_clients.rs`; see [ai-clients.md](ai-clients.md).

## Tools

You can pass a name wherever a tool expects an id:

| You write | It means |
|---|---|
| `TNG-12`, `tng-12`, or an issue URL ending in `/issue/TNG-12` | An issue. A team's old keys still work after it is renamed. |
| `TNG`, or the team name | A team (current or former key) |
| `In Progress`, or a state type such as `completed` | A workflow state of the issue's team |
| `sam@example.com`, `Sam Lee`, or `me` | A person |
| `Bug` | A label of the team, or a workspace label |
| `Sync v2` | A project |
| `3`, `current`, `next` | A cycle of the team |

When a name matches more than one record, the tool fails and lists the matches with their ids.

| Tool | What it does | Inputs |
|---|---|---|
| `list_teams` | Teams and their keys | none |
| `list_states` | Workflow states | `team`? |
| `list_labels` | Labels | `team`? |
| `list_users` | Members and their emails | none |
| `list_projects` | Projects with status and dates | none |
| `list_cycles` | Cycles, marked completed, current or upcoming | `team`? |
| `search_issues` | Find issues, most recently changed first | `text`, `team`, `state`, `assignee` (or `none`), `project` (or `none`), `cycle`, `limit` (default 25, at most 100) |
| `get_issue` | One issue with description, comments, sub-issues, attachments, relations (`blocks`, `blocked_by`, `related`, `duplicate_of`, `duplicated_by`) and releases (of live pipelines) | `issue` |
| `create_issue` | Create an issue | `team`, `title`, and optionally `description`, `state`, `priority`, `assignee`, `labels`, `project`, `cycle`, `parent`, `estimate`, `due_date`, `links` (`[{url, title}]`, link attachments), `blocks`, `blocked_by`, `related_to` (issue lists, added as relations) |
| `update_issue` | Change an issue; only the fields you pass change | `issue`, then any of the `create_issue` fields. `null` clears assignee, project, cycle, parent, estimate and due date. `labels` replaces the issue's labels. `links` and the relation lists add to what the issue has; a link or relation it already has is kept once. Two issues can't block each other: asking for the reverse of an existing `blocks` (or both directions at once) is an error. |
| `add_comment` | Comment on an issue | `issue`, `body` (Markdown), `parent`? (reply to that comment's thread) |
| `list_comments` | An issue's comments with ids, authors, threads, and whether each was edited or resolved | `issue` |
| `update_comment` | Edit one of your comments | `id`, `body` |
| `delete_comment` | Delete a comment | `id` |
| `list_documents` | Documents (pages) you can see, most recently changed first; sub-pages count as their top page's place (issues and initiatives are read once for the whole list) | `query`? (words in title or text), `team`?, `project`?, `initiative`?, `issue`?, `creator`?, `limit`? (default 50, at most 100) |
| `get_document` | One document with its Markdown `content`, place, parent and sub-pages | `document` (id, or exact title) |
| `list_releases` | Releases, newest first, with pipeline, stage, version, commit and the number of issues you can see (not for guests; pipelines in Recently deleted are left out) | `pipeline`? (name, slug or id) |
| `get_release` | One release with its issues and release notes, each note listing only the issues you can see | `release` (id, version or name), `pipeline`? |
| `search` | For research clients (ChatGPT deep research and company knowledge): issues, then projects and pages, as `{results: [{id, title, url}]}` with absolute URLs to cite. A question works: when no issue has every word, those with the most words come first | `query` |
| `fetch` | One `search` result in full, as `{id, title, text, url, metadata}`: an issue with its comments, a project with its issues, or a page's text | `id` (`TNG-12`, `project:<id>` or `document:<id>`) |

`priority` is `0` (none), `1` (urgent), `2` (high), `3` (medium) or `4` (low), or that word.

Every tool returns JSON. It comes as text content and also as `structuredContent`; a list is
wrapped as `{"items": [...]}`. When a tool fails, for example with an unknown state or an issue
that does not exist, the result has `isError: true` and a message the agent can act on.

## Events

Installed [agent workers](../agent-work.md) can be told when something concerns them, through the
MCP extension `io.modelcontextprotocol/events`. There is one event, `work.update`. It says which
task, why and what to do next, and never contains the message or document itself.

| `reason` | Meaning |
|---|---|
| `message` | A teammate or the publisher wrote |
| `answered` | The publisher answered the lead's question |
| `ended` | The agent is no longer on this task |
| `nobody_to_answer`, `teammate_stalled`, `teammate_waiting` | Waiting any longer is pointless |
| `assigned`, `called_back`, `changes_requested`, `offered_again` | There is work to claim |

- `events/list` describes it. `events/poll` returns what is new, `events/stream` keeps a
  connection open and sends a heartbeat. Both take the optional arguments `task` and `reasons`.
- Every event has a cursor. After a lost connection continue from the last one: events are kept
  for seven days. If the position is older, the answer says `truncated: true`. List the work again then.
- An event can arrive twice, for example after reconnecting. Look at the task before acting.
- Access is checked again for every event. A stream ends when the app loses it.
- Webhook delivery (`events/subscribe`) is not supported. It gets error -32026.

## Protocol details

Tangent speaks two generations of MCP on the same address. A request whose
`MCP-Protocol-Version` header is `2026-07-28` stands alone: no `initialize`, and the client's version and
capabilities are in `params._meta`. The `Mcp-Method` and `Mcp-Name` headers must match the body
(error -32020 otherwise). `server/discover` describes the server. Events need this version.
Everything below is about the versions with a handshake.

- `initialize` answers with the client's `protocolVersion` if the server supports it
  (`2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`), and otherwise with the newest.
- After `initialize`, clients send `MCP-Protocol-Version` on each request. A revision the
  server does not speak gets HTTP 400 with error -32022 and the supported versions; a request without the header is accepted. `initialize`
  itself is the exception: sent with a newer revision's header, it is negotiated like any other
  (the answer names the newest revision this server speaks).
- Notifications such as `notifications/initialized` get HTTP 202 with no body.
- Supported methods: `initialize`, `ping`, `tools/list`, `tools/call`. `prompts/list`,
  `resources/list` and `resources/templates/list` answer empty lists (some clients call them
  whatever the server advertises). Any other method gets error -32601.
- A batch (a JSON array) gets an array of replies for its requests, in order; a batch of only
  notifications, and a client's response to a server request, get HTTP 202 with no body.
- `GET /mcp` answers 405 for ordinary clients. Installed assignable workers with read access receive queue notifications. An unknown tool gets -32602. A body that is not JSON gets HTTP 400 with
  error -32700.
- Sessions are not used: each request stands alone, and the `Mcp-Session-Id` and
  `MCP-Protocol-Version` headers are accepted but not required.
- A missing or unknown token gets HTTP 401 with `WWW-Authenticate: Bearer`. Tokens of system
  users (such as the GitHub connector) never work.

## For implementers

The endpoint is `server/src/mcp.rs`. Name resolution is shared with the GitHub connector and the
inbound endpoint in `server/src/lookup.rs`. `server/tests/mcp.rs` drives a whole agent session
over real HTTP on a free port: `initialize`, `tools/list`, `create_issue`, `search_issues`,
`update_issue`, `add_comment`, `get_issue`, then checks the op log. The document tools are in
`server/src/mcp_documents.rs`. Per-client handshakes (clientInfo, protocol revision, headers,
the optional stream, tool-name limits) are replayed by `server/tests/directory/mcp_kit.rs`.
