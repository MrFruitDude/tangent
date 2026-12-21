# Enterprise identity

Single sign-on with SAML, claimed email domains, restricting sign-in methods, SCIM provisioning
and enterprise-managed sign-in for AI clients on the MCP server. The server code is in
`server/src/identity/`; the Mac app's page is Settings › Identity (`apple/Shared/IdentitySettings.swift`),
with a summary on Settings › Security. Everything here is for workspace admins. Sessions, passkeys,
Google sign-in and IP restrictions are in [security.md](security.md).

## Summary

- **Login methods**: admins choose which sign-in methods members may use: email, Google, passkey
  and SAML. **Owners can always sign in with any method**, so a wrong setting can be fixed. Guests
  invited directly aren't restricted. A change applies to the next sign-in; open sessions stay.
- **SAML**: add one or more identity providers from their metadata. Each claimed domain is tied to
  one identity provider, and people at that domain sign in through it. The first sign-in creates
  the account.
- **Domains**: claim an email domain by publishing a DNS TXT record. While SAML is on, people at
  claimed domains must use SAML; people at other domains may use the other methods only when
  **Allow other domains** is on.
- **SCIM 2.0**: the identity provider creates, updates and suspends people, pushes groups as
  teams, and grants owner, admin and guest roles through role groups.
- **MCP**: members' AI clients connect without a consent page, with an assertion the identity
  provider or the AI vendor signs.

## Login methods

`PUT /api/identity/settings` `{methods: {email, google, passkey, saml}}`. At least one stays on.
A refused sign-in answers `403` with `error.code: "login_method_not_allowed"` (the Google, SAML and
passkey pages show the same message). The rules, in order:

1. Owners may use every method.
2. Guests invited directly may use every method; guests SCIM provisioned use only SAML.
3. While SAML is on, people whose domain is claimed and tied to an identity provider use only SAML.
   Everyone else needs **Allow other domains** (`allow_other_domains`).
4. The allowed methods.

Invites and joining by link or approved domain count as email sign-ins. Email sign-in refuses at
the start: someone the rules refuse gets no code, and `POST /api/auth/email/start` answers them
exactly as it answers an address with no account, so it never tells who has one.

## SAML single sign-on

