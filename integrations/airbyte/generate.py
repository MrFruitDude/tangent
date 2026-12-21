#!/usr/bin/env python3
"""Writes manifest.yaml, the Airbyte declarative source for Tangent, from the stream table below.

Run `python3 -I integrations/airbyte/generate.py` after changing a stream; the server test
`server/tests/airbyte.rs` reads the generated manifest and runs every stream against a test
server, so a field Tangent's GraphQL API doesn't answer fails there.

The manifest is written as JSON, which is valid YAML: Airbyte's Connector Builder imports it as
is, and the test reads it without a YAML parser. Every stream is spelled out in full (no `$ref`)
so what Airbyte runs is what the file shows.
"""

import json
import os

REF = {"type": ["null", "object"], "properties": {"id": {"type": "string"}}}
S = {"type": ["null", "string"]}
N = {"type": ["null", "number"]}
B = {"type": ["null", "boolean"]}
O = {"type": ["null", "object"]}
A = {"type": ["null", "array"], "items": {"type": "string"}}
T = {"type": ["null", "string"], "format": "date-time"}

# (stream, GraphQL root field, selection with its JSON schema, nested path below each root node
# or None). Field names follow the GraphQL schema, so a stream reads
# the same from either.
STREAMS = [
    ("teams", "teams", {"id": S, "name": S, "key": S, "description": S, "private": B, "timezone": S, "createdAt": T, "updatedAt": T, "archivedAt": T}, None),
    ("team_keys", "teams", {"id": S, "key": S, "name": S}, None),
    ("team_memberships", "teamMemberships", {"id": S, "owner": B, "createdAt": T, "updatedAt": T, "team": REF, "user": REF}, None),
    ("users", "users", {"id": S, "name": S, "displayName": S, "email": S, "active": B, "admin": B, "guest": B, "createdAt": T, "updatedAt": T}, None),
    ("workflow_states", "workflowStates", {"id": S, "name": S, "type": S, "color": S, "position": N, "createdAt": T, "updatedAt": T, "team": REF}, None),
    ("issue_labels", "issueLabels", {"id": S, "name": S, "color": S, "description": S, "createdAt": T, "updatedAt": T, "team": REF, "parent": REF}, None),
    ("cycles", "cycles", {"id": S, "number": N, "name": S, "startsAt": T, "endsAt": T, "completedAt": T, "createdAt": T, "updatedAt": T, "team": REF}, None),
    ("projects", "projects", {"id": S, "name": S, "description": S, "url": S, "priority": N, "health": S, "startDate": S, "targetDate": S, "createdAt": T, "updatedAt": T, "startedAt": T, "completedAt": T, "canceledAt": T, "archivedAt": T, "status": {"type": ["null", "object"], "properties": {"id": S, "name": S, "type": S}}, "lead": REF, "creator": REF}, None),
    ("project_milestones", "projectMilestones", {"id": S, "name": S, "description": S, "targetDate": S, "sortOrder": N, "createdAt": T, "updatedAt": T, "project": REF}, None),
    ("project_updates", "projectUpdates", {"id": S, "body": S, "health": S, "url": S, "createdAt": T, "updatedAt": T, "editedAt": T, "project": REF, "user": REF}, None),
    ("project_links", "projects", {"id": S, "label": S, "url": S, "sortOrder": N, "createdAt": T, "updatedAt": T, "project": REF}, "externalLinks"),
    ("initiatives", "initiatives", {"id": S, "name": S, "description": S, "status": S, "targetDate": S, "url": S, "createdAt": T, "updatedAt": T, "startedAt": T, "completedAt": T, "owner": REF, "creator": REF}, None),
    ("issues", "issues", {"id": S, "identifier": S, "number": N, "title": S, "description": S, "priority": N, "estimate": N, "dueDate": S, "url": S, "labelIds": A, "createdAt": T, "updatedAt": T, "startedAt": T, "completedAt": T, "canceledAt": T, "archivedAt": T, "team": REF, "state": REF, "assignee": REF, "creator": REF, "project": REF, "projectMilestone": REF, "cycle": REF, "parent": REF}, None),
    ("issue_history", "issues", {"id": S, "createdAt": T, "updatedAt": T, "actorId": S, "fromStateId": S, "toStateId": S, "fromAssigneeId": S, "toAssigneeId": S, "fromPriority": N, "toPriority": N, "fromEstimate": N, "toEstimate": N, "fromTitle": S, "toTitle": S, "fromProjectId": S, "toProjectId": S, "fromCycleId": S, "toCycleId": S, "fromParentId": S, "toParentId": S, "fromTeamId": S, "toTeamId": S, "addedLabelIds": A, "removedLabelIds": A, "archived": B, "trashed": B, "issue": REF}, "history"),
    ("issue_relations", "issueRelations", {"id": S, "type": S, "createdAt": T, "updatedAt": T, "issue": REF, "relatedIssue": REF}, None),
    ("comments", "comments", {"id": S, "body": S, "url": S, "createdAt": T, "updatedAt": T, "editedAt": T, "issue": REF, "user": REF, "parent": REF}, None),
    ("attachments", "attachments", {"id": S, "title": S, "subtitle": S, "url": S, "sourceType": S, "metadata": O, "createdAt": T, "updatedAt": T, "issue": REF, "creator": REF}, None),
    ("documents", "documents", {"id": S, "title": S, "icon": S, "url": S, "slugId": S, "createdAt": T, "updatedAt": T, "project": REF, "creator": REF}, None),
    ("document_content", "documents", {"id": S, "content": S, "updatedAt": T}, None),
    ("audit_entries", "auditEntries", {"id": S, "type": S, "actorId": S, "ip": S, "countryCode": S, "metadata": O, "createdAt": T}, None),
]

