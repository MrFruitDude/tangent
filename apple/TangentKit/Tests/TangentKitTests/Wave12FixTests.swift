import Foundation
import Testing
@testable import TangentKit

// Wave 12 fix pass: the client defects the verifiers found. Each test notes what failed before the fix.

private let ts: JSON = "2026-12-01T00:00:00.000Z"

/// Two teams, a project, three customers and their requests, with Maya (u1) a member.
@MainActor
private func customers(me: String = "u1") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u2", "name": "Jonas Weber", "role": "admin", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t2", "key": "SUP", "name": "Support"]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [
            ["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s2", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "s4", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "SSO", "state_id": "s1", "priority": 2, "sort_order": 4, "assignee_id": "u1",
             "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-08T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Exports", "state_id": "s2", "priority": 1, "sort_order": 3, "project_id": "p1",
             "created_at": "2026-12-03T00:00:00.000Z", "updated_at": "2026-12-04T00:00:00.000Z"],
            ["id": "i3", "team_id": "t2", "number": 1, "title": "Digest", "state_id": "s4", "priority": 4, "sort_order": 2,
             "created_at": "2026-12-02T00:00:00.000Z", "updated_at": "2026-12-05T00:00:00.000Z"],
        ],
        "projects": [["id": "p1", "name": "Exports v2", "status": "started", "team_ids": ["t1"], "created_at": ts, "updated_at": ts],
                     ["id": "p2", "name": "Mobile", "status": "planned", "team_ids": ["t1"], "created_at": ts, "updated_at": ts],
                     ["id": "p3", "name": "Quiet", "status": "planned", "team_ids": ["t1"], "created_at": ts, "updated_at": ts]],
        "customer_settings": [["id": "customers", "enabled": true, "revenue_unit": "annual", "default_team_id": "t2", "excluded_domains": [], "excluded_emails": []]],
        "customers": [
            ["id": "acme", "name": "Acme Corp", "domains": ["acme.com"], "external_ids": ["crm-1"], "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "globex", "name": "Globex", "domains": ["globex.io"], "external_ids": [], "created_at": "2026-11-02T00:00:00.000Z"],
            ["id": "initech", "name": "Initech", "domains": [], "external_ids": [], "created_at": "2026-11-03T00:00:00.000Z"],
        ],
        "customer_requests": [
            ["id": "r1", "customer_id": "acme", "issue_id": "i1", "body": "Need SSO", "important": true, "requester_name": "Dana",
             "requester_email": "dana@acme.com", "source_url": "https://help.example.com/1", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r2", "customer_id": "acme", "issue_id": "i2", "body": "Exports please", "created_at": "2026-12-03T00:00:00.000Z"],
            ["id": "r3", "customer_id": "globex", "issue_id": "i2", "body": "Us too", "created_at": "2026-12-04T00:00:00.000Z"],
            ["id": "r4", "customer_id": "acme", "issue_id": "i3", "body": "Weekly digest", "created_at": "2026-12-05T00:00:00.000Z"],
            ["id": "r5", "customer_id": "initech", "project_id": "p2", "body": "An app", "created_at": "2026-12-06T00:00:00.000Z"],
            ["id": "r6", "customer_id": "acme", "issue_id": "i2", "body": "Again", "created_at": "2026-12-07T00:00:00.000Z"],
        ],
    ], seq: 10)
    return ws
}

// MARK: 1. Customer CSV export location

@Test func customerCSVExportsAskWhereToSaveAndAutomationWritesToATemporaryFolder() {
    // Before: `CustomerUI.exportCSV` always wrote to ~/Downloads on the Mac, automated runs too
    // (no destination decision existed; this failed to compile).
    let tmp = URL(fileURLWithPath: "/tmp/run", isDirectory: true)
    #expect(CustomerCSVExport.destination(name: "Acme Corp", automated: false, canAsk: true, temporaryDirectory: tmp)
            == .ask(fileName: "Acme Corp customer requests.csv"))
    let auto = CustomerCSVExport.destination(name: "Acme Corp", automated: true, canAsk: true, temporaryDirectory: tmp)
    #expect(auto == .file(URL(fileURLWithPath: "/tmp/run/tangent-exports/Acme Corp customer requests.csv")))
    // A device without a save panel never writes to Downloads either.
    guard case .file(let url) = CustomerCSVExport.destination(name: "TNG-1", automated: false, canAsk: false, temporaryDirectory: tmp) else {
        Issue.record("expected a file"); return
    }
    #expect(!url.path.contains("Downloads"))
    #expect(CustomerCSVExport.fileName("Q4/Q1: plans") == "Q4-Q1- plans customer requests.csv", "no folder separators in the name")
}

