#!/bin/bash
# Debug app launched through tangentctl against a fresh demo. Menu commands
# operate inside AppKit and use the automation build's recording pasteboard.
set -euo pipefail
: "${TANGENT_AUTOMATION_PORT:?Use an isolated app port}"
: "${TANGENT_REPLICA:?Use a disposable demo replica}"
[[ "$TANGENT_REPLICA" == */.dev/* && "${TANGENT_SERVER:-}" == http://127.0.0.1:* && "$TANGENT_SERVER" != http://127.0.0.1:7878 ]] ||
    { echo 'Requires a disposable demo workspace' >&2; exit 2; }
sidebar_ctl() { tools/tangentctl "$@"; }
sidebar_expect() {
    local actual
    actual=$(sidebar_ctl "$1")
    [[ "$actual" == "$2" ]] || { echo "$1 expected $2, got $actual" >&2; exit 1; }
}
sidebar_ctl 'agent-window 1450x970' 'go TNG' 'wait 620' >/dev/null
sidebar_expect sidebar-order-test ok
sidebar_expect 'sidebar-menu 78 109' 'Mark all as read|Visibility|Badge|Customize sidebar…|Copy link|Open in new tab'
sidebar_expect 'sidebar-menu 78 196' 'Visibility|Customize sidebar…|Copy link|Open in new tab'
sidebar_expect 'sidebar-menu 78 109|Badge|Include in count' '*All unread|Priority unread'
sidebar_expect 'sidebar-menu 78 109|Badge|Dot' ok
sidebar_ctl 'wait 300' >/dev/null
sidebar_expect 'sidebar-menu 78 109|Badge' 'Default (Count)|Count|*Dot|None|Include in count'
sidebar_expect 'sidebar-menu 78 196|Copy link' ok
sidebar_ctl 'wait 180' >/dev/null
sidebar_expect copied "ok tangent://sidebar/documents?server=${TANGENT_SERVER#http://}"
before=$(sidebar_ctl dtabs)
sidebar_expect 'sidebar-menu 78 196|Open in new tab' ok
sidebar_ctl 'wait 320' >/dev/null
sidebar_expect dtabs "${before/|\*|/|-|}"$'\n2|*|-|Documents|back 0|forward 0'
sidebar_expect 'sidebar-menu 78 663|Copy link' ok
sidebar_ctl 'wait 180' >/dev/null
link=$(sidebar_ctl copied)
[[ "$link" == 'ok tangent://sidebar/issues?team='*"&server=${TANGENT_SERVER#http://}" ]]
sidebar_ctl "launch-link ${link#ok }" 'wait 320' >/dev/null
[[ $(sidebar_ctl dtabs) == *'2|*|-|Issues|back 1|forward 0' ]]
sidebar_expect 'sidebar-menu 78 254|Visibility|Move to More' ok
sidebar_ctl 'wait 300' >/dev/null
sidebar_expect 'sidebar-menu 78 196|Customize sidebar…' ok
sidebar_ctl 'wait 450' >/dev/null
echo 'PASS: native sidebar menus, badge choices, order persistence, page links, tab history, More and customization'
