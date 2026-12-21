# Tangent for Zapier

A Zapier app (zapier-platform-core 19) for a self-hosted Tangent server.

- **Connect:** OAuth 2. The person gives their server address, approves on that server's
  consent page, and the app is installed for the workspace (`actor=app`), so what Zaps create
  shows Zapier as its creator.
- **Triggers** (instant, REST hooks on `/api/hooks`): New Issue, Updated Issue, New Issue
  Comment, New Project, Updated Project, New Project Update, Updated Project Update, New Project
  Update Comment. Issue and comment triggers can be limited to a team.
- **Actions:** Create Issue, Update Issue, Create Comment, Create Issue Attachment, Create
  Project. **Search:** Find Issue.

See `docs/integrations/automation-platforms.md` for the REST-hook endpoints.

## Test

```sh
cd server && cargo build --release
cd integrations/zapier && npm install && npm test && npm run validate
```

`npm test` starts the release server on a free loopback port with a new demo database, registers
the app, connects through the real consent page, turns every trigger on, runs every action and
checks what each trigger receives (signatures verified), then turns them off.

## Publish

Needs a Zapier developer account. Register an OAuth app on the server (Settings › API) with
Zapier's redirect URL, then `zapier push` and set `CLIENT_ID` and `CLIENT_SECRET` with
`zapier env:set`. Each Tangent server needs its own registration.