// MARK: 2. Add request with a new issue

@MainActor @Test func aNewIssueFromAnAddRequestKeepsWhoAskedAndGoesInOneBatch() throws {
    let ws = try customers()
    ws.store.clearOutbox()
    // Before: `createIssueWithRequest` took no requester or source (this did not compile), and
    // the sheet's requester name, email and link were dropped; the issue and the request were
    // two separate sends.
    let issue = try #require(ws.createIssueWithRequest(customerId: "globex", title: "Bulk edit", body: "We need it", important: true,
                                                       sourceURL: " https://support.example.com/t/9 ", requesterName: "Lee Park",
                                                       requesterEmail: "lee@globex.io"))
    let out = ws.store.outbox()
    #expect(out.count == 2)
    #expect(out.map(\.entity) == ["issues", "customer_requests"], "the issue first, then the request on it")
    #expect(out[0].batch != nil && out[0].batch == out[1].batch, "one batch: both or neither")
    let req = out[1].data
    #expect(req["issue_id"] == .string(issue))
    #expect(req["requester_name"] == "Lee Park")
    #expect(req["requester_email"] == "lee@globex.io")
    #expect(req["source_url"] == "https://support.example.com/t/9")
    #expect(req["important"] == .bool(true))
    #expect(ws.issues[issue]?.teamId == "t2", "the default team for requests")
    let local = try #require(ws.requests(onIssue: issue).first)
    #expect(local.requesterName == "Lee Park" && local.customerId == "globex")
}

// MARK: 3. Customer logos and editing (CUST-02)

@MainActor @Test func logoTintsComeFromTheCustomerIdAndNamesAndIdsAreEditable() throws {
    let ws = try customers()
    // Before: the tint hashed the name with `% 360` on every step, so a rename changed it and
    // two customers' order in a list didn't matter but the name did (no `logoHue` existed).
    let acme = try #require(ws.customers["acme"])
    #expect(acme.logoHue == Customer.logoHue(id: "acme"))
    #expect(Customer.logoHue(id: "acme") == Customer.logoHue(id: "acme"), "stable")
    #expect(Customer.logoHue(id: "acme") != Customer.logoHue(id: "globex"))
    #expect((0..<1).contains(Customer.logoHue(id: "x")))
    #expect(Customer.logoHue(id: "acme") == Double(Self_fnv("acme") % 360) / 360, "FNV-1a, not Swift's per-launch hash")
    ws.store.clearOutbox()
    #expect(ws.renameCustomer("acme", "  Acme Inc ") == true)
    #expect(ws.store.outbox().last?.data == ["name": "Acme Inc"])
    #expect(ws.customers["acme"]?.logoHue == acme.logoHue, "a rename keeps the tint")
    #expect(ws.renameCustomer("acme", "   ") == false, "a blank name is refused")
    #expect(ws.renameCustomer("acme", "Acme Inc") == false, "unchanged: nothing sent")
    #expect(ws.setCustomerExternalIds("acme", "crm-1, hubspot-77\nzendesk-3") == true)
    #expect(ws.store.outbox().last?.data["external_ids"] == ["crm-1", "hubspot-77", "zendesk-3"])
    #expect(ws.setCustomerExternalIds("acme", "crm-1 hubspot-77 zendesk-3") == false)
    #expect(ws.setCustomerDomains("globex", "globex.io, globex.com") == true)
    ws.setCustomerLogo("acme", url: "/api/files/f1")
    #expect(ws.customers["acme"]?.logoURL == "/api/files/f1")
    ws.setCustomerLogo("acme", url: nil)
    #expect(ws.store.outbox().last?.data == ["logo_url": .null])
    // Images only go up as logos.
    #expect(CustomerLogoUpload.contentType(for: "logo.PNG") == "image/png")
    #expect(CustomerLogoUpload.contentType(for: "a.jpeg") == "image/jpeg")
    #expect(CustomerLogoUpload.contentType(for: "a.webp") == "image/webp")
    #expect(CustomerLogoUpload.contentType(for: "a.pdf") == nil)
    #expect(CustomerLogoUpload.contentType(for: "logo") == nil)
}

