#!/bin/sh
# Seed an attachment with rich metadata (API-25) on an issue, through the GraphQL API,
# the way a support-desk integration would: a detail sheet (attributes and messages) and a
# subtitle with a relative date.
#
#   tools/seed/attachment-detail.sh <server-url> <token> [issue, default TNG-1]
#
# <token> is a personal API key or a native token (the evidence server's is tangent_dev_token).
set -eu
SERVER="$1"; TOKEN="$2"; ISSUE="${3:-TNG-1}"
ago() { date -u -v-"$1" +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u -d "-$2" +%Y-%m-%dT%H:%M:%SZ; }
H5=$(ago 5H "5 hours"); D2=$(ago 2d "2 days"); D1=$(ago 1d "1 day"); H6=$(ago 6H "6 hours")
QUERY='mutation($i: AttachmentCreateInput!) { attachmentCreate(input: $i) { success attachment { id title subtitle } } }'
BODY=$(cat <<JSON
{"query": "$QUERY", "variables": {"i": {
  "issueId": "$ISSUE",
  "url": "https://support.example.com/tickets/4821",
  "title": "Support ticket #4821",
  "subtitle": "Waiting on customer · updated {{date:$H5}}",
  "metadata": {
    "attributes": [
      {"name": "Status", "value": "Waiting on customer"},
      {"name": "Priority", "value": "High"},
      {"name": "Plan", "value": "Business"},
      {"name": "Seats", "value": 42}
    ],
    "messages": [
      {"subject": "Export fails on large projects", "body": "Exporting a project with more than 500 issues stops at 80%.", "author": "Dana Ortiz", "timestamp": "$D2"},
      {"body": "Thanks Dana, we can reproduce it and are looking into it.", "author": "Support", "timestamp": "$D1"},
      {"body": "Any update? Our quarterly report depends on it.", "author": "Dana Ortiz", "timestamp": "$H6"}
    ]
  }
}}}
JSON
)
curl -sS -X POST "$SERVER/graphql" -H 'Content-Type: application/json' -H "Authorization: $TOKEN" --data "$BODY"
echo
