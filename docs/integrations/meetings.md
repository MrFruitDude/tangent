# Meetings, calls, research and retros

Meeting note-takers, call and research tools, and retro or standup tools turn what was said
into issues. Most connect as an OAuth app a member authorizes
(or with a personal API key), then file issues through the GraphQL API.
Fireflies, Read AI and Circleback can also post their own webhooks to an inbound address, and
Gong has a built-in connector ([gong.md](gong.md)).

## Action items to issues

The path every tool here shares:

1. Pick the team (`teams { id key name }`).
2. For each action item, find the owner (`users(filter: { email: { eq } })`) and file the issue
   with `issueCreate` (title, description with the meeting's context and quote, assignee, and
   anything the tool sets: priority, cycle, project, labels, due date).
3. Attach the evidence: `attachmentCreate` with the transcript, recording or report link (at the
   moment, when the tool has one). Attachments are idempotent per URL, so a tool finds an item it
   filed before with `attachmentsForURL` and files nothing twice.
4. To show live status next to the item, read the issue back through the same attachment URL.

Issues filed by an app installed for the workspace (`actor=app`) show the app as their creator;
issues filed through a member's grant show that member.

## Meeting webhooks

Create an inbound address in Settings › Integrations › Inbound (with a signing secret), then
point the tool's webhook at `https://<your Tangent>/api/inbound/<token>/<adapter>`. Each open
action item becomes an issue in the address's team, created by Inbound, with the owner assigned
when they are a member, the meeting linked, and the summary and attendees in the description.
Redeliveries never file twice.

| Tool | Adapter | Signature | Notes |
|---|---|---|---|
| Circleback | `circleback` | `X-Signature`, hex HMAC-SHA256 of the body | Items marked done are skipped |
| Read AI | `readai` | `X-Read-Signature`, HMAC-SHA256 of the body | `meeting_start` deliveries are skipped |
| Fireflies | `fireflies` | `X-Hub-Signature: sha256=<hex>` | Needs the workspace's Fireflies API key, see below |

Fireflies' webhook names only the meeting, so Tangent reads the action items from Fireflies' API
with the workspace's key. Because of that, a Fireflies address **must** have a signing secret
(the same one you enter in Fireflies' webhook settings): an unsigned delivery is refused with 401,
so nobody holding the address alone can make Tangent read a transcript. Fireflies items are
remembered by their owner and text, so a reprocessed meeting files only items that are new.
Save the key once as a workspace connection:

```sh
curl -X POST https://<your Tangent>/api/integrations/connections \
  -H "Authorization: Bearer <admin token>" -H "Content-Type: application/json" \
  -d '{"provider": "fireflies", "account": "Fireflies", "credentials": {"api_key": "<Fireflies API key>"}}'
```

## Meeting notes to the agent

`POST /api/agent/notes` with `{title?, notes, link?}` hands meeting notes to the built-in
agent. The caller is an app the person authorized with the `write` scope (or their personal API
key). The agent starts a chat for that person, files the follow-up work as them, and lists what
it filed; the person sees the chat in their agent panel. It works within the credential that sent
the notes, not the person's full access: a grant or key limited to some teams reads and files
only in those teams, and one without `write` can't change anything, as on the MCP endpoint. The
agent's switch, the guest rule and AI spend limits apply.

## Otter.ai

Otter hands a meeting's notes to the built-in agent (`POST /api/agent/notes`), which files the
follow-up issues as the person who connected Otter.

## Spellar AI

Pushes the action items captured in a meeting as issues, assigning owners by email.

## Fellow

Lists the attendees' open issues on the meeting agenda, files a note's action items as issues
linked to the note, and shows their status on the note.

## Kraftful

Turns calls, surveys, reviews and tickets into issues labelled Feedback; feedback about the same
theme joins one issue as more evidence.

## Reforge Insights

Files feedback themes as issues and keeps their volume current on the theme's evidence link.

## NEXT

Files issues with customer-interview highlights attached as evidence: each clip at its moment,
with the quote.

## Supernormal

Turns a meeting's action items into issues in the team the person picks, linked to the note.

## Tactiq

Creates detailed issues from transcripts: the context, the speaker's words with the timestamp
and the transcript linked at that moment.

## Align

Files standup blockers as urgent issues for their owners and puts work agreed in planning calls
into the team's active cycle.

## Circleback

Meeting action items become issues automatically, through its app or its webhook (see above).

## Granola

Turns a note's action items into issues linked back to the note.

## Tana

Turns the tasks in a meeting node into issues and checks them off as the issues complete.

## Read AI

Creates issues from meetings, through its app or its webhook (see above).

## Fireflies

Meeting action items become issues, through its app or its webhook (see above).

## Verdo

Files the decisions a team settled as issues labelled Decision.

## Spreo

A whiteboard over the team's cycles and issues: sticky notes become issues in a cycle, cards
dragged between cycles move their issues, and retro actions become issues.

## Cedric

Files decisions made in chat or on calls as issues; the same decision seen again joins the issue.

## himala

Lists the attendees' issues before a meeting, then posts what the notes say on each discussed
issue, moves the ones that started and files new work.

## Team O'clock

Planning poker over the backlog writes the agreed estimate back; retro actions become issues.

## Parabol

Retro discussions become issues in a project, sprint poker writes estimates back, and standup
responses that name an issue read it.

## TeamRetro

Publishes retro action items as issues with owner and due date, and ticks an action off when its
issue completes (Issue webhook).

## Reos

Files research findings as issues carrying their evidence: interview clips, survey results and
the strongest quote.

## Dovetail

Files a new issue from an insight, or attaches the insight to an existing issue, and shows the
issue's live status on the insight.
