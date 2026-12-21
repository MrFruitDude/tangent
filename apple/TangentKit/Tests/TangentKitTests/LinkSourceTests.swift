import Foundation
import Testing
@testable import TangentKit

// INT-52: filter any view to issues linked from a support desk, chat or other product, by the
// `source` the server gives each external link.

@MainActor
private func linkFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core", "issue_seq": 4]],
        "workflow_states": [["id": "s-todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "Refund button missing", "state_id": "s-todo", "label_ids": []],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Login loop", "state_id": "s-todo", "label_ids": []],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Dark mode", "state_id": "s-todo", "label_ids": []],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Crash on launch", "state_id": "s-todo", "label_ids": []],
        ],
        "attachments": [
            ["id": "a1", "issue_id": "i1", "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/4512", "source": "zendesk", "external_id": "4512", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "a2", "issue_id": "i1", "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/4513", "source": "zendesk", "external_id": "4513", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "a3", "issue_id": "i2", "kind": "link", "url": "https://app.intercom.com/a/inbox/1", "source": "intercom", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "a4", "issue_id": "i2", "kind": "link", "url": "https://discord.com/channels/1/2/3", "source": "discord", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            // A plain link and a file have no source.
            ["id": "a5", "issue_id": "i3", "kind": "link", "url": "https://example.com/spec", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
            ["id": "a6", "issue_id": "i4", "kind": "pull_request", "url": "https://github.com/acme/app/pull/9", "source": "github", "metadata": [:], "created_at": "2026-12-01T00:00:00.000Z"],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func issuesFilterByLinkedSource() throws {
    let ws = try linkFixture()
    #expect(ws.attachments["a1"]?.source == "zendesk")
    #expect(ws.attachments["a1"]?.externalId == "4512")
    #expect(ws.attachments["a5"]?.source == nil)
    func ids(_ c: FilterCondition) -> [String] {
        ws.issues.values.filter { ViewFilter(conditions: [c]).matches($0, in: ws) }.map(\.id).sorted()
    }
    #expect(ids(FilterCondition(.source, .in, ["zendesk"])) == ["i1"])
    #expect(ids(FilterCondition(.source, .in, ["zendesk", "intercom", "front", "discord"])) == ["i1", "i2"])
    #expect(ids(FilterCondition(.source, .includesAll, ["intercom", "discord"])) == ["i2"])
    #expect(ids(FilterCondition(.source, .notIn, ["zendesk"])) == ["i2", "i3", "i4"])
    #expect(ids(FilterCondition(.source, .empty)) == ["i3"])
    #expect(ids(FilterCondition(.source, .notEmpty)) == ["i1", "i2", "i4"])
    #expect(ids(FilterCondition(.source, .in, ["github", nil])) == ["i3", "i4"])
    #expect(FilterCondition.Field.source.isMultiValue)
    #expect(ViewFilter.ops(for: .source).contains(.includesAll))

    // The condition round-trips through a saved view's JSON as `"field": "source"`.
    let saved = ViewFilter(conditions: [FilterCondition(.source, .in, ["zendesk"])])
    let json = String(decoding: try JSONEncoder().encode(saved), as: UTF8.self)
    #expect(json.contains("\"field\":\"source\""))
    #expect(try JSONDecoder().decode(ViewFilter.self, from: Data(json.utf8)) == saved)

    // The menu offers the support sources first, then others present, by name.
    #expect(ws.filterableLinkSources() == ["zendesk", "intercom", "front", "discord", "slack", "github"])
    #expect(LinkSource.name("helpscout") == "Help Scout")
    #expect(LinkSource.name("pylon") == "Pylon" && LinkSource.name("happyfox") == "HappyFox")
    #expect(LinkSource.name("acme-desk") == "acme-desk")
}

@MainActor @Test func linkSourceFilterFollowsNewLinks() throws {
    let ws = try linkFixture()
    let zendesk = ViewFilter(conditions: [FilterCondition(.source, .in, ["zendesk"])])
    #expect(ws.issues.values.filter { zendesk.matches($0, in: ws) }.map(\.id) == ["i1"])
    // A ticket linked on another device arrives as an op; the filter sees it at once.
    ws.apply(ops: [Op(seq: 2, entity: "attachments", id: "a7", kind: "upsert", data: [
        "id": "a7", "issue_id": "i3", "kind": "link", "url": "https://acme.zendesk.com/agent/tickets/9",
        "source": "zendesk", "external_id": "9", "metadata": [:], "created_at": "2026-12-02T00:00:00.000Z",
    ])])
    #expect(ws.issues.values.filter { zendesk.matches($0, in: ws) }.map(\.id).sorted() == ["i1", "i3"])
    // And a removed link takes the issue out again.
    ws.apply(ops: [Op(seq: 3, entity: "attachments", id: "a1", kind: "delete", data: nil),
                   Op(seq: 4, entity: "attachments", id: "a2", kind: "delete", data: nil)])
    #expect(ws.issues.values.filter { zendesk.matches($0, in: ws) }.map(\.id) == ["i3"])
}
