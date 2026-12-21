# Inbound endpoint

Any tool that can send an HTTP request can file an issue in Tangent: alerting tools such as
Sentry, web forms, Zapier, Make, n8n, or a shell script. Each team gets its own secret
address. There is no API client and no Tangent sign-in on the sending side.

## Make an address

Inbound tokens belong to one team. Any workspace member can create, list and revoke them
(Tangent has no admin role yet), signed in with their own token:

```sh
curl -X POST https://HOST/api/inbound-tokens \
  -H "Authorization: Bearer $TANGENT_TOKEN" \
  -d '{"team": "TNG", "label": "Sentry production"}'
```

```json
{
  "id": "4b0e…",
  "token": "tangent_in_9f2c…",
  "team_id": "…",
  "team_key": "TNG",
  "label": "Sentry production",
  "url": "https://HOST/api/inbound/tangent_in_9f2c…"
}
```

`team` is a team key (current or former), team name or id. The token is shown only once. The
server stores only its hash.

| Method | Path | What it does |
|---|---|---|
| POST | `/api/inbound-tokens` | Create a token: `{"team", "label"?, "template"?, "email_alias"?, "signing_secret"?, "alert_lifecycle"?}` → 201 with the token, its `url` and `email_address` |
| GET | `/api/inbound-tokens` | List tokens: id, team, label, creator, `created_at`, `last_used_at`. Never the token itself. |
| PUT | `/api/inbound-tokens/<id>/signing-secret` | Replace the address's signing secret in place: `{"signing_secret": "…"}` (8-200 characters), or `{}` for one the server makes → 200 `{"id", "signed": true, "signing_secret"}`. The token and URL stay the same, so the vendor keeps its webhook URL and only takes the new secret. The old secret stops verifying at once. The secret is shown only in this answer. Audited as `integration.inbound_secret_rotated`, without the secret. An address of a team you can't see answers 404, like one that doesn't exist. |
| DELETE | `/api/inbound-tokens/<id>` | Revoke a token → 204. Its address stops working at once. |

All four need `Authorization: Bearer <token>` (a native token or a personal API key).

## Send an issue

```sh
curl -X POST https://HOST/api/inbound/tangent_in_9f2c… \
  -d '{
    "title": "Checkout fails with 500",
    "description": "Sentry alert: TypeError in cart.ts line 88",
    "priority": "urgent",
    "labels": ["Bug"],
    "assignee": "sam@example.com"
  }'
```

