import Foundation
import Testing
@testable import TangentKit

// DIR-109: what Settings › Integrations › Clockify reads from `GET|POST /api/integrations/clockify`
// (shape from server/src/clockify.rs `summary`), and the Clockify attachment it leaves on an issue.

@Test func clockifyStatusDecodesAConnectAnswer() throws {
    let served = """
    {"connected": true, "issues": 2,
     "connection": {"id": "c1", "provider": "clockify", "user_id": null, "scope": "workspace", "account": "Acme Studio", "status": "active",
                    "last_error": null, "last_error_at": null, "last_success_at": "2026-12-09T10:00:00.000Z", "has_credentials": true},
     "sync": {"entries": 208, "matched": 3, "issues": 2}}
    """
    let s = try ClockifyStatus.decode(Data(served.utf8))
    #expect(s.connected && s.account == "Acme Studio" && s.status == "active")
    #expect(s.lastSync == .init(entries: 208, matched: 3, issues: 2))
    #expect(s.summary == "Hours on 2 issues · last sync read 208 entries, 3 named an issue")
}

@Test func clockifyStatusShowsNotConnectedAndErrors() throws {
    let off = try ClockifyStatus.decode(Data(#"{"connected": false, "connection": null, "issues": 0}"#.utf8))
    #expect(!off.connected && off.account == nil && off.summary == "Hours on 0 issues")
    let failing = try ClockifyStatus.decode(Data(#"{"connected": true, "issues": 1, "connection": {"account": "Acme", "status": "error", "last_error": "HTTP 401 after 1 attempt(s)"}}"#.utf8))
    #expect(failing.summary == "Sync failed: HTTP 401 after 1 attempt(s)")
}

@Test func clockifyAttachmentShowsHoursAndPeople() throws {
    // The attachment the connector writes: subtitle with the total, attributes per person.
    let a = try #require(Attachment(row: ["id": "a1", "issue_id": "i1", "kind": "link", "title": "Clockify", "subtitle": "2h 15m logged", "source": "clockify",
                                          "url": "https://app.clockify.me/reports/detailed?description=TNG-1",
                                          "metadata": ["attributes": [["name": "Total", "value": "2h 15m"], ["name": "Ada Admin", "value": "1h 30m"]]]]))
    #expect(a.click == .showDetail)
    #expect(a.detail.attributes.map(\.name) == ["Total", "Ada Admin"])
    #expect(a.detail.attributes.last?.value == "1h 30m")
}

/// Wave 14 defects (DIR-109): the section asks for the connection only when this person may
/// manage integrations (the server refuses everyone else), and a revoked key reads as the
/// server's status-only reason.
@Test func clockifySectionLoadsOnlyForPeopleWhoManageIntegrations() throws {
    func person(_ role: String, active: Bool = true) -> User {
        User(row: ["id": .string(role), "name": .string(role), "role": .string(role), "active": .bool(active), "kind": .string("person")])!
    }
    let adminsOnly = try JSONDecoder().decode(MemberAdminAPI.Permissions.self, from: Data("""
    {"permissions":{"manage_integrations":"admin"},"editable":[],"allowed":{},"keys":[]}
    """.utf8))
    #expect(ClockifyRules.mayManage(me: person("member"), permissions: nil), "members manage integrations by default")
    #expect(!ClockifyRules.mayManage(me: person("member"), permissions: adminsOnly))
    #expect(ClockifyRules.mayManage(me: person("admin"), permissions: adminsOnly))
    #expect(!ClockifyRules.mayManage(me: person("guest"), permissions: nil))
    #expect(!ClockifyRules.mayManage(me: person("admin", active: false), permissions: nil))
    #expect(!ClockifyRules.mayManage(me: nil, permissions: nil))
    let revoked = try ClockifyStatus.decode(Data(#"{"connected": true, "issues": 1, "connection": {"account": "Acme", "status": "error", "last_error": "Clockify refused the API key (HTTP 401): it may have been revoked or lost access to the workspace. Connect again with a new key"}}"#.utf8))
    #expect(revoked.summary.hasPrefix("Sync failed: Clockify refused the API key (HTTP 401)"))
}
