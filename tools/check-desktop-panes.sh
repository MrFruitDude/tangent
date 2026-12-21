#!/bin/bash
# Run from the repo root inside a fresh demo session. See desktop-geometry.md.
set -euo pipefail
: "${TANGENT_AUTOMATION_PORT:?Use a dedicated demo automation port}"
ctl() { tools/tangentctl "$@"; }
expect() {
    local actual
    actual=$(ctl "$1")
    if [[ "$actual" != "$2" ]]; then
        printf '%s expected %s, got %s\n' "$1" "$2" "$actual" >&2
        exit 1
    fi
}
ctl 'agent-window 1728x1084' 'wait 500' 'go inbox' 'wait 400' >/dev/null
expect 'pane-hit 1100 22' window
expect 'pane-hit 405 21' content
expect 'pane-hit 279 320' splitter
expect 'pane-hit 839 350' splitter
expect 'pane-drag 279 320 70' 'hit=splitter sidebar=330 inbox=558'
expect 'pane-drag 328 320 -104' 'hit=splitter sidebar=229 inbox=558'
expect 'pane-drag 227 320 52' 'hit=splitter sidebar=281 inbox=558'
expect 'pane-drag 839 350 -145' 'hit=splitter sidebar=281 inbox=413'
expect 'pane-drag 694 350 145' 'hit=splitter sidebar=281 inbox=558'
ctl 'key [' 'wait 400' >/dev/null
expect 'pane-hit 566 350' splitter
ctl 'key [' 'wait 400' 'agent-window 960x670' 'wait 300' >/dev/null
expect 'pane-hit 552 350' splitter
ctl 'agent-window 1728x1084' 'wait 400' >/dev/null
expect 'pane-hit 839 350' splitter
ctl 'go TNG' 'key cmd+t' 'go projects' 'wait 400' >/dev/null
tabs=$(ctl dtabs)
[[ "$tabs" == *'2|*|-|Projects|'* && "$(printf '%s\n' "$tabs" | wc -l)" -eq 2 ]]
swapped=$(printf '%s\n' "$tabs" | awk '/^1\|/{a=substr($0,2)} /^2\|/{print "1" substr($0,2);print "2" a}')
for round in 1 2 3; do
    expect 'pane-drag 610 22 -225' 'hit=tab sidebar=281 inbox=558'
    expect dtabs "$swapped"
    expect 'pane-drag 390 22 225' 'hit=tab sidebar=281 inbox=558'
    expect dtabs "$tabs"
done
ctl 'dtab-pin 1' 'wait 250' >/dev/null
pinned=$(ctl dtabs)
[[ "$pinned" == *'1|-|pin|'* ]]
expect 'pane-drag 419 22 -213' 'hit=tab sidebar=281 inbox=558'
expect dtabs "$pinned"
ctl 'dtab-unpin 1' 'key cmd+w' >/dev/null
echo 'PASS: window hit regions, pane limits, collapse, narrow recovery, tab order, history and pins'
