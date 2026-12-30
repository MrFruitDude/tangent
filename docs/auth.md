# Membership and sign-in

This page covers how people join a Tangent server and sign in: workspace roles, team membership,
invites, and passwordless sign-in by email. The server code is in `server/src/auth/`.

## Summary

- Every person has a **role**: `admin`, `member` or `guest`. Admins invite people and change roles.
- People belong to **teams** through `team_members` rows. They sync like any other entity, so the
  apps can show "Your teams".
- An admin **invites** several email addresses at once and picks their role and teams. Each person
  opens their link, enters a name and gets an API token for the app.
- People who already have an account **sign in by email** with a 6-digit code or a one-time link.
- Every sign-in method hands out an ordinary API token (the `Authorization: Bearer` token that
  `/api/*` and the sync socket already use). There are no passwords.
- Each sign-in token is a session: listed and revocable in Settings › Security & access, ended
  everywhere by logging out, lapsing after 30 days unused. Passkeys, Google sign-in, IP
  restrictions, HTTPS and database encryption are in [security.md](security.md).

## Setup

| Variable | Purpose |
| --- | --- |
| `TANGENT_PUBLIC_URL` | The server's public base URL, e.g. `https://tangent.example.com`. Used in every link the server sends. Set it in production. |
| `TANGENT_SMTP_URL` | SMTP server for invite and sign-in emails, e.g. `smtps://user:pass@smtp.example.com:465` (implicit TLS) or `smtp://user:pass@smtp.example.com:587?tls=required` (STARTTLS). |
| `TANGENT_MAIL_FROM` | Sender, e.g. `Tangent <tangent@example.com>`. Default: `Tangent <tangent@localhost>`, which most mail servers reject, so set it together with SMTP. |
| `TANGENT_DEV_MAIL_DIR` | Development only, and only when `TANGENT_SMTP_URL` is unset: write each email as a `.eml` file into this directory (created if missing) instead of sending it. |
| `TANGENT_SERVER_NAME` | Name shown on the invite and sign-in pages and in emails. Default: `Tangent`. |
| `TANGENT_ADMIN_EMAIL` | The first admin's email, on first start. Lets the admin sign in by email later. |

Email modes, in order of precedence:

1. `TANGENT_SMTP_URL` set: emails go out over SMTP (rustls TLS).
2. Otherwise `TANGENT_DEV_MAIL_DIR` set: emails become `.eml` files in that directory.
3. Otherwise email is **not configured**. Invite links are returned only in the API response, for
   the admin to pass on. Email sign-in still answers normally, but no email leaves the server; the
   server logs a warning.

An invalid `TANGENT_SMTP_URL` or `TANGENT_MAIL_FROM` is logged at startup (never the URL itself, which
holds the password) and leaves email unconfigured.

### Trying it locally

```sh
TANGENT_DEV_MAIL_DIR=./dev-mail TANGENT_PUBLIC_URL=http://127.0.0.1:7878 \
TANGENT_ADMIN_EMAIL=admin@example.com tangent-server --db ./dev.db
```

Invite someone, then open the newest file in `./dev-mail/` to find the link. Bodies are plain
7-bit text with each link and code on a line of its own, so they can be read or grepped straight
from the file. Two cases switch the body to quoted-printable (long lines end in `=` and continue on
the next line): a line of 76 characters or more, which happens when `TANGENT_PUBLIC_URL` is longer
than about 30 characters, and non-ASCII text such as an accented name. Decode those with any
email library, e.g. Python's `email.message_from_bytes(raw).get_payload(decode=True)`.

## Roles

| Role | Can |
| --- | --- |
| `admin` | Everything a member can, plus invite people, revoke invites, change roles, deactivate people, and add or remove anyone from a team. |
| `member` | Use the workspace, create teams, join and leave teams. |
| `guest` | Like a member, but cannot create teams or join teams themselves: an admin adds them. |

Guests can still read everything over sync today. Narrowing what a guest receives to their teams is
planned and not built.

`users.role` and `users.active` sync to the apps as normal, read-only columns. Changing them through
`/api/mutate` is refused (`field 'role' is read-only`), even on your own profile. Admins change them
with `PATCH /api/users/{id}`.

