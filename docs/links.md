# Tangent links

The Mac and iOS apps own the `tangent://` scheme. `AppModel.handle(_:)` routes every link; each
kind of link is one small handler that returns early when the link is not its own. The server
offers https addresses for the same links, so a browser, a chat message or a README can carry
them; the server only redirects and never resolves anything itself.

| Path | Opens | Handler | Status |
|---|---|---|---|
| `tangent://sidebar/<page>?server=<host>&team=<id>` | Mac sidebar entry, with an optional team. Favorites use `favorite` with `kind` and `target`. The Mac app checks the server before navigation. | `SidebarActions.swift` | Mac app only |
| `tangent://connect?…` | sign-in / connect to a server (waits for confirmation) | `ConnectLink.swift` | built |
| `tangent://settings/admins` | Settings › Members with the admin list | `AppModel.handle` | built |
| `tangent://new?…` | the new-issue composer, prefilled | `Composer+Templates.swift` (`openNewIssueLink`) | built |
| `tangent://issue/<KEY-n>` | an issue | reserved | later package |
| `tangent://view/<id>[?filter=…]` | a saved view (only if it is shared with you; otherwise a notice), with changed filters | `AppModel.handle` | built |
| `tangent://team/<KEY>/<all\|active\|backlog\|triage>?filter=…` | a team's list with these filters | `SavedViewsUI.swift` (`openListLink`) | built |
| `tangent://my-issues/<assigned\|created\|subscribed>?filter=…`, `cycle/<id>?filter=…`, `label/<id>?filter=…`, `project/<id>/issues?filter=…` | that list with these filters | `openListLink`, `AppModel.handle` | built |
| `tangent://issues?ids=TNG-1,TNG-4` | a one-off list of exactly those issues | `openListLink` | built |
| `tangent://project-update/<id>` | a project update on its project's Updates tab (an update's "Copy link") | `AppModel.handle` (TangentKit `updateRef(link:)`) | built |
| `tangent://initiative-update/<id>` | an initiative update on its initiative's Updates tab (an update's "Copy link") | `AppModel.handle` (TangentKit `updateRef(link:)`) | built |
| `tangent://issue/<KEY-n>#comment-<id>` | a comment in its thread | reserved | later package |
| `tangent://<server>/<page…>` | any server page address with `tangent://` in front (`tangent://tracker.example/issue/TNG-12`, also `tangent://https://…`): the same page as its app link; a link for another server shows a notice instead | `DesktopTabs.swift` (`openPageLink`, TangentKit `PageLink`) | built |

### Page addresses and "Open in desktop app"

The server answers `GET /issue/<KEY>`, `/project/<id>[/issues]`, `/document/<id>`,
`/project-update/<id>`, `/initiative-update/<id>`, `/milestone/<id>`, `/comment/<id>`, `/cycle/<id>`, `/label/<id>`,
`/initiative/<id>`, `/my-issues/<tab>`, `/view/<id>`, `/team/<KEY>/<page>`, `/issues` and `/new`
with the matching `tangent://` link. Whether the browser goes straight on (302) or first sees a
page with an **Open in Tangent** button is that browser's choice, kept in the
`tangent_open_in_app` cookie (on by default) and set at `GET /open-in-app`
(`server/src/open_in_app.rs`). Settings › Preferences › Desktop app › Open links in the app opens
that page.

A package that adds a path writes a handler that returns `false` for links it does not own and
calls it at the top of `AppModel.handle`, then lists the path here.

`filter` is the view filter JSON (docs/sync-protocol.md) percent-encoded (`ViewLink` in
TangentKit). The server redirects `GET /view/<id>`, `/team/<KEY>/<page>` and `/issues` the same
way as `/new` (links.rs); "Copy link" in the apps copies the server address when connected.

## New-issue links

    tangent://new?team=TNG&title=Crash%20on%20launch&priority=high&assignee=me&labels=Bug,Performance
    https://<server>/new?…                 → 302 to tangent://new?…
    https://<server>/team/<KEY>/new?…      → 302 to tangent://new?team=<KEY>&…  (the path's team wins)

The server passes the query through untouched (`server/src/links.rs`): a link never reveals
anything by itself and needs no sign-in. The app resolves the values against its own replica
(`Workspace.resolve(_:)` in `TangentKit/NewIssueLink.swift`), so a reader only ever sees what
they could already see. Values are what people type; ids work too.

| Key | Value | Matches |
|---|---|---|
| `team` | team key, name or id | also a team's previous keys; else the current page's team, else my first team |
| `template` | template name or id | a template usable in that team; applied first, so the other keys win over it |
| `title` | text | |
| `description` | Markdown | `{{…}}` placeholder text works here too |
| `status` | status name, id, or type (`todo`, `in progress`, `done`, `backlog`, …) | the team's statuses |
| `priority` | `urgent`, `high`, `medium`, `low`, `none`, or 0–4 | |
| `assignee` | `me`, email, full name, first name or id | active people |
| `estimate` | a number on the team's scale, or its label (`M`) | |
| `cycle` | `current`, `next`, a cycle number, name or id | the team's open cycles |
| `labels` | comma-separated names (`Group/Label` for grouped ones) | workspace and team labels |
| `project` | identifier, name or id | live projects |
| `milestone` | name or id | within the project, which it sets when missing |
| `links` | comma-separated http(s) URLs | attached as links once the issue exists |

A key that matches nothing is left out, and the composer says which keys were (the "matched
nothing here" line). Issues created from a link record `source = link` and, when a template was
applied, its `template_id`.

### Copying a link

- From a template: Settings › Templates › ⋯ › Copy new-issue link.
- From an issue: command menu › "Copy link to a new issue like this" (team, status, priority,
  assignee, labels, project, milestone, open cycle and estimate; never the title or text).
- From the open composer: its template menu › "Copy link to this new issue".

When the app is connected, the copied link is the server's https address; otherwise it is the
`tangent://` link.
