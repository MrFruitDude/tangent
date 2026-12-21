# Clockify

Hours logged in [Clockify](https://clockify.me) show on the issue each time entry names
(DIR-109, connector mode; `server/src/clockify.rs`).

## Connecting

Settings › Integrations › Clockify: paste a Clockify API key (Clockify › Profile settings › API)
and the workspace ID, then Connect. Tangent checks the key against the workspace before keeping
it, then syncs once. Only people who may manage integrations (members by default; an owner can
limit it to admins in Settings › Members › Permissions) see the connection; everyone else sees
who manages it, and the app doesn't ask the server for it.

| Call | What it does |
|---|---|
| `GET /api/integrations/clockify` | The connection (never the key), its health and how many issues show hours. |
| `POST /api/integrations/clockify` | `{apiKey, workspaceId, baseUrl?}`: check the key, save it, sync once. |
| `POST /api/integrations/clockify/sync` | Sync now: `{entries, matched, issues}`. |
| `DELETE /api/integrations/clockify` | Disconnect; the attachments stay as last synced. |

## What a sync does

Tangent reads every workspace member's time entries from the last year and adds up, per issue,
the entries whose description names the issue's identifier (`TNG-12 fix the login form`). Each
issue with logged time gets one "Clockify" attachment with the total and per-person hours; a
running timer counts up to the sync and is marked. An entry that names several issues
(`TNG-1 and TNG-2`) splits its time evenly between them, so the totals add up to the time
logged. Issues whose entries are gone lose the attachment. Every connection syncs again every
15 minutes.

## Security

- The key is a connection credential, encrypted at rest, and never returned.
- Each call is checked by the outbound guard and sent with a client pinned to the checked
  address that doesn't follow redirects (`outbound::pinned_client`). A base URL that redirects is
  refused ("Clockify answered with a redirect … check the base URL").
- Failures are recorded and returned by their status only, never with what Clockify wrote back. A
  revoked key marks the connection as needing attention with "Clockify refused the API key
  (HTTP 401): it may have been revoked or lost access to the workspace. Connect again with a new
  key".

Tests: `personal::dir_109_clockify_hours_on_issues`, `personal::dir_109_clockify_pinned_status_only_and_split`
(server, `cargo test --release --test directory clockify`); `ClockifyTests` (TangentKit).