- The first user a new server creates is an admin.
- People created any other way default to `member`, unless an invite says otherwise.
- The server refuses to demote or deactivate the last active admin (409).
- A deactivated user (`active: false`) cannot sign in. Their tokens, API keys and OAuth tokens stop
  working for new requests until an admin reactivates them. Reactivation brings the old tokens back.
  A sync WebSocket that was already open keeps streaming until it reconnects.

## Team membership

`team_members` is a synced entity: `id`, `team_id`, `user_id`, `created_at`, unique per team and user.
Clients create and delete rows with ordinary mutations:

```json
{ "entity": "team_members", "id": "<new uuid>", "kind": "create", "data": { "team_id": "<team>" } }
{ "entity": "team_members", "id": "<row id>",  "kind": "delete" }
```

- `user_id` defaults to the caller, so the create above joins a team.
- Anyone may join (except guests) and leave. Only admins add or remove other people.
- Rows are never updated: remove one and add another.
- The person who creates a team becomes a member of it, in the same batch.
- Deleting a team deletes its memberships, with an op for each.
- Only active people can be members; system users (integrations) cannot.

## Invites

All invite management endpoints need an admin's token (`Authorization: Bearer <token>`): without one
they answer 401, with a non-admin's token 403.

### `POST /api/invites`

```json
{ "emails": ["sam@example.com", "kim@example.com"], "role": "member", "team_ids": ["<team id>"] }
```

- `emails`: 1 to 100 addresses. Addresses are trimmed and lower-cased.
- `role`: `admin`, `member` (default) or `guest`.
- `team_ids`: teams the person joins on accepting (optional). Every id must exist.

The server creates one invite per new address. It skips the rest and says why:
`invalid_email`, `duplicate` (repeated in this request), `already_a_user`, or `already_invited`
(a pending invite exists). An expired or revoked invite does not block a new one.

`201 Created`:

```json
{
  "invites": [{
    "id": "…", "email": "sam@example.com", "role": "member", "team_ids": ["…"],
    "inviter_id": "…", "created_at": "…", "expires_at": "…",
    "link": "https://tangent.example.com/invite/tangent_inv_…",
    "email_sent": true
  }],
  "skipped": [{ "email": "kim@example.com", "reason": "already_a_user" }],
  "email": "smtp"
}
```

- `link` appears **only in this response**. The server keeps a hash of the code, not the code.
- `email_sent` says whether the invite was emailed. When sending fails, `email_error` says why.
- `email` is how email goes out: `smtp`, `dev_mail_dir`, `not_configured` (or `test` in tests).
- Invites expire 7 days after they are created.

### `GET /api/invites`

Pending invites (not accepted, revoked or expired), oldest first, with the fields above except
`link`, `email_sent` and `email_error`. Codes and links are never listed.

### `DELETE /api/invites/{id}`

Revokes a pending invite: `204`, or `404` when no pending invite has that id.

### `GET /invite/{code}`

A small self-contained page showing the server name, who sent the invite, the invited address,
a name field and an **Accept invite** button. The button calls the accept endpoint below. The page
then shows the server URL, the new token (once) and an **Open in Tangent** link
`tangent://connect?server=…&token=…`. An unusable code gets a `404` page explaining what to do.

### `POST /api/invites/{code}/accept`

No token needed: the code is the credential.

```json
{ "name": "Sam Rivera" }
```

`200`:

```json
{
  "user": { "id": "…", "name": "Sam Rivera", "email": "sam@example.com", "role": "member", "active": true, … },
  "token": "tangent_…",
  "server": "https://tangent.example.com",
  "connect_url": "tangent://connect?server=https%3A%2F%2Ftangent.example.com&token=tangent_…"
}
```

In one transaction, this creates the user with the invite's email and role, adds the memberships
(skipping teams deleted since), uses up the invite and mints an API token. Errors: `400` with no
name, `410` when the code is unknown, expired, revoked or already used, and `409` when a user with
that email now exists.

Accepting an invite that an import created (see below) also hands over what the import credited
to that person: the issues they reported and the comments they wrote become theirs, and their
assignments follow.