| Field | Required | Meaning |
|---|---|---|
| `title` | yes | Non-empty text. Spaces at the ends are trimmed; at most 500 characters are kept. |
| `description` | no | Markdown text |
| `team` | no | A team key. It must be the token's own team; a token never files into another team. |
| `priority` | no | `0`-`4`, or `none`, `urgent`, `high`, `medium`, `low` |
| `labels` | no | Label names (the team's labels or workspace labels, any case) |
| `assignee` | no | A member's email address |
| `project` | no | A project name or id (unknown ones are `ignored`) |
| `due_date` | no | A date like `2027-01-31` |
| `external_id` | no | The sender's own id. A second delivery with the same id returns the first issue (200, `duplicate: true`) instead of filing again |
| `links` | no | URLs, or `{"title", "url"}` objects, attached to the issue |

Content-Type is not checked: the body just has to be a JSON object.

**Answers**

- **201** with `{"id", "identifier", "url", "ignored"}` when the issue is created, for example
  `{"identifier": "TNG-42", "url": "https://HOST/issue/TNG-42", "ignored": {}}`.
- **400** with `{"error": {"message"}}` when the body is not a JSON object, `title` is missing or
  empty, a field has the wrong type, `priority` is out of range, or `team` is another team.
- **404** when the token is unknown or revoked. The body is not looked at.

Unknown labels and an unknown assignee do not fail the request, because an alert should still
become an issue. They are left off the issue and listed in `ignored`, for example
`{"labels": ["Nope"], "assignee": "who@nowhere.test"}`.

The issue lands in the team's default state (Todo, or Backlog if the team has no Todo state).
It is created by a system user called "Inbound" (id `system-inbound`), so it syncs, notifies
the assignee and fires webhooks like any other new issue. That user cannot sign in and is not
a member.

## Examples

- **Sentry:** add a webhook integration (or an alert rule action that calls a webhook) with
  the address. If the tool cannot shape the body, put a small step in front of it, such as
  an n8n or Zapier step, that maps its fields to `title` and `description`.
- **Zapier / Make / n8n:** use the generic "HTTP request" or "Webhook" action: POST, the
  address, a JSON body with the fields above.
- **A form:** post JSON from your form handler.

Treat the address like a password: anyone who has it can create issues in that team. Revoke
it and make a new one if it leaks.

## Presets: one address per template

An address can carry presets that every issue through it gets: `title_prefix`, `description`
(added after the delivery's own text), `labels` (combined with the delivery's), `priority`,
`assignee` and `project`. The delivery's own values win. So one team can have a plain address
and, say, a "bug report" address that files as Bug, High:

```sh
curl -X POST https://HOST/api/inbound-tokens -H "Authorization: Bearer $TANGENT_TOKEN" \
  -d '{"team": "TNG", "label": "Bug email", "email_alias": "tng-bugs",
       "template": {"title_prefix": "[Email] ", "labels": ["Bug"], "priority": "high"}}'
```

Settings › Integrations › Inbound lists each address with its email address and presets, and
makes new ones with a team, a label and presets.

## Vendor adapters

Form and survey tools send their own webhook shapes. Point them at
`https://HOST/api/inbound/<token>/<adapter>` and Tangent maps the shape to an issue: a
title-like answer (Title, Subject, Summary, Request…) or "<form>: response from <name or email>"
becomes the title, every answer is listed in the description, file uploads and signatures are
attached as links, and the vendor's response id de-duplicates retries.

| Adapter | Sender | What it reads | Signature (when the address has `signing_secret`) |
|---|---|---|---|
| `tally` | Tally webhooks | `eventType: FORM_RESPONSE`, `data.responseId`, `data.fields[]` with choice options, files, matrix | `Tally-Signature`: base64 HMAC-SHA256 of the body |
| `jotform` | Jotform webhooks (multipart), and the Webhook element of Jotform Workflows (JSON or form fields, see below) | `submissionID`, `formTitle`, `rawRequest` (`q<n>_<name>` answers), or `pretty`. Signature and upload URLs become links. A second delivery for the same submission (an edit) is added as a comment. A workflow or approval event comments on the submission's issue, or files one when the submission was never filed | none (Jotform cannot sign) |
| `fillout` | Fillout webhooks | `submissionId`, `questions[]`, `calculations`, `urlParameters`, bare or inside `{formName, submission}` | none |
| `formspree` | Formspree webhooks | `{form, keys, submission}`; no id is sent, so a hash of the submission de-duplicates retries | none |
| `formcrafts` | Formcrafts workflows (Form or JSON) | `response_id`, `page_url`, flat fields or `fields[]` | `X-Formcrafts-Signature`: HMAC-SHA256 of the body (hex or base64) |
| `survicate` | Survicate webhooks | `event.questionAnswered` / `event.surveyCompleted`; later answers of the same response become comments; `messageId` stops a retry applying twice | `Hmac`: hex HMAC-SHA256 of the body |
| `form` | Any HTML form (`<form method="post" action=".../form">`) | urlencoded or multipart fields; `subject`/`title` names the issue, `_next` redirects the browser (303), a filled `_gotcha` honeypot is dropped as spam, uploaded files are stored and attached | none |

### Jotform workflow and approval events

Jotform's form webhook fires only when a form is submitted. What happens next in a Jotform
workflow (an approval approved or denied, a task done) reaches Tangent through the workflow's
own **Webhook** element: in the Workflow Builder, drag a Webhook element after the step (for an
approval, connect its Approve or Deny outcome to it), choose POST, enter the address
`…/api/inbound/<token>/jotform`, switch on **Body** and add these keys:

| Key | Value |
|---|---|
| `event` | `workflow` |
| `step` | the step's name, typed in (`Manager approval`) |
| `outcome` | typed in per branch: `approved`, `denied`, `completed`, … |
| `submissionID` | the form's **Submission ID** field (the link icon beside the value box) |
| `formTitle` | the form's name, typed in |
| `actor` (optional) | who acted, typed in or from a field |
| `note` (optional) | the approver's comment field |

Any other key is read as a form answer (`Item`, `Quantity`). Jotform sends the pairs as JSON or
as form fields; both are read. When the submission was filed before (the form's own webhook
posts to the same address), the event becomes a comment on that issue, such as
"Jotform workflow: **Manager approval: Approved by Dana Lee**" with the note quoted. When it was
not, the event files an issue titled `<formTitle>: <step> <outcome>` with the answers, and later
events on that submission comment on it. A retried event (same submission, step and outcome)
lands once. Jotform documents the element's key/value body but not its wire encoding or any
default fields, so this template is Tangent's own; the fixtures are
`server/tests/fixtures/directory/jotform-workflow-approved.json` and the test
`intake::dir_137_jotform_workflow_and_approval_events`.

### Preview-deployment comments (Vercel, Netlify)

On the Mac: Settings › Integrations, find Vercel or Netlify in the directory and click Set up.
The panel makes an address for a team with the signing secret and shows the adapter URL once.
Canny, Featurebase and the form tools have the same panel. Rotate secret changes the address's
secret in place (`PUT /api/inbound-tokens/<id>/signing-secret`): the URL stays, the new secret
is shown once, and the old secret stops working.

`vercel` and `netlify` take comment threads left on preview deployments
(`server/src/preview_feedback.rs`). A new thread files an issue: the first line of the comment
is the title; the description has the comment, who left it and on which page, the screenshot
and the reviewer's browser details; links to the thread and the preview page are attached. The
issue is linked (`related`) to the issue of the pull request the preview belongs to: Tangent
looks for that preview's host among the previews the GitHub integration recorded on pull
requests (GIT-23), and otherwise for a pull request on the deployment's branch in the same
repository (no repository in the payload, no branch match). Only pull requests on issues in the
address's own team or a public team count, and the answer to the vendor names only the address's
own team's issues (`linked`; the others are counted in `linked_elsewhere`). A reply on the
thread becomes a comment; resolving the thread adds a note and leaves the issue's state alone.
Each delivery is applied once: a retried thread files nothing new, and a retried reply or
resolve (same event id, comment id, or body) adds no second comment. Replies to threads never
filed here are skipped.

| Adapter | Events | Fields read | Signature |
|---|---|---|---|
| `vercel` | `comment.created`, `comment.replied`, `comment.resolved` (others are skipped) | `payload.thread.{id,url,page.url}`, `payload.comment.{text,author,screenshotUrl,browser}`, `id` (the event), `payload.deployment.{url,meta.githubCommitRef,meta.githubCommitOrg,meta.githubCommitRepo}`, `payload.resolvedBy` | `x-vercel-signature`: hex HMAC-SHA1 of the body |
| `netlify` | `annotation.created`, `comment.created` (a reply), `annotation.resolved` | `annotation.{id,url,page_url,body,author,screenshot_url,browser}`, `comment.{id,body,author}`, `annotation.resolved_at`, `deploy_ssl_url`, `branch`, `repo_url` | `X-Webhook-Signature`: a JWS (HS256) whose claims carry `iss: "netlify"` and the body's `sha256` |

Neither platform documents a public webhook for its comment threads (both convert a thread to
an issue from their own UI, which is the client half: an OAuth app that uploads the screenshot
with `fileUpload` and files the issue with `attachmentCreate`). The field names above follow
their comment and deploy-notification payloads and need a live delivery to confirm.

An unknown adapter is 404. A delivery that is not a response (a Tally ping, a Survicate event
of another kind, spam) answers 200 with `{"skipped": "<why>"}` and files nothing. Payload shapes
come from each vendor's public docs (tally.so/help/webhooks, Formspree's webhook article,
Fillout's submissions API, Formcrafts' webhook page) and, where those are thin, from captured
examples; the fixtures are in `server/tests/fixtures/directory/`. Fillout's, Jotform's and
Formcrafts' JSON field layouts are not fully documented publicly, so their adapters read the
documented fields and fall back to generic answer lists.

