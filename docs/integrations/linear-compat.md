# Working with Linear integrations

Many teams already run tools that talk to Linear. Tangent can stand in for Linear for some of them.
Whether a tool can switch depends on how it reaches Linear, so this page sorts integrations that way.

Tangent serves a Linear-compatible API next to its own:

- `POST /graphql` answers in Linear's GraphQL shape.
- Personal API keys and OAuth apps work the same way they do with Linear.
- Webhooks are delivered in Linear's payload format and carry Linear's signature header.

IDs such as `API-02` and `INT-01` name a feature; the tests use the same IDs.

## Three kinds of integration

### a. Tools that let you change the API address

These are the scripts, CLIs, internal tools and automations that you run yourself.
To move one to Tangent, point it at `https://<your-tangent>/graphql` and give it a Tangent API key.

- **The TypeScript SDK (`@linear/sdk`, API-17).** Pass `apiUrl`. This is tested on every change; see
  [For implementers](#for-implementers).
- **Your own scripts, GitHub Actions and internal tools.** These work if they use the SDK or plain
  GraphQL.
- **Automation platforms.** n8n, Make, Pipedream and Retool all have generic GraphQL or HTTP steps
  that accept any address. Their built-in "Linear" steps usually have Linear's address fixed in
  them; use the generic step instead.
- **Open-source tools with the address written into the code.** Examples are Raycast extensions,
  community MCP servers and Cyrus. These need a small patch or fork that reads the address from a
  setting.

Only the parts of the API that Tangent has are available: issues, comments, labels, teams, users,
workflow states, projects, project milestones, project labels, cycles, issue relations, custom
views, notifications, favorites, attachments, project links, team memberships, file uploads,
webhooks and live subscriptions. Anything else returns a clear error instead of a wrong answer.
`GET /api/graphql-support` lists which fields of each type Tangent answers.

Tangent also has its own TypeScript SDK in [`sdk/typescript/`](../../sdk/typescript/). It is
generated from a Tangent server and only selects fields Tangent answers.

### b. Hosted services fixed to Linear's own servers

Slack, GitHub, Sentry, Zendesk, Zapier and most other hosted apps connect through Linear's OAuth
and call `api.linear.app` from their own servers. You cannot change that address, so these will
not talk to a Tangent server directly.

**Redirecting Linear's domain is not supported.** Tricks with DNS, hosts files or self-made
certificates break TLS for everyone else and would not reach the vendors' servers anyway.

There are three realistic ways to bring these to Tangent:

1. **A Linear bridge.** A small service keeps a real Linear workspace and a Tangent server in sync,
   both ways. Hosted apps keep talking to Linear, and the bridge copies their changes into Tangent.
   This is the only route that covers every hosted integration at once. It needs a Linear
   workspace and is not built yet.
2. **Native Tangent connectors.** Build Tangent's own Slack, GitHub and Sentry connections. These
   are the services teams use most.
3. **Ask vendors for a custom-endpoint setting.** Vendors already do this for self-hosted GitLab
   and Jira. Tangent's compatible API means a vendor only has to add an address field.

### c. Webhook consumers

Webhook consumers are services that only receive Linear webhooks. They work with Tangent as they
are, as long as the receiving end can be pointed at a new sender, which it almost always can.

- Create the webhook in Tangent with `webhookCreate`. Give it the same URL and a signing secret.
- Tangent sends Linear-shaped bodies for issues, comments and labels. Each request carries a
  `Linear-Signature` header (HMAC-SHA256, hex) and a `webhookTimestamp`.
- Existing verification code, including the SDK's `LinearWebhookClient`, accepts these requests
  without changes (API-12, API-14).

## Popular integrations

| Integration | Ledger | Kind | What works today |
|---|---|---|---|
| Your scripts on `@linear/sdk` | API-17, API-02 | a | Yes: set `apiUrl` |
| Custom webhook receivers | API-12, API-14 | c | Yes: same payloads and signature |
| n8n | DIR-158 | a | Yes, through the GraphQL or HTTP Request node |
| Make | DIR-166 | a | Yes, through the HTTP module |
| Pipedream | DIR-147 | a | Yes, in a code step that uses the SDK |
| Retool | DIR-089 | a | Yes, as a GraphQL resource |
| Raycast extension | DIR-121 | a | Needs a fork or patch |
| Cyrus (open-source coding agent) | DIR-008 | a | Needs a fork or patch, plus the agent APIs |
| Claude, ChatGPT and Cursor through MCP | DIR-042, DIR-043, DIR-044 | b | No: these use Linear's hosted MCP. A community MCP server with a patched address works |
| Codex, Cursor agent, GitHub Copilot, Devin | DIR-001, DIR-002, DIR-003, DIR-006 | b | No: these need Linear's agent APIs and OAuth |
| Slack | INT-01, INT-07, INT-09, INT-13, INT-18 | b | Bridge or native connector |
| GitHub | GIT-01, GIT-09, GIT-10 | b | Bridge or native connector |
| GitLab | GIT-39 | b | Bridge or native connector |
| Jira sync | INT-28 | b | Bridge |
| Sentry | INT-41–INT-44 | b | Bridge or native connector |
| Zendesk | INT-46 | b | Bridge |
| Intercom | INT-53 | b | Bridge |
| Front | INT-58 | b | Bridge |
| Salesforce | INT-60 | b | Bridge |
| Google Sheets | INT-67 | b | Bridge |
| Figma | INT-70 | b | Bridge |
| Discord | INT-73 | b | Bridge |
| Zapier | INT-77, INT-78 | b | Bridge. A generic webhook or HTTP step could call Tangent (untested) |
| Notion | INT-79 | b | Bridge |
| Airbyte | INT-80 | b | Bridge. The open-source connector needs a patch |
| Unito | DIR-128 | b | Bridge |
| incident.io | DIR-172 | b | Bridge |
| Vercel | DIR-176 | b | Bridge |
| Datadog | DIR-324 | b | Bridge |
| Loom | DIR-223 | b | Bridge |
| Canny | DIR-312 | b | Bridge |
| Plain | DIR-316 | b | Bridge |

In this table, "a" means a setting or generic step accepts another address. Tools whose source
has the address written in are listed as needing a fork or patch. Nothing in the table was tested
against these vendors' live services; only the SDK and webhook rows are covered by Tangent's tests.

## What to build next

These are ranked by how many integrations each one unlocks:

1. **Linear bridge.** It unlocks every row marked "b".
2. **A hosted MCP endpoint (API-32).** It unlocks Claude, ChatGPT, Cursor and other MCP clients
   without patches.
3. **Agent APIs (API-27 to API-31).** These cover Codex, Cursor, Copilot, Devin and Cyrus.
4. **Native Slack and GitHub connectors.** They can use the attachments API (API-24), which
   Tangent now has.
5. **Client-credentials OAuth (API-08) and the customer API (API-26).**

<details>
<summary><strong>For implementers</strong></summary>

### Endpoints

| Path | Purpose |
|---|---|
| `POST /graphql` | Linear-shaped GraphQL API |
| `GET /graphql` (WebSocket) | GraphQL subscriptions over the `graphql-transport-ws` protocol |
| `PUT /api/files/{id}` | Upload the bytes for a `fileUpload` request, to its signed `uploadUrl` |
| `GET /api/files/{id}` | Fetch a file, with a token or API key, or with a signed link |
| `GET /api/graphql-support` | Which fields of each type Tangent answers, and which answer empty (needs a token or API key) |
| `POST /api/api-keys` | Mint a personal API key for the caller. Needs a Tangent token: an API key makes no keys (`403`). Body: `{"label": "..."}` |
| `DELETE /api/api-keys/{id}` | Revoke one of your keys. A key can revoke itself, and no other |
| `POST /oauth/apps` | Register an OAuth app (needs a Tangent token or API key, not an OAuth token). Body: `{"name": "...", "redirectUris": ["..."]}`. Returns the client id and secret. Redirect URIs are `http(s)` URLs or a native app's own scheme (`vscode://publisher.ext/callback`, `raycast://oauth?…`); `javascript:`, `data:`, `file:` and similar schemes and URIs with a fragment are refused. A loopback redirect (`http://127.0.0.1/cb`, `http://[::1]/cb`, `http://localhost/cb`) matches any port at sign-in, so desktop apps can listen on a free port (RFC 8252) |
| `GET/POST /oauth/authorize` | Consent page for the authorization-code flow, with PKCE S256 or plain |
| `POST /oauth/token` | `authorization_code` and `refresh_token` grants. Refresh tokens rotate |
| `POST /oauth/revoke` | Revoke an access or refresh token, and with it the whole grant |

Set `TANGENT_PUBLIC_URL` to the address users reach the server at. Issue `url` fields, webhook
payloads and the OAuth pages use it.

### Auth

- A **personal API key** is sent bare: `Authorization: tangent_api_…`. Limited to teams, it shows
  [only what belongs to them and to the workspace](../security.md).
- An **OAuth access token** is sent as `Authorization: Bearer …`.
- Tangent's own sync tokens are accepted in either form.
- Keys are stored hashed. To mint one from the command line, run
  `tangent-server api-key --db tangent.db [--label NAME] [--user EMAIL]`.
- Personal OAuth grants include `read` and can request `write`, `issues:create`,
  `comments:create` or `admin`. Only people can receive `admin`.
  By default a new token includes the user's earlier grants to that client.
  Shared clients such as [Tangent Connect for VS Code](../../server/extensions/tangent-connect/README.md)
  can send `include_granted_scopes=false` to `/oauth/authorize`. This limits the code
  and subsequent refreshes to the requested permissions plus `read`. Revoking
  the app in API settings still ends all its sessions for that user.
- For apps acting as themselves, customer and initiative access requires separate grants.
  Request `customer:read` or `initiative:read` for reads, or the corresponding
  `customer:write` or `initiative:write` for reads and writes. A general `write` grant
  alone gives an app no access to these areas. Existing installations can request
  additional scopes through the consent flow.
- The consent page asks the user to paste a Tangent token or API key, because Tangent has no
  browser sign-in yet.
- When a request is not authenticated, the server answers 400 with a GraphQL error whose
  `extensions.type` is `authentication error`. The SDK raises it as `AuthenticationError`.

### GraphQL

The schema is Linear's public SDL, vendored with its MIT notice in
[`server/compat/linear-schema/`](../../server/compat/linear-schema/). Introspection returns the
whole schema, so typed clients validate. Every field is resolved in `server/src/compat/`:

- **Queries.** `viewer`, `organization`, `teams`, `team` (by id or key), `users`, `user`,
  `workflowStates`, `workflowState`, `issueLabels`, `issueLabel`, `issues`, `issue` (by UUID or
  `TNG-12`), `searchIssues`, `issueVcsBranchSearch` (the issue a git branch names, such as
  `ada/tng-12-fix-login`; `null` when none), `comments`, `comment`, `webhooks` and `webhook`. Also `projects`,
  `project`, `projectStatuses`, `projectMilestones`, `projectLabels`, `cycles`, `issueRelations`,
  `customViews`, `notifications`, `favorites`, `attachments`, `attachmentsForURL`,
  `entityExternalLink`, `teamMemberships` and `projectUpdates`, each with its single-record query.
- **Releases (read-only).** `releasePipelines`, `releaseStages`, `releases` and `releaseNotes`,
  each with its single-record query (`releasePipeline` also takes the slug), answered from
  Tangent's release pipelines (`server/src/compat/releases.rs`). A release's `issues` and
  `issueCount` are the ones the caller sees; guests see no releases. A pipeline in Recently
  deleted is `trashed` and, with its releases, stages and notes, left out of lists unless
  `includeArchived: true`. A note's `documentContent` is not served. There are no release
  mutations or filters here: change releases in the apps, through `/api/mutate`, or with
  `POST /api/releases/sync`.
- **History and cycle progress (reporting apps).** `Issue.history` lists an issue's changes as
  `IssueHistory` nodes, newest first and paginated: status, assignee, delegate, priority,
  estimate, title, labels (`addedLabelIds`, `removedLabelIds`), project, cycle, parent and team,
  `updatedDescription`, `archived` and `trashed`, each with its `actor` and `createdAt`. Changes one
  person made at once share a node. It comes from the same op log as the apps' Activity feed
  (`server/src/compat/analytics.rs`), with every tracked field whatever the team's verbose-history
  setting. `Cycle.scopeHistory`, `completedScopeHistory`, `inProgressScopeHistory`,
  `issueCountHistory` and `completedIssueCountHistory` give one value per day of the cycle so far
  (to its last day once it has ended): the cycle's work at the end of that day in the team's time
  zone, in points when the team uses estimates, as the apps' cycle graph counts it (canceled,
  archived and trashed issues leave the scope; issue counts are always one per issue).
  `Cycle.uncompletedIssuesUponClose` is what was still open when a cycle closed, and
  `Issue.addedToCycleAt` when an issue joined its cycle. `Issue.startedAt` is the first move into
  a started status: moving on from In Progress to In Review keeps it.
