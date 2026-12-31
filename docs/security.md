# Sign-in methods and session security

This page covers sessions, logging out everywhere, idle expiry, passkeys, Google sign-in, IP
restrictions, and encryption in transit and at rest. The server code is in `server/src/security/`;
the apps' page is Settings › Security & access (`apple/Shared/AccountSecurity.swift`). Email
sign-in, invites and roles are in [auth.md](auth.md).

## Summary

- Every sign-in (email code or link, invite, join link, passkey, Google) is a **session**: a token
  with the device and client it came from, its address, when it started and when it was last used.
- **Settings › Security & access** lists your sessions, this device first. Each shows the device or
  browser, the address it was last used from and when. Clicking one shows the sign-in method, the IP
  address, when it started and when it lapses. **Revoke access** ends one; **Revoke all** ends every
  session but this one.
- **Logging out ends every session of the account**, on every device. The other devices have to
  sign in again.
- A session **unused for 30 days lapses**. Its next request is refused and it is deleted.
- **Passkeys**: add several per account and sign in with one instead of an emailed code.
- **Google sign-in** for people whose account email Google confirms.
- **IP restrictions**: admins limit all access to listed addresses and CIDR ranges. Owners keep
  access from anywhere.
- **HTTPS** is built in (a certificate and key on disk, reloaded when renewed), and an optional
  build **encrypts the database** with SQLCipher, and uploaded files with it.
- Behind a reverse proxy, name it in **`TANGENT_TRUSTED_PROXIES`**: forwarding headers count only
  from the proxies listed there.

Tokens made on purpose are not sessions: personal API keys, `tangent-server token`, the first-run
admin token and `TANGENT_TOKEN`. They don't lapse, logging out leaves them alone, and they are
managed under Settings › API.

**An API key can't change how anyone signs in.** With a personal API key, adding, renaming or
removing passkeys, listing or ending sessions, changing the account's email or connected accounts,
and changing the workspace's [sign-in settings](identity.md) answer `403`. Use the app, or a token
that is no API key. Reading the account, and everything else a key may do, is unchanged.

