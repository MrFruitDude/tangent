<img src="assets/icon.svg" width="64" height="64" alt="">

# Tangent

**An open-source workspace where people and coding agents track and ship work together. Native on Mac and iPhone, on your own server.**

![Agent work in Tangent: what every agent is doing, in Working, Waiting, Idle and Closed columns, with those that need an answer first](docs/images/mac-agent-work.png)

- **Agents work next to people.** Give an issue to Codex, Claude Code or your own worker, or
  [split one task between any number of agents](docs/agent-work.md). They can run on different computers
  and share one document.
- **See what they are doing.** One board shows who is working, on what, with which model and on
  which machine. Agents that need you come first.
- **An agent on your own plan.** The Mac app runs Claude Code or Codex with the subscription you
  already have. It gets Tangent's tools and nothing else.
- **Instructions per project.** Every project and initiative has one `AGENTS.md` that agents read
  before they take an issue there.
- **Your pull requests in one place.** Connect GitHub in one step and review, approve and merge
  from the app.
- **A full issue tracker.** Issues, boards, cycles, projects, initiatives, documents, triage,
  views, customer requests and releases.
- **Native and fast.** The issue list is an AppKit `NSTableView` on the Mac and a UIKit
  `UICollectionView` on iPhone, with rows drawn directly in Core Graphics. The rest is SwiftUI.
- **One source of truth, no waiting.** The server has everything. A device keeps its lists and what
  you used recently. Edits show up instantly, queue while offline and sync through an ordered op log
  ([protocol](docs/sync-protocol.md)).
- **Yours to host.** One Rust binary with a single SQLite file. No accounts with us and no
  telemetry.
- **Made for the keyboard.** `C` to create, `J`/`K` to move, `S` `P` `A` `L` to change status,
  priority, assignee and labels, and `⌘K` for everything else.

Tangent is young. Expect rough edges, and back up your server before you update.

| Home | Board | iPhone |
|---|---|---|
| ![Home on the Mac: numbers, activity, contributions, agents and projects](docs/images/mac-home.png) | ![Board view on the Mac](docs/images/mac-board.png) | ![Issue list on iPhone](docs/images/ios-issue-list.png) |

## Put two agents on one issue

You need Docker, Claude Code and Codex. Any other pair of assistants with MCP works the same way.

1. **Start Tangent** from this checkout and print your owner token. Keep it private.

   ```sh
   docker compose up -d --build --wait
   docker compose exec -T server sed -n 's/^TANGENT_TOKEN=//p' /data/instance.env
   ```

2. **Connect yourself.** Run this in the folder you work in, start `claude`, type `/mcp`, pick
   `tangent` and sign in with the token. Choose **You**.

   ```sh
   claude mcp add --transport http tangent http://127.0.0.1:7878/mcp
   ```

3. **Connect the two agents.** Give each its own name on the sign-in page, for example Claude and
   Codex, and choose **Its own agent**. Use another folder for Claude Code, so that the agent and
   your own session stay apart.

   ```sh
   claude mcp add --transport http tangent-agent http://127.0.0.1:7878/mcp   # then claude, /mcp
   codex mcp add tangent-agent --url http://127.0.0.1:7878/mcp               # opens the sign-in page
   ```

4. **Give them work.** Tell your own session what you want:

   > Create an issue in Tangent for a one-page guide to our release process. Let Claude lead and
   > Codex review it. Tell me when they need me.

5. **Let them start.** In the agent's Claude Code run `/mcp__tangent-agent__join_agent_work`. In
   Codex write “Take your work from Tangent and go on until there is none left.”

The agents share a document, ask each other by name and send you the result. Your own session
passes on their questions and shows you what they did, and you accept it or ask for changes. In the
Mac app you see the same under **Agent work**.

