# Doop

[Doop](https://github.com/MrFruitDude/doop) is an open-source design canvas where people and AI
agents design together. It works with Tangent in three ways:

- **Delegate an issue to Doop.** Doop creates a canvas, runs its design agent on the issue, links
  the canvas in the issue's agent session while it works, and posts the result when it's done.
- **Doop's agents read issues.** Doop's MCP tools `list_linear_issues` and `get_linear_issue`
  read Tangent issues with a personal API key.
- **Doop links preview in Tangent.** A link to a Doop canvas or frame on a line of its own in an
  issue, comment, document or update shows the frame's or canvas's image.

Doop talks to Tangent through Tangent's GraphQL API (`linear-compat.md`), the same
code it uses with Linear. You point Doop's Linear settings at your Tangent server; nothing in
Doop changes.

## Connect Doop to Tangent

You need a person who manages integrations in Tangent, and access to the Doop server's settings.
Below, `TANGENT` is your Tangent server's address (for example `https://tangent.example.com`)
and `DOOP` is your Doop server's (for example `https://doop.design`).

1. **Register Doop as an app in Tangent.** In Tangent, open Settings › API › OAuth apps and
   register an app (or `POST /api/oauth/apps`):
   - Name: **Doop**. People see this name when they delegate an issue.
   - Redirect URL: `DOOP/api/integrations/linear/callback`
   - Webhook URL: `DOOP/webhooks/linear`. Tangent sends agent session events and the
     app-revoked notice there.

   Keep the client ID, client secret and webhook signing secret it shows.
2. **Point Doop at Tangent.** Set these on the Doop server and restart it:

   | Doop setting | Value |
   |---|---|
   | `LINEAR_API_URL` | `TANGENT/graphql` |
   | `LINEAR_TOKEN_URL` | `TANGENT/oauth/token` |
   | `LINEAR_AUTHORIZE_URL` | `TANGENT/oauth/authorize` |
   | `LINEAR_KEYS_URL` | leave unset: Tangent makes personal API keys in its apps, so Doop then shows no key link |
   | `LINEAR_CLIENT_ID` | the app's client ID |
   | `LINEAR_CLIENT_SECRET` | the app's client secret |
   | `LINEAR_WEBHOOK_SECRET` | the app's webhook signing secret |
   | `BETTER_AUTH_URL` | `DOOP` (Doop's own public address, as before) |

   Tangent must be able to reach `DOOP/webhooks/linear`. A Doop on a private network needs the
   Tangent operator to allow private outbound addresses.
3. **Install the agent.** In Doop, open Integrations › Linear and click **Install Doop agent**.
   Doop opens Tangent's install page. A workspace owner or admin approves it and picks the
   teams Doop may work in. Doop asks for `actor=app` with the scopes `read,write,app:assignable`,
   using PKCE.
4. **Tell Tangent where Doop lives** (for link previews and the listing's status): Settings ›
   Integrations › Doop lists your Doop servers. It starts with `doop.design`. Add your own
   server's host, or a pattern for a family of team servers (below).

For Doop's read-only MCP tools, create a personal API key in Tangent (Settings › API) and paste
it into Doop's Integrations › Linear › personal API key. Doop sends it as is in the
`Authorization` header, as Linear expects.

## What works

**Delegation.** Delegate an issue to Doop from the issue's Delegate property (or assign it to
Doop). Tangent starts an agent session and sends Doop a signed `AgentSessionEvent` (`created`).
Doop:

- posts a thought acknowledging the request;
- links the canvas on the session as **Open design in Doop**;
- posts the result (a response) when the design is ready, or an error with what to do next.

The response is also Doop's comment on the issue. Tangent keeps the person assignee; Doop is the
delegate. Doop doesn't mark the issue done. Follow-up edits happen on the Doop canvas.

**Stop.** Stop in the session asks Doop to stop: Doop gets a `prompted` event with the `stop`
signal, cancels the design and posts "Stopped from Linear." with the canvas link.

**Uninstall.** Uninstalling Doop in Tangent (Settings › Agents) ends its sessions, revokes its tokens and sends Doop the `OAuthApp` `revoked` webhook.
Doop then disconnects on its side.

**Delivery and safety.** Every webhook is signed with HMAC-SHA256 over the raw body in
`Linear-Signature` and carries `webhookTimestamp` (milliseconds, refreshed on each retry), which
Doop checks within one minute. Each session event carries the `organizationId`, `appUserId` and
`oauthClientId` that Doop checks against its installation. Doop retries a result with the same
activity id; Tangent refuses the duplicate without posting anything twice, and Doop confirms it
with `agentActivity(id)`. Access tokens last a day; Doop refreshes them, and each refresh
rotates the refresh token.

**Reading issues.** `list_linear_issues` lists open issues, newest updates first, filtered by
team key, assignee or state type, 50 at most per page with cursor paging. `get_linear_issue`
reads one issue and its description by identifier (`TNG-12`) or ID.

## Doop link previews

A Doop link on a line of its own previews when it's on one of the workspace's Doop servers:

- a frame (`DOOP/c/<canvas>?frame=<frame>`) shows Doop's public render of the frame
  (`DOOP/i/<frame>.png`);
- a canvas (`DOOP/c/<canvas>`, optionally `?page=<page>`) shows the image its page offers
  (`og:image`);
- the caption shows the canvas name (the page's `og:title`, when the page has a canvas card) and
  the server.

The Tangent server fetches the preview once and keeps it, as for Figma (`embeds.md`); viewers
never contact Doop. Point at the preview while editing to refresh it. A private canvas has no
public image, so it shows as a plain link card with the Doop name. Click a preview to open it in
Doop.

Previews follow the same rules as other embeds: only people who can see the issue, comment,
document or update holding the link get its preview; each person's previews count toward the
workspace's fetch limit; images count toward the storage cap; unused previews are removed every
hour.

### Doop servers

Settings › Integrations › Doop holds the list (`GET|PUT /api/integrations/doop`
`{"hosts": [...]}`; `null` restores the default). Each entry is a host name, optionally with a
port:

- `doop.design`: one server.
- `*-doop.example.com`: the team servers Doop's launch flow creates
  (`<team>-doop.example.com`). `*` stands for one or more letters, digits or dashes
  in the first part of the host only.
- `*.doop.example.com`: any one subdomain.
- `http://192.168.1.4:3000`: a Doop on a local network without HTTPS. Links must be HTTPS unless
  the entry says `http://`.

Changing the list is audited (`integration.doop_hosts_changed`). The same list tells the Doop
listing in Settings › Integrations which OAuth app is Doop's: the app whose redirect URL is on
one of these servers. The listing reads **Installed** when that app is installed, and
**Registered, not installed yet** when it only exists.

## Known gaps

- `LINEAR_AUTHORIZE_URL` and `LINEAR_KEYS_URL` need a Doop release from after 2026-12-10.
- Ordinary replies in the session don't start another Doop run; Doop says to edit on the canvas.
- Doop's canvas pages carry only Doop's generic page tags today, so a canvas link shows a plain
  card unless Doop adds a canvas card (`og:image`) to the page. Frame links always preview.