- **Dates.** A `TimelessDate` input (`dueDate`, `targetDate`, `startDate`) sent as a full
  timestamp, as JavaScript's `toISOString()` writes it, keeps only its date.
- **Search.** `searchIssues` matches every word of `term` in titles and descriptions (a word
  matches words that start with it; filler words are dropped), quoted phrases only together and
  in order, and identifiers loosely (`tng12`, `TNG 12`, former team keys). With
  `includeComments: true` it also searches comment bodies. Results keep the list order
  (`orderBy`), not best match first; MCP `search_issues` ranks. Shared code: `server/src/search.rs`.
- **Mutations.** `issueCreate`, `issueUpdate`, `issueArchive`, `issueUnarchive`, `commentCreate`,
  `commentUpdate`, `commentDelete`, `issueLabelCreate`, `webhookCreate`, `webhookUpdate` and
  `webhookDelete`. Also create, update and delete (or archive and unarchive) for projects,
  milestones, project labels (with `projectAddLabel` and `projectRemoveLabel`), cycles, issue
  relations, custom views, favorites, attachments (with `attachmentLinkURL`), project links and
  team memberships; `issueSubscribe` and `issueUnsubscribe`; the notification updates and bulk
  read, unread and archive mutations; `projectUpdateCreate` (a status update with `body` and
  `health`, posted as the caller); and `fileUpload`.
