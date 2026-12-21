#!/bin/sh
# Evidence runner: a throwaway server on a fresh demo database, the Debug Mac app driven by
# tangentctl in the background (never your keyboard, pointer or focus), then both stopped.
#
#   tools/evidence.sh "go TNG" "key j" "shot:.dev/parity/x.png" "sh:sqlite3 \$EVIDENCE_DB 'select …'"
#
# Steps: a tangentctl command, `shot:<png>`, `sh:<shell>` (EVIDENCE_DB and EVIDENCE_SERVER are set),
# or `mailcode:<dir>` (signs in with the 6-digit code from the newest .eml there).
# Environment (pick distinct ports when several checkouts run at once):
#   EVIDENCE_PORT            server port (default 7879)
#   TANGENT_AUTOMATION_PORT  app automation port (default 7900)
#   EVIDENCE_KEEP_DB=1       reuse this port's fresh.db (.dev/evidence/p<port>/, or .dev/evidence/ on 7879) instead of a new demo database
#   EVIDENCE_APPEARANCE      light (default) or dark
# Build first: cd apple && xcodegen generate -q && xcodebuild -project Tangent.xcodeproj
#   -scheme Tangent-macOS -configuration Debug -derivedDataPath .build/dd-ui build -quiet
# and cd server && cargo build --release.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PORT="${EVIDENCE_PORT:-7879}"
# One folder per server port, so builders sharing a checkout never wipe each other's database
# (the default port keeps the old .dev/evidence location).
if [ "$PORT" = 7879 ]; then DIR="$ROOT/.dev/evidence"; else DIR="$ROOT/.dev/evidence/p$PORT"; fi
mkdir -p "$DIR" "$ROOT/.dev/parity"
export EVIDENCE_DB="$DIR/fresh.db"
if [ "${EVIDENCE_KEEP_DB:-}" != 1 ]; then
  rm -f "$DIR"/fresh.db* "$DIR"/replica.db*
  DEMO=--demo
else
  DEMO=
fi
# Evidence scripts stand in for clients elsewhere with X-Forwarded-For from loopback, as a
# reverse proxy on the same machine would (docs/security.md#behind-a-reverse-proxy).
TANGENT_TRUSTED_PROXIES="${TANGENT_TRUSTED_PROXIES-127.0.0.1,::1}" TANGENT_TOKEN=tangent_dev_token server/target/release/tangent-server --db "$EVIDENCE_DB" --addr "127.0.0.1:$PORT" $DEMO > "$DIR/server.log" 2>&1 &
SRV=$!
i=0; until nc -z 127.0.0.1 "$PORT" 2>/dev/null; do i=$((i+1)); [ $i -gt 150 ] && { echo "server did not start; see $DIR/server.log" >&2; kill $SRV; exit 1; }; sleep 0.1; done
export EVIDENCE_SERVER="http://127.0.0.1:$PORT"
export TANGENT_APP="$ROOT/apple/.build/dd-ui/Build/Products/Debug/Tangent.app" TANGENT_SERVER="$EVIDENCE_SERVER" TANGENT_REPLICA="$DIR/replica.db"
tools/tangentctl launch "${EVIDENCE_APPEARANCE:-light}" >/dev/null || { kill $SRV; exit 1; }
for step in "$@"; do
  case "$step" in
    shot:*) tools/tangentctl shot "${step#shot:}" >/dev/null && echo "shot ${step#shot:}" ;;
    sh:*) echo "\$ ${step#sh:}"; sh -c "${step#sh:}" ;;
    mailcode:*)
      f=$(ls -t "${step#mailcode:}"/*.eml | head -1); c=$(grep -Eo 'sign-in code: [0-9]{6}' "$f" | grep -Eo '[0-9]{6}' | head -1)
      echo "> signin-code (from $(basename "$f"))"; tools/tangentctl "signin-code $c" ;;
    *) echo "> $step"; tools/tangentctl "$step" ;;
  esac
done
tools/tangentctl quit >/dev/null
kill $SRV