### Feedback boards

`canny` and `featurebase` (`server/src/feedback_hooks.rs`) take a board's own webhooks: a new
post becomes an issue linked to the post (the author's company, matched by email domain, is its
first customer request), each vote becomes a customer request for the voter's company (or a
comment when no customer matches), and status changes and portal comments become comments, each
once. Canny is checked as Standard Webhooks (`webhook-id`, `webhook-timestamp`,
`webhook-signature: v1,<base64>` over `id.timestamp.body`, key = the `whsec_` secret
base64-decoded); Featurebase by `X-Webhook-Signature` (hex HMAC-SHA256 of `timestamp.body`) and
`X-Webhook-Timestamp`. Both refuse timestamps more than five minutes off. See
`feedback-crm.md` for the events each reads.

## Alerts, incidents and security findings

Alerting, incident and security tools report the same thing more than once: an alert fires,
fires again, resolves; a finding is opened, fixed, ignored. Tangent files **one issue per
alert** (per external id, per team) and later deliveries bring that issue up to date:

| The sender says | The issue |
|---|---|
| firing / open (first time) | is filed (201) |
| firing again while the issue is open | nothing changes (200, `transition: null`), so renotifications are harmless |
| firing again after the issue was closed | is **reopened** to the team's default state (`transition: "reopened"`) |
| resolved / fixed / done | moves to the team's first **completed** state, with a note as a comment (`"resolved"`) |
| dismissed / ignored / not doing | moves to **canceled** (`"canceled"`) |
| resolved, but Tangent never filed it | nothing is filed (200, `skipped`) |

A later delivery also updates the title, priority, assignee and due date when the sender
changed them (`updated: ["priority"]`). Changes are made by the **Inbound** system user through
the normal write path, so they show in history, sync to the apps and fire webhooks. An assignee
who cannot be assigned in the team (not a member of a private team, or unknown) is ignored.

