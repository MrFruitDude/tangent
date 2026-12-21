import Foundation
import Testing
@testable import TangentKit

/// Three issues; i1 links one Salesforce case, i2 two, i3 a Zendesk ticket only, as the server
/// sends the links (`metadata.case`, server/src/support/salesforce.rs).
@MainActor
private func casesFixture() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    func issue(_ id: String, _ n: Int) -> Row {
        ["id": .string(id), "team_id": "t1", "number": .number(Double(n)), "title": .string("Issue \(n)"), "state_id": "s1", "priority": 0, "sort_order": .number(Double(n)),
         "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"]
    }
    func link(_ id: String, _ issue: String, _ source: String, _ c: Row?) -> Row {
        var r: Row = ["id": .string(id), "issue_id": .string(issue), "kind": "link", "url": .string("https://acme.my.salesforce.com/lightning/r/Case/\(id)/view"), "source": .string(source), "external_id": .string(id)]
        if let c { r["metadata"] = .object(["case": .object(c)]) }
        return r
    }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "SUP", "name": "Support"]],
        "workflow_states": [["id": "s1", "team_id": "t1", "name": "Triage", "type": "triage", "position": 0]],
        "issues": [issue("i1", 1), issue("i2", 2), issue("i3", 3)],
        "attachments": [
            link("a1", "i1", "salesforce", ["number": "00001026", "status": "Escalated", "priority": "High", "origin": "Phone", "type": "Problem", "reason": "Performance"]),
            link("a2", "i2", "salesforce", ["number": "00001027", "status": "New", "priority": "Low", "origin": "Web", "type": "Question", "reason": .null]),
            link("a3", "i2", "salesforce", ["number": "00001028", "status": "Working", "priority": "Medium", "origin": "Phone"]),
            link("a4", "i3", "zendesk", nil),
        ],
    ], seq: 5)
    return ws
}

@MainActor
private func matching(_ ws: Workspace, _ conditions: [FilterCondition]) -> [String] {
    let f = ViewFilter(conditions: conditions)
    return ws.issues.values.filter { f.matches($0, in: ws, now: Date(), timeZone: .gmt) }.map(\.id).sorted()
}

@MainActor @Test func salesforceCasePropertiesFilterIssues() throws {
    let ws = try casesFixture()
    #expect(ws.hasSalesforceCases)
    #expect(ws.attachments["a1"]?.salesforceCase["origin"] == "Phone")
    #expect(ws.attachments["a4"]?.salesforceCase.isEmpty == true)
    #expect(ws.salesforceCaseValues(.salesforceCaseOrigin, "i2") == ["Phone", "Web"])
    #expect(ws.salesforceCaseValues(.salesforceCaseReason, "i2") == [nil], "a case without a reason has none")
    #expect(matching(ws, [FilterCondition(.salesforceCaseOrigin, .in, ["Phone"])]) == ["i1", "i2"])
    #expect(matching(ws, [FilterCondition(.salesforceCaseOrigin, .notIn, ["Phone"])]) == ["i3"])
    #expect(matching(ws, [FilterCondition(.salesforceCasePriority, .includesAll, ["Low", "Medium"])]) == ["i2"])
    #expect(matching(ws, [FilterCondition(.salesforceCaseStatus, .in, ["Escalated"])]) == ["i1"])
    #expect(matching(ws, [FilterCondition(.salesforceCaseType, .empty)]) == ["i3"])
    #expect(matching(ws, [FilterCondition(.salesforceCaseReason, .notEmpty)]) == ["i1"])
    // The menu offers the values the linked cases hold; the fields are multi-value ("includes").
    #expect(ws.salesforceCaseOptions(.salesforceCaseOrigin) == ["Phone", "Web"])
    #expect(ws.salesforceCaseOptions(.salesforceCasePriority) == ["High", "Low", "Medium"])
    #expect(FilterCondition.Field.salesforceCase.allSatisfy { $0.isMultiValue })
    #expect(FilterCondition.Field.salesforceCaseOrigin.title == "Case origin")
    // The JSON is the server's (server/src/viewfilter.rs).
    let json = String(decoding: try JSONEncoder().encode(FilterCondition(.salesforceCaseOrigin, .in, ["Phone"])), as: UTF8.self)
    #expect(json.contains("\"salesforceCaseOrigin\""))
}

@Test func salesforceConfigDecodesAndBuildsMappingChanges() throws {
    let body = """
    {"restrict_search": true, "reopen_status": "Escalated", "reopen_on_completed": true, "reopen_on_canceled": false, "note_on_closed": true,
     "account_mapping": {"owner": "Owner_Email__c", "tier": null, "status": null, "revenue": "AnnualRevenue", "size": null},
     "case_statuses": ["New", "Working", "Escalated", "Closed"],
     "account_fields": [{"name": "AnnualRevenue", "label": "Annual Revenue", "type": "currency", "fits": ["revenue", "size"]},
                        {"name": "Owner_Email__c", "label": "Owner Email", "type": "email", "fits": ["owner", "tier", "status"]},
                        {"name": "Tier__c", "label": "Tier", "type": "picklist", "fits": ["tier", "status"]}],
     "live_error": null}
    """
    let c = try SalesforceConfig.decode(Data(body.utf8))
    #expect(c.restrictSearch && c.reopenStatus == "Escalated" && c.reopenOnCompleted && !c.reopenOnCanceled && c.noteOnClosed)
    #expect(c.mapping == ["owner": "Owner_Email__c", "revenue": "AnnualRevenue"])
    #expect(c.caseStatuses == ["New", "Working", "Escalated", "Closed"])
    #expect(c.fields(for: "tier").map(\.name) == ["Owner_Email__c", "Tier__c"])
    #expect(c.fields(for: "size").map(\.name) == ["AnnualRevenue"])
    let m = c.mapping(setting: "tier", to: "Tier__c")
    #expect(m["tier"] as? String == "Tier__c" && m["owner"] as? String == "Owner_Email__c")
    #expect(c.mapping(setting: "owner", to: nil)["owner"] is NSNull)
    #expect(c.summary.contains("restrict on · reopen to Escalated (completed on, canceled off) · notes on · mapping owner=Owner_Email__c,revenue=AnnualRevenue"))
}

@Test func salesforceIsASupportProviderWithItsOwnCredentials() {
    #expect(SupportProvider.salesforce.fields.map(\.key) == ["instance_url", "client_id", "client_secret", "app_secret"])
    #expect(SupportProvider.salesforce.noun == "case" && SupportProvider.salesforce.supportsTemplates)
    let s = try? SupportState.decode(Data(#"{"connected": true, "setup": {"component_url": "https://t.example/support/salesforce/component"}}"#.utf8), provider: .salesforce)
    #expect(s?.componentURL == "https://t.example/support/salesforce/component")
}