- **Moving issues between teams.** `issueUpdate(input: { teamId })` moves the issue, as
  Linear's does (its schema: "Moving an issue gives it a new team identifier and maps
  team-specific values, such as status and labels, to the destination team. Its UUID and
  previous identifiers are preserved."). The move is the apps' own (`lifecycle::before_issue_move`):
  the issue keeps its id, gets the next number in the new team, maps its status to the new
  team's status of the same type, and lists the old identifier in `Issue.previousIdentifiers`
  (which still finds it). The caller needs write access to both teams. Before wave 25 Tangent
  refused team moves.
- **Trash.** `issueDelete` and `issueArchive(trash: true)` put an issue in the trash (its
  sub-issues stay put: unlike Linear, the API trashes only the issue). A trashed issue is gone from
  lists, `issue(id)` (not found), writes, counts, and its comments, attachments, relations,
  notifications and favorites, until `issueUnarchive` restores it. `includeArchived: true` lists
  trashed issues with `trashed: true`. Webhooks send an Issue `remove` on trash and `create` on
  restore, and nothing about a trashed issue in between; subscriptions fire `issueArchived` and
  `issueUnarchived`. `permanentlyDelete` is refused (the server purges after 30 days).
- **Archived and trashed projects.** As in Linear, the server archives ("auto-prunes") closed
  projects after the lead team's auto-archive period: `Project.autoArchivedAt` and `archivedAt`
  are set, and the project leaves lists unless `includeArchived: true`. `projectDelete` (and the
  deprecated `projectArchive`, which is the same) moves a project to the trash (Recently
  deleted): `trashed: true`, and `archivedAt` set too, as in Linear. `projectUnarchive` restores
  both an archived and a trashed project. `projectArchived` and `projectUnarchived`
  subscriptions fire for both. There is no other way to archive a project.