### Invites from imports

When an import maps a person from the other tool to **invite** (`docs/integrations/imports.md`),
the run creates an ordinary invite for their email: it is emailed like any other, listed under
pending invites, revoked with `DELETE /api/invites/{id}`, and accepted at `/invite/{code}`. The run
answers with an `invites` array (`email`, `link` once, `email_sent`, `email_error`). Until they
accept, their work shows under their name from the other tool; on accepting it is re-attributed to
their new account. Undoing the import revokes its invites.

## Joining without an invite

Admins can let people join as members without being invited one by one:

- **Approved domains** (`PUT /api/workspace/domains` `{domains}`): `POST /api/auth/email/start`
  for an address on one of these domains emails a join code instead of a sign-in code.
- **Invite link** (`POST /api/workspace/invite-link` makes or resets it, `DELETE` turns it off):
  anyone with the link enters their email at `/join/{code}` and gets a join code.

Either way the emailed code (10 minutes, one use, 5 tries) creates a member account and signs
them in. Two rules keep this from taking over existing people:

- An address that already has an account (active, suspended or departed) or a pending invite never
  joins by domain or link. It signs in, or accepts its invite (which carries its role and teams).
  The answer is the same either way, so the form doesn't reveal who has an account; a join code
  can't stand in for a sign-in code.
- Everything is checked again when the code is entered: a domain removed meanwhile, or an address
  taken meanwhile, stops the join. A link join must still match the workspace's current link, so
  resetting or turning off the link stops joins that were already under way.

## Email sign-in

### `POST /api/auth/email/start`

```json
{ "email": "sam@example.com" }
```

Always `200` with the same body for a valid address, whether or not anyone uses it:

```json
{ "ok": true, "message": "If an account uses this address, we sent it a sign-in code and link. They expire in 10 minutes." }
```

For an active person with that address, the server creates a 6-digit code and a link token, replacing
any pending one, and emails both. The email goes out in the background, so the response time does not
show whether an account exists.

- `400`: not an email address.
- `429` (with `Retry-After: 3600`): more than 5 requests for this address in the last hour. The limit
  counts every address, existing or not, so a 429 reveals nothing either.

### `POST /api/auth/email/verify`

```json
{ "email": "sam@example.com", "code": "123456" }
```

`200` with `{user, token, server, connect_url}` as for invites, or `401` with one message for every
failure (unknown address, wrong code, expired, used, locked). Each wrong code counts against the
pending sign-in; after 5 wrong codes it stops working and the person requests a new one. A code works
once and expires after 10 minutes.

### `GET /auth/email/{link_token}` and `POST /api/auth/email/link`

The emailed link opens a small page with a **Sign in** button. The button POSTs `{ "token": "<link
token>" }` to `/api/auth/email/link`, which answers like verify. The page then shows the server URL,
the token (once) and the `tangent://connect` link. The link and the code from the same email share
one sign-in: using either uses up both.

## Other endpoints

### `PATCH /api/users/{id}` (admins)

```json
{ "role": "guest", "active": true }
```

Either field may be left out. Answers `{ "user": … }`, and the change syncs to every replica.
Errors: `400` for an unknown role, `404` for an unknown user, `409` when it would leave no active admin.

## Your account

`server/src/account.rs`. Everything here acts on the signed-in person only.