/// FNV-1a 64 over UTF-8, written out independently of the kit's.
private func Self_fnv(_ s: String) -> UInt64 {
    var h: UInt64 = 14_695_981_039_346_656_037
    for b in s.utf8 { h ^= UInt64(b); h = h &* 1_099_511_628_211 }
    return h
}

// MARK: 4. Customer page grouping and order (CUST-03)

@MainActor @Test func theCustomerPageGroupsAndOrdersAsChosenAndRemembersItForMe() throws {
    let ws = try customers()
    // Before: only `customerIssueGroups` (status type, then request count) existed; no display
    // options, nothing persisted (this did not compile).
    #expect(ws.customerPageDisplay == CustomerPageDisplay(grouping: .status, ordering: .requests))
    let byStatus = ws.customerIssueSections("acme", display: ws.customerPageDisplay)
    #expect(byStatus.map(\.title) == ["In Progress", "Todo"], "started first; same-named statuses of two teams are one group")
    #expect(byStatus[1].issues.map(\.id) == ["i1", "i3"], "one request each: then by priority")
    let none = ws.customerIssueSections("acme", display: .init(grouping: .none, ordering: .requests))
    #expect(none.single?.issues.map(\.id) == ["i2", "i1", "i3"], "i2 has 3 requests")
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .none, ordering: .priority)).single?.issues.map(\.id) == ["i2", "i1", "i3"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .none, ordering: .updated)).single?.issues.map(\.id) == ["i1", "i3", "i2"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .none, ordering: .created)).single?.issues.map(\.id) == ["i2", "i3", "i1"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .team, ordering: .requests)).map(\.title) == ["Support", "Tangent Core"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .project, ordering: .requests)).map(\.title) == ["Exports v2", "No project"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .assignee, ordering: .requests)).map(\.title) == ["Maya Chen", "No assignee"])
    #expect(ws.customerIssueSections("acme", display: .init(grouping: .priority, ordering: .requests)).map(\.title) == ["Urgent", "High", "Low"])
    // Persisted per person, in my view preferences.
    ws.store.clearOutbox()
    ws.setCustomerPageDisplay(.init(grouping: .project, ordering: .updated))
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "view_preferences" && m.data["view_key"] == "customer-page" && m.data["user_id"] == "u1")
    #expect(ws.customerPageDisplay == CustomerPageDisplay(grouping: .project, ordering: .updated))
    ws.setCustomerPageDisplay(.init(grouping: .project, ordering: .updated))
    #expect(ws.store.outbox().count == 1, "unchanged: nothing sent")
    ws.setCustomerPageDisplay(.init(grouping: .none, ordering: .created))
    #expect(ws.store.outbox().last?.kind == "update")
    // Someone else's choice is theirs.
    ws.meId = "u2"
    #expect(ws.customerPageDisplay == CustomerPageDisplay())
}

private extension Array {
    var single: Element? { count == 1 ? first : nil }
}

// MARK: 5. Editing requests (CUST-08)

@MainActor @Test func editingARequestSendsOnlyWhatChanged() throws {
    let ws = try customers()
    ws.store.clearOutbox()
    // Before: requests could only be flagged or deleted on the Mac (no edit; did not compile).
    #expect(ws.editCustomerRequest("r1", body: "Need SSO with **SAML**\n\n![shot](/api/files/f2)", sourceURL: "https://help.example.com/1",
                                   requesterName: "Dana Ruiz", requesterEmail: "dana@acme.com", customerId: "acme") == nil)
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "customer_requests" && m.kind == "update" && m.id == "r1")
    #expect(m.data == ["body": "Need SSO with **SAML**\n\n![shot](/api/files/f2)", "requester_name": "Dana Ruiz"])
    #expect(ws.customerRequests["r1"]?.requesterName == "Dana Ruiz")
    // Clearing the source and email sends nulls; moving it to another customer.
    #expect(ws.editCustomerRequest("r1", sourceURL: " ", requesterEmail: "", customerId: "globex") == nil)
    #expect(ws.store.outbox().last?.data == ["source_url": .null, "requester_email": .null, "customer_id": "globex"])
    #expect(ws.requests(forCustomer: "globex").contains { $0.id == "r1" })
    // Refusals send nothing.
    let before = ws.store.outbox().count
    #expect(ws.editCustomerRequest("r1", body: "  ") == "A request needs a quote.")
    #expect(ws.editCustomerRequest("r1", sourceURL: "ftp://x") == "The source must be an http or https link.")
    #expect(ws.editCustomerRequest("r1", customerId: "nobody") == "Pick a customer.")
    #expect(ws.editCustomerRequest("r1", requesterName: "Dana Ruiz") == "Nothing changed.")
    #expect(ws.store.outbox().count == before)
}

