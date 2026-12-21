# Rich embeds and the Figma plugin

Paste a Figma, Loom, YouTube, Descript or Tella link on a line of its own in an issue
description, a comment or a document, and Tangent shows it as a preview: a snapshot of the
design, or the video's poster that plays in place when clicked. The server fetches each
preview once and keeps it (`server/src/embeds.rs`), so the apps never contact the vendor to
draw it, and opening an issue doesn't tell other sites who looked at it. Like most previews,
a snapshot stays as it was when the link was added until someone refreshes it.

Links to a Doop canvas or frame on one of the workspace's Doop servers preview the same way
(provider `doop`); see `doop.md#doop-link-previews`.

A link written inside a sentence, or as `[text](url)` where the text is the address, stays a
plain link. To keep a pasted link from turning into a preview, choose "Keep as link" when you
paste it.

## Figma

Figma frame and file links show as snapshot previews. A frame link (`?node-id=…`) shows that
frame; a file link shows the file's thumbnail. The caption names the frame and the file.

**Connect Figma** once for the workspace, in Settings › Integrations › Figma (people who
manage integrations; `server/src/figma.rs`):

- **Connect Figma** signs in with Figma when the operator has registered a Figma app
  (`TANGENT_FIGMA_CLIENT_ID`, `TANGENT_FIGMA_CLIENT_SECRET`; redirect URL
  `<your Tangent address>/api/integrations/figma/callback`; scopes `file_content:read` and
  `current_user:read`). Tangent refreshes the access token before it expires.
- Otherwise, paste a **personal access token** (Figma › Settings › Security › Personal access
  tokens, with read access to file content). Tangent checks it with Figma (`GET /v1/me`) before
  saving it.

The token is stored encrypted on the server and never shown again; the section shows the
connected account, how it was connected and by whom, and Disconnect. The API is
`GET|DELETE /api/integrations/figma`, `PUT /api/integrations/figma/token` `{"token"}` and
`POST /api/integrations/figma/connect` (gives Figma's sign-in page). Tangent reads files with
this one connection, so a file must be shared with the person who connected it. When it isn't, the preview reads "The
person who connected Figma can't open this file. Share it with them, then refresh." The
connection's health (Settings › Integrations › Figma) shows the last failure's status code,
never what Figma wrote.

**Refresh**: while editing the description or comment, point at the preview and click the
refresh button. A failed refresh keeps the snapshot people already saw and says why.

What Tangent calls: `GET /v1/files/:key/nodes?ids=…&depth=1` (the frame's name),
`GET /v1/images/:key?ids=…&format=png&scale=2` (the render) or `GET /v1/files/:key?depth=1`
(a file's name and thumbnail), then the image itself, without the token. File keys and node ids
are checked against strict patterns before they go into a request.

## Video embeds

Loom (`loom.com/share/…`), YouTube (`youtube.com/watch?v=…`, `youtu.be/…`, `/shorts/…`),
Descript (`share.descript.com/view/…`) and Tella (`tella.tv/video/…`, `tella.com/video/…`) links
show the video's poster, title and author. Clicking the poster plays the video in place with the
provider's own player; only then does the app load anything from the provider. Nothing needs
connecting: the server asks each provider's public oEmbed endpoint.

| Provider | oEmbed endpoint |
|---|---|
| Loom | `https://www.loom.com/v1/oembed` |
| YouTube | `https://www.youtube.com/oembed` |
| Descript | `https://api.descript.com/v2/oembed` |
| Tella | `https://www.tella.tv/api/oembed` |

A private video reads "This video is private, so it can't be previewed." The player address is
used only when it is on the provider's own host. People who manage integrations can point a
provider at another endpoint (an oEmbed proxy, or a test double):
`PUT /api/embeds/settings` with `{"endpoints": {"loom": "https://…"}}` (`null` restores the
default). Settings › Integrations › Directory › Media and design lists each provider with the
number of embeds kept.

## Who sees a preview, and how much the server keeps

- A preview is answered only to someone who can see an issue description, a comment, a
  document or a project update that holds the link (any spelling of the same link). Anyone else
  gets 404, as if there were none: a private team's Figma frame stays private from guests and
  from people outside the team. The snapshot image follows the same rule. A link that is in no
  saved text yet shows its preview once the text is saved.
- Each person can make the server fetch 60 new snapshots or refreshes per ten minutes (workspace
  setting `embeds_fetches_per_window`); past that, new previews answer 429 for a while. Reading a
  kept snapshot doesn't count.
- Snapshot images take at most 256 MB in total (workspace setting `embeds_storage_max_bytes`).
  Past it, the snapshots viewed least recently are dropped; they are taken again when next
  viewed.
- Every hour the server drops snapshots whose link no longer appears anywhere.

## API

- `GET /api/embeds?url=<link>`: the preview (`provider`, `kind` design or video, `title`,
  `subtitle`, `image` (`/api/embeds/images/<id>`), `imageWidth`, `imageHeight`, `player`,
  `status` ok, stale or error, `error {code, message}`, `fetchedAt`, `refreshes`). The first
  request takes the snapshot. Guests read kept snapshots only. 404 when the link is in nothing
  the caller can see; 429 over the fetch limit.
- `POST /api/embeds/refresh` `{"url"}`: take it again. Not for guests.
- `GET /api/embeds/images/<id>`: the snapshot image, for whoever may see its link.
- `GET|PUT /api/embeds/settings`: the endpoint overrides and counts (manage integrations).

Every outbound call goes through the server's pinned client (no redirects, private addresses
refused unless the operator sets `TANGENT_ALLOW_PRIVATE_OUTBOUND=1`).

## Figma plugin

`integrations/figma-plugin` is a Figma plugin that works with Tangent's GraphQL API.

- **Create issues**: select pages, frames or sections and press **+**. The issue is filed in a
  team you've joined and linked to each selected element (a layer inside a frame counts as its
  frame).
- **Linked issues**: the plugin lists every issue linked to the file. Selecting an issue, or one
  of its linked elements under the description, takes you to that page, frame or section.
- **Link existing issues**: find an issue by ID, title or description and link the selection to
  it. Several issues can link to one element, and one issue to several elements.
- **Edit**: change an issue's team, status, assignee and project from Figma. Changes made in
  Tangent show the next time the list loads.
- **Filter and sort**: hide completed or canceled issues, show only issues assigned to you or
  created by you; sort by status, priority, name or created date.

Setup: build with `bun build.mjs` (writes `dist/`), then in Figma choose Plugins › Development ›
Import plugin from manifest and pick `integrations/figma-plugin/manifest.json`. In the plugin,
enter your Tangent server address and a personal API key (Settings › API). Figma gives the
file's key to private and organization plugins; a Community install asks for the file's link
once and keeps the key in the document.

Data: links are ordinary issue links (`https://www.figma.com/design/<file key>/…?node-id=…`), so
anyone who can see the issue sees the file key. Unlinking removes it.

Tests: `node --test test/` in the plugin folder runs it against a mocked API; the server's
`embeds::int_71_*` and `embeds::int_72_*` scenarios run the plugin's own GraphQL documents
(read from `src/queries.ts`) against a real server.
