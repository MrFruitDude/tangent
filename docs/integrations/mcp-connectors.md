# MCP connectors

Tangent's agent can use tools from other services through their MCP servers: product analytics,
error trackers, design tools, docs. It calls them in agent chats, in answers it writes for
`@Tangent` mentions in comments and descriptions, in Slack asks, and in automations.

Each person connects their own account. The agent only acts in another service with the
account of the person it works for, and only does what that service lets them do.

## Switch it on (admins)

Settings › MCP connectors:

- **Enable connectors**: off by default. While it is off the agent uses no outside tools and
  nobody can add or connect a connector.
- **Manage connectors**: **All connectors** lets people add any server, including custom ones by
  URL. **Only connectors in directory** limits them to the connector directory below.
- **Connector directory**: connectors offered to everyone. Add one from the list or by URL.
  Adding a connector to the directory connects nobody's account.

## Connect your account

Settings › Agent personalization › MCP connectors:

1. Click **Add connector**, pick one from the list, or choose **Add custom MCP…** and enter the
   connector URL. Under **Advanced…** you can choose how it signs in:
   - **OAuth** (default): Tangent finds the server's sign-in and registers itself.
   - **Custom OAuth**: your own OAuth client ID and secret, for servers that don't register
     clients themselves. Register the redirect URI the form shows.
   - **Authentication headers**: for example an API key header, one `Name: value` per line.
2. Sign in with the provider when the browser opens, then come back. The connector shows as
   connected with the number of tools it offers.
3. Click the connector to see its tools; **Show all** lists every one.

Then ask the agent to use the service by name, for example "Where do users drop off in the
onboarding funnel? Check Mixpanel."

### GitHub

The hosted GitHub connector uses the [workspace GitHub App](github.md#server-setup).
The first admin can register it directly from **Connect**. Choose repositories in the
GitHub tab, then return to authorize your agent. Existing apps need
`<public url>/api/agent/connectors/callback` in the app’s callback URLs. Each person
signs in separately. Linking your personal GitHub account alone grants no agent access.

## Share with a team

Team settings › Agent connectors: whoever manages the team's agent skills can share a connector
with the team. Every member sees it under Agent personalization and connects their own account.

## Automations

In an automation's editor, **Connectors** › **Add connector** attaches a connector you have
connected. Runs use your connection (the person who set it up); saving the automation as a
template doesn't carry it over. From a connector's **⋯** menu, **Manage tools…** picks the tools
the automation may call. Tool calls wait for your approval in the run's details (Approve or
Deny) unless you turn on **Automatically approve all tool calls** for the connector or **Always
approved** for a tool. Approval only decides whether a call waits for you; it grants nothing
extra in the service.

## How it works

- Remote servers are reached over streamable HTTP (MCP revision 2025-11-25), with OAuth per the
  MCP authorization spec: protected resource metadata, authorization server metadata, dynamic
  client registration, PKCE (S256), resource indicators and refresh tokens.
- Tokens, refresh tokens, headers and client secrets are encrypted at rest with the server's key.
- Calls go through Tangent's outbound guard: no redirects, no private addresses unless the
  operator allows them (`TANGENT_ALLOW_PRIVATE_OUTBOUND=1`), and errors report only the status.
- API: `GET /api/agent/connectors`, `PUT /api/agent/connectors/policy`, `POST /api/agent/connectors`,
  `POST /api/agent/connectors/{id}/connect`, `GET /api/agent/connectors/{id}/tools`,
  `DELETE /api/agent/connectors/{id}/account`, `DELETE /api/agent/connectors/{id}`,
  `POST /api/automation-runs/{run}/approvals/{approval}`.

## Sign-in safety

- Connect opens a Tangent page in your browser first. It names the Tangent account the sign-in
  is for, works once, and gives that browser a cookie. Only the same browser can finish the
  sign-in, so a link someone sends you can't connect your account to theirs. Close the page if
  it names someone else.
- Tangent uses a server's sign-in, token and registration addresses only when they start with
  `https://` (or `http://` to loopback and private hosts when the operator allows those). The
  apps open nothing else.

## Directory listings

These listings appear in Settings › Integrations under "Agent connectors (MCP)". Each person
connects their own account in Settings › Agent personalization › MCP connectors.

### Myeline

An admin can add Myeline under Settings › MCP connectors. In Agent personalization,
connect your own Myeline account through OAuth. The [Myeline documentation](https://myeline.si/docs)
lists the endpoint and available tools. Choose Myeline in the catalog or use
https://cortex.myeline.si/mcp as the custom server URL.

Ask the agent to propose a decision from an issue with its source. Review the
proposed fact in Myeline before asking the agent to find it in a new conversation.
Search results include the source provided to Myeline. Retract a fact there to
remove it from future results. Only send facts that you can share with Myeline.

### Mixpanel MCP

Add Mixpanel from the catalog (US, EU or India region). The agent answers product analytics
questions with funnels, retention and dashboards, using each person's own Mixpanel login.

### Segwise

Add Segwise from the catalog. The agent compares ad creatives by AI tag and generates ads
after you approve them.

### AppDeploy

Add AppDeploy from the catalog. Ask the agent on an issue or in a chat to publish a web app; it
answers with the public link.

### Paper

Add Paper from the catalog (`https://mcp.paper.design`). The agent reads issues into Paper
designs. Automations can use it with the owner's Paper login.
