#!/bin/bash
# Type-check changed Mac app files in about a minute, without an app build.
#
#   tools/typecheck.sh                     every .swift file changed since the merge base with main
#   tools/typecheck.sh apple/macOS/A.swift  only these files
#
# TangentKit is compiled as a module first (cached until its sources change), so errors there show too.
# Nothing is linked or launched: layout faults and missing environment objects need the real app.
# One checkout at a time runs the compiler (/tmp/tangent-build.lock), so parallel work can't
# exhaust the machine's memory.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT="$ROOT/.dev/typecheck"
mkdir -p "$OUT"

SDK="$(xcrun --sdk macosx --show-sdk-path)"
PLATFORM="$(xcrun --sdk macosx --show-sdk-platform-path)"
TOOLCHAIN="$(dirname "$(dirname "$(dirname "$(xcrun -f swiftc)")")")"
TARGET="$(uname -m)-apple-macosx15.0"
FLAGS=(-swift-version 6 -target "$TARGET" -sdk "$SDK")
lock() { lockf -k -t 3600 /tmp/tangent-build.lock "$@"; }

KIT=()
while IFS= read -r f; do KIT+=("$f"); done < <(find apple/TangentKit/Sources/TangentKit -name '*.swift' | sort)
KEY="$(cat "${KIT[@]}" | shasum | cut -d' ' -f1)"
if [ "$(cat "$OUT/kit.key" 2>/dev/null || true)" != "$KEY" ]; then
  echo "compiling TangentKit"
  lock xcrun --sdk macosx swiftc -emit-module -parse-as-library -D DEBUG -module-name TangentKit "${FLAGS[@]}" \
    -o "$OUT/TangentKit.swiftmodule" "${KIT[@]}"
  echo "$KEY" > "$OUT/kit.key"
fi
# Only AppUpdates.swift uses Sparkle, so an empty module is enough for every other file.
if [ ! -f "$OUT/Sparkle.swiftmodule" ]; then
  echo "" > "$OUT/empty.swift"
  xcrun --sdk macosx swiftc -emit-module -parse-as-library -module-name Sparkle "${FLAGS[@]}" -o "$OUT/Sparkle.swiftmodule" "$OUT/empty.swift"
fi

if [ $# -gt 0 ]; then
  CHANGED="$(printf '%s\n' "$@")"
else
  BASE="$(git merge-base HEAD origin/main)"
  CHANGED="$({ git diff --name-only "$BASE" -- apple/macOS apple/Shared; git ls-files -o --exclude-standard apple/macOS apple/Shared; } | grep '\.swift$' | sort -u || true)"
fi

ARGS=()
COUNT=0
while IFS= read -r f; do
  if grep -qxF "$f" <<< "$CHANGED" && [ "$f" != apple/macOS/AppUpdates.swift ]; then
    ARGS+=(-primary-file "$f"); COUNT=$((COUNT + 1))
  else
    ARGS+=("$f")
  fi
done < <(find apple/macOS apple/Shared -name '*.swift' | sort)
[ "$COUNT" -gt 0 ] || { echo "no changed app files"; exit 0; }

echo "checking $COUNT files"
lock xcrun --sdk macosx swiftc -frontend -typecheck "${FLAGS[@]}" -D DEBUG -module-name Tangent -I "$OUT" \
  -plugin-path "$TOOLCHAIN/usr/lib/swift/host/plugins" \
  -external-plugin-path "$PLATFORM/Developer/usr/lib/swift/host/plugins#$PLATFORM/Developer/usr/bin/swift-plugin-server" \
  "${ARGS[@]}"
echo "ok"
