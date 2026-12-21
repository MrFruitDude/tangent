# Asks intake

Asks turn requests from people who may have no Tangent account into issues. A Slack app, an
email gateway, a web portal or any HTTP client files them through an **intake channel**
(Settings › Asks). The server side is `server/src/asks.rs`; this page covers the HTTP routes
for channel transports and for the apps.

Asks must be turned on in Settings › Asks. Channels, tokens and templates are managed by people
with the `manage_asks` workspace permission (admins only by default).

## Intake tokens

A channel has any number of named tokens. Each transport gets its own token, so revoking one
never cuts off the others. The secret is shown once; the server keeps only its hash.

To manage a channel's tokens you need `manage_asks` (otherwise 403) and you must see every
team the channel files into. If you can't, the server answers 404, the same as for a channel
that doesn't exist. This keeps a private team's Asks with the people who can see that team
(ASK-08).

### Mint

```sh
curl -X POST https://HOST/api/asks/channels/$CHANNEL/tokens \
  -H "Authorization: Bearer $TANGENT_TOKEN" \
  -d '{"name": "Slack app", "vouches_for_requesters": true}'
```

```json
{
  "id": "6f1c…",
  "name": "Slack app",
  "vouches_for_requesters": true,
  "created_by": "…",
  "created_at": "2026-12-10T09:00:00.000Z",
  "last_used_at": null,
  "token": "tangent_ask_9f2c…",
  "url": "https://HOST/api/asks/tangent_ask_9f2c…",
  "channel_id": "…"
}
```

- `name`: text, at most 80 characters (default `Intake token`).
- `vouches_for_requesters`: default `false`. Turn it on only for a transport that
  authenticates each requester itself, such as a Slack app reading Slack's verified user email,
  a portal behind sign-in, or an email gateway that checks the sender. See "Verified
  requesters" below.
- The answer is `201`. The audit log records `asks.token_created` with the channel, name and
  `vouches_for_requesters`, never the secret.
- `POST /api/asks/channels/<id>/token` (singular, the older route) mints a token with the
  default name that doesn't vouch. It no longer revokes the channel's other tokens.

### List

`GET /api/asks/channels/<id>/tokens` returns
`{"tokens": [{id, name, vouches_for_requesters, created_by, created_at, last_used_at}]}`,
newest first. Secrets are never included.

### Revoke

`DELETE /api/asks/channels/<id>/tokens/<token id>` answers `204`, and the token stops working
at once. An unknown token, or a token of another channel, answers `404`. The audit log records
`asks.token_revoked`.

## Filing an Ask

`POST /api/asks/<token>` with JSON:

| Field | Meaning |
| --- | --- |
| `title`, `description` | The request. A template can supply the title. |
| `requester` | `{name, email, external_id}`. An email or an external id is required. |
| `team` | A team key or id among the channel's teams. Otherwise the template's team, the channel's default team, or its only team. |
| `template` | A template id or name enabled for that team in this channel. |
| `fields` | Form answers by input id. |
| `auto` | Created automatically: the channel's default template applies, and the Ask is skipped (`200 {"skipped", "missing"}`) when a required value is missing. |
| `trigger` | `message`: auto-created from an ordinary Slack message (advanced level and the channel's `auto_create`). |
| `external_id` | The transport's id for this request. A redelivery answers `200 {"duplicate": true}`. |

The answer is `201 {issue_id, identifier, url, status, status_type, ask_id, private, template_id, requester_user_id, ignored}`.

- **Status:** the team's triage while triage is on, otherwise the team's default status, which
  is the rule for issues that integrations file. Teams without triage can be connected.
- **Upload inputs:** first send each file to `POST /api/asks/<token>/files`, with the bytes as
  the body, its type in `Content-Type` and its name in `X-Filename`. The answer is
  `201 {id, filename, size, content_type}`. Then pass that `id` as the answer. A file id this
  channel did not upload is refused with `400`, like a file that doesn't exist. An `http(s)` URL
  becomes a link attachment.

## Verified requesters

The server links an Ask to a Tangent account (`requester_user_id`), so it shows in that
person's sync and in `GET /api/asks/mine`, only when both of these hold:

- the channel vouches for the requester: the request came through a token minted with
  `vouches_for_requesters`, or an in-process transport set `Requester::verified`;
- the requester's email belongs to an active person who is not a guest.

A request body can never mark itself verified. The same idea as matching a Slack
user to a member by the email Slack has verified.

`GET /api/asks/<token>/requests?email=…|external_id=…` lists one requester's Asks filed through
that token's channel, private ones included, with title, status and assignee. Only a vouching
token may call it. Any other token gets `403`, so holding a token is not enough to read someone
else's Asks by guessing an email.

`GET /api/asks/mine` (signed in) lists the caller's own Asks.

## Who sees what

- **An Ask row** is seen by whoever sees its issue, except guests: the issue's team, and the
  people the issue is shared with who are not guests. The requester's account sees it too.
- **A private Ask** (filed through the Private Asks channel) is seen only by the owning team's
  members and the requester's account, even when its issue is shared.
- **Intake channels** are seen by everyone but guests. A reader gets only the teams they can
  see in `teams`. A default team or default template that belongs to a hidden team reads as
  `null`. When someone saves `teams`, the entries for teams they can't see are kept as they
  were. When a person joins or leaves a team, they are sent the channel again.

## For the Mac app

| Action | Request |
| --- | --- |
| Create token (sheet: name, "Vouches for requesters" switch) | `POST /api/asks/channels/<id>/tokens` `{name, vouches_for_requesters}` → show `token` and `url` once |
| List a channel's tokens (name, vouches, created, last used) | `GET /api/asks/channels/<id>/tokens` |
| Revoke a token | `DELETE /api/asks/channels/<id>/tokens/<token id>` → 204 |

A `404` on any of these means the person can't see one of the channel's teams. In that case,
hide the token controls for the channel.
