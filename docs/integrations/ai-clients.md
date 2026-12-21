# Hosted AI clients

Hosted AI products connect to Tangent the same way: you give them the MCP address,
`https://<your server>/mcp`, and they do the rest. They find Tangent's OAuth endpoints through
discovery, register themselves, send you to Tangent's consent page, and keep their connection
alive with refresh tokens ([mcp.md](mcp.md#oauth-sign-in)). Nothing needs to be set up in
Tangent first, unless your workspace asks members to get an owner's approval before connecting
apps.

On the consent page you see the product's name, the permissions it asks for, and which teams the
connection may see: every team you can see, or only the ones you tick. The product then reads and
writes as you, within those teams. You can revoke it at any time in Settings › API under
Authorized apps.

Each product below is replayed by one test in `server/tests/directory/mcp_oauth_clients.rs`
(`cd server && cargo test --release --test directory mcp_oauth_clients`). The test connects as
that product, from the first 401 to a refreshed token, and makes the calls its setup page
describes. No real vendor is contacted, and Tangent never treats one product differently from
another.

## ChatGPT

Add Tangent in ChatGPT's connector settings by its MCP address and choose OAuth. Deep research and
company knowledge use the read-only `search` and `fetch` tools: `search` returns issues, projects
and pages as `{results: [{id, title, url}]}`, and `fetch` returns one of them in full as
`{id, title, text, url, metadata}`. The URLs point at your server, so answers can cite them.
ChatGPT uses its stable callback, because Tangent returns `iss` on every redirect.
Test: `dir_043_chatgpt_deep_research`.

## Claude

Add a custom connector in Claude (web, desktop or mobile) with the MCP address. Claude can search
and read issues and threads, file issues in a project with labels and priority, move and assign
them, comment, and update projects. Test: `dir_044_claude_reads_and_acts`.

## v0

Open v0's MCP connection settings, connect Tangent, then turn the connection on from the prompt.
v0 reads an issue, its project and its spec page as context while it builds. It can attach its
preview to the issue as a link, using the `links` argument of `update_issue`.
Test: `dir_045_v0_pulls_issue_context`.

## Lovable

Add Tangent from Lovable's connectors panel and pick the teams Lovable may see. It reads issues,
projects and the current cycle to build prototypes and sprint views, and creates or updates issues
as it goes. Test: `dir_079_lovable_builds_from_issues`.

Lovable's own MCP server (`mcp.lovable.dev`) can sit beside Tangent's in one agent session, such as
Claude Code or Cursor. The agent reads the issue from Tangent, has Lovable build and deploy, and
hands the live URL back on the issue. Test: `dir_052_lovable_mcp_session_hands_back_the_app`.

## Systemprompt.io

Follow the OAuth flow inside the systemprompt app. It turns spoken requests into MCP calls:
issues with descriptions, assignees, priorities and labels, dependencies (`blocks`, `blocked_by`,
`related_to`), bulk updates, and status reports across projects and cycles.
Test: `dir_064_systemprompt_voice_commands`.

## Gemini Enterprise

Pick the Tangent data source and authenticate. Gemini searches with `search`, reads with `fetch`,
analyzes lists of issues and creates issues from the chat. Test: `dir_065_gemini_enterprise`.

## Attio Agents

Use the MCP server from a custom agent block in an Attio workflow, with only the tools you turn on.
Read-only tools carry `readOnlyHint`, and a `read` grant can't write. The agent finds issues,
projects and comments for a customer record and links to them. Test: `dir_070_attio_agents`.

## Notion Custom Agents

In the agent's settings, go to Tools and access, add a connection, choose Tangent and connect.
The agent turns a PRD into a project with issues, reports milestones and blockers, and lists issues
that still have no page. Test: `dir_075_notion_custom_agents`.

## Figma Make

Add the MCP server from the chat box's Connectors and authenticate. Figma Make pulls issues,
projects and pages into a prototype's context, and creates or updates issues and projects. It can
attach the prototype link to an issue. Test: `dir_077_figma_make`.

## Builder.io

Add the MCP address in Builder's MCP server settings, then sign in and approve the scopes. In Fusion,
the agent lists your open and assigned issues, reads one for context, and starts work on it.
Test: `dir_082_builder_io`.

## 11.ai

Connect the integration in 11.ai and allow the MCP tools when asked. Then search, create and update
issues by voice. Test: `dir_085_eleven_ai_voice`.

## Canva

In Canva AI, open the connectors menu, choose Tangent and sign in. Any member can connect; no admin
is needed. Canva reads issues, projects and team data to make sprint reviews and status reports. It
asks for `read` only, so it can't change anything. Turning it off revokes the connection.
Test: `dir_358_canva_ai_connector`.

## Products that use the GraphQL API

These products connect through Tangent's GraphQL API and OAuth apps
([linear-compat.md](linear-compat.md)) rather than MCP.

| Product | Sign-in | What the test plays |
|---|---|---|
| Replit (`dir_047_replit_app_and_automation`) | OAuth (a person) with refresh | the person's open issues, a team's backlog, an issue from a form, a next-day run that refreshes first |
| Dust (`dir_048_dust_syncs_issue_data`) | Personal API key | paged sync of issues changed in the last year, each with comments, attachments, labels, relations, history, subscribers, parent and children, cycle and project; then only what changed |
| Clark (`dir_063_clark_reads_and_files`) | OAuth, `read,issues:create` | workspace, teams, an issue by identifier, search, a new issue; updates and comments refused |
| Super (`dir_076_super_indexes_with_permissions`) | OAuth (an admin, then each person) | paged index of a year of issues with comments and projects, a verified webhook for updates, answers from each person's own grant (private teams hidden) |
| Graph (`dir_080_graph_engineering_insights`) | OAuth (an admin) | active cycle progress and scope, stale issues, cycle time, release notes from completed issues |

## Not supported yet

Mixpanel MCP is a server that Tangent's own agent would call. That needs external MCP connectors,
which Tangent's agent doesn't have yet.