// MARK: 6. Customer filters and grouping on project views (CUST-17)

@MainActor @Test func projectViewsFilterAndGroupByCustomers() throws {
    let ws = try customers()
    let all = ws.projects.values.sorted { $0.name < $1.name }  // Exports v2, Mobile, Quiet
    // Before: `ProjectCondition.Field` had no `customer` and `ProjectGrouping` no `.customer`
    // (did not compile).
    #expect(ws.projectCustomerIds("p1") == ["acme", "globex"], "requests on its issues count")
    #expect(ws.projectCustomerIds("p2") == ["initech"], "its own requests count")
    #expect(ws.projectCustomerIds("p3").isEmpty)
    func names(_ c: ProjectCondition) -> [String] { ws.projects(all, matching: ProjectFilter(conditions: [c])).map(\.name) }
    #expect(names(ProjectCondition(.customer, .in, ["acme"])) == ["Exports v2"])
    #expect(names(ProjectCondition(.customer, .in, ["initech", "globex"])) == ["Exports v2", "Mobile"])
    #expect(names(ProjectCondition(.customer, .notIn, ["acme"])) == ["Mobile", "Quiet"])
    #expect(names(ProjectCondition(.customer, .empty)) == ["Quiet"])
    #expect(names(ProjectCondition(.customer, .notEmpty)) == ["Exports v2", "Mobile"])
    // A saved filter round-trips.
    let json = ViewJSON.encode(ProjectFilter(conditions: [ProjectCondition(.customer, .in, ["acme"])]))
    #expect(json.contains("\"field\":\"customer\""))
    #expect(ViewJSON.decode(ProjectFilter.self, json)?.conditions.first?.field == .customer)
    let groups = ws.projectGroups(all, by: .customer)
    #expect(groups.map(\.title) == ["Acme Corp", "Globex", "Initech", "No customer"])
    #expect(groups.map { $0.projects.map(\.name) } == [["Exports v2"], ["Exports v2"], ["Mobile"], ["Quiet"]])
    #expect(ProjectCondition.Field.customer.isCustomer && ProjectCondition.Field.customer.title == "Customers")
    // A trashed issue's requests don't count.
    ws.deleteIssues(["i2"])
    #expect(ws.projectCustomerIds("p1").isEmpty)
}

@MainActor @Test func initiativeViewsFilterAndGroupByTheirProjectsCustomers() throws {
    let ws = try customers()
    ws.apply(ops: [
        Op(seq: 11, entity: "initiatives", id: "in1", kind: "upsert", data: ["id": "in1", "name": "Enterprise", "status": "active", "created_at": ts]),
        Op(seq: 12, entity: "initiatives", id: "in2", kind: "upsert", data: ["id": "in2", "name": "Apps", "status": "active", "created_at": ts]),
        Op(seq: 13, entity: "initiatives", id: "in3", kind: "upsert", data: ["id": "in3", "name": "Quiet", "status": "planned", "created_at": ts]),
        Op(seq: 14, entity: "initiative_projects", id: "ip1", kind: "upsert", data: ["id": "ip1", "initiative_id": "in1", "project_id": "p1"]),
        Op(seq: 15, entity: "initiative_projects", id: "ip2", kind: "upsert", data: ["id": "ip2", "initiative_id": "in2", "project_id": "p2"]),
        Op(seq: 16, entity: "initiative_projects", id: "ip3", kind: "upsert", data: ["id": "ip3", "initiative_id": "in2", "project_id": "p1"]),
    ])
    // Before: `InitiativeCondition.Field` and `InitiativeGrouping` had no `customer` (the server's
    // initiative views gained one in the same pass; did not compile).
    #expect(ws.initiativeCustomerIds("in1") == ["acme", "globex"])
    #expect(ws.initiativeCustomerIds("in2") == ["acme", "globex", "initech"])
    #expect(ws.initiativeCustomerIds("in3").isEmpty)
    let all = ws.initiatives.values.sorted { $0.name < $1.name }  // Apps, Enterprise, Quiet
    let f = InitiativeFilter(conditions: [InitiativeCondition(.customer, .in, ["initech"])])
    #expect(ws.initiatives(all, matching: f).map(\.name) == ["Apps"])
    #expect(ws.initiatives(all, matching: InitiativeFilter(conditions: [InitiativeCondition(.customer, .empty)])).map(\.name) == ["Quiet"])
    #expect(ws.initiativesListed(viewId: nil, filter: f, ordering: .manual, reverse: false).map(\.name) == ["Apps"])
    let groups = ws.initiativeGroups(all, by: .customer)
    #expect(groups.map(\.title) == ["Acme Corp", "Globex", "Initech", "No customer"])
    #expect(groups.last?.initiatives.map(\.name) == ["Quiet"])
}

