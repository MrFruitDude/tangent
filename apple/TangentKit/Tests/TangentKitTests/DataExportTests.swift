import Foundation
import Testing
@testable import TangentKit

// Google Sheets export (INT-67, INT-68, INT-69) and the Airbyte source's key (INT-80), as
// Settings › Integrations shows them (server/src/google_sheets.rs, server/src/airbyte.rs).

@Test func googleSheetsStatusDecodesSheetsAndSwitches() throws {
    let served = """
    {"configured": true, "connected": true, "account": "ada@example.com",
     "connection": {"id": "c1", "provider": "google-sheets", "account": "ada@example.com", "status": "active", "last_error": null},
     "redirect_uri": "http://127.0.0.1:8021/api/integrations/google-sheets/callback",
     "settings": {"projects": true, "initiatives": false},
     "sheets": [
       {"kind": "issues", "title": "Tangent Issues", "enabled": true, "spreadsheet_id": "s1", "url": "https://docs.google.com/spreadsheets/d/s1/edit", "rows": 1204, "updated_at": "2030-01-16T10:00:00.000Z"},
       {"kind": "projects", "title": "Tangent Projects", "enabled": true, "spreadsheet_id": null, "url": null, "rows": 0, "updated_at": null}
     ],
     "last_sync_at": "2030-01-16T10:00:00.000Z", "next_sync_at": "2030-01-16T11:00:00.000Z", "last_error": null,
     "sync": {"sheets": [{"kind": "issues", "rows": 1204, "created": false}]}}
    """
    let s = try GoogleSheetsStatus.decode(Data(served.utf8))
    #expect(s.configured && s.connected && s.account == "ada@example.com")
    #expect(s.projects && !s.initiatives)
    #expect(s.sheets.map(\.title) == ["Tangent Issues", "Tangent Projects"])
    #expect(s.sheets[0].url?.absoluteString == "https://docs.google.com/spreadsheets/d/s1/edit")
    #expect(s.sheets[0].rowsLine == "1,204 issues")
    #expect(s.sheets[1].rowsLine == "Created on the next update")
    #expect(s.lastSyncAt != nil && s.nextSyncAt != nil)
    #expect(s.summary == "Updated every hour when something changes")
    #expect(s.lastSync == [.init(kind: "issues", rows: 1204, created: false)])
    #expect(GoogleSheetsStatus.updatedNotice(s.lastSync ?? []) == "Google Sheets updated: 1,204 issues.")
}

@Test func googleSheetsStatusSaysWhyNothingHappens() throws {
    let off = try GoogleSheetsStatus.decode(Data(#"{"configured": false, "connected": false, "settings": {}, "sheets": []}"#.utf8))
    #expect(!off.connected && off.summary == "The server has no Google OAuth client yet")
    let notYet = try GoogleSheetsStatus.decode(Data(#"{"configured": true, "connected": false, "settings": {}, "sheets": []}"#.utf8))
    #expect(notYet.summary == "Not connected")
    let failing = try GoogleSheetsStatus.decode(Data(#"{"configured": true, "connected": true, "account": "a@b.c", "settings": {}, "sheets": [], "last_error": "Google is limiting requests (HTTP 429)"}"#.utf8))
    #expect(failing.summary == "Last update failed: Google is limiting requests (HTTP 429)")
    #expect(GoogleSheetsStatus.updatedNotice([.init(kind: "issues", rows: 1, created: false), .init(kind: "projects", rows: 3, created: true), .init(kind: "initiatives", rows: 2, created: false)])
        == "Google Sheets updated: 1 issue, 3 projects, 2 initiatives.")
}

@Test func googleSheetsAndAirbyteRules() {
    func user(_ role: String) -> User { User(row: ["id": .string("u"), "name": .string("U"), "role": .string(role), "active": .bool(true), "kind": .string("person")])! }
    #expect(!GoogleSheetsRules.mayManage(me: user("admin")), "MEM-07: the Sheets sync is a workspace export, owners only")
    #expect(GoogleSheetsRules.mayManage(me: user("owner")))
    #expect(!GoogleSheetsRules.mayManage(me: user("member")))
    #expect(!GoogleSheetsRules.mayManage(me: nil))
    #expect(AirbyteRules.mayTurnOn(me: user("owner")))
    #expect(!AirbyteRules.mayTurnOn(me: user("admin")))
}

@Test func airbyteStatusDecodesTheKeyOnce() throws {
    let on = try AirbyteStatus.decode(Data(#"{"enabled": true, "key": {"id": "k1", "createdAt": "2030-01-16T10:00:00.000Z", "userId": "u1", "userName": "Olga Owner"}, "graphqlUrl": "http://x/graphql", "apiKey": "tangent_api_123", "regenerated": false}"#.utf8))
    #expect(on.enabled && on.apiKey == "tangent_api_123" && on.keyOwner == "Olga Owner")
    #expect(on.summary == "On · key issued by Olga Owner")
    #expect(on.graphqlURL == "http://x/graphql")
    let off = try AirbyteStatus.decode(Data(#"{"enabled": false, "key": null, "graphqlUrl": "http://x/graphql"}"#.utf8))
    #expect(!off.enabled && off.apiKey == nil && off.summary == "Off")
}
