# Bug reports, visual feedback and preview comments

Bug reporters, screen recorders, website-feedback widgets, mobile SDKs and preview-comment
tools connect to Tangent over its GraphQL API and webhooks. Each product listed in Settings ›
Integrations under "Bug reports and visual feedback" has a scenario test in
`server/tests/directory/bug_capture.rs` or `preview.rs` that plays its side over HTTP.

## Connecting a capture tool

1. **Sign in.** Browser extensions and desktop apps use OAuth with PKCE; web services use OAuth
   with a client secret; SDKs and desktop capture tools take a pasted personal API key
   (Settings › API). A key or grant limited to `issues:create` is enough: it may upload files
   and attach them to the issues it files, but not edit other issues or comment.
2. **Read the setup screen.** The tool lists teams, the triage state, labels, projects and
   people through the GraphQL API (`linear-compat.md`).
3. **Upload the evidence.** `fileUpload` and the presigned `PUT`, or a
   `multipart/form-data` post to `/api/files` (`docs/sync-protocol.md`, Files).
4. **File the issue** with the screenshot embedded and a details table (browser, OS,
   viewport, URL), then **link back** to the report with `attachmentCreate`. Sending the same
   URL again updates that one attachment.

Uploaded images show inline in the issue; other files (console logs, HAR files, recordings,
voice notes) show as file links.

## Screenshots and recordings

Browser extensions and recorders that capture a screenshot or a video together with console
and network logs: Bird Eats Bug, Jam, BetterBugs, Iteration X, Midge, Flowsery (session
replay), Supercut and Claap (videos with a transcript or timestamped notes), Screenpresso,
TalkThrough (a voice note and a sketch posted as a comment) and OverlayQA (browser, OS,
viewport and pixel-ratio table).

## Website and design feedback

Widgets that pin a comment to a page, an element or an asset: Marker.io (into a chosen
project), BugHerd (selector and pin position), Usersnap, Userback, Feedbucket, Capture.dev,
Lay (element markup), Ybug (straight into triage), Commented (web and mobile pins), Hotjar
(issues from recordings and heatmaps), Feeduna (only the submissions a reviewer approves are
sent) and TweakTick (websites, PDFs, images and videos).

## Mobile apps

In-app SDKs that send a screenshot, a recording and the device's activity log as multipart
uploads with a pasted API key: Shake, BugScreen and Userback's app SDK.

## Two-way review tools

Huddlekit and Drobber also create a webhook (OAuth with `admin`): a developer's comment or a
completed issue reaches the tool, and reopening in the tool reopens the issue.

## Preview deployments

Comment threads on Vercel and Netlify previews arrive through an inbound address's `vercel` or
`netlify` adapter: a new thread files an issue related to the pull request's issue, replies
become comments. Set it up from Settings › Integrations: choose Vercel or Netlify in the
directory and click Set up. The sheet makes an address with a signing secret and shows the
adapter URL to paste into the platform. Payload and signature details are in
[`inbound.md`](inbound.md#preview-deployment-comments-vercel-netlify). Each platform's own
"Convert to issue" button is an OAuth app, as for the clients above.
