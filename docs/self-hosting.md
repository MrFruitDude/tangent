# Self-hosting

Tangent is one binary with one SQLite file. Run it from source, as a container, or let a launch
host start a server for a new team in a few minutes ("Launch a team server", below).

## Choose a host

| Where | Start here | Team access |
| --- | --- | --- |
| Your Mac or Linux computer | [Compose](#one-computer) | Optional outbound tunnel. Keep the computer awake. |
| A persistent VM on AWS, Google Cloud or another provider | [Same Compose file](#a-team-on-your-computer-or-a-cloud-vm) | Your HTTPS domain |
| Railway | [Deploy from the repository](#railway-without-a-launch-host) | Railway domain and persistent volume |
| An organization running a launch host | [Guided setup](#launch-a-team-server) | Managed address, sign-in and invites |

Use one server and one volume per workspace. The native apps connect to the server. The root
URL shows how to connect an assistant or the app. It is not a browser version of the app.

### One computer

Install Docker with Compose v2. From the repository root, optionally copy
[.env.example](../.env.example) to `.env` and set the owner's email **before first start**.
Keep the same Compose project name when upgrading so you keep the same volume.

```sh
docker compose up -d --build --wait
curl -fsS http://127.0.0.1:7878/api/health
docker compose exec -T server sed -n 's/^TANGENT_TOKEN=//p' /data/instance.env
```

The last command reveals the owner token. Use a private terminal. Enter the URL and token
in the Mac app. Invite teammates from Settings and give each person their own invite.
Never share the owner token. If 7878 is busy, set `TANGENT_PORT=8787` in `.env` and use
8787 in the URL. `docker compose down` keeps data. Adding `-v` deletes it.

### A team on your computer or a cloud VM

For an always-on host, choose a Linux VM with Docker Compose and persistent storage for
Docker volumes. Check out the release there. On either host, leave port 7878 on loopback.

1. Create a [Cloudflare Tunnel](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/get-started/create-remote-tunnel/).
   Route your hostname to `http://127.0.0.1:7878`. The connector runs **inside** the server
   container, so this port stays 7878 even if the host port changes.
2. In a private `.env` (mode 600), set `TANGENT_PUBLIC_URL` to the external HTTPS address,
   `TANGENT_TUNNEL_TOKEN` to the connector token and `TANGENT_TRUSTED_PROXIES=127.0.0.1,::1`.
   Or use your own HTTPS reverse proxy with WebSocket support and trust only its address.
3. Add [SMTP settings](auth.md#setup) for email delivery, or share individual invite links
   privately. Run the Compose command above and check `/api/health` on the HTTPS URL from
   another device. Connect using that URL. Keep the host firewall closed to inbound 7878.

### Railway without a launch host

Create a service from this repository's server branch with the root Dockerfile. Before
accepting any data, attach a [persistent volume](https://docs.railway.com/volumes/reference)
at `/data` and enable backups. Use one replica. Set `PORT=7878`, route the generated domain
to 7878 and set `TANGENT_PUBLIC_URL=https://<your-domain>`. For root-owned volumes set
`RAILWAY_RUN_UID=0` as in the launch adapter. Prefer a VM if you require non-root execution.
Set the owner email and mail options above. Use `/api/health` as the health check.
After deploying, read the token in the service shell with the same `sed` command above.
Redeploy once and verify your account before inviting the team. A volume added later
hides any data created on the temporary filesystem.

### Back up and restore Compose

The entire volume contains sensitive data, including the encryption key. With invitations
and edits paused, make a cold backup in a private directory outside the checkout.

```sh
(
  set -eu
  umask 077
  backup="$HOME/tangent-$(date +%Y%m%d-%H%M%S).tar"
  docker compose stop server
  trap 'docker compose start server' EXIT
  docker compose run --rm -T --no-deps --entrypoint tar server -C /data -cf - . > "$backup"
  tar -tf "$backup" >/dev/null
  echo "$backup"
)
```

Encrypt the archive and store it off the host. Keep `.env` separately in a secret manager.
Back up before upgrades, then rebuild with `docker compose up -d --build --wait`.
To recover, use a **new** project on a clean host at the backed-up revision. Leave tunnel
and mail credentials unset while checking the restore. Never run two copies of a connected
workspace or restore over live data.

```sh
export COMPOSE_PROJECT_NAME=tangent-recovery
docker compose build server
docker compose run --rm -T --no-deps --entrypoint tar server -C /data -xf - < "$HOME/path-to-backup.tar"
docker compose up -d --wait
```

Verify login and an attachment before moving traffic. The disposable
[`tools/test-hosting`](../tools/test-hosting) check exercises first start, authentication,
container replacement and a cold restore into another volume.

## The container image

The `Dockerfile` at the root of the repository builds `tangent-server`:

```sh
docker build -t tangent-server .
docker run -d --name tangent -p 127.0.0.1:7878:7878 -v tangent-data:/data tangent-server
```

- **Runtime**: Debian bookworm slim, running as the non-root user `tangent` (uid 10001), with
  `tini` as PID 1 so `docker stop` reaches the server and it finishes its writes.
- **Data**: everything lives in the `/data` volume: `tangent.db`, uploaded files
  (`tangent-files/`), the connection key, and `instance.env`.
- **Keyless first start** (`TANGENT_KEYLESS=1` in the image): with no secrets in the
  environment, the server makes them and keeps them in `/data/instance.env` (mode 0600). A
  value the environment sets always wins over the file. Made on a new database:
  - `TANGENT_TOKEN`, the first admin's token. It is never printed; read it with
    `docker exec tangent sed -n 's/^TANGENT_TOKEN=//p' /data/instance.env`, and keep it private.
  - `TANGENT_DB_KEY`: the image is built with SQLCipher, so the database and uploaded files are
    encrypted at rest with it ([security.md](security.md#encryption-at-rest)). A database that
    exists already never gets a new key. Back up `instance.env` with the database: without the
    key the database can't be opened.
- **`cloudflared`** (2025.11.1, checked against its SHA-256 for amd64 and arm64) is in the
  image, and runs whenever `TANGENT_TUNNEL_TOKEN` is set, so the server is reachable through a
  Cloudflare Tunnel with no open port.
- **Healthcheck**: `tangent-server health` (asks `/api/health`; the image has no curl).
- **Port** 7878 (`TANGENT_ADDR=0.0.0.0:7878`).

### Publishing the image

[Team server image](../.github/workflows/server-image.yml) tests Compose on relevant PRs.
Only a stable `server-vX.Y.Z` tag triggers publication after the test. It builds Linux
amd64 and arm64 images at `ghcr.io/<owner>/tangent-server` with version and `latest` tags.
The package must be readable by the deployment host. The wizard installers need an
anonymously pullable image. Confirm access from a clean client before enabling them.
Set `TANGENT_LAUNCH_IMAGE` if using another registry or a pinned version. Pushing a branch
does not publish a package.

## Launch a team server

A person who wants Tangent for a new team gets a server of its own: five screens, one or two
sign-ins, no keys or tokens to copy, and no terminal unless they pick "This computer" or "Your
own server". The flow and design follow Doop's (the canvas "Launch a team server · onboarding
sketch"), in Tangent's palette and type.

### Two roles, one binary

- **The launch host** is a Tangent server with `TANGENT_LAUNCH_HOST=true`. It serves the wizard
  at `/launch` (server-rendered pages), keeps each launch in its `launches` table, makes each
  team's Cloudflare Tunnel and name with the operator's Cloudflare token, starts the server
  where the person picked with their own sign-in there, and relays sign-in and invitation mail
  for every team server it launched.
- **A team server** is the same image started with `TANGENT_LAUNCH_URL` and
  `TANGENT_LAUNCH_CODE`. On its first start it makes its own secrets, claims the code once
  (`POST /api/launch/claim`) and receives its whole configuration, which it keeps in
  `instance.env`. From then on it runs without the launch host except for Google sign-in and
  the mail it sends through it.

### The flow

1. **Team**: the team's name, the admin (the person signed in to the launch host with Google),
   and whether anyone at the admin's email domain may join (on for a company domain; not
   offered for gmail.com and the like).
2. **Where it runs**: This computer, Google Cloud, AWS, Cloudflare, Railway or Your own server,
   each with its cost and time as badges. Picking one asks for its sign-in where it has one, then
   shows the account and the region.
3. **Address**: `<team>-tangent.<shared domain>` (one level under the domain, so Cloudflare's
   free certificate covers it), or the team's own domain: one CNAME to the shared name, shown on
   the screen. Behind it is a Cloudflare for SaaS custom hostname on the shared zone; the address
   step finishes when Cloudflare has seen the CNAME and issued the certificate.
4. **Sign-in and invites**: Google and email codes for people signing in; invites sent by the
   launch host, from the admin's Google Workspace (Gmail), or shared as a link.
5. **Launching**: a checklist in the person's words, refreshed every few seconds; the one line
   to run (installer targets) or the console link (AWS); "Email me instead" lets them leave.
6. **Ready**: Open in Tangent (adds the server to the Mac app and signs in), then three rows:
   invite your team (the join link), the server's address, and the MCP address for agents.

In the Mac app, **New team** (Settings › Teams, the workspace menu, the command menu's switcher)
first asks **Where should this team live?** when the server names a launch host: **On this
server** makes a team in this workspace as before; **On a server of its own** opens the wizard.
The connect screen has the same choice under "Starting a new team?". The Ready screen's
`tangent://connect?server=…&signin=google` link adds the new server next to the others
(Settings' workspace switcher) and opens its Google sign-in; the token it comes back with
connects without a second question.

### Hosting targets

Each target is an adapter in `server/src/launch/targets/` with one shape: what it needs from
the person, `deploy` (safe to run again after a failure: it reuses what it made), and an optional
`check` while waiting for the claim. The claim is what proves the server started.

| Target | Sign-in | What runs | Backups and updates |
| --- | --- | --- | --- |
| This computer | none | the one-line installer (`/launch/run.sh`, `/launch/run.ps1`) in a terminal | a nightly cron job pulls the newest image |
| Your own server | none | the same installer, pasted once | the same nightly job |
| Google Cloud | Google (`cloud-platform` scope) | a new project, billing linked, one e2-small Container-Optimized OS VM and a 10 GB data disk | daily disk snapshots (7 kept), a nightly timer |
| AWS | the AWS console | a CloudFormation quick-create link (template on S3): its own VPC, one t4g.small, an encrypted gp3 data volume | nightly EBS snapshots (DLM, 7 kept), a nightly timer |
| Railway | Login with Railway | a project with one image service and a volume at `/data` | Railway's image auto-updates (nightly window) |
| Cloudflare | - | not offered: Containers keep no disk ("All disk is ephemeral"), so the tile is faded | - |

Each adapter's header lists what it assumes about the provider's API. The Google Cloud, AWS
and Railway adapters are tested against recorded answers and the documented API shapes; none has
run against a real account yet.

### Keyless, and what each side keeps

- The **claim** answers, once: `TANGENT_PUBLIC_URL`, `TANGENT_SERVER_NAME`, `TANGENT_ADMIN`,
  `TANGENT_ADMIN_EMAIL`, the Google sign-in relay client (`TANGENT_GOOGLE_CLIENT_ID`,
  `_SECRET`, `_ISSUER`), the mail relay (`TANGENT_MAIL_RELAY=launch`,
  `TANGENT_LAUNCH_RELAY_ID`, `_SECRET`), the join code and domain, the sign-in methods, the
  tunnel token and `TANGENT_TRUSTED_PROXIES=127.0.0.1,::1` (cloudflared is the proxy). A
  team server takes only these names from an answer. The code is spent by the first answer; a
  second claim is refused (`410`), and the team server doesn't retry a refusal.
- The **tunnel token** and **relay secret** are read when the claim is answered and appear in
  that answer only: the launch host keeps the relay secret as a hash, never stores the tunnel
  token, and logs neither. The team server keeps both in `instance.env` and passes the tunnel
  token to cloudflared in its environment, not its arguments.
- **Sign-in relay**: the launch host is an OpenID provider for its team servers at
  `<launch host>/launch/oidc` (authorization code with PKCE and a nonce, ES256 ID tokens,
  userinfo). Each team server is one client, made at the claim, with consent skipped. "Continue
  with Google" on a team server goes to the launch host's own Google sign-in and back. The team
  server keeps its own accounts: the launch host vouches only for the address Google confirmed.
  Someone at the team's approved domain with no account joins as a member on first sign-in.
  Email codes still work, through the mail relay.
- **Mail relay**: `POST /api/launch/relay/mail` with the relay client's id and secret (HTTP
  Basic), at most 200 messages an hour per team. The launch host sends from its own SMTP as
  "<Team> on Tangent", replies to the admin, or from the admin's Gmail when invites come from
  their Google Workspace.
- **Hosting sign-ins** are used during the launch. A Railway token is sealed with the launch
  host's key and dropped when the launch is ready; a Google grant stays with the person on the
  launch host for their next launch (they can revoke it in their Google account).

### Running a launch host

| Variable | Purpose |
| --- | --- |
| `TANGENT_LAUNCH_HOST=true` | Serve the wizard, the claim, the installers and the relays. |
| `TANGENT_PUBLIC_URL` | The launch host's address; every team server's `TANGENT_LAUNCH_URL`. |
| `TANGENT_LAUNCH_CLOUDFLARE_TOKEN`, `_ACCOUNT_ID`, `_ZONE_ID` | The operator's Cloudflare account and the shared zone. |
| `TANGENT_LAUNCH_SHARED_DOMAIN` | The shared zone, e.g. `example.com`. |
| `TANGENT_LAUNCH_NAME_SUFFIX` | After the team's label (default `-tangent`): `northwind-tangent.example.com`. |
| `TANGENT_GOOGLE_CLIENT_ID`, `_SECRET` | The launch host's Google OAuth client ("Web application"). |
| `TANGENT_SMTP_URL`, `TANGENT_MAIL_FROM` | The launch host's own mail: ready notices and every team's relayed mail. |
| `TANGENT_LAUNCH_IMAGE` | The image team servers run (default `ghcr.io/mrfruitdude/tangent-server:latest`). |
| `TANGENT_LAUNCH_AWS_TEMPLATE_URL` | The template on S3 (upload `/launch/aws-template.yaml` once). Without it the AWS tile is faded. |
| `TANGENT_LAUNCH_RAILWAY_CLIENT_ID`, `_SECRET` | A Railway OAuth app (redirect `<launch host>/launch/railway/callback`). Without it the Railway tile is faded. |
| `TANGENT_LAUNCH_SIGNING_KEY` | Made on first start into `instance.env`: the relay's P-256 signing key. |
| `TANGENT_LAUNCHER_URL` | On any other server: the launch host the apps' "On a server of its own" opens. |

The wizard is on only with the Cloudflare settings and the Google client. `/launch`, the claim
and the relays are outside the IP allowlist: team servers and the people launching them come
from anywhere, and the claim and relays carry their own credentials.

#### Deploying a launch host

This example uses `launch-tangent.example.com`:

1. **Image**: publish `ghcr.io/mrfruitdude/tangent-server` (multi-arch, above), or build it
   from this repository.
2. **Container**:
   ```sh
   docker run -d --name tangent-launch --restart unless-stopped \
     -v tangent-launch-data:/data -p 127.0.0.1:7880:7878 \
     -e TANGENT_LAUNCH_HOST=true \
     -e TANGENT_PUBLIC_URL=https://launch-tangent.example.com \
     -e TANGENT_LAUNCH_SHARED_DOMAIN=example.com \
     -e TANGENT_LAUNCH_NAME_SUFFIX=-tangent \
     -e TANGENT_TRUSTED_PROXIES=127.0.0.1,::1,172.16.0.0/12 \
     --env-file /etc/tangent-launch.env \
     ghcr.io/mrfruitdude/tangent-server:latest
   ```
   with `/etc/tangent-launch.env` (0600) holding `TANGENT_LAUNCH_CLOUDFLARE_TOKEN`,
   `TANGENT_LAUNCH_CLOUDFLARE_ACCOUNT_ID`, `TANGENT_LAUNCH_CLOUDFLARE_ZONE_ID`,
   `TANGENT_GOOGLE_CLIENT_ID`, `TANGENT_GOOGLE_CLIENT_SECRET`, `TANGENT_SMTP_URL`,
   `TANGENT_MAIL_FROM` (e.g. `Tangent <launch@example.com>`), and optionally the
   Railway app and the AWS template URL.
3. **Its address**: a Cloudflare Tunnel route or a reverse proxy for `launch-tangent.example.com` →
   `http://127.0.0.1:7880`. One level under the zone, so the free certificate covers it.
4. **Google Cloud Console**, on an OAuth client of type "Web application":
   - Authorized redirect URI: `https://launch-tangent.example.com/launch/google/callback`
     (the one callback for the wizard's sign-in, the Google Cloud and Gmail grants, and every
     relayed team sign-in).
   - Scopes on the consent screen: `openid`, `email`, `profile`, and for the targets
     `https://www.googleapis.com/auth/cloud-platform` and
     `https://www.googleapis.com/auth/gmail.send` (both are sensitive or restricted: Google's
     verification applies before people outside the test users can grant them).
5. **Cloudflare API token** on the `example.com` zone's account:
   Account · Cloudflare Tunnel · Edit; Zone · DNS · Edit; Zone · SSL and Certificates · Edit
   (custom hostnames). Cloudflare for SaaS must be on for the zone, with
   `launch-tangent.example.com` or another name as its fallback origin, for teams
   that bring their own domain.
6. **AWS** (optional): upload `https://launch-tangent.example.com/launch/aws-template.yaml`
   to a public-read S3 object and set `TANGENT_LAUNCH_AWS_TEMPLATE_URL`.
7. **Railway** (optional): a Railway OAuth app with the redirect
   `https://launch-tangent.example.com/launch/railway/callback`.
8. **Back up** the `tangent-launch-data` volume (its `instance.env` holds the relay's signing key
   and the database key).

Then set `TANGENT_LAUNCHER_URL=https://launch-tangent.example.com` on any Tangent
server whose people should see "On a server of its own". Without it,
that choice stays hidden.

## Shared app marketplace

Use any Tangent installation as a directory host. Its public `/marketplace` page
shows only apps submitted with a publisher install page and approved by an admin.
Follow the [publisher guide](integrations/submit.md#publish-to-a-shared-marketplace)
for submission and review.

To add **Browse marketplace** to Settings › Integrations on a different installation,
set `TANGENT_MARKETPLACE_URL=https://directory.example/marketplace` on that workspace
server and restart it. Choose a trusted HTTPS site. HTTP works on loopback for local
testing. Omit the variable to keep the local directory alone. The Mac opens the
public address only when a member chooses the link. It does not append the workspace
address or token. Publishers handle workspace selection. Members review permissions
and authorize on their own server.

## Cloud coding access

A workspace owner or admin can configure access under **Settings → AI →
Cloud coding**. Each GitHub organization starts disabled. Connect the
GitHub App, give it organization member read access, and enable code
access for at least one installed repository. Under **Settings → Account**
link a GitHub account that owns the organization. The server checks
[GitHub membership](https://docs.github.com/en/rest/orgs/members#get-organization-membership-for-the-authenticated-user)
as that account when enabling coding or changing the permitted teams.

Choose **Enabled** for workspace members or **Enabled for teams…** to
require membership in the issue's team and limit access to the teams
selected. Save the change. Any workspace admin can disable access even
if the GitHub installation is unavailable. Grants are scoped to the host,
organization identifier and installation. A replacement installation
requires new approval. Each change writes an audit event.

In **Work on issue → Check cloud coding access**, enter `owner/name` or
`host/owner/name`. The check uses the signed-in person's linked GitHub
account. The server checks issue visibility, team membership where
required, current installation and code access, and
[repository permissions](https://docs.github.com/en/rest/repos/repos#get-a-repository).
It requires write access even for a public repository. Guests cannot
use this feature. The check does not run a model, start a sandbox,
create a branch or change an issue.

### Delegate a change from an issue

Configure a model connection, grant coding access above and prepare the
repository below. Refresh any snapshots made before the runner began
writing a matching `.tree` file. Choose **Work on issue → Delegate to
Tangent Code**. Enter the repository and choose a task.

**Plan** and **Investigate** use the same access checks and prepared
checkout. The model can inspect tracked files and ask questions. The
server accepts only file selections, questions and a final summary.
It cannot run tests, start a browser or publish a draft in these modes.
People who can view the issue can read the answer, even if they lack
repository access. Use these modes only when that audience is appropriate.

**Implement** requires a specific change. **Start coding** authorizes
model use and creation of a draft pull request as
the linked person. That account needs permission to write contents and
pull requests.

#### Sign commits for a coding session

For personal signing, install Git with HTTPS support on the server's
PATH and allow it to reach the repository host. In **Settings → Code &
reviews → Commit signing**, generate a key. Register the public key on
the linked GitHub account as a signing key. The private key stays sealed
on the server between uses. The Mac delegation sheet shows the key
fingerprint when available. GitHub independently checks the signature
and account. Check the resulting commit on GitHub for its verification
status.

Tangent Code uses the initiating person's key for draft changes and
edits to an existing PR. It tests the edits first, then signs a commit
in a temporary bare repository. The server sends the commit over Git
HTTPS using the linked GitHub account. If the key changes during the
session or signing fails, Tangent stops without falling back to an
unsigned commit. A push and draft creation are separate operations.
If draft creation fails, check the branch before retrying.

With **Require signed commits** enabled, an implementation needs a
personal key. Plan and Investigate still work without one. Scheduled
and triggered changes cannot use a personal key, and GitHub's rebase
operation cannot apply it. Both are unavailable under that policy.
Without the requirement, those operations and edits by people with no
key continue through GitHub's APIs.

#### Models and workspace access

The self-hosted worker uses the workspace model gateway and its spend
limits. Automatic follows the workspace model. **Claude models** and
**OpenAI models** keep the built-in editor and select that family.
**Codex CLI** uses the native editor described below. A specific enabled
model overrides the default and must match its family. Review your provider and usage
policies before enabling this feature. The gateway retains prompts and
responses for the requester and workspace administrators. They include
issue details, repository guidance, eligible path names, selected source
and proposed edits. Never commit credentials to the repository.

#### Run Codex CLI as the editor

To enable this option, install the Linux musl **Codex executable** for
the Docker host architecture in a trusted directory on the server.
Use the executable itself, not the npm launcher. Set
`TANGENT_CODING_CODEX` to its absolute path. The same path must be
mountable by the Docker daemon. The server needs Docker CLI access and
a local `python:3.12-alpine` image. Restart the server after setting the
variable. No vendor executable is bundled. Tested with Codex CLI 0.177.1
for Linux arm64.

In **Settings → AI**, enable an OpenAI Responses connection and model.
Edit the repository's coding environment, choose **Codex CLI**, the
model and sandbox size. Save and refresh. Start an implementation from
an issue or request an edit to an existing PR. The session timeline
identifies Codex CLI. If the binary or editor image is unavailable,
implementation stops. Plan and Investigate still use the read-only
workspace gateway.

The gateway classifies the request and selects files. A fresh Docker
container runs [Codex in non-interactive mode](https://developers.openai.com/codex/noninteractive/)
on copies of those files. Its disposable filesystems provide 512 MB for work and
32 MB for CLI settings and command helpers. Docker provides the isolation boundary. The CLI can run
shell commands in the container, with no external network, persistent
home, checkout mount, Docker socket, provider key or GitHub credentials.
The binary is mounted read-only. The editor sees repository guidance,
issue context and selected files. Ordinary environment variables and
services are available to the subsequent test run.

Each editor turn goes through Tangent's gateway using the selected
model and the workspace connection. The editor has no access to the
operator's personal CLI subscription or saved sessions. Each call is
metered separately. Command output sent to the model is included in
AI history. An edit has a four-minute CLI timeout and a limit of 12
model requests. Tangent compares file contents after the CLI exits,
validates the changes, then runs the proposed test command independently
in a fresh copy of the prepared environment. Only Tangent can sign
commits or update the branch.

#### Files and verification

The runner checks that the prepared snapshot and local checkout match
the Git tree at the remote default branch. It lists up to 2,000 eligible
paths. The model can select up to 12 tracked, non-executable regular
files of at most 64 KiB each. An implementation can propose up to 12
changes in total. It can replace or delete files it read in the latest
selection and create new text files of up to 64 KiB each. Hidden paths
and some key formats are excluded. A new file must be absent from the
full Git tree and the prepared sandbox. The runner rejects overlapping
paths and symbolic links in the destination. Update the Docker runner
along with the server. Older runners reject jobs with additions or
deletions. Tasks on an existing PR have their own limits below.

The shared issue timeline shows counts of proposed additions, edits and
deletions. Review the files themselves on GitHub. A proposal can still
fail verification or be superseded by later instructions.

The model proposes a shell test command. The runner executes
it in a fresh copy of the snapshot on an internal Docker network, even
when preparation has outbound access. Only ordinary variables are
re-exported. Files left by preparation remain readable there.

After all requested checks pass, the server checks access and the default branch
again and requests a new Git tree, commit, branch and draft pull request.
Review both the changes and the adequacy of the tests before merging.
Progress and the draft link sync to the issue. The person who started
the session can answer questions or redirect the work in the session
card until publication begins. Questions create an Inbox notification
under Comments. Answers and corrections appear on the issue timeline
and go to the model. Keep credentials out of replies. The worker waits
up to 15 minutes per question, with a bounded number of model turns.
If the server restarts during a run, the worker does not resume.

To switch to read-only work, use the menu beside the reply field or
begin a reply with `/plan` or `/investigate`, then send it. This discards
pending edits. A test already in progress may finish. Implementation
requires a new handoff after the switch.

For implementation requests and subsequent instructions, Tangent checks
for direct planning language. The selected model also evaluates free-form
intent in a separate call with the request and updates, without source
files or tools. These calls count toward usage. An invalid decision stops
the session. A model can misinterpret prose, so use the explicit modes
or commands when changes must be ruled out.

#### Delegate work on an existing pull request

In the Mac pull request view, choose **Delegate**. Pick a task and select
the issue where people should follow progress. Tangent suggests issues
linked by an attachment or mentioned in the title. Search by title or ID
to choose another. The issue audience can see the session and PR link.

The pull request must be open on GitHub.com with both branches in the
same repository. The head cannot be the repository default branch.
The existing coding access, environment and signing checks apply. Use
the current runner and refresh the default branch snapshot before
delegating. The server pins the PR number, head branch and commit from
the review screen. Refresh the view if someone else pushed changes.

- **Address review comments** supplies the model with inline comments
  and review bodies. It inspects up to five pages of 100 per kind and
  sends up to 30 entries of 2,000 characters each.
- **Fix lint** includes summaries of up to 12 failed checks from the
  first 100 check runs. The model proposes a local verification command.
- **Add tests** can create test files as well as edit selected files.
  Use a conventional test directory or a name like \`export.test.js\`.
- **Rebase branch** asks GitHub to rebase onto the PR base. Commit IDs
  can change. Tangent verifies the resulting head and checks that it
  is no longer behind the base. This path uses no model or test run.

For the first three tasks, the worker compares the two complete Git
trees, verifies changed blobs and applies the differences inside a
fresh sandbox before testing the proposed edits. This uses dependencies
from the prepared environment. Truncated trees, changed links, executable
or hidden files, binary changes and unsupported paths stop the task.
The limit is 64 changed paths, 64 KiB per file and 1 MiB of changed
contents. Credential material and private data must stay out of the
checkout, issue, review comments and check output sent to your provider.

Passing edits are committed directly to the reviewed branch as the
linked GitHub user. A signed update requires the exact reviewed head
as the parent and uses a Git push lease. The API path uses GitHub's
expected head check.
The server rereads the pull request to confirm the update. It leaves
merging, reviewer approval and thread resolution to the team. If a
write cannot be confirmed, inspect the PR before retrying. GitHub may
have applied the change even when the response was lost.

#### Check a web workflow in Chromium

For optional browser checks, build the trusted verifier image from the
Tangent checkout on the runner's Docker engine. Enable file storage and
set the flag on the server process, then restart the server.

```sh
docker build -t tangent-verifier:1 server/runner/browser
export TANGENT_CODING_BROWSER=1
```

On Mac, select **Verify in browser** when delegating. Describe the page,
actions, sample inputs and expected result. Use synthetic data only.
The model supplies a start command, a local path and port (1024–65535)
and up to 16 steps. Chromium can fill or click CSS targets, wait for
visible elements and check exact visible text. The final step must be an
assertion. A missing plan, failed check or failed capture blocks the draft.

The runner starts the edited app on loopback in another fresh copy of
the prepared environment. The separate verifier shares its internal
network namespace, with no checkout or host mounts. It needs an extra
CPU and 1 GiB of memory. Requests are restricted to the app origin.
Allow 30 seconds for startup and 90 seconds total in the verifier.
Use an isolated Docker worker for trusted projects. Code can display
anything it can read, including config files left in the snapshot.

The session shares one final 1280 × 800 PNG with issue readers and
workspace administrators. The smaller of 4 MiB and the server upload
limit applies. Click **Screenshot.png** in the session or open the
draft's **Verification** panel. The screenshot stays in Tangent file
storage. A later GitHub failure can leave a verified screenshot without
a draft. Repeating a faster session on the default model keeps the
browser requirement.

Stop prevents subsequent steps while the session is accepting input.
An in-flight request can still finish or incur charges. If the worker is
interrupted or GitHub rejects a request after branch creation, check
GitHub for an existing branch or draft before retrying.

### Automatic model selection and restarts

With the workspace coding model set to **Auto** and the environment set
to **Workspace default**, short instructions for changes such as fixing a
typo or button label can use a faster enabled model in the same family.
The router checks the wording locally. It uses the default for unknown
tasks, complex changes such as API refactors and unsupported model pairs.
It can misjudge scope. Select a specific model to pin the choice.

For the built-in catalog the faster choices are Sonnet for Opus, Haiku
for Sonnet, and GPT-5 mini for GPT-5 or GPT-5 Codex. The session timeline
shows the actual model. A fast session stores an encrypted copy of its
original request on the server. Switching to read-only work removes this
copy and the restart option.
The model gateway also keeps its usual usage records and prompts.

After a fast session finishes or fails, its requester can expand the
session on the issue and choose **Restart on default model**. Confirming
starts a new session using the original request, current issue details,
current environment and current default model. Later replies are left in
the first session. Permissions and spending limits apply again. The new
session uses a separate branch and leaves the previous draft untouched.

### Start a coding session from an automation

In **Settings → Automations → Code access**, allow the repository for
automation use. This also makes it available to pull request triggers.
Enable cloud coding for its GitHub organization and prepare an environment
for that repository. The automation owner needs a linked GitHub account
with write access and permission to use cloud coding for the target issue.

On Mac, open **Automations → New automation → Bug fixer**. Choose a bug
label, priority and repository. The draft starts disabled. Check the
conditions, instructions, owner and team access before publishing. A dry
run previews the handoff without launching a worker. To post a diagnosis
and plan without granting code access, choose that option during setup.

For other automations, **Read & write** delegates to installed agents by
default. Selecting a repository under **Tangent Code** restricts code
tools to that repository and authorizes the worker to open draft pull
requests as the automation owner. Review who can edit the automation
and which sources can trigger it. **Read** allows inspection through the
GitHub App. **No code access** clears the repository selection.

Run history records the handoff. Follow tests, errors and the draft link
on the issue. Disabling the automation stops subsequent worker steps.
Requests already sent can still finish. Inspect GitHub before retrying.

## Coding environments

The optional [Docker runner](../server/runner/docker.py) prepares a local
Git checkout for coding work. This path requires a native server host
with Python 3.9+, Git and a Docker CLI connected to a dedicated engine.
The distributed team image does not include these tools. Use a trusted
server and trusted repositories. Environment owners and workspace
administrators can run arbitrary preparation scripts inside containers,
including scripts that read saved secrets. Keep the Docker daemon
and its credentials away from those containers.

From the checkout root, configure the server process before starting it.

```sh
export TANGENT_CODING_REPOSITORIES='{"studio/web":"/srv/checkouts/studio-web"}'
export TANGENT_CODING_RUNNER="$PWD/server/runner/docker.py"
export TANGENT_CODING_SNAPSHOTS="/srv/tangent/snapshots"
```

Choose a private writable snapshot directory on the server. The default
is `~/.tangent/snapshots`. Each repository name maps to an absolute path
controlled by the operator. Keep its checkout up to date. Refresh reads
tracked files at HEAD via Git archive. Local changes, untracked files,
submodule contents and Git metadata stay outside the sandbox.

### Environment access and ownership

For GitHub repositories, grant code access to the installation, enable
coding for the organization and link a personal GitHub account. The
server checks repository write access when creating an environment,
including when an administrator creates it. Members need access through
the workspace or an enabled team. Standalone operator checkouts without
a GitHub installation remain available to workspace admins and owners.

On Mac, **Settings → AI → Coding environments** shows members the
environments they own and available repositories they can write to.
Each repository supports one active environment. An environment starts
with its creator as owner. Select **Owners** to add another active member
or transfer control by adding a replacement and removing yourself.
Save applies the changes together. At least one owner must remain.
Choose people you trust with preparation scripts and development secrets.

Members need a linked account with current write access to use their
ownership. Adding someone here never grants GitHub access. Workspace
owners and admins can recover existing settings even if an environment
owner loses access. Changes to the owner list are audited and preserve
the prepared snapshot. Archiving frees the repository for a new
environment and prevents new sessions using the archived snapshot.

### Prepare a checkout

In **Settings → AI → Coding environments**, select **New environment**.
Choose the primary runtime, optional additional languages, services and
resources. **Add runtime** offers versions of languages you have not
selected. The editor also suggests tools based on tracked manifests.
Review the install commands before saving. Use one version per language.

For multiple runtimes the Docker runner builds a local image from the
selected Alpine images. This requires a Docker builder on the same engine
that runs jobs. The build reads a generated Dockerfile on stdin with no
checkout, variables, credentials or host mounts. Build steps have no
network access. The engine may still pull approved base images. Keep the
local `tangent-runtime` images and each snapshot's `.tools` file available
to the runner. Refresh after clearing the image cache. The runner verifies
tool versions before starting and reuses the recorded image ID for tests
and browser runs. Incompatible images or missing tools fail preparation.
Plan for additional disk use, especially for SDKs.

Services use their
short hostnames (`redis`, `postgres`, `mongo`, `clickhouse`) on a separate
network for each job. Service data is ephemeral. The sandbox runs as
UID 1000. Its home is `/tmp/tangent`, with the checkout in `repo`.
The Prepare script runs under `/bin/sh` there. Each job has a read-only
root filesystem and writable temporary storage limited to half the
selected memory. The default internal network prevents normal internet
access. An operator can enable outbound access to install dependencies
with `TANGENT_CODING_EGRESS=1`. Only enable it on an appropriately
isolated network with trusted inputs. Docker still needs access to
pull uncached images.

**Install dependencies automatically** starts on for new environments
in the Mac editor. Existing configurations keep their previous behavior
until you turn it on. The preview reads tracked files at the repository
root. On refresh, the runner detects and archives the same revision, then
runs each selected install command in runtime order inside Docker before
your Prepare script. Package managers can execute repository and dependency scripts
with access to preparation secrets. Only enable this for trusted code.

The bundled runner recognizes npm, pnpm, Yarn, Bun, Deno, Python
(requirements, uv, Poetry and local projects), Ruby, Go, Rust, .NET and
Java wrappers. Only selected languages install dependencies. A tool
without a matching manifest can still run from the Prepare script or
tests. For nested projects or conflicting lockfiles, turn off automatic installation and
supply the commands yourself. With no recognized manifest, only the
Prepare script runs. An installation failure prevents a new snapshot.
The default network works with local dependencies. Fetching packages
or tools from a registry requires access to that registry.

Automatic mode checks numeric versions in root `.tool-versions`,
`.nvmrc`, `.node-version`, `.python-version`, `.ruby-version`, `.go-version`,
`.bun-version`, `.deno-version`, `.java-version`, `.dotnet-version`,
`.php-version` and plain `rust-toolchain` files. Use one numeric version
per tool. Compatible pins combine to the most specific requirement.
Tangent selects from available images and checks the installed version
before preparation and again on restore. A matching major tag can still
fail a specific patch check. Use manual preparation for aliases, fallback
lists, unsupported tools or version managers.

Custom runners receive a primary image in `config.runtime` and optional
additional images in `config.extra_runtimes`. Support these images in
the same sandbox during preparation and restore, or reject unsupported
combinations before running any user commands.

Custom runners receive a detection request on stdin with `action` set to
`detect` and the operator's `checkout` path. Return a JSON array on stdout
within 10 seconds and 16 KiB. Each entry contains a `manifest` label,
a list of supported `runtimes`, a display `command` and a nullable
`warning`. A prepare job with `config.auto_install` enabled must check
the source again before installing. Never execute a client-supplied
preview command.

**Use repository skills in agent chat** is off by default. To enable it
for a trusted project, open Preparation, turn it on, save and refresh.
The runner reads the root `AGENTS.md` and committed
`.agents/skills/<name>/SKILL.md` and `.claude/skills/<name>/SKILL.md` from
the revision it prepares. Use lowercase letters, numbers and hyphens in
skill names (up to 64 characters). For duplicate names, the skill under
`.agents` wins. The runner skips symlinks, local edits and nested folders.

Workspace admins can type `/` in agent chat and choose a skill by name
and repository. For example, `/triage@studio/web this cycle` runs the
triage skill for studio/web. Running a skill sends the selected file,
root instructions, runtime name, custom guidance and the request to the
configured model. Only enable this for code you trust with that access.
Do not include secrets in the guidance. Refresh after changing a skill.
Editing or archiving the environment withdraws its commands. Existing
chat and provider history can still include earlier instructions.

Custom runners with `config.repository_skills` enabled must return a JSON
object on successful preparation. Put the root instructions in `root`
and a map of names to instruction text in `skills`. Use an empty string
and empty object when absent. The limits are 32 skills, 16 KiB per file
and 128 KiB for the full report. Tangent seals the report with the
connector key. Keep preparation logs out of stdout.

Use development credentials only. Mark sensitive variables **Secret**
before saving. Tangent seals settings with its connector key and never
sends saved secret values back to the editor. Leave a stored secret
blank to retain it. Scripts and build tools can copy secrets into files.
Everything under the sandbox home, including config files and build
outputs, goes into the snapshot as an unencrypted private tar file.
Protect that directory and its backups accordingly.

Save, then choose **… → Refresh environment**. A successful preparation
atomically replaces the snapshot. A failed job shows **Failed** without
exposing its output. Check the selected image, service availability,
resources and script. Editing or archiving retires the old snapshot and
requests cleanup from the runner. If the server is interrupted or the
runner is unavailable, check for stale files and Docker resources on the
dedicated host. Keep each snapshot and its matching `.tree` file together.
