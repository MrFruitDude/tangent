# Help desks and support platforms

Third-party help desks connect to Tangent directly: they call Tangent's
GraphQL API (`/graphql`) with their own token. Nothing runs inside Tangent for
them, and the hosted Zendesk, Intercom and Front sidebar (`/support/{provider}/app`, with its
signed ticket contexts) is not involved. Each listing below has a conformance scenario in
`server/tests/directory/support_desks.rs` that plays the desk's side.

## How a desk connects

1. **Install the desk.** A workspace admin installs it from the desk's settings. The desk
   registers an OAuth app and sends you through Tangent's consent page. Most desks install for
   the workspace as their own actor (`actor=app`), with a webhook URL, so what they write shows
   as written by the desk ("Pylon"), and they receive the workspace's signed webhooks
   (`Linear-Signature`, HMAC-SHA256 of the body; `webhookTimestamp` in the payload). A desk that
   acts as the agent (Chatwoot) asks each agent to authorize it instead.
2. **Scopes.** `read,write` to search, file and link issues. Add `customer:write` for desks that
   record customer requests.

## What a desk does

- **Search** issues by words or identifier: `searchIssues(term: "…")`. A pasted issue URL works
  too: its identifier is the last path segment (`/issue/TNG-15`).
- **File** an issue: `issueCreate` with team, title, description, and whatever the desk's form
  offers (priority, assignee, labels, project, due date). An installed desk can show the issue as
  created by the customer: `createAsUser` and `displayIconUrl`.
- **Link the ticket**: `attachmentCreate` (or `attachmentLinkURL`) with the ticket's URL, a
  title and subtitle, and `metadata` for the desk's own ids. Links are one per URL on an issue
  (a repeat updates the link), an issue holds many tickets, and one ticket may sit on many
  issues. The ticket's product is worked out from the URL's host (Dixa, HappyFox, Gleap, Pylon,
  Plain, Chatwoot, Help Scout, Deskpro, SupportBee, Unthread, Thena, ClearFeed, SparrowDesk,
  Hipporello, Startdeliver, Fernand, Atlas, and the earlier support and chat sources), so the
  issue's links read "Pylon · …" and views can filter by source.
- **Ticket links from desks** are answered too, and make the same external links Tangent's own
  connectors make (a source plus the record's id, one per ticket on an issue):
  - `attachmentLinkZendesk(issueId, ticketId, url)`: `url` is required, because Tangent cannot
    tell which Zendesk account the ticket is in. The same ticket under a new URL updates its link.
  - `attachmentLinkIntercom(issueId, conversationId, partId)` and
    `attachmentLinkFront(issueId, conversationId)`.
  - `attachmentLinkSlack(issueId, url, syncToCommentThread)`: `url` is a Slack message link.
    With `syncToCommentThread: true` and Slack connected in Settings › Integrations, the thread
    becomes a synced thread of Tangent's Slack connector: replies become comments, comments
    reach the thread, and the thread hears when the issue is done. It needs full `write`, and
    the channel must be connected to the issue's team (its updates post there, or it takes the
    team's Asks). A thread in any other channel is linked but not synced.
- **Customer requests**: `customerUpsert` (by the desk's id for the company, then its domain)
  and `customerNeedCreate` with the ticket's URL as `attachmentUrl`. See
  [feedback-crm.md](feedback-crm.md) for the customer API.
- **Follow the issue**: the signed webhook's `Issue` updates (with `updatedFrom.stateId`) tell
  the desk the new status, `Comment` creates carry tracker comments. The payload's `actor` is
  the desk itself for its own changes (`type: oauthClient`), so a desk never applies its own
  change twice, and can skip other apps' comments. Desks post the status as a note and reopen
  the ticket when the issue is completed or canceled.

## Listings

### Dixa
Conversations link to new or existing issues with the customer as a request. Status changes come
back as conversation notes, and the conversation reopens when the issue is done.

### Thena
Slack support requests link to issues with `attachmentLinkSlack`. Thena posts each status change
into every request thread linked to the issue.

### Hipporello
A service desk on top of Tangent: portal requests become issues shown as the customer, agents'
comments are emailed to the customer, and customer replies come back as comments under their name.

### Git-Zen
Files issues from Zendesk tickets or links existing ones with `attachmentLinkZendesk`. Status
comes back as internal notes, and done reopens the tickets.

### ClearFeed
Tracks Slack requests as issues: Slack replies become comments, tracker comments go to the
thread, and the close-out is posted there.

### HappyFox
Files issues from tickets or attaches existing ones, with customer requests and status back.

### Fernand
Creates issues from conversations and keeps comments and status in sync both ways.

### SupportBee
Tickets become issues with their labels; duplicates are attached; done reopens the tickets.

### Gleap
Bug reports become issues with browser, console and replay context; tracker comments and status
changes flow back to the Gleap ticket.

### Pylon
From the issue sidebar's details, create an issue in a team or link one by keyword,
identifier or pasted URL. Issue comments become internal notes (optionally without comments
from apps), Pylon's internal thread posts back as comments, and a completed or canceled issue
moves the Pylon issue to Waiting On You. Linking can create customer requests.

### Aide
Files support conversations, and errors from Aide's own AI agent, as issues. A recurring error
is found again by its link and counted on the same issue.

### Harmony
Escalates service desk tickets to the right team with labels and priority picked by Harmony's AI
from your teams and labels, and replies to the tickets when the issue is fixed.

### Holly
Files support cases with the investigation in the description and `related` relations to issues
it found.

### Startdeliver
Syncs customer tasks and their comments with issues, with the customer (by Startdeliver's id) as
a request.

### Deskwoot
Files or attaches issues from tickets and shows their status and assignee.

### Unthread
Links its Slack tickets with `attachmentLinkSlack(syncToCommentThread: true)`, so Tangent's Slack
connector keeps the thread in sync. Connect Slack in Settings › Integrations first, and connect
the support channel to the team (team notifications or Asks), or its threads are linked unsynced.

### Atlas
Links customer conversations to issues as customer requests.

### initdesk
Files issues from tickets or attaches existing ones.

### Help Scout
In the conversation sidebar, Link an issue searches or creates one (team, title, description,
project, assignee, labels). With "Link issues as Customer Requests" on, each link adds a
customer request. The sidebar shows each linked issue's current status.

### Plain
Threads create or attach issues (also through Plain's `createThreadLink` API). Linking creates a
customer and a customer request. When the issue is completed or canceled, the thread moves to
Close the Loop. Plain's issue-template picker is not supported: Tangent's API does not serve
templates yet.

### Chatwoot
Each agent authorizes Chatwoot. The conversation's button creates an issue (title, description,
team) linked to the conversation; the link tab searches and links; links can be removed.

### Deskpro
Create, edit (status, assignee, labels, project) and link issues, and read projects and their
issues, from a ticket.

### SparrowDesk
Files issues from tickets, with the ticket's priority, or attaches existing ones.