**The generic body** takes the same lifecycle, for any tool with a templated webhook, on an
address made with `"alert_lifecycle": true`. On other addresses these keys mean nothing, as
before: a body that happens to carry `"status": "new"` or a `comment` files exactly as it
always did.

| Field | Meaning |
|---|---|
| `status` | `firing` (also `open`, `alerting`, `triggered`), `resolved` (also `closed`, `fixed`, `ok`) or `canceled` (also `dismissed`, `ignored`, `not_doing`). Anything else is 400. Without `status` the body files once as before, and counts as an open alert |
| `comment` | The note posted when the state changes |
| `attach_to` | An existing issue (`TNG-12` or its id) **in the address's team**: the links are added (each URL once), the title and description become one comment, and the `external_id` is remembered so later deliveries (`status: resolved`) act on that issue. Another team's issue is a 404, like a missing one |

**One issue, several alerts.** An issue stands for every alert that filed it or was attached
to it. A resolved or dismissed alert closes the issue only when none of the others is still
open: until then the answer is `transition: null` with `still_open: <how many>`. When the
last one resolves, the issue closes; any of them firing again reopens it.

**Archived issues are left alone.** A later delivery never reopens, updates or comments on an
archived issue: a resolve is `skipped`, a redelivery is a `duplicate` with `archived: true`,
`attach_to` an archived issue is 409, and an alert that fires again after its issue was
archived files a new issue (201), which its later deliveries then follow.

**No canceled state.** A dismissed alert in a team without a canceled state completes the
issue instead; the answer says so (`transition: "resolved"` and a `note`).

```sh
curl -X POST https://HOST/api/inbound-tokens -H "Authorization: Bearer $TANGENT_TOKEN" -d '{"team": "TNG", "label": "Alerts", "alert_lifecycle": true}'
curl -X POST https://HOST/api/inbound/tangent_in_… -d '{"external_id": "disk-db1", "status": "firing", "title": "Disk full on db-1", "priority": "high"}'
curl -X POST https://HOST/api/inbound/tangent_in_… -d '{"external_id": "disk-db1", "status": "resolved", "title": "Disk full on db-1", "comment": "Recovered at 14:02."}'
```

**Vendor adapters** (`/api/inbound/<token>/<adapter>`), in `server/src/alerts.rs`:

| Adapter | Sender | What it files and how later deliveries act | Signature (when the address has `signing_secret`) |
|---|---|---|---|
| `posthog` | PostHog webhook destination, default body `{"event": "{event}", "person": "{person}"}` (optionally `"project": "{project}"`) | `$exception` events: one bug per error tracking issue (`$exception_issue_id`), "<type>: <message>", page, browser, top frames; a new occurrence reopens a closed issue. Other events (actions, rage clicks, survey answers) file one issue each. Links: event, person, **session replay** (`<project>/replay/<$session_id>`), error tracking issue. `attach_to` at the top level or a `tangent_issue` event property attaches to an existing issue instead. The answer's `url` is the Tangent issue, for PostHog to link back. The event, person and replay links describe one occurrence, so an issue keeps at most 5 of each (an error seen thousands of times does not pile up thousands of links) | Standard Webhooks (`webhook-id`, `webhook-timestamp`, `webhook-signature`, secret `whsec_…`), `X-Hub-Signature-256: sha256=<hex>`, or a header `X-Tangent-Secret: <secret>` added in the destination's headers |
| `incidentio` | incident.io webhooks (`public_incident.follow_up_created_v1/v2`, `…follow_up_updated_v1/v2`) | One issue per follow-up: title, description, priority (by name), owner, labels. `completed` resolves, `not_doing`/`deleted` cancels, `outstanding` reopens; title, priority and owner follow. `schedule.shift_change_v1` hands the team's triage duty to the people now on call (below). Incident events and private follow-ups (id only) are skipped | Standard Webhooks (Svix), secret `whsec_…`, 5-minute window |
| `rootly` | Rootly webhooks (`incident.*`) | Every `action_items[]` entry of the incident becomes a follow-up issue (summary, description, priority, due date, assignee email, incident link). `done` resolves, `cancelled` cancels; Rootly resends the incident on each change, which is harmless | `X-Rootly-Signature: t=<unix>,v1=<hex HMAC of t + body>`, 5-minute window |
| `betterstack` | Better Stack Uptime outgoing webhook (incident changes), and Better Stack Errors error webhooks (`data.type: "error"`) | Incidents: one urgent issue per incident (`data.id`): monitor URL, cause, response, screenshot and response links. `resolved_at` set resolves, cleared again reopens. A comment event adds the comment to the issue once (`comment.id`); a comment on an unknown incident is skipped. Errors: one Bug per error, "<type>: <message>", application, environment, call site, error link; `new_error` files it at High, `spike` makes it Urgent, `resolved` completes, `ignored` cancels, `reoccurred`/`unresolved` reopen. Release webhooks are skipped | Not signed by Better Stack: add a header `X-Tangent-Secret: <secret>` in its webhook settings, or Basic auth with the secret as the password |
| `groundcover` | groundcover Generic Webhook (template below), or any Alertmanager/Grafana group (`{alerts: [...]}`) | One issue per alert (`fingerprint`, or alert name plus labels): summary or "<alert> (cluster=…, namespace=…, workload=…)", value, threshold, labels, priority from `severity`. `resolved` resolves, `alerting` reopens, `test` is skipped. A group answers `{"results": [...]}`, one entry per alert | `X-Tangent-Secret` header |
| `allquiet` | [All Quiet incident lookup](#all-quiet-incident-lookup) or the full webhook template below | One issue per incident `id`: title, incident details, priority from the `Severity` attribute (`Critical`, `Warning`, `Minor`). `Status` `Resolved` resolves, `Open` reopens; a severity change updates the priority | `X-Tangent-Secret` header |
| `aikido` | Aikido Security webhooks | `issue.open.created`: "<kind>: <package, rule or CVE>", priority from severity, CVE, package, repository, label Security. `issue.closed` resolves, `issue.snoozed`/`issue.ignored.manual` cancel, `issue.unignored` reopens, `issue.severity.changed.manual` updates the priority, `issue.sla.breached` makes it urgent. Other events are skipped | `X-Aikido-Webhook-Signature`: hex HMAC-SHA256 of the body; `dispatched_at` within 5 minutes |
| `orca` | Orca Security webhook integration (alert object) | "<alert type> on <asset>", risk, score, description, details, recommendation, labels, label Security. **Routed to the owner**: `owner`, `owner_email`, `state.owner`, an `owner` asset tag, or `owner|<email>` in `asset_tags_info_list`; an owner who cannot be assigned falls back to the address's preset `assignee`. `closed` resolves, `dismissed` cancels | `X-Tangent-Secret` header |

**Templates.** groundcover and All Quiet send whatever body their webhook template renders, so
the templates below are the contract. Both tools paste values into the template as they are,
and a value with a quote, a line break or a backslash would break JSON that is pasted together
by hand. So: the groundcover template escapes every value with Jinja2's `tojson`; All Quiet's
Handlebars escapes quotes as `&quot;` (Tangent decodes them); and the `groundcover`,
`allquiet` and `betterstack` adapters repair what is left (a raw line break, a stray backslash
or quote inside a value) before reading the body. `server/tests/directory/alert_templates.rs`
renders both templates below, from this file, with such values.

groundcover's Generic Webhook body (Jinja2, using its predefined variables):

```json
{"status": {{ status | tojson }}, "fingerprint": {{ fingerprint | tojson }}, "alertname": {{ alertname | tojson }},
 "severity": {{ severity | tojson }}, "value": {{ value | tojson }}, "threshold": {{ threshold | tojson }},
 "timestamp": {{ timestamp | tojson }}, "labels": {{ labels | tojson }},
 "annotations": {"summary": {{ summary | tojson }}, "description": {{ description | tojson }}},
 "urls": {"issue": {{ urls.issue | tojson }}, "monitor": {{ urls.monitor | tojson }}}}
```

If your groundcover account rejects `tojson`, write the scalar ones as `"{{ value }}"`: Tangent
repairs what they break. Keep `{{ labels | tojson }}`, which has no quoted form.

All Quiet's outbound webhook request (Settings › Outbound Integrations › Webhook › Template).
All Quiet's docs give the request shape (`method`, `url`, `headers`, `body.json`) and the
`title`, `attributes` and `attributesByName` fields; `Status` (`Open`, `Resolved`) and
`Severity` (`Critical`, `Warning`, `Minor`) are the attributes every All Quiet incident has, and
`id` is the incident id of All Quiet's public API (`IncidentResource.id`, a UUID):

```json
{
  "method": "POST",
  "url": "https://HOST/api/inbound/<token>/allquiet",
  "headers": {"Content-Type": "application/json; charset=utf-8", "X-Tangent-Secret": "<the address's signing secret>"},
  "body": {
    "json": {
      "id": "{{id}}",
      "title": "{{title}}",
      "status": "{{attributesByName.Status.value}}",
      "severity": "{{attributesByName.Severity.value}}",
      "attributes": [{{#each attributes}}{"name": "{{name}}", "value": "{{value}}"}{{#unless @last}}, {{/unless}}{{/each}}]
    }
  }
}
```

An incident whose `id` renders empty is refused (400) rather than filed under an empty key.

Where the shapes come from: PostHog's webhook template source
(`nodejs/src/cdp/templates/_destinations/webhook/webhook.template.ts`), incident.io's
`openapi/webhooks.json`, Rootly's `configuration/webhooks` and `configuration/event-payloads`
pages, Better Stack's "Create outgoing webhook" API page and its Errors "Outgoing webhooks"
page, groundcover's Generic Webhook and predefined-variables pages, All Quiet's outbound
webhook page and public API schema (`/api/swagger/public-v1/swagger.json`), Aikido's
`apidocs.aikido.dev/reference/webhooks`, and Port's Orca guide (Orca's own docs need a login).
Fixtures are in `server/tests/fixtures/alerts/`. **No live delivery from any of these vendors
has been received**: the groundcover and All Quiet templates above, Orca's owner tag and the
Better Stack comment shape in particular need a check against a real account.