- **Team lifecycle.** `Team.autoArchivePeriod` (always set: 1, 3, 6, 9 or 12 months, default 6),
  `autoClosePeriod` (null while auto-close is off) and `autoCloseStateId` read the team's
  settings. They are read-only here: Tangent has no `teamUpdate` yet, so change them in the apps
  or through `/api/mutate`.
- **Access.** Every record is read and written with the caller's own access: private teams,
  guests and project membership apply to the API as they do in the apps.
- **Export.** Every list query pages to the end with `after`, and `includeArchived: true` adds
  archived records, so a script can copy all of a workspace's records (IMP-08).
- **Connections.** Relay `nodes`, `edges` and `pageInfo`, with `first`, `after`, `last` and
  `before` (at most 250). Results are newest first by `createdAt`, or by `updatedAt` through
  `orderBy`.
- **Filters.** The common `IssueFilter`, `CommentFilter`, `TeamFilter`, `UserFilter`,
  `WorkflowStateFilter` and `IssueLabelFilter` keys, with `and` and `or`. Comparators are `eq`,
  `neq`, `in`, `nin`, `lt`, `lte`, `gt`, `gte`, `null`, the `contains` and `startsWith` families,
  ISO durations such as `-P2W`, and `some`, `every` and `none` on collections. An unknown key is an
  error, never ignored.
