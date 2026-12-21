#!/bin/bash
# Use only with a fresh disposable demo server. Keys, clicks and edits are sent
# to the Debug Mac app through tangentctl.
set -euo pipefail
: "${TANGENT_AUTOMATION_PORT:?Use a dedicated demo automation port}"
: "${TANGENT_REPLICA:?Use a throwaway replica}"
[[ "$TANGENT_REPLICA" == */.dev/* && "${TANGENT_SERVER:-}" == http://127.0.0.1:* && "$TANGENT_SERVER" != http://127.0.0.1:7878 ]] ||
    { echo "Requires an isolated demo session" >&2; exit 2; }
ctl() { tools/tangentctl "$@"; }
run() {
    local result
    result=$(ctl "$@" 'wait 200')
    if grep -q '^error' <<<"$result"; then echo "$result" >&2; exit 1; fi
}
expect() {
    local actual
    actual=$(ctl "$1")
    if [[ "$actual" != "$2" ]]; then
        printf '%s expected %s, got %s\n' "$1" "$2" "$actual" >&2
        exit 1
    fi
}
run 'agent-window 1728x1084' 'go TNG' 'layout list' 'wait 500'
original=$(ctl 'picker-value TNG-1')
[[ "$original" == 'In Progress|High|'* ]] || { echo "Expected fresh demo TNG-1" >&2; exit 1; }
run 'point-click TNG-1|status'
expect picker-info 'status|Triage|Backlog|Todo|In Progress|In Review|Done|Canceled|Duplicate'
run 'key down' 'wait 160' 'key enter'
expect picker-info closed
expect 'picker-value TNG-1' "${original/In Progress/In Review}"
run 'point-click TNG-1|status' 'palette-type Prog'
expect picker-info 'status|In Progress'
run 'key enter'
expect 'picker-value TNG-1' "$original"
run 'point-click TNG-1|priority'
expect picker-info 'priority|No priority|Urgent|High|Medium|Low'
run 'palette-pick 1'
expect 'picker-value TNG-1' "${original/High/Urgent}"
run 'point-click TNG-1|priority' 'palette-pick 2'
expect 'picker-value TNG-1' "$original"
run 'point-click TNG-1|assignee'
[[ $(ctl picker-info) == 'assignee|No assignee|'* ]]
run 'key esc' 'focus TNG-1' 'key shift+d' 'wait 260' 'palette-type 24h'
[[ $(ctl picker-info) == 'dueDate|Due '* ]]
run 'key esc' 'key shift+d' 'wait 260' 'palette-pick Custom…'
expect picker-info calendar
run 'palette-type 2028-02-30' 'wait 150' 'palette-enter'
expect picker-info calendar
run 'palette-type 2028-02-29'
expect 'picker-value TNG-1' "$original"
run 'palette-pick cancel'
expect picker-info closed
expect 'picker-value TNG-1' "$original"
run 'key shift+d' 'wait 260' 'palette-pick Custom…' 'wait 260' 'palette-type 2028-02-29' 'wait 150' 'palette-pick save'
expect picker-info closed
expect 'picker-value TNG-1' "In Progress|High|2028-02-29|${original##*|}"
run 'key shift+d' 'wait 260' 'palette-pick Remove due date'
expect 'picker-value TNG-1' "In Progress|High|-|${original##*|}"
run 'key shift+d' 'wait 260' "palette-type $(cut -d'|' -f3 <<<"$original")" 'wait 230' 'key enter'
expect 'picker-value TNG-1' "$original"
run 'layout board' 'wait 420' 'picker-click 316 233'
[[ $(ctl picker-info) == 'status|'* ]]
run 'key esc' 'layout list' 'click TNG-1' 'wait 400' 'picker-click 1511 181'
[[ $(ctl picker-info) == 'status|'* ]]
run 'key esc' 'wait 180' 'picker-click 1490 341'
[[ $(ctl picker-info) == 'dueDate|Custom…|'* ]]
run 'key esc' 'wait 170' 'key esc' 'wait 240' 'key c' 'wait 480' 'picker-click 566 339'
[[ $(ctl picker-info) == 'status|'* ]]
run 'palette-pick Done'
expect picker-info closed
expect 'picker-value TNG-1' "$original"
run 'key esc'
echo 'PASS: issue property hits, search, workflow order, arrow keys, priority, date validation, cancel, save, clear and draft isolation'