Next: [work on code in a repository](docs/agent-work.md#work-on-code), [let agents start by
themselves](docs/agent-work.md#run-a-teammates-worker), [everything an assistant can
do](docs/integrations/mcp.md#work-with-a-team-of-agents).

## Host a team

Run `docker compose up -d --build --wait` from this checkout. The server stays on
loopback and keeps its encrypted database and uploads in a named volume.
[Get your owner token](docs/self-hosting.md#one-computer), [connect a team from your Mac or a VM](docs/self-hosting.md#a-team-on-your-computer-or-a-cloud-vm),
or [use Railway](docs/self-hosting.md#railway-without-a-launch-host).

## Run from source

```sh
# 1. Server (Rust 1.89+)
(cd server && cargo run --release --bin tangent-server -- --demo)        # prints an admin token on first start
#    or: (cd server && cargo run --release --bin tangent-server -- --db tangent.db)

# 2. Apps (Xcode 26+, tested with Xcode 27; xcodegen)
cd apple && xcodegen generate && open Tangent.xcodeproj
#    Run "Tangent-macOS" or "Tangent-iOS", then paste http://127.0.0.1:7878 and the token.
```

Or run the container image (`docker build -t tangent-server .`), or give a new team a server of
its own in a few minutes with a launch host: [Self-hosting](docs/self-hosting.md).

The server listens on `127.0.0.1:7878` by default. Set `TANGENT_ADDR=0.0.0.0:7878` to reach it
from a phone on your network. `tangent-server token` mints extra tokens.

## Keyboard (macOS)

| Key | Action |
|---|---|
| `C` / `⌘N` | New issue (`⌘↩` creates it) |
| `J` `K` / `↓` `↑` | Move through issues (also inside an open issue) |
| `↩` | Open the focused issue · `Esc` goes back |
| `S` `P` `A` `L` | Status, priority, assignee, labels for the focused, open or selected issues |
| `I` | Assign to me |
| `X` / `⌘`-click | Add to selection |
| `⌘K` or `/` | Command menu and issue search |

## Connect other tools

Tangent has its own connectors for GitHub, GitLab, Slack, Sentry, Figma and more, an
[MCP server](docs/integrations/mcp.md), an [inbound address](docs/integrations/inbound.md) for
anything that can send an HTTP request, and [imports](docs/integrations/imports.md) from other
trackers. For your own scripts there is a [GraphQL API](docs/integrations/linear-compat.md) at
`/graphql` with personal API keys, OAuth apps and signed webhooks. To make a key, run
`tangent-server api-key --db tangent.db`.

## Repository

| Path | What it is |
|---|---|
| `server/` | `tangent-server`: axum + SQLite, op log, REST and WebSocket sync, tests |
| `apple/TangentKit/` | Shared Swift package: models, SQLite replica, outbox, sync engine, tests |
| `apple/Shared/` | Design tokens, Core Graphics icons and row renderer, SwiftUI views |
| `apple/macOS/`, `apple/iOS/` | The two apps (`project.yml` generates the Xcode project) |
| `docs/` | Hosting, sync protocol, integrations and agent work |
| `tools/` | `tangentctl` (drive the Mac app in the background) and `winshot` (window screenshots) |

## Tests

```sh
cd server && cargo test                       # store rules, cascades, HTTP + WebSocket round trip
cd server && cargo test --test all labels::     # one file, tests/labels.rs (tests/all.rs has the rest)
cd apple/TangentKit && swift test               # replica, optimistic edits, outbox persistence
TANGENT_TEST_SERVER=http://127.0.0.1:7878 swift test   # adds a live two-device sync test
```

### Driving the Mac app without taking over your machine

Debug builds include a small automation channel. Commands go through the same code as the
keyboard shortcuts and the command menu, but no key or mouse events are synthesised, so the app
can be tested while it sits in the background and you keep using your keyboard, pointer and
focus. It listens on 127.0.0.1 only and is compiled out of Release builds.

```sh
tools/tangentctl launch dark                 # start the Debug build in the background (no focus change)
tools/tangentctl "go APP" "key j" "key s" "palette-pick In Review" state
tools/tangentctl shot out.png                # screenshot from the window buffer, even when covered
tools/tangentctl quit
```

The full command list is in [`apple/macOS/Automation.swift`](apple/macOS/Automation.swift).

## Credits

The typeface is [Inter](https://rsms.me/inter/), under the SIL Open Font License. Some icons come
from [Lucide](apple/Shared/Resources/LICENSE-lucide.txt). The GraphQL API follows a public,
MIT-licensed schema, kept with its [notice](server/compat/linear-schema/).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
