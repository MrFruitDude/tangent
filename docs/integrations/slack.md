# Slack

Tangent's Slack connector lets people file issues from Slack messages, keep a Slack thread and an
issue's comments in sync, route team, project and initiative activity to channels, get their inbox
as direct messages, and see previews of Tangent links. It is built on the shared chat layer in
`server/src/chat/` (signed callbacks, an event and interaction router, an outbound poster), which
later chat connectors reuse.

## Set up the Slack app

Slack apps are created by whoever runs the server; Tangent has no hosted app.

1. Create an app at api.slack.com/apps ("From scratch") in your Slack workspace.
2. **OAuth & Permissions**: add the redirect URL `https://YOUR-SERVER/api/slack/oauth/callback`, and
   these bot token scopes: `app_mentions:read`, `channels:history`, `channels:read`, `chat:write`,
   `chat:write.customize`, `chat:write.public`, `commands`, `groups:history`, `groups:read`,
   `im:write`, `links:read`, `links:write`, `users:read`, `users:read.email`, and for Asks
   `reactions:read`, `reactions:write`, `im:history`, `channels:join`, `files:read`,
   `files:write`, and for project channels `channels:manage` and `bookmarks:write` (an install
   made before these were asked for shows **Reauthorize**). Add the user scope
   `users:read` (used when people link their own Slack account).
3. **Event Subscriptions**: request URL `https://YOUR-SERVER/api/slack/events`. Subscribe the bot to
   `app_mention`, `message.channels`, `message.groups`, `link_shared`, `app_uninstalled` and
   `tokens_revoked`, and for Asks `message.im`, `reaction_added`, `member_joined_channel`,
   `channel_created`, `channel_unarchive` and `app_home_opened` (turn on the **Home Tab** under
   App Home, and allow messages in its Messages tab). Under **App unfurl domains** add your server's host name.
4. **Interactivity & Shortcuts**: request URL `https://YOUR-SERVER/api/slack/interactions`; options
   load URL the same. Add three message shortcuts with callback ids `create_issue` ("Create issue"),
   `link_issue` ("Link to issue") and `create_ask` ("Create Ask").
