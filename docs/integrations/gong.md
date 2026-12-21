# Gong

Tangent reviews customer calls recorded in Gong and files what customers asked for as issues in
a team's Triage. Recordings and transcripts stay in Gong; Tangent keeps the issues and a link to
the moment in each recording.

## How it works

- Tangent polls Gong every 15 minutes for new calls.
- It reviews only customer calls (Gong scope `External`) that are not private and last at
  least ten minutes. Internal, private and shorter calls are recorded as skipped, with the reason.
- For each reviewed call it reads the participants and the transcript and asks the workspace's
  model (Settings › AI) for the findings a product team can act on: bugs, feature requests and
  friction. Sales questions, beta-access requests, general questions and internal remarks are left
  out. One call can produce several issues.
- Each finding becomes an issue created by **Gong** in the receiving team's Triage, with:
  - a short summary;
  - why the customer asked;
  - the customer's words, each with the speaker and a link that opens the recording at that moment;
  - a link to the call (the same finding is never filed twice).
- With customer requests on (Settings › Customers), each quoted customer becomes a request on
  the issue: the customer whose domain matches the speaker's email, or a new customer for that domain.
- Issues are made only while the workspace agent is on (Settings › Agent). While it is off, calls
  wait unreviewed and are reviewed once it is back on.
- Model calls count toward the workspace's AI usage and spend limits under the feature "gong".

## Configure

1. In Gong, an admin creates an API access key and secret (Company settings › Ecosystem › API).
2. In Tangent, open Settings › Integrations › Gong and paste the access key and secret. Tangent
   checks them against Gong before saving. Customer-specific API hosts (`https://us-12345.api.gong.io`)
   can be given as the base URL through the API.
3. Pick the team that receives issues and turn on **Recording intake**. Only calls that start
   after intake is turned on are reviewed.
4. Optional: write **routing guidance** for the review, such as "Anything about invoices goes to
   OPS with the Billing bug template". The model gets it with the list of teams and templates; a
   finding it routes elsewhere lands in that team's Triage with the template's properties. An
   unknown team falls back to the receiving team.
5. Optional: turn on **Mention call participants**. The call's internal participants who have a
   Tangent account are mentioned on each issue, so they follow it and get a notification.

## API

```text
GET    /api/integrations/gong            connection (no secret), settings, counts and recent calls
POST   /api/integrations/gong            {accessKey, accessKeySecret, baseUrl?}
PUT    /api/integrations/gong/settings   {intake?, teamId?, guidance?, mentionParticipants?}
POST   /api/integrations/gong/sync       poll now
DELETE /api/integrations/gong            disconnect (filed issues stay)
```

All of these need the `manage_integrations` permission. Connecting, changing settings and
disconnecting are recorded in the audit log (`integration.gong_connected`,
`integration.gong_settings_changed`, `integration.gong_disconnected`).

Gong endpoints Tangent calls, with HTTP Basic auth: `GET /v2/workspaces`, `GET /v2/calls`,
`POST /v2/calls/extensive` (participants) and `POST /v2/calls/transcript`. A failure is shown by
its HTTP status only, never with what Gong answered.

One call failing (the model, its answer, or filing) doesn't stop a poll: the call is shown as
"Failed, will retry" with the reason, the other calls go on, and each later poll tries it again,
up to five times. The model's findings are kept once they come, so a retry files only the
findings still missing, without asking the model again.

## Not verified against a live Gong account

Every behaviour above is tested against a local mock of Gong's API with a stub model
(`server/tests/directory/gong.rs`). Connecting a real Gong account needs a Gong API key.
