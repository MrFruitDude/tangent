#!/bin/bash
# Run against a fresh disposable demo through tangentctl. Never the user's replica.
set -euo pipefail
: "${TANGENT_AUTOMATION_PORT:?Use an isolated Debug app}"
: "${TANGENT_REPLICA:?Use a throwaway replica}"
[[ "$TANGENT_REPLICA" == */.dev/* && "${TANGENT_SERVER:-}" == http://127.0.0.1:* && "$TANGENT_SERVER" != http://127.0.0.1:7878 ]] ||
    { echo 'Requires an isolated demo workspace' >&2; exit 2; }
ctl() { tools/tangentctl "$@"; }
expect() {
    local actual
    actual=$(ctl "$1")
    [[ "$actual" == "$2" ]] || { echo "$1 expected $2, got $actual" >&2; exit 1; }
}
shot() {
    if [[ -n "${MENU_SHOTS:-}" ]]; then ctl 'wait 160' "selfshot $MENU_SHOTS/$1.png"; fi
}
ctl 'agent-window 1450x970' 'go TNG' 'layout list' 'wait 650'
expect 'context-click 78 109' ok
ctl 'key up'
expect context-info '184x229 Open in new tab'
shot inbox
ctl 'picker-click 166 206'
expect context-info '184x229 Badge|176x185 Default (Count)'
shot badge
ctl 'key down' 'key down' 'key enter' 'wait 200'
expect context-info closed
expect 'sidebar-menu 78 109|Badge' 'Default (Count)|Count|*Dot|None|Include in count'
ctl 'context-click 78 196' 'picker-click 156 296'
expect copied "ok tangent://sidebar/documents?server=${TANGENT_SERVER#http://}"
ctl 'context-click 78 196' 'picker-click 565 477'
expect context-info closed
ctl 'context-click 78 196' 'key down' 'key right'
expect context-info '184x153 Visibility|172x109 Always show'
shot visibility
ctl 'key left' 'key esc' 'wait 180' 'context-click 541 178' 'key down'
expect context-info '250x593 Status…'
shot list
ctl 'key enter' 'wait 280'
[[ $(ctl picker-info) == 'status|Triage|'* ]]
ctl 'key esc' 'layout board' 'wait 650' 'context-click 316 233' 'key down' 'key down'
expect context-info '250x593 Assignee…'
shot card
ctl 'key esc' 'layout list' 'wait 600' 'agent-window 960x600' 'wait 510' 'context-click 886 187' 'key up'
expect context-info '250x588 Delete issue'
shot edge
ctl 'key esc' 'agent-window 1450x970' 'wait 650' composer-new 'title Context demo' composer-save-draft 'wait 850'
expect 'context-click 78 282' ok
ctl 'key up' 'wait 230'
expect context-info '184x229 Open in new tab'
shot drafts
ctl 'key esc'
expect drafts '1. issue Context demo'
echo 'PASS: sidebar, nested choices, target, dismissal, list, board, short window and drafts'