5. **Slash Commands**: create `/tangent` with request URL `https://YOUR-SERVER/api/slack/commands`
   (see [The `/tangent` command](#the-tangent-command)), and `/ask` with the same URL (files an
   Ask).
6. Give the server the app's credentials and restart it:

   ```sh
   TANGENT_SLACK_CLIENT_ID=…  TANGENT_SLACK_CLIENT_SECRET=…  TANGENT_SLACK_SIGNING_SECRET=…
   ```

   `TANGENT_SLACK_API_URL` changes the Web API base (tests point it at a local mock).

Settings › Integrations › Slack shows the URLs to paste, with copy buttons (`GET /api/slack`
returns them under `urls`: `events`, `interactions`, `commands`, `redirect`).

## Connect a workspace

An admin (anyone who may manage integrations) presses **Connect Slack** and approves the app in
Slack. The bot token is stored encrypted (`integration_connections`). If the app's scopes change,
the section says which scopes are missing and offers **Reauthorize**, which runs the same approval
again and keeps the existing settings. **Disconnect** removes the install; removing the app in Slack
does the same.

### Several Slack workspaces

One Tangent server can be installed in more than one Slack workspace. Settings lists each install
with its own Reauthorize, Disconnect, link previews switch, your own account and direct messages,
and its own routes and Asks channels.

- `GET /api/slack` returns `installs`, every install in the order they were added, each with
  `me` (your link in that workspace). `install` and the top-level `me` are the first install's,
  for apps that know only one.
- Every settings call names the install it acts on with `workspace_id`: a query parameter on
  `GET /api/slack/channels`, `DELETE /api/slack/install` and `DELETE /api/slack/me`, a JSON field
  on the other calls (`POST /api/slack/install`, `/connect`, `/subscriptions`, `/asks`,
  `PATCH /api/slack/settings`, `/me`). Without it the call acts on the first install. A
  workspace that isn't installed is `404`.
- `POST /api/slack/install` with a `workspace_id` re-authorizes that workspace (Slack opens on
  it, `team=` in the address); without one it installs the app in another workspace.
- Routes and Asks channels belong to the install they were made in (`workspace_id` on each row).
  Messages go out with that install's bot, and an Asks channel files only messages from its own
  workspace. A synced thread hears replies only from the workspace it was filed in.

## File issues and link messages

- **Create issue** on a message opens a form: team, title, description (the message, with Slack
  links turned into Markdown), priority, assignee, and "Sync comments with this thread" (on by
  default). The issue gets a link to the message, and the thread is told the issue's identifier.
  The form opens at once, built from Tangent's own records: Slack's `trigger_id` stops working 3
  seconds after the click, so nothing waits for Slack first. When the person isn't linked yet,
  Tangent then looks them up in Slack (their email); if that finds them, the open form is
  updated (`views.update`) to add the assignee list.
- **Assignees**: only a Slack person linked to someone in Tangent gets the assignee list, and it
  names only the members of the team the form starts on. Someone Tangent doesn't know gets no
  list. A submitted assignee must be a member of the chosen team.
- **Link to issue** opens a search; the message is attached to the chosen issue as a link. Nothing
  syncs and nothing is posted to the channel; only the person who linked it sees a confirmation.
- A Slack message link pasted onto an issue is a plain link (its source shows as Slack). Nothing is
  sent back to Slack.

People are matched by their linked Slack account (Settings › Integrations › Slack › Your account),
else by the email Slack reports. Someone Tangent doesn't know files and comments as the Slack
connector, shown as "Their Name via Slack".

A link to a Slack message carries the channel's name in its `metadata.channel_name` when Tangent
knows it, so the apps show "#support · Slack message" rather than a channel id. The name comes
from the message action itself, from a channel list or a route, or from one `conversations.info`
lookup; it is remembered after that.

### Answers come at once

Slack waits 3 seconds for an answer and retries after that. Every callback answers right away;
the Slack calls it needs (posting, looking people up, opening forms) run afterwards. What Slack
needs in the answer itself (field errors on a submitted form, search results) is worked out from
Tangent's database. When the work fails afterwards, the person who asked gets a message only
they see in that channel ("Tangent couldn't do that: …").

Slack sends each event with an id and resends it when it thinks it failed; Tangent remembers ids
it has handled for 7 days and ignores repeats.

## Synced threads

On an issue filed with sync on, replies in the Slack thread become comments, and comments made in
Tangent are posted to the thread under the author's name. When the issue is completed, canceled or
marked as a duplicate, the thread is told; when the issue it duplicates closes, the thread hears
that too.

## Channel notifications

- **Teams**: in a team's settings, **Slack notifications** sends new issues, status changes,
  comments and project updates (pick any of them) to a channel.
- **Projects and initiatives**: the bell menu on a project or initiative holds
  your own following and its Slack channels. It routes a project's new issues, status changes,
  comments, updates and status, or an initiative's updates, status and added projects, to a
  channel. Anyone who can see the project or initiative can set it.

Everyone in a channel reads what is posted there, so a project or initiative route carries news
from public teams, plus private teams the person who made the route belongs to. This is checked
each time a message is sent: when they leave the private team, its news stops; when they join,
it starts. An initiative route likewise names only projects that person can see.

## Personal notifications

Link your Slack account and turn on **Notifications as direct messages**: new items in your
inbox are also sent to you by the Tangent bot. The Slack column of Settings › Notifications
applies, like the email and mobile columns: a group of events switched off for Slack (status
changes, comments, …) stays in the inbox only. Each message is checked against what you can see
when it is sent, so news about a private team you have left since never arrives.

## Link previews

Tangent links to issues, projects, initiatives and documents posted in Slack show a preview (title,
first line, status, priority, assignee or lead). Only what lives in public teams previews (a
document only when it sits in a public team or its project; never a personal or workspace page),
since everyone in the channel sees the card. Admins can switch previews off.
The same preview service backs `GET /api/link-preview?url=` for the apps.

## Asks

Pick a channel and a team under **Asks**: each new top-level message in that channel becomes an
issue in the team's triage (or its default status when triage is off), filed for the person who
asked, with a synced thread. The requester gets the identifier in the thread, and the team's
replies on the issue reach them there. The issue's title is the message's first line as plain
text (links keep only their words), up to 80 characters.

Settings list Asks channels only for teams you can see, so a private team's channel and name stay
hidden from people outside it.

### Asks in Slack (Settings › Asks)

The Asks feature (`server/src/asks.rs`, `docs/integrations/asks.md`) uses the same Slack app.
`server/src/chat/asks.rs` is its Slack transport:

- **Where an Ask goes.** The intake channel "All public Slack channels" (`slack-public`) holds the
  teams and templates for every public channel the app is in. A channel can get a configuration of
  its own (Advanced level; `POST /api/slack/asks-channels {workspace_id, channel_id}`), which
  overrides it; private channels take Asks only that way. Direct messages and the app home go to
  Private Asks.
- **Filing.** A :ticket: reaction (on by default per channel, `PATCH /api/slack/asks-channels/<id>
  {emoji}`), a message that starts with :ticket: (bot posts too), every message in a channel with
  "Create an Ask from every message" (public channels only; :mega: or :loudspeaker: opts a post
  out), More actions › Create Ask, `/ask`, a direct message, **New Ask** in the app home, and
  mentioning the app. Automatic Asks use the channel's default template, else the template that
  best matches the message (keyword scoring, no AI) when it needs nothing more.
- **The Asks bot.** Mentioning the app (or `@Tangent ask …`) picks the best template from the
  conversation and asks in the thread for each required field it is missing; the requester's
  replies fill them in, `cancel` stops. Turned off with the `agent` option.
- **Threads.** The Ask's thread syncs both ways, files included (downloaded into Tangent; files in
  Tangent comments are uploaded to the thread). The app's status message shows the status and
  assignee and stays current, with quick actions: status, priority and **Assign to me**. The
  requester is pinged in the thread on the transitions the channel picked (`pings`: `left_triage`,
  `completed`, `canceled`).