- **Fields for features Tangent does not have.** SLAs, reactions and similar
  fields answer with a truthful empty value: `null`, `false`, `0` or `[]`. These fields are listed
  in `NOT_APPLICABLE` in `resolve.rs`.
- **Every other unanswered field or argument.** These return a GraphQL error with
  `extensions.type = "feature not accessible"`, which the SDK raises as `FeatureNotAccessibleError`.
- **Writes.** Every write goes through `Store::mutate`, the same op log as `/api/mutate`, so native
  clients see API changes live. `issueArchive` sets the new `archived_at` column.

### Webhooks

- A dispatcher task follows the op log, so writes from any source fire: the API, native sync and
  the apps.
- Each delivery carries `{action, type, data, url, createdAt, organizationId, webhookTimestamp,
  webhookId}`. Updates also carry `updatedFrom`, and every delivery carries `actor`.
- The headers are `Linear-Signature` (hex HMAC-SHA256 of the body), `Linear-Delivery`,
  `Linear-Event` and `Linear-Timestamp`.
- A failed delivery is retried after 1 minute, 1 hour and 6 hours. Each retry is signed again with
  a fresh timestamp. Failures are recorded and exposed as `webhook.failures`.
- Delivery never blocks a request.
- Resource types: `Issue`, `Comment`, `IssueLabel`, `Attachment`, `Reaction`, `Project`,
  `ProjectUpdate`, `ProjectLabel`, `Cycle`, `Document`, `Initiative`, `InitiativeUpdate`, `User` and
  `IssueSLA`. Pages private to their people, integration users, page comments and trashed issues
  are never sent. Workspace-level types (people, initiatives, project labels) reach only webhooks
  for all public teams.
- Owners and admins choose optional app events in Settings → API → OAuth apps → Choose events.
  The new-app form, app manifest, `POST /api/oauth/apps` and `PATCH /api/oauth/apps/{id}` accept
  `webhookEvents`. For example, `{"webhookEvents":["AppUserNotification","IssueSLA"]}` enables
  just those optional streams. Leaving the field out of a patch preserves the current selection.
  An empty array turns off all four. Data webhooks and agent session events are independent.
  The server rejects duplicate or unknown names.
  - `AppUserNotification` covers delegation, removal, status changes, new comments, mentions
    in descriptions or comments, and reactions to issues and comments authored by the app.
    A direct mention takes precedence over a new-comment alert. The app skips its own actions.
  - `PermissionChange` sends `teamAccessChanged` with added and removed team IDs and
    `canAccessAllPublicTeams`. The server compares effective access when teams change,
    an admin changes an agent’s reach or the app is reinstalled.
  - `OAuthAuthorization` selects the `OAuthApp` / `revoked` payload. The event includes
    `oauthClientId`, `organizationId` and `webhookId`. An individual revocation also names
    the person in `userId`. Uninstall and deletion use the last signing secret.
  - `IssueSLA` sends `set`, `highRisk` and `breached` with `issueData`. It is opt-in.
    The other three streams default to on for compatibility with earlier installs.