- **Profile.** Over sync you change your own `name`, `handle` and `avatar_url` (a PNG, JPEG or
  GIF you uploaded to `/api/files`; everyone may download it). Every person gets a handle when
  their account is created (from the email's local part, made unique with a number).
- **Preferences** are one private `user_settings` row (see `docs/sync-protocol.md`).
- **Email.** `users.email` is read-only over sync: it signs you in. To change it:
  - `POST /api/account/email` `{email}` mails a 6-digit code to the current and to the new
    address (409 if someone uses it, 429 after 5 requests an hour). A new request replaces a
    pending one.
  - `POST /api/account/email/confirm` `{code}`, once per address. When both are confirmed the
    address changes (an op on your user row), pending sign-in codes stop working and the audit
    log records `account.email_changed`. Five wrong codes end the change; codes last an hour.
  - `GET /api/account/email` shows `{email, pending}`; `DELETE` drops a pending change.
  A server holds one workspace, so the new address applies everywhere you sign in to it.
- **Connected accounts.** `GET /api/account/identities` lists your accounts (`via`, and `status`:
  `connected` or `reconnect`) and providers. `POST /api/account/identities/github/token` connects
  GitHub with a [sign-in you already have](integrations/github.md#connect-your-own-github); the rest
  of this point is the browser way.
  To [set up GitHub](integrations/github.md#server-setup), a workspace admin can register
  a private GitHub App in the browser. Existing servers can use
  `TANGENT_GITHUB_CLIENT_ID` and `TANGENT_GITHUB_CLIENT_SECRET` with the callback
  `<public url>/account/identities/github/callback`.
  `POST /api/account/identities/github` returns a one-time URL naming the Tangent account.
  Each authorization uses S256 PKCE, a one-time state and a separate ten-minute HttpOnly,
  SameSite=Lax cookie (Secure over HTTPS). Tangent saves your identity and encrypted token
  together. Pull requests you open are then attributed to you.
  `DELETE /api/account/identities/{id}` removes your local link and its stored token.

## Security choices

- **Secrets are stored hashed.** Invite codes, link tokens, sign-in codes and API tokens are kept as
  SHA-256 hashes, like `tokens` and `inbound_tokens`. Each sign-in code is hashed with its sign-in's
  id, so equal codes never share a hash. Secrets are never logged. The API returns an invite link or a
  token once, to the person it is for.
- **Randomness.** Invite codes and link tokens carry 122 random bits from the OS generator (UUID v4).
  Sign-in codes are 6 digits; with 5 guesses per code and 5 codes per hour, an attacker gets about 25
  guesses an hour against a million possibilities.
- **No account enumeration.** Email sign-in answers the same way for every valid address, sends mail in
  the background and rate-limits every address alike. Rate-limit keys are stored hashed, so addresses
  without an account are not kept in the clear.
- **Links need a click.** Opening an invite or sign-in page changes nothing. Its button POSTs to the
  API, so mail scanners that prefetch links cannot use them up.
- **No Host header in emailed sign-in links.** The sign-in endpoint is open to anyone, so an attacker
  could otherwise send a request with their own Host header and have the server mail a victim a real
  link to the attacker's site. Sign-in links use `TANGENT_PUBLIC_URL`, else the listen address.
  Invite links (created by a signed-in admin) and the `server` shown after signing in use
  `TANGENT_PUBLIC_URL`, else the request's Host header (`X-Forwarded-Proto` picks https), else the
  listen address.
- **Pages.** The HTML pages are sent with `Referrer-Policy: no-referrer` (their URL holds a secret),
  `Cache-Control: no-store`, `X-Frame-Options: DENY`, and a Content Security Policy that allows only
  that page's nonce-tagged style and script and same-origin requests. User-supplied text (names,
  addresses) is HTML-escaped.
- **One address per user.** An email address signs someone in, so the server refuses to give a user
  an address another user has (case-insensitive), and invites skip addresses that belong to a user.
- **Single-use.** Accepting an invite and finishing a sign-in claim the row with a conditional update
  inside a transaction, so two requests cannot both use the same code.

Not built yet: a per-IP limit on the unauthenticated endpoints, and narrowing what guests receive
over sync.

## Upgrading an existing server

Membership arrives without anyone losing access. The first time a new server version opens an older
database:

- every existing person becomes an **admin**,
- every existing person becomes a **member of every existing team**.

Both steps run once per database, never again on later restarts, so a person who leaves a team stays
out. They are recorded in the op log, so apps that sync incrementally receive the new `team_members`
rows and the `role` and `active` columns without a fresh bootstrap.

## Sync protocol additions

These belong in `docs/sync-protocol.md`:

- New entity `team_members` (`team_id`, `user_id`, `created_at`), between `teams` and
  `workflow_states` in bootstrap order. It cascades when its team is deleted.
- New read-only `users` columns: `role` (`admin` | `member` | `guest`) and `active` (boolean).