Tangent is the service provider. Enter these in the identity provider (Settings › Identity shows
them with the server's public address):

| | |
| --- | --- |
| ACS URL (single sign-on URL) | `<TANGENT_PUBLIC_URL>/auth/saml/acs` (HTTP-POST) |
| Entity ID / audience | `<TANGENT_PUBLIC_URL>/auth/saml/metadata` (also the metadata document) |
| Name ID | the email address (`emailAddress` format) |
| Attributes (optional) | `name`, or `firstName` and `lastName`, or `displayName`; a picture in `avatarUrl`, `photo`, `picture`, `profilePicture` or `profilePhoto` |

| Endpoint (admins) | |
| --- | --- |
| `POST /api/identity/idps` `{name, metadata_xml \| metadata_url}` | Add an identity provider. Its entity ID, sign-in URL and signing certificates come from the metadata. |
| `PATCH /api/identity/idps/{id}` | Rename, replace the metadata, or set MCP sign-in (`mcp_enabled`, `mcp_issuer`). |
| `DELETE /api/identity/idps/{id}` | Remove it. Its domains stay claimed; with no provider left, SAML turns off. |
| `PUT /api/identity/settings` `{saml_enabled, allow_other_domains}` | SAML needs an identity provider first. |

Signing in: **Continue with single sign-on** on the connect screen (shown only while `/api/auth/methods` lists `saml`) opens `/auth/saml`, which asks
for the work email address and sends the browser to that domain's identity provider with an
AuthnRequest. Starting from the identity provider's dashboard works too. The ACS shows the session
once with **Open in Tangent**, as Google sign-in does.

What the ACS checks: the XML signature on the assertion or the whole response (exclusive
canonicalization, RSA-SHA256 or SHA-512, one reference to the signed element, verified with the
certificate from the metadata, never the one in the message); exactly one assertion and no
encrypted ones; the issuer; success status; destination and recipient (the ACS); audience (the
entity ID); the time window with three minutes of clock skew; `InResponseTo` against a request this
server sent and that wasn't answered yet; each assertion used once; the address's domain claimed and
tied to the identity provider that signed. DTDs are refused.

Accounts are created on the first sign-in as members (JIT). Later sign-ins don't change the
profile; SCIM or the person does. A suspended person can't sign in.

**Why no SAML library**: the Rust SAML crates pull in libxml2 and xmlsec (C libraries), which would
end the single static binary. Tangent parses with roxmltree (no dependencies, no DTDs) and checks
signatures with ring, which it already uses. The canonicalization is tested against W3C's examples
and against responses signed by libxml2 and OpenSSL (`server/tests/fixtures/identity/make-saml.py`).

## Domains

| Endpoint (admins) | |
| --- | --- |
| `POST /api/identity/domains` `{domain, idp_id?}` | Add a domain. The answer lists its TXT record. |
| `POST /api/identity/domains/{domain}/verify` | Look the record up now; `409` with what was missing. |
| `PATCH /api/identity/domains/{domain}` `{idp_id}` | Tie it to an identity provider (or `null`). |
| `DELETE /api/identity/domains/{domain}` | Remove the claim. |

Publish a TXT record at the domain itself: `tangent-domain-verification=<value from the page>`.
The server asks a DNS resolver directly: `TANGENT_DNS_SERVER` (`1.1.1.1` or `10.0.0.2:53`), else the
first `nameserver` in `/etc/resolv.conf`.

## SCIM provisioning

Base URL `<TANGENT_PUBLIC_URL>/scim/v2`, with the bearer token **Generate token** shows once
(`POST /api/identity/scim/token`; a new one replaces it). `PUT /api/identity/scim` `{enabled}` turns
it on. While it's off, every SCIM request is refused. SCIM requests are exempt from the IP allowlist
(the token is their credential). Supported: `/Users`, `/Groups` (GET, POST, PUT, PATCH, DELETE),
`/ServiceProviderConfig`, `/ResourceTypes`, `/Schemas`, `eq` filters, `startIndex` and `count`.

**Who SCIM reaches.** The people it provisioned or took over, and people whose email
is on a claimed (verified) domain. Never the workspace owner (an owner only when SCIM's own owners
role group made them one), never a guest unlinked from the identity provider, never anyone on an
unclaimed domain. Everyone else is invisible to it: not listed, not found by id or filter, 404 to
PUT, PATCH and DELETE, kept on the teams it pushes, left out of the role groups it sets.

**Users.** `userName` is the email address, on a claimed domain. The name comes from
`name.givenName` + `name.familyName`, else `name.formatted`, else `displayName`; the username from
`displayName`; the picture from `avatarUrl` or `photos`. `active: false` suspends the person and
ends their sessions, keys and grants; `active: true` reactivates. `DELETE` suspends too: nobody is
deleted. New people are members and join the **default teams** (public teams ticked on the page).
An address moves only to a claimed domain, and only from one: a person SCIM took over on a domain
that is no longer claimed keeps their address (one SCIM created may still move). SAML never signs
in an account whose address SCIM moved there from an address on an unclaimed domain.

**Groups to teams.** Every team is listed as a group whose id is the team id, so the identity
provider can import teams and push to them. Pushing a group links a team: the team whose **SCIM
group mapping** matches the group's name, the imported team it was pushed to, or a new team named
after the group ("Design (2)" when the name is taken). A linked team's members are what the
identity provider sends (people it can't see stay); joining or leaving it by hand is refused, and
the apps show "Managed by your identity provider" in place of Join, Leave, Add and Remove (the
team's synced `idp_group`). The SCIM group mapping is also in the team's General settings
(admins). Later name changes rename the
team. Deleting the group removes everyone from the team and makes it private (issues stay). A group
disconnected without a delete is unlinked on the page (**Unlink**); the team keeps its members.

**Role groups.** Groups named `tangent-owners`, `tangent-admins` and `tangent-guests` (or the names
set under Role management before the group is first pushed) grant that role; someone in several
gets the highest. Nobody in any is a member. Role groups don't create teams. Once linked, the name
is changed in the identity provider (the role stays), and admin, owner and guest roles can't be
changed by hand: the Members page's role menus are off, with the reason.

**Admin overrides.**

- While SCIM is on, admins don't suspend or reactivate people by hand, unless they turn on the
  **manual suspension override**, which lets only the admin who turned it on do it.
- Members join through the identity provider; admins can still invite guests.
- A guest can be unlinked from the identity provider: SCIM no longer sees them and admins manage
  them in Tangent.
- Turning SCIM off refuses its requests, unlinks every team and role group and lifts the rules
  above. Turning it on again needs the identity provider to push again.

## Enterprise-managed MCP sign-in

An AI client exchanges a signed assertion for an MCP token at `/oauth/token`, with the JWT bearer
grant (RFC 7523) carrying an identity assertion authorization grant (the IETF "ID-JAG" draft):

```text
POST /oauth/token
grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer&assertion=<JWT>&client_id=<client>
```

The JWT: header `typ: oauth-id-jag+jwt`, RS256; claims `iss` (an issuer turned on below), `aud`
(the server or its token endpoint), `client_id` (the requesting client, which authenticates when it
has a secret), `email` (or an email `sub`), `exp` (at most an hour ahead), `iat`, `jti` (used once),
optionally `resource` (`<public url>/mcp`) and `scope`. The issuer's keys come from its
`/.well-known/oauth-authorization-server` (or OpenID) metadata's `jwks_uri`. The answer is an
access token with no refresh token; the client asks the issuer again. The member keeps their own
permissions and the connection appears under their authorized apps.

- **Identity provider**: on its row, the issuer URI of its authorization server, and the switch. The
  member's domain must be claimed and tied to that provider.
- **AI vendor**: the vendor's issuer URL and the switch; give the vendor the workspace's tenant ID
  shown on the page. The assertion's `tenant` must match.