# Nested connections are read 50 at a time per parent; the parents page normally.
NESTED_FIRST = 50


def selection(fields):
    out = []
    for name, schema in fields.items():
        props = schema.get("properties")
        out.append(f"{name} {{ {' '.join(props)} }}" if props and schema.get("type") != ["null", "array"] else name)
    return " ".join(out)


def schema(fields):
    return {"$schema": "http://json-schema.org/draft-07/schema#", "type": "object", "additionalProperties": True, "properties": fields}


AUTH_FAILED = "Tangent refused the API key: turn the Airbyte export on again in Settings > Integrations > Airbyte and paste the new key."


def requester(query):
    return {
        "type": "HttpRequester",
        "url_base": "{{ config['base_url'].rstrip('/') }}",
        "path": "/graphql",
        "http_method": "POST",
        "authenticator": {
            "type": "ApiKeyAuthenticator",
            "api_token": "{{ config['api_key'] }}",
            "inject_into": {"type": "RequestOption", "inject_into": "header", "field_name": "Authorization"},
        },
        "request_headers": {"Content-Type": "application/json"},
        "request_body_json": {
            "query": query,
            "variables": {
                "first": "{{ config.get('page_size', 50) }}",
                "after": "{{ next_page_token['next_page_token'] if next_page_token else None }}",
            },
        },
        "error_handler": {
            "type": "DefaultErrorHandler",
            "response_filters": [
                {"type": "HttpResponseFilter", "action": "FAIL", "http_codes": [401, 403], "error_message": AUTH_FAILED},
                {"type": "HttpResponseFilter", "action": "FAIL", "predicate": "{{ 'errors' in response and response['errors'][0]['extensions']['code'] == 'AUTHENTICATION_ERROR' }}", "error_message": AUTH_FAILED},
                {"type": "HttpResponseFilter", "action": "FAIL", "predicate": "{{ 'errors' in response }}", "error_message": "Tangent's GraphQL API answered with an error."},
            ],
        },
    }


def stream(name, root, fields, nested):
    if nested:
        inner = selection(fields)
        query = f"query($first: Int, $after: String) {{ {root}(first: $first, after: $after) {{ nodes {{ {nested}(first: {NESTED_FIRST}) {{ nodes {{ {inner} }} }} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        path = ["data", root, "nodes", "*", nested, "nodes", "*"]
    else:
        query = f"query($first: Int, $after: String) {{ {root}(first: $first, after: $after) {{ nodes {{ {selection(fields)} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        path = ["data", root, "nodes"]
    return {
        "type": "DeclarativeStream",
        "name": name,
        "primary_key": ["id"],
        "retriever": {
            "type": "SimpleRetriever",
            "requester": requester(query),
            "record_selector": {"type": "RecordSelector", "extractor": {"type": "DpathExtractor", "field_path": path}},
            "paginator": {
                "type": "DefaultPaginator",
                "pagination_strategy": {
                    "type": "CursorPagination",
                    "cursor_value": f"{{{{ response['data']['{root}']['pageInfo']['endCursor'] }}}}",
                    "stop_condition": f"{{{{ not response['data']['{root}']['pageInfo']['hasNextPage'] }}}}",
                },
            },
        },
        "schema_loader": {"type": "InlineSchemaLoader", "schema": schema(fields)},
    }


def organization():
    fields = {"id": S, "name": S, "urlKey": S, "createdAt": T, "updatedAt": T}
    s = stream("organization", "organization", fields, None)
    q = f"query {{ organization {{ {selection(fields)} }} }}"
    s["retriever"]["requester"]["request_body_json"] = {"query": q}
    s["retriever"]["record_selector"]["extractor"]["field_path"] = ["data", "organization"]
    del s["retriever"]["paginator"]
    return s


def manifest():
    return {
        "version": "6.5.0",
        "type": "DeclarativeSource",
        "description": "Tangent: loads a Tangent workspace's tables (issues, history, projects, cycles, documents, the audit log and more) through its GraphQL API. Full refresh.",
        "check": {"type": "CheckStream", "stream_names": ["organization"]},
        "streams": [organization()] + [stream(*row) for row in STREAMS],
        "spec": {
            "type": "Spec",
            "connection_specification": {
                "$schema": "http://json-schema.org/draft-07/schema#",
                "title": "Tangent",
                "type": "object",
                "required": ["base_url", "api_key"],
                "additionalProperties": True,
                "properties": {
                    "base_url": {"type": "string", "title": "Server URL", "description": "Your Tangent server, e.g. https://tangent.example.com", "order": 0},
                    "api_key": {"type": "string", "title": "API key", "airbyte_secret": True, "description": "The key Settings > Integrations > Airbyte showed when an owner turned the export on.", "order": 1},
                    "page_size": {"type": "integer", "title": "Page size", "default": 50, "minimum": 1, "maximum": 250, "order": 2},
                },
            },
        },
    }


if __name__ == "__main__":
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "manifest.yaml"), "w") as f:
        f.write("# Generated by generate.py; edit the stream table there, not this file.\n")
        f.write("# JSON is YAML: Airbyte's Connector Builder imports this file as it is.\n")
        json.dump(manifest(), f, indent=2)
        f.write("\n")
