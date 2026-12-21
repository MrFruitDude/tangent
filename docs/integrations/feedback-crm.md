# Feedback boards, roadmaps and CRMs

Feedback boards, customer portals, insight tools and CRMs connect to Tangent in one of
three ways: an app installed for the workspace (`actor=app`, with a webhook URL), a
member's OAuth grant, or a personal API key; the GraphQL API for issues,
projects and attachments (`linear-compat.md`); the customer API below for accounts and their
requests; and the app's signed webhook (or polling) to hear when an issue changes. Every product
listed here has a scenario test in `server/tests/directory/feedback.rs` that plays its side over
HTTP. Customer tracking must be on (Settings › Customers) for anything that writes customers or
requests.

## Customer API

The `Customer`, `CustomerNeed`, `CustomerTier` and `CustomerStatus` types read and write
Tangent's customers and customer requests (`server/src/compat/customers.rs`), so the same rows
show on customer pages, in an issue's Customer requests section and in views.

| Call | What it does |
|---|---|
| `customers(filter:)`, `customer(id:)` | Customers you can see. `id` takes the UUID or the `slugId`. Filters: `name`, `revenue`, `size`, `tier`, `status`, `owner`, `needs`, `createdAt`, `updatedAt`, and `domains` / `externalIds` with `some`, `every` or `length`. |
| `customerCreate`, `customerUpdate`, `customerDelete` | Name, `domains` (normalized, unique across customers, never an excluded domain), `externalIds` (unique), `logoUrl`, `revenue`, `size`, `tierId`, `statusId` (first status by default), `ownerId` (a person; `null` clears). |
| `customerUpsert` | Finds the customer by `id`, then `externalId`, then any of `domains`; updates it, or creates it (then `name` is required and `externalId` becomes its first external ID). `tierName` reuses a tier of that name (any case) or creates one (admins only). |
| `customerNeeds(filter:)`, `customerNeed(id:)` | Requests. Filters: `customer`, `issue`, `project`, `priority`, `createdAt`, `updatedAt`. |
| `customerNeedCreate` | A request on an issue (`issueId`: UUID or identifier): `customerId` or `customerExternalId`, `body` (the quote), `attachmentUrl` (the source link), `priority` (1 marks it important). An app installed with `actor=app` may name the person with `createAsUser`; it is kept as the requester's name. |
| `customerNeedUpdate`, `customerNeedDelete` | Change or remove a request; `applyPriorityToRelatedNeeds` sets the same priority on that customer's other requests on the same issue or project. |
| `Issue.needs`, `Project.needs` | An issue's requests; a project's requests and those of its issues. |

People need `read` to view customers and `write` to change them. An app acting as itself
needs `customer:read` for read-only access or `customer:write` for both operations, even
when it already has `write`. Guests cannot view or change customers.

Not supported yet: `mainSourceId` (no synced attribute source, CUST-14), `slackChannelId`
(CUST-16), `commentId` and back-dated `createdAt` on requests, requests without an issue, and
`customerMerge` (merge customers in the app).

## Canny

Two parts, used together or alone.

- **The tracker integration.** Install Canny's app for the workspace. It links a post (an idea)
  to an issue or project with an attachment, records the post's votes as customer requests, and
  keeps statuses in step both ways: a status changed in Canny moves the issue; an issue moved in
  Tangent reaches Canny through the app's webhook, and Canny emails the voters.
- **Canny's webhooks into an inbound address.** Create an inbound address for the team (Settings
  › Integrations › Inbound), paste Canny's signing secret (`whsec_…`) as the address's signing
  secret, and point a Canny webhook at `https://<server>/api/inbound/<token>/canny`. Tangent
  checks the Standard Webhooks signature (`webhook-id`, `webhook-timestamp`, `webhook-signature`,
  five minutes of tolerance) and then:
  - `post.created` files the post as an issue linked to its page, with the board, author and
    vote count; the author's company (matched by email domain) becomes the first request.
  - `vote.created` adds a request for the voter's company; a voter with a free-mail address or no
    matching customer is noted as a comment. Each vote counts once.
  - `post.status_changed` and `comment.created` become comments on the issue.
  - Other events are acknowledged and skipped.