**An API key can't make another key** or revoke one, except itself. Make keys in the app under
Settings › API, or where the server runs with `tangent-server api-key`. The same goes for turning
the [Airbyte export](integrations/data-export.md#airbyte) on or off, which makes and revokes a key.

**A key limited to teams** shows what belongs to those teams: their issues, their projects (also one
shared with other teams), and the pages, comments and files on them. It also shows what belongs to
the whole workspace: people, workspace pages, labels and views, initiatives, customers, and projects
without a team. It leaves out what is only its person's: their private pages, pages and issues shared
with them, and pages they wrote in other teams. The same goes for a connection limited to teams and
for what an automation of some teams reads.

## Sessions

| Endpoint | What it does |
| --- | --- |
| `GET /api/sessions` | Your sessions: `{sessions: [{id, current, method, device_name, client, user_agent, ip, country, created_at, last_used_at, expires_at}], idle_days: 30}`. The current one first. |
| `DELETE /api/sessions/{id}` | Revoke one of your sessions: `204`, or `404`. |
| `POST /api/sessions/revoke-others` | Revoke every session but the current one: `{revoked}`. |
| `PATCH /api/sessions/current` | The app that received a session from the browser (a `tangent://connect` link after Google or passkey sign-in) names its device and client. |
| `POST /api/auth/sign-out` | Log out everywhere: every one of your sessions ends, this one included: `{revoked}`. |

- The apps send `X-Tangent-Device` (the computer's or phone's name) and a `Tangent-macOS/…` or
  `Tangent-iOS/…` User-Agent with sign-in requests. `client` is derived from the User-Agent
  ("Tangent for macOS", "Safari on macOS", …).
- The address is the socket peer, or, behind a reverse proxy listed in `TANGENT_TRUSTED_PROXIES`,
  the client address that proxy forwarded ([Behind a reverse proxy](#behind-a-reverse-proxy)). The
  country comes from `CF-IPCountry` or `X-Country-Code` when a trusted proxy sets it. Tangent ships
  no geo-IP database, so without such a proxy a session shows its address only.
- Last use is written at most once a minute per session, and whenever its address changes.
- A revoked or logged-out session's open sync socket closes at once; its next request gets `401`.
- Revoking, logging out, adding and removing passkeys and changing the IP allowlist are recorded
  in the audit log (`auth.session_revoked`, `auth.signout`, `auth.passkey_added`,
  `auth.passkey_removed`, `security.ip_allowlist_changed`; sign-ins are `auth.signin` with the method).

### Idle expiry

Each use of a session checks its last use: more than 30 days ago, the request is refused and the
session deleted. This holds everywhere a session is accepted: the sync API, files, `/graphql` and
`/mcp` (where a use also counts as one and refreshes last use). Listing sessions, every new sign-in
and the server's minute tick also delete every lapsed session, so ones nobody uses again disappear
too, and a lapsed session's open sync sockets close. An open sync socket counts as use only through
its requests.

Upgrading: sign-in tokens from before sessions existed become sessions, idle from the upgrade.

## Passkeys

Passkeys use WebAuthn. The relying party is the host of `TANGENT_PUBLIC_URL` (set it; browsers need
https, or `http://localhost` for trying it out). Credentials are discoverable and need user
verification, so the passkey alone signs someone in. ES256 and RS256 keys are accepted; Tangent asks
for no attestation. Each sign-in checks the signature counter, so a copied authenticator is refused.

| Endpoint | What it does |
| --- | --- |
| `GET /api/passkeys` | Your passkeys: `{passkeys: [{id, name, created_at, last_used_at}]}` |
| `PATCH /api/passkeys/{id}` `{name}`, `DELETE /api/passkeys/{id}` | Rename or remove one of yours. |
| `POST /api/passkeys/register/link` | `{url, expires_at}`: a one-time page (10 minutes) where a browser adds a passkey to your account. **New passkey** in the apps opens it. |
| `POST /api/passkeys/register/start` → `POST /api/passkeys/register/finish` | The registration ceremony, with your token or the page's `ticket`. Up to 20 passkeys per account. |
| `GET /auth/passkey` | The sign-in page: **Sign in with a passkey**, then **Open in Tangent**. |
| `POST /api/auth/passkey/start` → `POST /api/auth/passkey/finish` | The sign-in ceremony: `{user, token, server, connect_url}` like email sign-in. |

The connect screen's **Sign in with a passkey** opens `/auth/passkey` in the browser. A page reached
by another address than `TANGENT_PUBLIC_URL` sends the browser there first, since passkeys are bound
to that origin (`/auth/google/start` does the same for the sign-in cookie). Behind a reverse proxy
that rewrites `Host`, the address the browser used is the proxy's `X-Forwarded-Host` (and
`X-Forwarded-Proto`), believed only from a trusted proxy; a request is never sent to its own address.

Starting a passkey sign-in needs no account, so starts are limited: each pending start (kept 5
minutes) is counted, one address may have 20 pending, and the server at most 1,000. Past either,
`POST /api/auth/passkey/start` answers `429` with `Retry-After`. Behind a proxy that isn't listed in
`TANGENT_TRUSTED_PROXIES`, every client shares the proxy's address and its 20.

Passkeys created inside the native apps (AuthenticationServices) need the server's own domain in
the app's associated domains (`webcredentials:`) and an Apple team ID, which a self-hosted build
can't assume; the apps use the server's pages in the browser instead.

## Google sign-in

Create an OAuth client of type "Web application" in Google Cloud, with the authorized redirect URI
`<TANGENT_PUBLIC_URL>/auth/google/callback`, and set:

| Variable | Purpose |
| --- | --- |
| `TANGENT_GOOGLE_CLIENT_ID`, `TANGENT_GOOGLE_CLIENT_SECRET` | The client. Without both, Google sign-in is off. |
| `TANGENT_GOOGLE_ISSUER` | Another OpenID Connect provider instead of `https://accounts.google.com` (it must publish discovery and RS256 keys). |

The flow is OpenID Connect's authorization code flow with PKCE:

1. `GET /auth/google/start` (the connect screen's **Continue with Google**) stores a state, nonce and
   PKCE verifier, ties them to the browser with a 10-minute HttpOnly cookie, and redirects to
   Google's account chooser.
2. Google redirects to `/auth/google/callback`. The server checks the state against the cookie,
   trades the code (with the verifier and client secret) for an ID token, verifies its RS256
   signature against Google's published keys, and checks issuer, audience, expiry, nonce and that
   Google verified the email address.
3. The active person with that email gets a session, shown once on a page with **Open in Tangent**.

Only people who already have an account sign in this way; nobody is created. `GET /api/auth/methods`
tells the apps which methods a server offers.

## IP restrictions

| Endpoint | What it does |
| --- | --- |
| `GET /api/workspace/ip-allowlist` (admins) | `{enabled, ranges, your_ip}` |
| `PUT /api/workspace/ip-allowlist` `{ranges}` (admins) | Addresses (`203.0.113.7`, `2001:db8::1`) or CIDR ranges (`10.0.0.0/8`, `2001:db8::/32`), up to 500. Empty turns the restriction off. Entries are stored in canonical form. |

- With a list, every request from another address is refused with `403` and
  `error.code: "ip_restricted"`: the API, the sync socket, `/graphql`, files and pages.
- **Owner fallback**: requests signed in as a workspace owner pass from anywhere, so a wrong list
  can always be fixed. An admin who is not an owner can't save a list that leaves out their own
  address (`409`).
- Still reachable from anywhere: `/api/health`, the sign-in endpoints and pages (an owner can sign
  in from outside; anyone else's new session is refused on first use), and receivers that outside
  services call with their own secrets (inbound issues and email, GitHub, Slack, code host events,
  automation webhooks).
- A refused request is not a use of the session: it doesn't refresh its idle timer.
- Saving the list re-checks every open sync socket: one connected from an address the new list
  leaves out closes at once (owners' stay).
- The address is the socket peer unless the peer is a trusted proxy (next section). A client can't
  get past the list by sending `X-Forwarded-For` or `X-Real-IP` itself.

## Behind a reverse proxy

`TANGENT_TRUSTED_PROXIES` lists the reverse proxies in front of the server: addresses or CIDR
ranges, separated by commas or spaces. **By default it is empty, and no forwarding header is
believed**, loopback included: the socket peer is the client.

```sh
# nginx or Caddy on the same machine
TANGENT_TRUSTED_PROXIES=127.0.0.1,::1
# a load balancer or ingress on the private network
TANGENT_TRUSTED_PROXIES=10.0.0.0/8
```

From a listed proxy:

- `X-Forwarded-For` is read from the right, since each proxy appends the address it saw. The first
  entry that is not itself a trusted proxy is the client; anything the client wrote further left is
  ignored. An entry that is not an address stops the walk, and the request has no known address
  (refused when an IP allowlist is on).
- Without `X-Forwarded-For`, `X-Real-IP` is the client.
- `X-Forwarded-Host` and `X-Forwarded-Proto` say which address the browser used (the passkey and
  Google pages), and `CF-IPCountry` or `X-Country-Code` the client's country.

From any other peer, all of these are ignored. The address decides the IP allowlist, a session's
address, the audit log, and the per-address rate limits (`/graphql`, MCP client registration,
passkey sign-in starts).

**Why loopback isn't trusted by default.** A proxy on the same machine that passes a client's own
`X-Forwarded-For` through unchanged (nginx without `proxy_set_header`, for example) would let anyone
pick their address. Naming the proxy is one line, and the default can't be talked past. Configure
the proxy to set or append `X-Forwarded-For` (Caddy and most load balancers append it already;
nginx: `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;` and
`proxy_set_header X-Forwarded-Host $host;`). Without the setting, every request behind a proxy
comes from the proxy's own address: sessions show it, and an IP allowlist sees only it.

## Encryption in transit

Set `TANGENT_TLS_CERT` and `TANGENT_TLS_KEY` (or `--tls-cert` and `--tls-key`) to PEM files: the
certificate chain, leaf first, and its private key (PKCS#8, PKCS#1 or SEC1). The server then speaks
HTTPS only, with TLS 1.2 and 1.3 and HTTP/2 or HTTP/1.1 by ALPN (rustls with ring, the same TLS
stack as the server's outgoing requests). Without `TANGENT_PUBLIC_URL` the server's own links use
`https://<listen address>`. Without them the server speaks plain HTTP, for running behind a
TLS-terminating proxy.

**Renewing the certificate** needs no restart. The server reads both files again when it gets
`SIGHUP` (`kill -HUP <pid>`, or `systemctl reload` with `ExecReload=/bin/kill -HUP $MAINPID`), and
checks them for changes every 30 seconds. New connections get the new certificate; open ones keep
theirs until they reconnect. A pair that fails to load (a half-written file, a key that doesn't
match) is logged, and the previous certificate stays in use. Write renewed files to the side and
move them into place, as ACME clients do. There is no built-in ACME client.

**Clients and the certificate.** The Mac and iPhone apps use the system's standard TLS checks
(URLSession), with no certificate pinning or exceptions. A self-hosted server needs a certificate
from a publicly trusted authority (Let's Encrypt, for example), or its own authority's certificate
added to the keychain and trusted on each Mac and iPhone (on iPhone: install the profile, then turn
on full trust in Settings › General › About › Certificate Trust Settings).

## Encryption at rest

A server built with `cargo build --release --features sqlcipher` links SQLCipher (AES-256 pages,
HMAC-SHA512, PBKDF2 key derivation) instead of plain SQLite, and opens the database with
`TANGENT_DB_KEY` (or the contents of `TANGENT_DB_KEY_FILE`). Every page on disk is encrypted,
the write-ahead log included.

- `tangent-server encrypt-db --db PLAIN.db --out ENCRYPTED.db` (with `TANGENT_DB_KEY`) copies an
  existing database into a new encrypted one.
- A wrong key stops the server at start. A key given to a build without SQLCipher also stops it,
  rather than being ignored (plain SQLite accepts `PRAGMA key` silently).
- **Why it is opt-in**: SQLCipher is a second bundled C library, and on Linux it links OpenSSL's
  libcrypto (macOS uses CommonCrypto). The default build stays one static binary with no system
  crypto library. Full-disk encryption (LUKS, FileVault, an encrypted cloud volume) encrypts at
  rest with the default build and also covers uploaded files.
- **Uploaded files** (`TANGENT_FILES_DIR`) are encrypted too when a database key is set. The file
  key is derived from `TANGENT_DB_KEY` (PBKDF2-HMAC-SHA256, then HKDF for separate cipher and naming
  keys). Each file is sealed with AES-256-GCM under a random nonce, bound to its content hash, and
  stored under an HMAC of that hash rather than the hash itself, so the folder doesn't reveal
  whether a known file is stored. Downloads decrypt on the way out; the API still reports each
  file's plain SHA-256. Files stored before the key was set stay readable as they are (copy them
  through the API, or keep them on an encrypted volume, to encrypt them). Changing the key makes
  encrypted files unreadable, as it does the database.
- Without a database key (the default build), uploaded files are stored as they came; keep them on
  an encrypted volume.