- A webhook whose deliveries fail every attempt 10 times in a row is turned off; its creator (else
  the app's owner, else the admins) gets a "Webhook turned off" inbox item. Turning it back on
  resets the count. Tangent adds two fields to `Webhook`: `consecutiveFailures` (deliveries in
  a row that failed every attempt; a success or turning it back on resets it) and
  `totalFailures` (every such delivery). `failures` lists recorded attempts, up to 50. `TANGENT_WEBHOOK_RETRY_SECONDS` (e.g. `60,3600,21600`, empty for none) and
  `TANGENT_WEBHOOK_DISABLE_AFTER` change the schedule.
- `webhooks`, `webhook`, `Team.webhooks`, `webhookUpdate`, `webhookDelete` and
  `webhookRotateSecret` cover the workspace's own webhooks. An installed OAuth app's webhook
  belongs to the app (its URL and secret are the app's settings) and is not listed or changed
  there; `OAuthApp` `revoked` goes to it only while it is on.
- A team webhook must subscribe to at least one type with team events: `User`, `Initiative`,
  `InitiativeUpdate` and `ProjectLabel` alone are refused (they reach only workspace-wide
  webhooks, so it could never fire), on create and on `webhookUpdate`.
- Quotas: 30 webhooks per team and 50 per workspace (app webhooks don't count), and one per URL
  per scope, checked on create and when `webhookUpdate` changes the URL. The check and the write
  are one transaction. `webhookRotateSecret(id)` returns a new signing secret; the old one stops
  verifying.
- Settings › API › Webhooks in the Mac app creates, labels, scopes, filters, pauses, rotates and
  deletes webhooks and lists their failures. The TypeScript SDK has `TangentWebhookClient` for
  receivers (`sdk/typescript/src/webhooks.ts`).

### Attachments

- `attachmentCreate` is idempotent per issue and URL: creating the same URL again updates the
  existing attachment. `iconUrl` sets its icon and `metadata` holds any JSON object.
- Linear's ticket links `attachmentLinkZendesk` (needs `url`), `attachmentLinkIntercom`,
  `attachmentLinkFront` and `attachmentLinkSlack` (with `syncToCommentThread` when Slack is
  connected and the channel is connected to the issue's team) make external links with a source and the ticket's id, one per ticket on an issue.
  `sourceType` names the link's product (`zendesk`, `pylon`, …) when it has one. See
  [support-desks.md](support-desks.md).
- The apps read two optional keys from `metadata` to build a detail sheet:

```json
{ "messages":   [{ "subject": "…", "body": "…", "author": "…", "timestamp": "2026-12-01T10:00:00Z" }],
  "attributes": [{ "name": "Severity", "value": "High" }] }
```

- A subtitle may contain `{{date:<ISO 8601>}}`. Each viewer sees it relative to their own clock,
  for example "updated 5 hours ago".

### Files

- `fileUpload(contentType, filename, size)` returns an `uploadUrl`, an `assetUrl` and the headers
  to send. PUT the bytes to `uploadUrl` within its lifetime; the content type and size must match
  the request, and a URL works once. `makePublic` is refused: files are never public.
- Fetching `assetUrl` needs a token or API key, and the caller must be able to see something that
  links the file (an issue, comment, project, milestone, attachment or project link), or have
  uploaded it.
- Send the header `public-file-urls-expire-in: <seconds>` on a GraphQL request, and file links in
  descriptions, comment bodies and attachment URLs come back signed. A signed link works without a
  token until it expires.
- Images in the markdown of issue, project and milestone descriptions and comment bodies are moved
  into Tangent's own storage. `data:` images are stored before the write. Linked images are fetched after the write and the text is updated. The fetch follows no
  redirects, accepts only images (not SVG) and refuses private and loopback addresses. Set
  `TANGENT_REHOST_PRIVATE_HOSTS=1` to allow private addresses, for example on a closed network.

### Subscriptions

- Connect a WebSocket to `/graphql` with the `graphql-transport-ws` protocol. Send the API key
  or token in `connection_init` as `{"Authorization": "…"}`, or in the upgrade request's header.
- Fields are named like Linear's: `issueCreated`, `issueUpdated`, `issueArchived`,
  `issueUnarchived`, `issueDeleted`, and the same for comments, cycles, favorites, issue labels,
  issue relations, notifications, projects, project labels, teams, team memberships, users and
  workflow states. Issue fields take `assigneeId`, `parentId`, `projectId`, `stateId` and `teamId`
  filters.
- Each event is checked against the subscriber's current access. Losing access to a record, or
  being deactivated, stops its events at once.

### Rate limits

| Budget | Default | Setting |
|---|---|---|
| Requests per person per hour | 5,000 | `TANGENT_API_REQUESTS_PER_HOUR` |
| Query complexity per person per hour | 3,000,000 | `TANGENT_API_COMPLEXITY_PER_HOUR` |
| Complexity of a single query | 25,000 | `TANGENT_API_MAX_COMPLEXITY` |
| Requests per address per hour, signed in or not | 10,000 | `TANGENT_API_IP_REQUESTS_PER_HOUR` |

- Budgets refill evenly over the hour.
- Complexity counts 0.1 per scalar field and 1 per object. A list counts its `first` or `last`,
  or 50 when neither is given.
- Every response carries `X-RateLimit-Requests-Limit`, `-Remaining` and `-Reset`, the same three
  for `Complexity`, and `X-Complexity`.
- Over budget, the server answers 429 with `extensions.type = "ratelimited"` and `Retry-After`. A
  single query over the cap answers 400 with the same type.
- Budgets scale by plan. A self-hosted server has no billing, so its operator defines plans in
  `TANGENT_API_PLANS` (JSON) and assigns them to roles, to OAuth apps and to named people. A
  plan's missing budgets are the defaults above; the per-address budget is the same for
  everyone. First match wins: a person in `people`, then an OAuth token (`oauth`), then the
  caller's role (`roles`), else the defaults (plan `default`). An invalid value stops the
  server at start-up.

  ```json
  { "plans": { "light": { "requestsPerHour": 500, "complexityPerHour": 200000 },
               "integration": { "requestsPerHour": 20000, "maxComplexity": 50000 } },
    "roles": { "guest": "light" },
    "oauth": "integration",
    "people": { "ci-bot@example.com": "integration" } }
  ```

- Each plan keeps its own buckets: a person's OAuth app does not spend the budget of their
  personal key. `X-RateLimit-Plan` names the plan in force, and `rateLimitStatus` returns it as
  `kind`, the caller as `identifier`, and a `requestLimit` and a `complexityLimit` entry.

### Tangent's TypeScript SDK

[`sdk/typescript/`](../../sdk/typescript/) is generated from a Tangent server's introspection
and its support report:

```sh
node sdk/typescript/scripts/generate.mjs --url https://tangent.example.com/graphql --key tangent_api_…
```

It has typed models with lazy relations and update, archive and delete helpers, paged lists with
`fetchNext`, `fetchAll` and `for await`, `rawRequest` with response headers, and error classes
for each error type. `npm run typecheck` in `sdk/typescript` checks it with `tsc --strict`. The
README has an example.

### Pointing the SDK at Tangent

```js
import { LinearClient } from "@linear/sdk";
const linear = new LinearClient({
  apiKey: process.env.TANGENT_API_KEY,
  apiUrl: "https://tangent.example.com/graphql",
});
```

The SDK requires `https` unless the host is `localhost`, `127.0.0.1` or `[::1]`.

### Conformance checks

- Rust tests are in `server/tests/compat.rs`, `compat_entities.rs`, `compat_files.rs`,
  `compat_subscriptions.rs`, `compat_limits.rs` and `compat_support.rs`. Run one with, for
  example, `cargo test --test all compat_files::`. Image rehosting is tested against a local mock host.
- The SDK check drives the real `@linear/sdk` against a throwaway server, then generates
  Tangent's own SDK from that server and exercises it:

```sh
cargo build                     # in server/
cd server/compat/sdk-check
npm install
npm run check                   # spawns target/debug/tangent-server on a free port
# or against a running server:
TANGENT_URL=http://127.0.0.1:PORT/graphql TANGENT_API_KEY=tangent_api_… npm run check
```

### Known gaps

- Not implemented:
  - document trash and sharing (pages are read, created and edited: `documents`,
    `documentCreate`, `documentUpdate`; issue history is served by `compat/analytics.rs`;
    customers and customer requests are served: see
    `feedback-crm.md#customer-api`);
  - the `sort` argument, issue delete and trash, and moving an issue to another team;
  - client credentials and team-scoped keys.
- The OAuth and webhook tables are server-only and are not synced to clients.

</details>