// MARK: 7. Releases

@MainActor
private func releases(role: String = "member") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": .string(role)]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "release_pipelines": [
            ["id": "ios", "name": "iOS", "type": "scheduled", "team_ids": [], "created_at": ts],
            ["id": "old", "name": "Old", "type": "continuous", "team_ids": [], "deleted_at": "2026-12-05T00:00:00.000Z", "created_at": ts],
        ],
        "releases": [
            ["id": "r1", "pipeline_id": "ios", "name": "4.2", "description": "Holiday polish", "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "r2", "pipeline_id": "ios", "name": "4.3", "created_at": "2026-11-02T00:00:00.000Z"],
            ["id": "z1", "pipeline_id": "old", "name": "zz9", "completed_at": "2026-12-04T00:00:00.000Z", "created_at": "2026-12-04T00:00:00.000Z"],
        ],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Crash", "state_id": "s", "sort_order": 1, "created_at": ts]],
        "issue_releases": [["id": "l1", "issue_id": "i1", "release_id": "r1", "created_at": ts],
                           ["id": "l2", "issue_id": "i1", "release_id": "z1", "created_at": ts]],
        "release_notes": [["id": "n1", "pipeline_id": "ios", "content": "- TNG-1 Crash", "release_ids": ["r1"], "generated": true, "created_at": ts]],
    ], seq: 1)
    return ws
}

@MainActor @Test func issuesDontShowReleasesOfDeletedPipelines() throws {
    let ws = try releases()
    // Before: `releases(ofIssue:)` returned ["zz9", "4.2"] and the chip read "zz9", a release of
    // a pipeline in Recently deleted.
    #expect(ws.releases(ofIssue: "i1").map(\.name) == ["4.2"])
    #expect(ws.releaseChip("i1") == "4.2")
    ws.restorePipeline("old")
    #expect(ws.releases(ofIssue: "i1").map(\.name) == ["zz9", "4.2"], "restoring brings them back")
}

