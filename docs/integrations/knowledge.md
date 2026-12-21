# Docs, whiteboards and portals

Knowledge bases, docs, whiteboards, meeting tools and client portals connect to Tangent like
this: each person signs in with OAuth (or an admin installs the app for the
workspace with `actor=app`), then the app reads and writes over the GraphQL API
(`linear-compat.md`) and hears about changes through its signed webhook or by asking for what
changed since its last look (`updatedAt` cursors). What an app reads is never more than the
person who connected it may see: a private team's work stays out of their previews, searches and
shared pages.

Every product listed here has a scenario test that plays its side over HTTP:
`server/tests/directory/knowledge.rs` (Notion, knowledge search, embeds and whiteboards) and
`server/tests/directory/portals.rs` (share portals, client portals and roadmaps).

## Notion

Paste a Tangent link into Notion and it shows as a live preview (a card) or a mention (the
identifier and title inline). Issues, projects, initiatives, saved views and pages all preview.

How it works:

1. An admin registers an OAuth app named Notion in Settings › API (redirect URI: the callback
   address Notion gives for the connection, on `notion.so`, `notion.com` or `notion.site`;
   Tangent knows the connection by that address). Notion's Link Preview connections are approved by
   Notion; registering the connection on Notion's side is a step for whoever runs the server.
2. The first time a person pastes a Tangent link, Notion asks them to connect: they approve the
   app for themselves (`read` is enough). That grant appears in their Settings › API ›
   Authorized apps, where they can revoke it.
3. Notion asks for the preview with that person's token:

   ```
   POST /api/notion/unfurl
   Authorization: Bearer <token>
   {"uri": "https://tangent.example.com/issue/TNG-12"}
   ```

   The answer is `{"uri", "operations": [{"path": ["attributes"], "set": [...]}]}`. The
   attributes always include `title` and `dev` ("Tangent"), plus `itemId` (the identifier, the
   left side of a mention: `TNG-12`, a project's or initiative's identifier, "View", "Page"),
   `itemIcon` (the status or own colour, as `{r, g, b}`), `state` (status as an enum; for a view,
   "N open of M" issues), `description` (the first line), `owner` (assignee, lead or owner) and
   `updated_at`.
4. When the preview is removed, Notion calls `POST /api/notion/unfurl/delete` with the same
   body.

Only an OAuth app's token is accepted: a personal API key or a native token gets 403, because a
preview belongs to an app. Spellings of one link (a slug, a query string, a fragment, the id
instead of the identifier, `/doc/` for `/document/`) count as one preview, and any of them
removes it. A saved view that is not shared previews only for its owner, as in every other read.

A link the person may not open, or one that is not a Tangent address, answers 404 and stays a
plain link in Notion. A missing or revoked token answers 401 with a `WWW-Authenticate`
challenge, so Notion asks the person to connect again. Every request reads the database afresh,
so a refreshed preview is current. Settings › Integrations shows how many live previews Notion
holds and for how many people; previews other apps hold through the same endpoint are not
counted.

Not supported: pushing a change to Notion the moment it happens. Notion's public docs no longer
describe that call, so a preview is as fresh as Notion's last request for it.

## Knowledge search

- **Glean.** An admin connects Glean's OAuth app. Glean reads people and team membership (a
  private team's work is searchable only by its members), then issues with comments, projects
  and pages, page by page and ordered by `updatedAt`, then only what changed since its last
  crawl (`filter: {updatedAt: {gt: <cursor>}}`, with `includeArchived: true` so trashed issues
  come back flagged and leave the index).
- **Guru.** Each person connects their own account, so Guru's answers draw only on what they
  may see. It syncs issues and pages, answers from `searchIssues` (with `includeComments`) and
  `searchDocuments`, citing each result's `url`, and follows new comments through a cursor on
  `comments(filter: {updatedAt: …})`.
- **Cardinal.** Finds the specs for a topic (`searchDocuments`, `searchProjects`, a project's
  `documents`) and the customer requests on the work (`Issue.needs`), so the spec and the demand
  are side by side.

`searchDocuments` and `searchProjects` take a `term` (every word must appear in a page's title or
text, or a project's name or description) plus the usual `filter`, `first`, `after` and
`orderBy`. Pages have web addresses (`/document/<id>`) like every other entity.

## Embeds and previews

- **Slab**, **Slite**, **Whimsical**, **Hypercontext**: each person connects with OAuth; a pasted
  issue or project link becomes a card (status and colour, assignee or lead, priority, labels,
  dates, progress). They refresh by asking for embedded issues changed since their last look
  (`filter: {id: {in: [...]}, updatedAt: {gt: ...}}`); a trashed issue comes back with
  `trashed: true`. Slab's unified search uses `searchIssues`, `searchProjects` and
  `searchDocuments`; Hypercontext offers your open assigned issues (`viewer.assignedIssues`) for
  an agenda and shows a project's latest update.
- **GitBook**: a confidential OAuth app; its embed block runs its own `issue` query (every field
  of its fragment resolves). Its link parser expects this address shape,
  `/<workspace>/issue/<id>/<slug>`, which Tangent serves as an alias of `/issue/<id>`.
- **Miro**: each person connects with `read,write`. The board lists teams, statuses, people and
  projects, imports a project's issues as cards, turns a sticky note into an issue linked back
  to the board item (`attachmentLinkURL`), changes status, assignee and priority from a card,
  and refreshes cards changed in Tangent since it last looked.

## Share portals, client portals and roadmaps

- **SteelSync** (public and private boards), **Lindie** (read-only project pages), **Roadmark**
  (a roadmap from an initiative and its projects): they read as the person who connected them
  and publish pages of their own. What a public page shows is the app's choice (SteelSync's
  public board leaves out private teams); revoking the app's access ends its pages.
- **Helium Rooms**, **Lucidlane**, **Alignear**: an admin installs the app for the workspace
  (`actor=app`, with a webhook URL). Clients' requests and comments are made by the app for the
  client (`createAsUser`, shown as "<client> via <app>"), linked to the portal ticket; the portal
  finds them again by that link (`attachmentsForURL`) and hears status changes through the
  app's signed webhook. Alignear also reads the active cycle for its cycle report
  (`cycles(filter: {isActive: {eq: true}})`) and its agent files requests through the MCP
  endpoint with the same token.
- **CardBoard**: a release story map whose rows are a project's milestones. It imports the
  project's issues under their milestone, pushes new cards as issues in a release (with a link
  to the card), moves cards between releases (`projectMilestoneId`) and picks up status changes
  through a cursor.