- **Options** (`GET`/`PATCH /api/slack/asks-config`): `agent`, `auto_join` (join new and unarchived
  public channels while "All public Slack channels" files on :ticket:), `external_actions` (Slack
  people without a Tangent account may change status and priority), `customer_visibility`
  (`tangent_users`, `slack_members`, `members_and_guests_template`; Slack Connect participants
  never see the picker) and `unfurls` (previews with actions for Ask links; private teams never).
- **Customers.** A single channel can be tied to a customer (`customer_id`); its Asks are requests
  from that customer. Otherwise a requester whose email domain belongs to a customer sets it.
- **Home.** The app home lists the requester's active and closed Asks with status and assignee,
  opens the thread, closes their own Ask (canceled) and marks one urgent (adds :rotating_light:).
- **Workspaces.** The first Slack workspace takes Asks at the Basic level; more workspaces, and an
  Enterprise Grid organization install, need Advanced. People from other organizations in a shared
  channel file with :ticket:, a mention or auto-create (not the message menu); they are never
  vouched for, so their Asks attach to no account.

## The bot

Mention the bot:

- `file` and a title files an issue from the conversation, with the thread synced. Start the title
  with a team key (`file TNG Printer jams`) to pick the team; otherwise the channel's Asks team or
  the first team you can file into is used.
- `link TNG-12` attaches the thread to that issue, without syncing.
- Anything else is a question for the workspace agent (see [AI](../ai.md)). It answers as the
  Tangent person your Slack account is linked to: with their access, their personal agent
  guidance and the workspace's guidance, and only if the workspace has the agent switched on
  (guests are kept out while the workspace blocks them). The answer is a message only you see,
  because it can draw on teams others in the channel can't see. A Slack account that isn't
  linked (or only matched by its email address) is asked to link it first: Settings ›
  Integrations › Slack › connect your account.

## The `/tangent` command

`/tangent` works in any channel the app is in:

- `/tangent`, or `/tangent file <title>`, opens the Create issue form (the title filled in).
  It is the lightweight way: the new issue is confirmed in a message only you see, and nothing
  is posted to the channel or synced (use **Create issue** on a message, or mention the bot, for
  a synced thread).
- `/tangent <question>` asks the agent, as above; only you see the answer.
- `/tangent help` lists these. `/tangent link` explains how to link a message (More actions ›
  Link to issue, or `@Tangent link TNG-12` in its thread), since a command has no message.

The command's request URL is `https://YOUR-SERVER/api/slack/commands` (step 5 of the setup);
it is signed like the other callbacks.

## Workspace-wide settings

Settings › Integrations › Slack, below the channel routes (`GET /api/slack` returns them as
`settings`; `PATCH /api/slack/settings` changes any of them, for people who manage integrations):

- **Several Slack workspaces**: **Another Slack workspace › Connect** installs the app in a second
  workspace. Each install keeps its own bot token, channels, routes and Asks channels, and
  callbacks are answered with the bot of the workspace they came from.
- **Agent guidance** (`agent_guidance`, up to 4000 characters): how the bot should pick the team,
  status and project for issues it files. The agent gets it with every question asked in Slack,
  with the channel's name and, when the channel receives a project's updates, that project. The
  bot's `file` verb files into that project too.
- **Workflow Builder** (`workflow_mentions`, off by default): lets a Slack workflow mention the
  bot (a message posted by a workflow step), named after the workflow's bot.
- **Issue ID links** (`issue_id_links`, on by default): typing an identifier such as `TNG-12`
  gets a reply in the thread with the issue's link, once per issue per thread an hour. Issues in
  private teams are never named.
- **Create channel for new projects** (`project_channels`): each new project gets a public
  channel (named after the project) that invites the project's lead, members and creator who
  linked their Slack account, bookmarks the project, receives its updates and is renamed with
  the project.
- **Templates in Slack** (`templates`, up to 10 ids): offered in the Create issue form, filtered
  to the team picked (workspace templates and that team's own), with the team's default
  template added once the team is picked. Templates of private teams are refused. Picking a
  template applies its properties and sub-issues, and its text when no description was written.
- **Tangent in Slackbot** (`mcp_url`): the address of Tangent's MCP server to add to Slack's own
  assistant; people sign in with OAuth and get answers from what they can see.

## Issue previews and views

- An issue's preview carries **Assignee** (the team's people), **Comment**, **Subscribe /
  Unsubscribe** and **Sync thread** (the conversation the preview is in becomes a synced thread).
  They act as the Tangent person linked to the Slack account; others are asked to link first.
- A saved issue view's menu has **Slack notifications**: a channel hears when issues are added
  to the view and/or completed or canceled in it (`target_kind: "view"` routes, events
  `view_entered` and `view_closed`).
- A shared project view has **Slack notifications** on its tab and in the saved view menu.
  Pick a channel and choose **Projects added**, **Projects changed** or both. Its
  `target_kind` is also `view`, with `project_view_entered` and `project_view_changed` events.
- `attachmentLinkSlack(…, syncToCommentThread: true)` (GraphQL) links a thread already in
  progress and turns on comment sync when the channel is connected to the issue's team; with
  several Slack workspaces the channel's own workspace is used.
