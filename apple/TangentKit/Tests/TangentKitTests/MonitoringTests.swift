import Foundation
import Testing
@testable import TangentKit

// INT-45: the Sentry display property marks issues that link a Sentry issue and opens it. And
// the monitoring connectors' settings decode from `GET /api/monitoring`.

@MainActor
private func sentryFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 3]],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "ZeroDivisionError in compute_tax", "state_id": "s-todo", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Slow reports", "state_id": "s-todo", "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Dark mode", "state_id": "s-todo", "label_ids": []],
        ],
        "attachments": [
            ["id": "a1", "issue_id": "i1", "kind": "link", "url": "https://acme.sentry.io/issues/2/", "source": "sentry", "external_id": "2", "metadata": [:], "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "a0", "issue_id": "i1", "kind": "link", "url": "https://acme.sentry.io/issues/1/", "source": "sentry", "external_id": "1", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "a2", "issue_id": "i2", "kind": "link", "url": "https://app.honeybadger.io/projects/1/faults/2", "source": "honeybadger", "external_id": "1/2", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func sentryIndicatorFollowsSentryLinks() throws {
    let ws = try sentryFixture()
    // The oldest Sentry link is the one the icon opens; other sources don't count.
    #expect(ws.sentryLink("i1") == "https://acme.sentry.io/issues/1/")
    #expect(ws.sentryLink("i2") == nil)
    #expect(ws.sentryLink("i3") == nil)
    #expect(DisplayField.sentry.title == "Sentry")
    #expect(!DisplayField.defaults.contains(.sentry), "optional")
    // A saved view's display options keep the property.
    var d = DisplayOptions()
    d.fields.append(.sentry)
    let back = try JSONDecoder().decode(DisplayOptions.self, from: try JSONEncoder().encode(d))
    #expect(back.fields.contains(.sentry))
    #expect(LinkSource.name("honeybadger") == "Honeybadger")
    #expect(LinkSource.name("nightwatch") == "Laravel Nightwatch")
}

@Test func monitoringVendorsDecode() throws {
    let json = """
    {"vendors": [
      {"id": "sentry", "name": "Sentry", "noun": "issue", "connected": true, "links": 3,
       "connection": {"account": "acme", "status": "active"}, "settings": {"sync_status": true, "sync_comments": true},
       "has_settings": false, "writes": ["resolve", "assign", "link", "unlink"],
       "fields": [{"key": "organization", "label": "Organization slug", "required": true, "secret": false}],
       "inbound_adapter": null,
       "sentry": {"webhook_url": "https://t.example/api/sentry/webhook", "schema_url": "https://t.example/api/sentry/schema", "organization": "acme", "installation": "inst-1"}},
      {"id": "rollbar", "name": "Rollbar", "noun": "item", "connected": true, "links": 1,
       "connection": {"account": "Rollbar project", "status": "error", "last_error": "HTTP 401 after 1 attempt(s): the credentials were refused"},
       "settings": {"sync_status": false, "sync_comments": true}, "has_settings": true, "writes": ["resolve", "reopen", "cancel"],
       "fields": [{"key": "access_token", "label": "Project access token (write scope)", "required": true, "secret": true}], "inbound_adapter": "rollbar"},
      {"id": "nightwatch", "name": "Laravel Nightwatch", "noun": "issue", "connected": false, "links": 0, "connection": null,
       "settings": {"sync_status": true, "sync_comments": true}, "has_settings": false, "writes": [], "fields": [], "inbound_adapter": "nightwatch"}
    ]}
    """
    let list = try MonitoringVendor.decodeList(Data(json.utf8))
    #expect(list.map(\.id) == ["sentry", "rollbar", "nightwatch"])
    #expect(list[0].summary == "acme · 3 linked issues")
    #expect(list[0].webhookURL == "https://t.example/api/sentry/webhook")
    #expect(list[0].writesLine == "Resolves, syncs the assignee by email and shows links in Sentry")
    #expect(list[1].summary == "Rollbar project · HTTP 401 after 1 attempt(s): the credentials were refused · 1 linked issue")
    #expect(list[1].writesLine == "Resolves, reopens and mutes")
    #expect(!list[1].syncStatus && list[1].fields[0].secret)
    #expect(list[2].summary == "Files issues through an inbound address")
    #expect(list[2].writesLine == "Nothing is written back to Laravel Nightwatch")
}

@Test func spikeSyncShowsIssueAndCommentConsent() throws {
    let json = """
    {"id":"spike","name":"Spike","connected":true,"synced_issue":"TNG-15","links":1,
     "settings":{"sync_status":true,"sync_comments":false},"writes":["resolve","start","comment"]}
    """
    let vendor = try #require(MonitoringVendor.decodeList(Data(json.utf8)).first)
    #expect(vendor.syncedIssue == "TNG-15")
    #expect(vendor.writesLine == "Resolves, acknowledges and copies comments")
    #expect(vendor.syncStatus && !vendor.syncComments)
}
