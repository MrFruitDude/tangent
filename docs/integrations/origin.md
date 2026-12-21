# Origin

Origin is Grok Build's code host (formerly Cursor's). Tangent links Origin pull requests to the
issues they name, moves those issues with your teams' pull request rules, and comments back on the
pull request. Server code: `server/src/origin.rs`; linkbacks: `server/src/codehost_out.rs`; the
linking engine shared with GitHub and GitLab: `server/src/codehost.rs`. Built against Origin's
published API and webhook reference (docs.grok.com/build/agents-window/api/origin).

## Turn it on (admins)

1. Create an Origin app in your Origin namespace with an Ed25519 signing key (keep the private key;
   register the public one), and set its webhook URL to the one Tangent shows
   (`<your Tangent address>/api/origin/webhook`).
2. Subscribe it to the pull request, review, reviewer and check run events Tangent lists in
   Settings › Integrations › Origin, with scopes to read pull requests and reviews and to write
   pull request comments (`repository:pull_requests:read`,
   `repository:pull_requests:reviews:read`, `repository:pull_requests:reviews:write`,
   `repository:checks:read`).
3. Install the app on the repositories whose pull requests should link.
4. In Tangent, Settings › Integrations › Origin: paste the app ID and the private key and press
   Turn on. Tangent checks the key by reading the app from Origin.

Tangent verifies every delivery with Origin's published keys and the timestamp, refuses one
whose envelope doesn't name this app (`appId`), and applies each delivery once.

## Linking and status rules

- The issue key in the pull request's head branch or title, or after a keyword in the title or
  description (`Fixes TNG-12`, `Part of TNG-12`, `Relates to TNG-12`, `skip TNG-12`). Editing
  the description links an existing pull request.
- Each team's Settings › Pull request automation applies (draft, opened, review requested, ready
  to merge, merged, target-branch overrides). Ready to merge: approved, with passing check runs on
  the head commit.
- When the author's Origin email matches a person in Tangent, they count as the author (assignee
  on link, "When I start an issue").

## Linkbacks

Tangent comments on a linked pull request once with the issue's key, title and description, as
the app's installation. Issues of private teams are skipped unless an admin allows them (key only).