@MainActor @Test func deletingAPipelineAsksFirstAndOnlyAdminsManageByDefault() throws {
    let ws = try releases()
    // Before: no confirmation text existed and every non-guest saw Delete (did not compile).
    let prompt = try #require(ws.pipelineDeletePrompt("ios"))
    #expect(prompt.title == "Delete iOS?")
    #expect(prompt.message.contains("2 releases") && prompt.message.contains("30 days"))
    #expect(ws.pipelineDeletePrompt("old") == nil, "already deleted")
    // Who manages pipelines is the workspace permission `manage_release_pipelines` (server
    // members.rs): admins by default; the server's answer for me wins once loaded.
    #expect(ws.canManagePipelines(nil) == false, "a member, permissions not loaded: admins only")
    #expect(try releases(role: "admin").canManagePipelines(nil) == true)
    func perms(_ level: String, allowed: Bool?) throws -> MemberAdminAPI.Permissions {
        let a = allowed.map { #","allowed":{"manage_release_pipelines":\#($0)}"# } ?? #","allowed":{}"#
        return try JSONDecoder().decode(MemberAdminAPI.Permissions.self, from: Data((#"{"permissions":{"manage_release_pipelines":"\#(level)"},"editable":[],"keys":[]"# + a + "}").utf8))
    }
    #expect(ws.canManagePipelines(try perms("admin", allowed: nil)) == false)
    #expect(ws.canManagePipelines(try perms("member", allowed: nil)) == true, "an owner let members")
    #expect(ws.canManagePipelines(try perms("admin", allowed: true)) == true, "the server's answer for me wins")
    #expect(try releases(role: "guest").canManagePipelines(try perms("member", allowed: nil)) == false, "never guests")
}

@MainActor @Test func theReleasePageEditsItsDescriptionAndNotesSaveOnlyWhatChanged() throws {
    let ws = try releases()
    ws.store.clearOutbox()
    // Before: no description field or `setReleaseDescription` (did not compile).
    #expect(ws.setReleaseDescription("r1", "Holiday polish\n") == false, "unchanged")
    #expect(ws.setReleaseDescription("r2", "  Widgets and **dark mode**  ") == true)
    #expect(ws.store.outbox().last?.data == ["description": "Widgets and **dark mode**"])
    #expect(ws.releases["r2"]?.description == "Widgets and **dark mode**")
    // Release notes show what the server sent this reader; saving the sheet without touching
    // the body does not send this reader's copy back over everyone's.
    let before = ws.store.outbox().count
    #expect(ws.editNote("n1", title: "", content: "- TNG-1 Crash", releaseIds: ["r1"]) == false)
    #expect(ws.store.outbox().count == before)
    #expect(ws.editNote("n1", title: "Winter", content: "- TNG-1 Crash", releaseIds: ["r1"]) == true)
    #expect(ws.store.outbox().last?.data == ["title": "Winter"])
    ws.apply(ops: [Op(seq: 2, entity: "release_notes", id: "n1", kind: "upsert", data: [
        "id": "n1", "pipeline_id": "ios", "title": "Winter", "content": "- TNG-1 Crash\n- 1 more issue you can't see", "release_ids": ["r1"],
        "generated": true, "created_at": ts])])
    #expect(ws.changelog(of: "ios").first?.content == "- TNG-1 Crash\n- 1 more issue you can't see", "rendered as sent")
}

// MARK: 8. Insights

@MainActor
private func insightsResult(_ spec: InsightSpec) throws -> InsightResult {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen"], ["id": "u2", "name": "Ola Berg"]],
        "teams": [["id": "t1", "key": "TNG", "name": "Core"]],
        "workflow_states": [["id": "todo", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
                            ["id": "done", "team_id": "t1", "name": "Done", "type": "completed", "position": 2]],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "A", "state_id": "done", "assignee_id": "u1", "sort_order": 1,
             "created_at": "2026-11-01T00:00:00.000Z", "started_at": "2026-11-02T00:00:00.000Z", "completed_at": "2026-11-04T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "B", "state_id": "done", "assignee_id": "u1", "sort_order": 2,
             "created_at": "2026-11-01T00:00:00.000Z", "started_at": "2026-11-02T00:00:00.000Z", "completed_at": "2026-11-03T00:00:00.000Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "C", "state_id": "done", "assignee_id": "u2", "sort_order": 3,
             "created_at": "2026-11-01T00:00:00.000Z", "started_at": "2026-11-02T00:00:00.000Z", "completed_at": "2026-11-06T00:00:00.000Z"],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "D", "state_id": "todo", "sort_order": 4, "created_at": "2026-11-01T00:00:00.000Z"],
        ],
    ], seq: 1)
    ws.meId = "u1"
    let list = ws.insightIssues(IssueFilter(teamId: "t1"), view: ViewFilter(), spec: spec)
    return ws.insights(list, spec: spec, teamId: "t1")
}