## Featurebase

The same two parts. Featurebase's app files a post as an issue (shown as the post's author with
`createAsUser`), syncs status both ways and tells voters. Its webhooks go to
`https://<server>/api/inbound/<token>/featurebase` with the webhook's secret as the address's
signing secret: Tangent checks `X-Webhook-Signature` (hex HMAC-SHA256 of
`<X-Webhook-Timestamp>.<body>`), then files `post.created`, turns `post.voted` into requests,
and notes `post.updated` status changes and `comment.created` on the issue. The post is read from
`data.item`, `data` or `item`, with `title`, `content`, `upvotes`, `postUrl`, `postStatus.name`,
`postCategory.category` and `user` (or `author`); these field names come from Featurebase's API
reference and need a live delivery to confirm.

## Boards

Sleekplan, Ducalis, ProdPad, Leanbe and feedback.tools install their app or connect with OAuth,
then:

- **Sleekplan** files a post as an issue (as the post's author) linked to the post, and maps the
  issue's state type back to the post's status from the app's webhook.
- **Ducalis** imports the open backlog page by page, writes its prioritization score back as
  priority with a comment, captures voting-board requests as customer requests, and builds its
  changelog from issues completed in the last week.
- **ProdPad** pushes an initiative as a project, its ideas as issues and user stories as
  sub-issues; an idea's workflow stage follows its issue, and project changes do not sync back.
- **Leanbe** files accepted ideas into a delivery project, records votes as requests, and moves
  the idea as the issue is started and completed.
- **feedback.tools** files widget feedback with a link back, and its sync job polls for issues
  completed since the last run to close the feedback.

## Portals

- **Productlane** reads the roadmap from projects (status, target date, progress, their issues
  and requests), release notes with the issues each release shipped, links portal requests to
  issues, and tells the requesters' companies when an issue is completed.
- **Feedvote** builds its public roadmap from issues with a roadmap label, grouped by state, and
  a client portal from each client's requests and their issues' states.

## CRMs

- **Attio** syncs company records as customers (record id as external ID, domains, revenue, size)
  with `customerUpsert`, files issues and requests from a record, and shows each record's issues
  and their state.
- **Lightfield** upserts the account (owner found by email), files an issue from a conversation
  or adds the excerpt to an existing issue on the same topic.
- **HubSpot Sync by IssueLinker** links a ticket to an issue, adds the ticket's company as
  customer and the ticket as its request, copies comments both ways (skipping its own, by the
  delivery's `actor`), and syncs status both ways, keeping the ticket attachment's subtitle
  current.

## Insights

Olvy, Cycle, Lane, Feedovate, Alta, Warpix, Harvestr, BuildBetter and Modem turn feedback into
issues and customer requests:

- **Olvy**: the quote, author, account, source and sentiment in the description, a link back,
  and the request; a retry finds the issue by its link (`attachmentsForURL`).
- **Cycle**: finds the matching issue with `searchIssues`, adds requests, and on completion reads
  `Issue.needs` to tell each customer.
- **Lane**: issues ranked by signal score as priority; a repeated signal adds a request and can
  raise the priority.
- **Feedovate** (personal API key): one issue per piece of feedback, found again by its link.
- **Alta**: integration requests get their own label and are grouped per integration.
- **Warpix** (`customer:write` and `issues:create`, no `write`): demand per issue from its
  requests and per customer from `approximateNeedCount`.
- **Harvestr**: discovery score as priority, the feedback behind it as requests (important for
  key accounts), status back from the webhook.
- **BuildBetter**: insights from calls as requests named for the contact; contacts are told when
  the issue is completed.
- **Modem**: searches first and adds the feedback to a matching issue, else files one as the
  customer.
