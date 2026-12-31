#!/bin/sh
# Screenshots of the launch wizard's screens (server/src/launch/wizard.rs), as the server
# renders them: the `wizard_screens` test writes each page's HTML with mock services behind it,
# then headless Chrome draws each at 1200×780 (no window, no focus change).
#
#   tools/launch-shots.sh            light
#   tools/launch-shots.sh dark       dark (prefers-color-scheme)
#
# Output: .dev/launch/<screen>.png (never committed).
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/.dev/launch"
HTML="$OUT/html"
mkdir -p "$HTML"
(cd "$ROOT/server" && TANGENT_LAUNCH_CAPTURE="$HTML" cargo test --release --test all launch::wizard_screens -- --exact >/dev/null)
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
PROFILE="$(mktemp -d)"
SCHEME=""
SUFFIX=""
if [ "${1:-}" = dark ]; then SCHEME="--force-dark-mode --blink-settings=preferredColorScheme=0"; SUFFIX="-dark"; fi
for f in "$HTML"/*.html; do
  name="$(basename "$f" .html)"
  # shellcheck disable=SC2086
  "$CHROME" --headless=new --disable-gpu --hide-scrollbars --no-first-run --user-data-dir="$PROFILE" $SCHEME \
    --window-size=1200,780 --screenshot="$OUT/$name$SUFFIX.png" "file://$f" >/dev/null 2>&1
  echo "$OUT/$name$SUFFIX.png"
done
rm -rf "$PROFILE"