@MainActor @Test func barHoversShowEachSegmentsShareOfTheBarAndOfTheTotal() throws {
    let r = try insightsResult(InsightSpec(measure: .issueCount, slice: .status, segment: .assignee))
    // Before: the card showed segment values and only the bar's share of the total
    // (`barHover` did not exist; did not compile).
    let done = try #require(r.barHover("state:completed/Done"))
    #expect(done.title == "Done" && done.total == 3 && done.formattedTotal == "3")
    #expect(done.rows.map(\.title) == ["Maya Chen", "Ola Berg"])
    #expect(done.rows.map(\.value) == [2, 1])
    #expect(done.rows.map { InsightBarHover.percent($0.ofBar) } == ["67%", "33%"], "of the bar")
    #expect(done.rows.map { InsightBarHover.percent($0.ofTotal) } == ["50%", "25%"], "of all 4 issues")
    #expect(InsightBarHover.percent(done.totalShare) == "75%")
    let todo = try #require(r.barHover("state:unstarted/Todo"))
    #expect(todo.rows.map(\.title) == ["No assignee"] && InsightBarHover.percent(todo.rows[0].ofBar) == "100%")
    #expect(r.barHover("nope") == nil)
    // Without a segment: just the bar.
    let plain = try insightsResult(InsightSpec(measure: .issueCount, slice: .status))
    #expect(plain.barHover("state:completed/Done")?.rows.isEmpty == true)
}

@MainActor @Test func dotHoversNameTheirSliceAndSegment() throws {
    let r = try insightsResult(InsightSpec(measure: .cycleTime, slice: .assignee, segment: .status))
    // Before: a dot's card had its issue and time only (`dotHover` did not exist).
    let d = try #require(r.dotHover("i3"))
    #expect(d.slice?.dimension == "Assignee" && d.slice?.value == "Ola Berg")
    #expect(d.segment?.dimension == "Status" && d.segment?.value == "Done")
    #expect(d.value == Insights.duration(4 * 86_400))
    let noSegment = try insightsResult(InsightSpec(measure: .cycleTime, slice: .assignee))
    #expect(noSegment.dotHover("i3")?.segment == nil)
    #expect(r.dotHover("i4") == nil, "not started: no dot")
}

@MainActor @Test func aPickIsClearedWhenTheAppLeavesItsList() throws {
    let r = try insightsResult(InsightSpec(measure: .issueCount, slice: .status))
    var state = InsightPickState()
    // Before: the pick stayed set after navigating away; only the list it was made on hid it,
    // so coming back to that list showed it again (no `navigated(to:)`; did not compile).
    state.toggle(slice: "state:completed/Done", segment: nil, in: r, at: "team(t1)")
    #expect(state.active(at: "team(t1)")?.issueIds == ["i1", "i2", "i3"])
    state.navigated(to: "team(t1)")
    #expect(state.pick != nil, "staying on the list keeps it")
    state.navigated(to: "inbox")
    #expect(state.pick == nil && state.active(at: "team(t1)") == nil, "back on the list: the whole list again")
    // Clicking the same bar again clears it.
    state.toggle(slice: "state:completed/Done", segment: nil, in: r, at: "team(t1)")
    state.toggle(slice: "state:completed/Done", segment: nil, in: r, at: "team(t1)")
    #expect(state.pick == nil)
}

@Test func showInsightsIsAListedShortcut() {
    // Before: ⇧⌘I worked but was in neither the shortcut list nor the command menu.
    let s = Shortcuts.all.first { $0.id == "insights" }
    #expect(s?.title == "Show insights")
    #expect(s?.section == .view)
    #expect(Shortcuts.label("insights") == "⌘⇧I")
    #expect(s?.matches("insights") == true)
}

// MARK: 9. Homes

@MainActor
private func homes() throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = "u1"
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t9", "key": "SEC", "name": "Secret", "private": true]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [["id": "s", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 0]],
        "issues": [["id": "i1", "team_id": "t1", "number": 1, "title": "Crash", "state_id": "s", "sort_order": 1, "project_id": "p1", "created_at": ts]],
        "projects": [["id": "p1", "name": "Sync engine", "status": "started", "team_ids": ["t1"], "created_at": ts]],
        "documents": [["id": "rb", "title": "Runbook", "body": "", "creator_id": "u1", "team_id": "t1", "location": "team", "sort_order": 1, "created_at": ts]],
        "home_sections": [["id": "s1", "team_id": "t1", "name": "Onboarding", "sort_order": 1, "created_at": ts],
                          ["id": "s2", "team_id": "t1", "name": "Ops", "sort_order": 2, "created_at": ts],
                          ["id": "s3", "team_id": "t1", "name": "Links", "sort_order": 3, "created_at": ts]],
        "home_resources": [
            ["id": "a", "team_id": "t1", "section_id": "s1", "url": "https://a.example.com", "pinned": true, "pin_order": 1, "sort_order": 1, "created_at": ts],
            ["id": "b", "team_id": "t1", "section_id": "s1", "url": "https://b.example.com", "sort_order": 2, "created_at": ts],
            ["id": "c", "team_id": "t1", "section_id": "s1", "url": "https://c.example.com", "sort_order": 3, "created_at": ts],
            ["id": "d", "team_id": "t1", "section_id": "s2", "url": "https://d.example.com", "sort_order": 4, "created_at": ts],
        ],
    ], seq: 1)
    return ws
}

