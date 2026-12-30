#!/bin/sh
# Regenerates apple/Shared/Resources/Icons.xcassets from Lucide (ISC licence, https://lucide.dev).
# Usage: tools/lucide-icons.sh            (pinned version below; add names to ICONS to grow the set)
# Each icon becomes a template image set named "lucide.<name>", kept as vector data.
set -eu
VERSION=0.460.0
ICONS="inbox focus box layers copy rotate-ccw circle-dot-dashed search square-pen panel-left history
chevron-left chevron-right chevron-down star plus list-filter sliders-horizontal bell ellipsis
user-round users settings log-out x check archive link message-square calendar tag hexagon chart-no-axes-column panel-right circle-dot
kanban list git-branch trash-2 square-check calendar-clock
diamond octagon-x flag git-compare-arrows git-pull-request paperclip corner-down-right
zap play flask-conical
activity building-2 download file-text house maximize-2 minimize-2 pin shield smile square target volume-2
chevron-up sparkles sparkle circle-alert arrow-up-down corner-left-up arrow-right-left folder-plus keyboard circle-help moon
wand-sparkles messages-square message-square-text arrow-up-right undo-2 arrow-down-right cpu monitor clock
package refresh-cw monitor-smartphone puzzle rocket bot server database cloud terminal
hammer wrench bug badge-check gauge lock key-round life-buoy map trending-up
megaphone send shopping-cart credit-card scale globe book-open graduation-cap paintbrush camera
music gamepad-2 flame leaf chart-gantt"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/apple/Shared/Resources/Icons.xcassets"
mkdir -p "$OUT"
printf '{\n  "info" : { "author" : "xcode", "version" : 1 }\n}\n' > "$OUT/Contents.json"
for name in $ICONS; do
  set="$OUT/lucide.$name.imageset"
  mkdir -p "$set"
  curl -sf "https://cdn.jsdelivr.net/npm/lucide-static@$VERSION/icons/$name.svg" \
    | sed 's/currentColor/#000000/g' > "$set/$name.svg"
  [ -s "$set/$name.svg" ] || { echo "missing icon: $name" >&2; exit 1; }
  cat > "$set/Contents.json" <<EOF
{
  "images" : [ { "filename" : "$name.svg", "idiom" : "universal" } ],
  "info" : { "author" : "xcode", "version" : 1 },
  "properties" : { "preserves-vector-representation" : true, "template-rendering-intent" : "template" }
}
EOF
done
curl -sf "https://cdn.jsdelivr.net/npm/lucide-static@$VERSION/LICENSE" > "$ROOT/apple/Shared/Resources/LICENSE-lucide.txt"
echo "$(echo $ICONS | wc -w | tr -d ' ') icons → $OUT (lucide-static@$VERSION)"