### All Quiet incident lookup

1. In All Quiet, [create a team-scoped API key](https://docs.allquiet.app/advanced/api)
   with only `incidents:get`. Choose the team whose incidents should reach Tangent.
2. In Tangent on Mac, open Settings → Integrations → All Quiet. Select a destination team
   and the region that hosts your account (US for `allquiet.app`, EU for `allquiet.eu`).
   Paste the API key and choose **Create address**. Copy the webhook template before
   leaving this panel. It contains a private URL and a separate random secret.
3. In All Quiet, create an [outbound Webhook](https://docs.allquiet.app/integrations/outbound/webhook)
   and select **Always** to include updates. Load an open test incident, paste the
   template, save and trigger a dummy request. This creates a real issue in Tangent.
   Check the issue's incident link and priority. Treat the template as a credential
   and consider enabling **Anonymize Outbound Logs**.
4. To rotate the webhook secret, update the `X-Tangent-Secret` header in that template
   with the new value. To replace an API key, create a new address, switch the webhook
   template and revoke the old address. Revoke the old key in All Quiet too.

For API setup, include `"allquiet":{"region":"eu","api_key":"…"}` and a separate
`signing_secret` when creating an inbound address. Tangent encrypts the API key
with its connection key. Keep that key with your server backups. The generated
template sends only `{"id":"{{id}}"}` as JSON. The server validates the secret,
reads the current [incident](https://allquiet.app/api/swagger/public-v1/swagger.json)
from `GET /api/public/v1/incident/search/{incidentId}` and omits hidden attributes,
images and voicemail. It rejects a missing or invalid UUID (400), invalid secret (401),
revoked address (404) or unreadable incident (502). Check the region, key scope
and incident access on a 502. Addresses created without lookup keep accepting
the full template above.

### Monitoring tools with two-way sync

`honeybadger`, `spike`, `flare`, `rollbar`, `nightwatch`, `datadog` and `highlight` use the same
alert lifecycle, and each record they file is also kept as an external link on the issue
(`source` = the tool, `external_id` = its record id). A record already linked to an issue in the
address's team (a pasted URL) attaches to that issue instead of filing a new one. Once the tool
is connected in Settings › Integrations › Monitoring (an API key; see
`server/src/monitoring/vendors.rs` for the calls), the issue writes back: completed resolves the
record, canceled ignores, mutes, snoozes or archives it, reopening reopens it, starting
acknowledges a Spike incident or puts a Datadog case in progress, and new comments are copied
where the tool's API takes comments (Honeybadger, Spike when enabled, Flare, Datadog cases, Highlight). Comments the
tool sends back with the `From Tangent` heading are not imported again, and changes the tools
make are never sent back to them.

The write-back uses the workspace's credentials for the tool, so:
- Every tool that is written back to (all of them but `nightwatch`) takes deliveries only on an
  address with a signing secret; an unsigned address answers 401.
- Only records the adapters (or Sentry's own forms) linked are written back to. A link someone
  writes or edits by hand, even with the tool's `source` and an `external_id`, is never acted on.
- A record id must have the tool's own form (Honeybadger `project/fault` numbers, Flare and
  Rollbar numbers, a Spike counter id, a Datadog case id, a Highlight secure id), and each part is
  percent-encoded as one path segment. Anything else is not linked and never sent.

| Adapter | Auth on the delivery | Events |
|---|---|---|
| `honeybadger` | `Honeybadger-Token` header (the project's webhook token, as the address's signing secret) | occurred, unresolved, resolved, assigned, commented |
| `spike` | `X-Tangent-Secret` (custom relay) | triggered, acknowledged, resolved, note |
| `flare` | `Signature`: hex HMAC-SHA256 of the body | New/Reoccurred/ResolvedReoccurred/OccurredManyTimes, Resolved, Unresolved, Snoozed, Unsnoozed, NoteCreated |
| `rollbar` | `X-Tangent-Secret` (Rollbar signs nothing) | new_item, occurrence, reactivated_item, reopened_item, exp_repeat_item, item_velocity, resolved_item |
| `nightwatch` | `Nightwatch-Signature`: hex HMAC-SHA256 of the body | issue.opened, issue.reopened, issue.resolved, issue.ignored |
| `datadog` | `X-Tangent-Secret` (the Webhooks integration's custom headers) | monitor transitions and cases, from the template below |
| `highlight` | `X-Tangent-Secret` | ERRORS_ALERT |

Datadog's Webhooks integration sends whatever payload you write. For monitor alerts use:

```json
{"alert_id": "$ALERT_ID", "alert_transition": "$ALERT_TRANSITION", "title": "$EVENT_TITLE",
 "body": "$EVENT_MSG", "link": "$LINK", "priority": "$PRIORITY", "aggreg_key": "$AGGREG_KEY"}
```

Triggered, Re-Triggered, Warn and No Data fire the issue; Recovered resolves it. One issue per
monitor and group (`aggreg_key`). For cases (a case automation that notifies the webhook) send
`{"case": {"id", "key", "title", "description", "status", "priority", "url"}}`, with `comment`
added for a comment. OPEN and IN_PROGRESS keep the issue open, CLOSED completes it, ARCHIVED
cancels it.

Where the shapes come from: Honeybadger's webhook guide and v2 payload pages, Flare's OpenAPI
file (`flareapp.io/downloads/flare-api.yaml`, `webhooks`), Rollbar's webhooks page,
Nightwatch's webhooks page, Highlight's webhooks page, and Spike's REST incident object (Spike
publishes no webhook schema). Fixtures are in `server/tests/fixtures/monitoring/`. **No live
delivery from any of these tools has been received.**

### Spike

In Settings › Integrations, search for **Spike** and choose **Set up**.
An admin connects an organization API key. If the organization has
multiple teams, enter the team's `_id` from
[the teams API](https://docs.spike.sh/spike-api-docs/teams). The team
slug is the prefix in incident numbers such as `ops-116`.

Choose the destination Tangent team and enter an active incident number.
**Sync** creates one issue or refreshes its existing link. Tangent reads
[the incident](https://docs.spike.sh/spike-api-docs/incidents) and its
[notes](https://docs.spike.sh/spike-api-docs/notes) again each minute.
The server remembers imports across restarts. Removing the link, archiving
the issue or disconnecting stops refresh. After upgrading an older
connection, reconnect and sync active incidents again to bind them to
the selected account.

- An acknowledgment moves the issue to In Progress. Resolution completes it.
  Starting or completing the issue sends the corresponding
  [incident action](https://docs.spike.sh/spike-api-docs/actions-on-incidents).
  Moving back to Todo does not undo acknowledgment or reopen a resolution.
- Visible notes arrive as comments. Archived notes are skipped on import.
  **Copy comments to Spike** is off on each new connection. Turning it on
  sends new comments with their author and link, up to 10,000 characters
  including attribution. Edits and later archival are not mirrored.
- For automatic filing, a custom relay can send the incident object to a
  signed inbound address ending in `/spike`. For a note, send
  `{"event":"incident.note_added","incident":{"counterId":"ops-116"},"note":{"_id":"n1","content":"Investigating"}}`.
  Include `X-Tangent-Secret`. This is Tangent's relay format. Only explicit
  imports start automatic API reads.

### Triage duty from an on-call schedule

A team can name the people on triage duty (Team settings › Triage duty, on the Mac and on
iPhone and iPad). An issue that lands in the team's triage status with nobody assigned, created
there or moved there, goes to the first person on duty, who is notified like any assignee. An
issue someone already owns keeps its assignee, and a suspended person is skipped.

To let incident.io hand the duty over, set the team's **On-call schedule** to the schedule's
name or ID and subscribe one of the team's `…/incidentio` addresses to
`schedule.shift_change_v1`. On each shift change the people in `current_users` (matched by
email) become the team's triage owners. People who are not active members of the team are left
out and listed in the answer (`ignored.not_in_team`); a shift for another schedule, or for a
team with no schedule set, changes nothing and the answer says why (`skipped`). The change is
recorded as the Inbound user's. Who is on duty is part of the team, so people who cannot see a
private team (outsiders, guests) cannot see it either.

## Email

Every address also has an email local part: a chosen `email_alias`, or `<team key>-<random>`.
With `TANGENT_INBOUND_EMAIL_DOMAIN=intake.example.com` its mail goes to
`<alias>@intake.example.com`; `<alias>+anything@…` reaches it too. Set up a mail provider to
receive that domain (MX records) and post each message to Tangent:

| Provider | URL to configure |
|---|---|
| Postmark inbound | `https://HOST/api/inbound-email/postmark?key=<secret>` (or Basic auth with the secret as password) |
| Mailgun route, `forward()` | `https://HOST/api/inbound-email/mailgun` (signed with the secret as Mailgun's signing key) or with `?key=` |
| Amazon SES receipt rule → SNS (UTF-8 or Base64) | `https://HOST/api/inbound-email/ses?key=<secret>` as the SNS subscription. Confirm the subscription by opening its SubscribeURL yourself; Tangent never fetches it. SNS signatures are not verified; the key protects the route |
| Anything that has the raw message (Cloudflare Email Workers, an SES Lambda, procmail) | `POST https://HOST/api/inbound-email/raw?key=<secret>&to=<envelope recipient>` with the RFC 5322 message as the body |

`<secret>` is `TANGENT_INBOUND_EMAIL_SECRET`; without it the endpoint refuses everything (503).
The address is matched on the envelope recipient first (`OriginalRecipient`, `recipient`, SES
`receipt.recipients`, `X-Original-To`, `Delivered-To`), then `To` and `Cc`, so a forward from a
personal mailbox still lands. The subject without `Re:`/`Fwd:` is the title, the text (or the
HTML as text) the description, and the sender is noted at the end. Attachments are stored like
uploads (`TANGENT_FILES_DIR`) and attached; without file storage the issue is still filed and
the attachments are listed under `ignored`. A forwarded email, attached (`message/rfc822`) or
inline (Gmail, Apple Mail and Outlook forward markers), is filed under the original subject and
sender, with the forwarder's note first. The Message-ID de-duplicates redeliveries.

### The built-in SMTP listener

Instead of a mail provider, `TANGENT_SMTP_LISTEN=0.0.0.0:2525` runs Tangent's own receive-only
SMTP server (`server/src/smtp_intake.rs`): point the intake domain's MX record (or a relay) at
it. It takes mail only for intake addresses (never an open relay) and never sends anything
back. It has no STARTTLS or AUTH, which a receive-only MX doesn't need, so put it behind your
own MTA (which adds TLS, spam filtering and its own limits) or at least a firewall. On its own it
bounds what one peer can cost:

- A command line longer than 4 KB, or a message line longer than 64 KB, is refused (`500`) and
  the connection closed; longer lines are never held in memory whole.
- A message is refused (`552`) and the connection closed as soon as it passes the size limit
  (25 MB, or the server's upload limit if that is larger), without reading the rest.
- A connection may wait 5 minutes for each line and stay open 10 minutes in all (`421`).
- One IP address may have 10 connections open at once and open 60 a minute (`421` beyond).

### Template addresses

An issue template can have its own address (Settings › Templates); mail to it files an issue
with the template's properties. Deleting the template deletes its address: mail
to it is refused like mail to any unknown address.

## For implementers

The endpoint is `server/src/inbound.rs`, the adapters `server/src/adapters.rs`, email intake
`server/src/email_intake.rs` on top of the MIME reader `server/src/mime.rs`. Tokens are in the
server-only `inbound_tokens` and `inbound_token_settings` tables, which are not synced, like
`tokens`; `inbound_sources` remembers which delivery became which issue. The tests are in
`server/tests/inbound.rs` and the directory suite `server/tests/directory/` (see
docs/integrations/directory.md).

## Better Stack

In **Settings › Integrations › Better Stack**, choose the Tangent team
and generate a secret. Create an address and copy the URL and secret before
closing the panel. Send incident changes and error events to that URL.
Use the secret as the value of the `X-Tangent-Secret` header or the
password for HTTP Basic authentication. Use the default JSON body.

For investigation findings, choose **AI SRE findings** in the same
panel. Use a [Better Stack team token](https://betterstack.com/docs/ai-sre/api/getting-api-token/)
with View chats access. Webhook setup is optional for this step. The
app reads the [list of chats](https://betterstack.com/docs/ai-sre/api/chats/list/)
and [selected investigation](https://betterstack.com/docs/ai-sre/api/chats/get/)
directly. Disconnect or leave the panel to clear the token. The app
does not send it to the Tangent server.

Select a finished investigation. Use **Previous** and **Next** to review
its reports and answers, newest message first. Pick the destination team.
**Link incident or error** searches that team’s webhook issues by title or
identifier. The picker recognizes the Better Stack attribution at the end
of their descriptions. Select **Review issue** to open the regular composer
with the chosen finding and optional relation. Check the full text for
sensitive details before sharing it. Prompts, other answers, files and
pending actions are excluded. The source line identifies the team, chat,
message and report. If a matching issue in the selected team still has
that line at the end of its description, Tangent offers to open it.

This uses the Better Stack chats API. No custom endpoint is needed.