@MainActor @Test func doubleBracketNewPageIsMadeWhereTheEditorIs() throws {
    let ws = try homes()
    // Before: outside a page screen `createLinkedPage(near: nil)` always made a private page,
    // even from a shared issue's description (`linkedPagePlace` did not exist).
    #expect(ws.linkedPagePlace(.issue("i1")) == .team("t1"), "an issue: its team, never private")
    #expect(ws.linkedPagePlace(.project("p1")) == .project("p1"))
    #expect(ws.linkedPagePlace(.team("t1")) == .team("t1"))
    #expect(ws.linkedPagePlace(.document("rb")) == .team("t1"))
    #expect(ws.linkedPagePlace(.workspace) == .workspace)
    #expect(ws.linkedPagePlace(.elsewhere) == .personal)
    #expect(ws.linkedPagePlace(.team("t9")) == .personal, "a place I can't see falls back to private")
    let id = try #require(ws.createLinkedPage(title: "Crash notes", in: .issue("i1")))
    #expect(ws.documents[id]?.place == .team("t1"))
}

@MainActor @Test func pinnedItemsShowOnceAndTheTeamCrumbIsNotRepeated() throws {
    let ws = try homes()
    // Before: a pinned item in a section was listed in the pinned strip and again in its
    // section (the section used `resources(home:section:)`, pins included).
    #expect(ws.pinnedResources(home: .team("t1")).map(\.id) == ["a"])
    #expect(ws.homeListItems(home: .team("t1"), section: "s1").map(\.id) == ["b", "c"])
    // Before: a team home's header read "Tangent Core › Tangent Core".
    #expect(HeaderCrumbs.teamCrumb(teamName: "Tangent Core", isTeamHome: true) == nil)
    #expect(HeaderCrumbs.teamCrumb(teamName: "Tangent Core", isTeamHome: false) == "Tangent Core")
}

@MainActor @Test func draggingSectionsAndSectionItemsWritesTheirSortOrder() throws {
    let ws = try homes()
    ws.store.clearOutbox()
    // Before: sections kept creation order and items could only change section (no
    // `moveHomeSection` / `moveHomeResource(_:toSection:at:)`; did not compile).
    ws.moveHomeSection("s3", to: 0)
    #expect(ws.homeSections(home: .team("t1")).map(\.id) == ["s3", "s1", "s2"])
    #expect(ws.store.outbox().last?.data == ["sort_order": 0])
    ws.moveHomeSection("s3", to: 1)
    #expect(ws.homeSections(home: .team("t1")).map(\.id) == ["s1", "s3", "s2"])
    #expect(ws.homeSectionsById["s3"]?.sortOrder == 1.5)
    ws.moveHomeSection("s1", to: 0)
    #expect(ws.store.outbox().count == 2, "already there: nothing sent")
    // Within a section (pins don't count: they are not in the list).
    ws.moveHomeResource("c", toSection: "s1", at: 0)
    #expect(ws.homeListItems(home: .team("t1"), section: "s1").map(\.id) == ["c", "b"])
    #expect(ws.store.outbox().last?.data == ["sort_order": 1])
    // Into another section, at a place.
    ws.moveHomeResource("b", toSection: "s2", at: 0)
    #expect(ws.homeListItems(home: .team("t1"), section: "s2").map(\.id) == ["b", "d"])
    #expect(ws.store.outbox().last?.data == ["sort_order": 3, "section_id": "s2"])
    // Pins still reorder through the same rule.
    #expect(Workspace.order(at: 1, among: [1, 2]) == 1.5)
    #expect(Workspace.order(at: 5, among: [1, 2]) == 3)
    #expect(Workspace.order(at: 0, among: []) == 1)
}
