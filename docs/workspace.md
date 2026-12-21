# Workspace

Workspace settings (`server/src/workspace.rs`): name, logo, URL key, fiscal year, approved
domains and the invite link ([joining without an invite](auth.md#joining-without-an-invite)),
announcements, and deletion.

## Admin-set addresses

Admins type addresses Tangent then calls: the announcements chat webhook, AI provider base URLs
([AI gateway](ai.md)), signed webhooks (`webhookCreate`, `webhookUpdate`), an OAuth
app's webhook URL, the audit log stream, and importers' source addresses (`base_url`, Jira's
`site`). Each one is guarded the same way (`server/src/outbound.rs`):

- Only http and https, with a host.
- The host may not be, or resolve to, a loopback, private, link-local or otherwise internal
  address (IPv4 inside IPv6 included). It is checked when the address is saved (`400`, or a
  GraphQL error for webhooks; webhook and app webhook URLs are saved without a DNS lookup, so
  there only literal addresses and `localhost` are refused) and again, with a DNS lookup, each
  time it is called. The call is pinned to the address that was checked.
- When a call fails, Tangent keeps and shows only the status (`the server answered HTTP 500`,
  `the server could not be reached`), never what the other server wrote back. A webhook
  delivery that was refused records why (`not sent: …`).

`TANGENT_ALLOW_PRIVATE_OUTBOUND=1` (or `true`, `yes`) lets these addresses reach internal hosts,
for a server on a closed network or a model server on the same machine. It is separate from
`TANGENT_REHOST_PRIVATE_HOSTS=1`, which only lets Markdown image rehosting through the
GraphQL API fetch images from internal hosts ([GraphQL API](integrations/linear-compat.md));
neither turns on the other.

Credentials an importer is given go only to that source's own host over https: a Jira attachment
on another host is fetched without them, and only when it is not internal.

## Deleting the workspace

An owner asks to delete it (`POST /api/workspace/deletion` emails a 6-digit code), confirms with
the code (`POST /api/workspace/deletion/confirm`), and deletion happens 48 hours later; every admin
is emailed and any admin can cancel (`DELETE /api/workspace/deletion`). When it is due, every
table is emptied and a fresh, unnamed workspace is left, so the next start is a new install.

Uploaded files are removed by their content hashes: only the files Tangent stored. The files
folder itself and anything else in it stay, since the operator may share that folder with other
data.
