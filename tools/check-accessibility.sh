#!/bin/bash
# Reads every label on the main pages as VoiceOver or a window manager would, and fails if the app dies.
#
#   tools/check-accessibility.sh                       all pages
#   tools/check-accessibility.sh --source              only the source check: no build, no permission
#   tools/check-accessibility.sh "go projects" "go project/Sync engine v1"     only these, in this order
#
# A throwaway server with a fresh demo database and the Debug Mac app run in the background on their own
# ports; your own app and account are never read. Each page opens while a client is already reading,
# because SwiftUI then connects its labels differently: a page can be fine when it is read for the first
# time and still crash this way.
#
# Exit: 0 all pages read, 1 the app died or a label is missing, 77 not run (this terminal may not use
# accessibility, and the script never asks for it; or the screen is locked).
# Environment: CHECK_PORT (7971), TANGENT_AUTOMATION_PORT (7972), TANGENT_APP, TANGENT_SERVER_BIN.
# A full run also uses each port plus 2 (7973, 7974), for a second app that reads half of the pages.
# Build first: the Debug app (derived data .build/dd-ui, see tools/evidence.sh) and
# cd server && cargo build --bin tangent-server.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PORT="${CHECK_PORT:-7971}"
export TANGENT_AUTOMATION_PORT="${TANGENT_AUTOMATION_PORT:-7972}"
export TANGENT_APP="${TANGENT_APP:-$ROOT/apple/.build/dd-ui/Build/Products/Debug/Tangent.app}"
BIN="${TANGENT_SERVER_BIN:-$ROOT/server/target/debug/tangent-server}"
# In the source: a label in one modifier chain with .textSelection(.enabled) loops (apple/Shared/SelectableText.swift).
# This part needs no permission and no build. A label on a parent only shows in the running app, below.
find apple/Shared apple/macOS -name '*.swift' ! -name SelectableText.swift -print0 | xargs -0 perl -0777 -ne '
  my $more = qr/(?:[^\S\n]*\n?\s*\.\w+(?:\([^\n]*?\))?)*?\s*/;
  while (/\.textSelection\(\.enabled\)$more\.accessibilityLabel\(|\.accessibilityLabel\([^\n]*\)$more\.textSelection\(\.enabled\)/g) {
    my $line = 1 + (substr($_, 0, $-[0]) =~ tr/\n//);
    print "$ARGV:$line: use .selectableText(readAs:) for selectable text with a label\n"; $bad = 1;
  }
  END { exit($bad ? 1 : 0) }' || { echo "FAIL: this label crashes the Mac app when an accessibility client reads it" >&2; exit 1; }
[ "${1:-}" = --source ] && { echo "PASS: no label on selectable text in the source"; exit 0; }

[ -x "$BIN" ] || BIN="$ROOT/server/target/release/tangent-server"
[ -x "$BIN" ] && [ -d "$TANGENT_APP" ] || { echo "build the server and the Debug app first (see the top of this script)" >&2; exit 2; }
nc -z 127.0.0.1 "$PORT" 2>/dev/null && { echo "port $PORT is taken; set CHECK_PORT" >&2; exit 2; }

READER="$ROOT/.dev/bin/axread"
mkdir -p "$ROOT/.dev/bin" "$ROOT/.dev/accessibility"
if [ ! -x "$READER" ] || [ tools/axread.swift -nt "$READER" ]; then swiftc -O tools/axread.swift -o "$READER" || exit 2; fi
why="$("$READER" $$)"; [ $? = 77 ] && { echo "not run: $why" >&2; exit 77; }

# A page and labels only that page has, separated by "|": a blank page or the one before must not pass.
PAGES=(
  "go mine|Subscribed"
  "go projects|Filter projects|Display options, target date, latest update and recently deleted"
  "go project/Sync engine v1|Project identifier P-TNG-1|Project icon|Project details|Status: In Progress|Project priority|People|Agents|Teams and lead team"
  "project-tab updates|Reminders: default"
  "project-tab issues|Insights (⇧⌘I)"
  "project-tab overview|Project identifier P-TNG-1"
  "go project/Native apps beta|Project identifier P-APP-1"
  "go inbox|Inbox actions"
  "go TNG|All issues"
  "ax-go issue/TNG-1|Add sub-issue"
  "go TNG/triage|Triage"
  "go TNG/cycles|Cycle settings"
  "go TNG/projects|Filter projects"
  "go TNG/views|Create new view"
  "go TNG/archive|No archived issues"
  "go views|Create new view"
  "ax-go new-view|View name|View icon"
  "go search|Order results"
  "go user/Maya|maya@tangent.local"
  "ax-go initiatives|New initiative"
  "ax-go initiative/Ship native apps|Initiative actions|Initiative details|People|Agents"
  "ax-go customers|New customer"
  "ax-go customer/Acme Corp|Add request"
  "ax-go home|At a glance"
  "ax-go documents|New private document"
  "ax-go document/Reading check|Add page"
  "ax-go releases|New pipeline"
  "ax-go reviews|Awaiting review"
  "ax-go pulse|New feed"
  "ax-go drafts|No drafts"
  "ax-go activity|TNG-15, Read every page"
  "ax-go agent/Rowan|Checks that every page can be read.|Reading the pages as VoiceOver does"
  "ax-go agent-work|New task"
  "ax-go automations|Automations are off"
  "go settings/teams|All teams"
  "go settings/TNG|Change the team's icon and color"
  "go settings/members|All roles"
  "go settings/preferences|Default home"
  "go settings/account|Profile picture"
  "go settings/security|Passkeys"
  "go settings/notifications|Channels"
  "go settings/integrations|Import your teams"
  "go settings/workspace|Invite link"
  "go settings/identity|Authentication methods"
  "go settings/templates|New template"
  "go settings/code-reviews|Commit signing key"
  "go settings/mcp-connectors|Enable connectors"
  "ax-go agent-settings|Your instructions"
  "agent-key|No agent is connected yet."
)
if [ $# -gt 0 ]; then
  PAGES=("$@")
else
  # Everything: two apps at once, each with its own server, ports and half of the pages.
  half=$(((${#PAGES[@]} + 1) / 2))
  CHECK_PORT=$((PORT + 2)) TANGENT_AUTOMATION_PORT=$((TANGENT_AUTOMATION_PORT + 2)) "$0" "${PAGES[@]:half}" &
  other=$!
  "$0" "${PAGES[@]:0:half}"; mine=$?
  wait $other; other=$?
  [ $mine = 0 ] && [ $other = 0 ] && { echo "All ${#PAGES[@]} pages read."; exit 0; }
  { [ $mine = 77 ] || [ $other = 77 ]; } && [ $mine != 1 ] && [ $other != 1 ] && exit 77
  exit 1
fi

DIR="$(mktemp -d "$ROOT/.dev/accessibility/run.XXXXXX")" || exit 2
SRV=
finish() {
  [ -n "${APP_PID:-}" ] && tools/tangentctl quit >/dev/null 2>&1
  [ -n "$SRV" ] && kill "$SRV" 2>/dev/null && wait "$SRV" 2>/dev/null
  # The readings and the server log stay for a look; the demo database and replica do not.
  for db in demo replica; do rm -f "${DIR:?}/$db.db" "${DIR:?}/$db.db-wal" "${DIR:?}/$db.db-shm"; done
}
trap finish EXIT
TANGENT_TOKEN=tangent_dev_token "$BIN" --db "$DIR/demo.db" --addr "127.0.0.1:$PORT" --demo > "$DIR/server.log" 2>&1 &
SRV=$!
i=0; until nc -z 127.0.0.1 "$PORT" 2>/dev/null; do i=$((i + 1)); [ $i -gt 150 ] && { echo "the server did not start; see $DIR/server.log" >&2; exit 2; }; sleep 0.1; done
export TANGENT_SERVER="http://127.0.0.1:$PORT" TANGENT_REPLICA="$DIR/replica.db"
tools/tangentctl launch light >/dev/null || exit 2
APP_PID="$(cat "$ROOT/.dev/tangentctl-$TANGENT_AUTOMATION_PORT.pid")"
i=0; until tools/tangentctl state | grep -q '"sync":"live"'; do i=$((i + 1)); [ $i -gt 50 ] && { echo "the app did not sync" >&2; exit 2; }; sleep 0.2; done

# What the demo has none of: an agent at work (its page and the activity feed) and a document.
mcp() {
  curl -sf "$TANGENT_SERVER/mcp" -H 'Authorization: Bearer tangent_dev_token' -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
}
intro="$(mcp introduce_yourself '{"session":"check-accessibility","name":"Rowan","about":"Checks that every page can be read.","model":"Claude Opus 5.6","machine":"demo"}')"
agent="$(grep -oE '[0-9a-f]{8}-[0-9a-f-]{27}' <<< "$intro" | head -1)"
[ -n "$agent" ] || { echo "the demo agent could not be added: $intro" >&2; exit 2; }
mcp create_issue "{\"agent\":\"$agent\",\"team\":\"TNG\",\"title\":\"Read every page\"}" > "$DIR/agent.log"
mcp set_status "{\"agent\":\"$agent\",\"text\":\"Reading the pages as VoiceOver does\"}" >> "$DIR/agent.log"
tools/tangentctl "doc new Reading check|workspace" "doc body Reading check|# Heading\\nA line of text with a [link](https://example.com).\\n- One\\n- Two" >> "$DIR/agent.log"

failed=0 total=0 n=0
# The client reads first, then the pages change under it.
"$READER" "$APP_PID" > "$DIR/00.txt"
for page in "${PAGES[@]}"; do
  n=$((n + 1))
  IFS='|' read -r -a part <<< "$page"
  reply="$(tools/tangentctl "${part[0]}")"
  [[ "$reply" == ok* ]] || { echo "FAIL ${part[0]}: $reply"; failed=1; continue; }
  want=(--min 20)
  for text in "${part[@]:1}"; do want+=(--expect "$text"); done
  log="$DIR/$(printf %02d $n).txt"
  # Read again until the page is there (about 5 s at most); a dead app (1) ends it at once.
  for try in 1 2 3 4 5 6 7 8; do
    sleep 0.4
    "$READER" "$APP_PID" "${want[@]}" > "$log"; code=$?
    [ $code = 0 ] || [ $code = 1 ] && break
  done
  [ $code = 77 ] && { echo "not run from ${part[0]} on: $(tail -1 "$log")" >&2; exit 77; }
  if [ $code = 0 ]; then
    count="$(tail -1 "$log" | cut -d' ' -f1)"; total=$((total + count))
    echo "ok   ${part[0]} ($count elements)"
  else
    failed=1
    echo "FAIL ${part[0]}"; grep -v '^$' "$log" | tail -2; echo "     $log"
    [ $code = 1 ] && break
  fi
done
[ $failed = 0 ] && echo "PASS: $total elements on $n pages" || echo "FAILED after $n of ${#PAGES[@]} pages"
exit $failed
