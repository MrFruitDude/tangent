import Foundation
import Testing
@testable import TangentKit

/// Two teams, four issues, a project, three customers with tiers and statuses, and their
/// requests, as the server sends them (server/src/customers.rs).
@MainActor
private func customersFixture(me: String = "u1", enabled: Bool = true, defaultTeam: String? = "t2") throws -> Workspace {
    let ws = Workspace(store: try LocalStore.inMemory())
    ws.meId = me
    var settings: Row = ["id": "customers", "enabled": .bool(enabled), "revenue_unit": "annual", "excluded_domains": ["gmail.com"], "excluded_emails": []]
    if let defaultTeam { settings["default_team_id"] = .string(defaultTeam) }
    ws.replaceAll(entities: [
        "users": [["id": "u1", "name": "Maya Chen", "role": "member", "active": true],
                  ["id": "u3", "name": "Gus Guest", "role": "guest", "active": true]],
        "teams": [["id": "t1", "key": "TNG", "name": "Tangent Core"], ["id": "t2", "key": "SUP", "name": "Support"]],
        "team_members": [["id": "tm1", "team_id": "t1", "user_id": "u1"]],
        "workflow_states": [
            ["id": "s1", "team_id": "t1", "name": "Todo", "type": "unstarted", "position": 1],
            ["id": "s2", "team_id": "t1", "name": "In Progress", "type": "started", "position": 2],
            ["id": "s3", "team_id": "t1", "name": "Done", "type": "completed", "position": 3],
            ["id": "s4", "team_id": "t2", "name": "Todo", "type": "unstarted", "position": 1],
        ],
        "issues": [
            ["id": "i1", "team_id": "t1", "number": 1, "title": "SSO", "state_id": "s1", "priority": 2, "sort_order": 4, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i2", "team_id": "t1", "number": 2, "title": "Exports", "state_id": "s2", "priority": 1, "sort_order": 3, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
            ["id": "i3", "team_id": "t1", "number": 3, "title": "Digest", "state_id": "s3", "priority": 0, "sort_order": 2, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z", "project_id": "p1"],
            ["id": "i4", "team_id": "t1", "number": 4, "title": "Nobody asked", "state_id": "s1", "priority": 0, "sort_order": 1, "created_at": "2026-12-01T00:00:00.000Z", "updated_at": "2026-12-01T00:00:00.000Z"],
        ],
        "projects": [["id": "p1", "name": "Exports v2", "status": "started", "team_ids": ["t1"]]],
        "customer_settings": [settings],
        "customer_tiers": [["id": "tier1", "name": "Tier 1", "color": "#f2994a", "position": 1], ["id": "tier2", "name": "Tier 2", "position": 2]],
        "customer_statuses": [["id": "active", "name": "Active", "position": 1], ["id": "churned", "name": "Churned", "position": 2]],
        "customers": [
            ["id": "acme", "name": "Acme Corp", "domains": ["acme.com"], "external_ids": ["crm-1"], "revenue": 240000, "size": 1200, "tier_id": "tier1", "status_id": "active", "created_at": "2026-11-01T00:00:00.000Z"],
            ["id": "globex", "name": "Globex", "domains": ["globex.io"], "external_ids": [], "revenue": 86000, "size": 300, "tier_id": "tier2", "status_id": "churned", "created_at": "2026-11-02T00:00:00.000Z"],
            ["id": "initech", "name": "Initech", "domains": ["initech.com"], "external_ids": [], "revenue": 12000, "size": 45, "created_at": "2026-11-03T00:00:00.000Z"],
        ],
        "customer_requests": [
            ["id": "r1", "customer_id": "acme", "issue_id": "i1", "body": "Need SSO", "important": true, "requester_name": "Dana", "created_at": "2026-12-02T00:00:00.000Z"],
            ["id": "r2", "customer_id": "globex", "issue_id": "i1", "body": "Us too", "important": false, "created_at": "2026-12-03T00:00:00.000Z"],
            ["id": "r3", "customer_id": "globex", "issue_id": "i2", "body": "Custom fields", "important": false, "created_at": "2026-12-04T00:00:00.000Z"],
            ["id": "r4", "customer_id": "initech", "issue_id": "i3", "body": "Weekly digest", "important": false, "created_at": "2026-12-05T00:00:00.000Z"],
            ["id": "r5", "customer_id": "globex", "project_id": "p1", "body": "Renewal", "important": false, "created_at": "2026-12-06T00:00:00.000Z"],
        ],
        "customer_subscriptions": [["id": "cs1", "customer_id": "acme", "user_id": "u1"]],
    ], seq: 10)
    return ws
}

@MainActor @Test func customersDecodeWithAttributesRequestsAndSettings() throws {
    let ws = try customersFixture()
    #expect(ws.customersEnabled)
    #expect(ws.customers.count == 3)
    let acme = try #require(ws.customers["acme"])
    #expect(acme.domains == ["acme.com"] && acme.externalIds == ["crm-1"] && acme.initials == "AC")
    #expect(ws.customerTier(acme.tierId)?.name == "Tier 1")
    #expect(ws.customerStatus(acme.statusId)?.name == "Active")
    #expect(ws.revenueText(acme.revenue) == "$240K ARR")
    #expect(Workspace.compactNumber(1_250_000) == "1.3M" || Workspace.compactNumber(1_250_000) == "1.2M")
    #expect(ws.requests(onIssue: "i1").map(\.id) == ["r2", "r1"], "newest first")
    #expect(ws.customers(ofIssue: "i1").map(\.name) == ["Acme Corp", "Globex"], "in order of first request")
    #expect(ws.customers(ofProject: "p1").map(\.name) == ["Globex", "Initech"], "its own requests and its issues'")
    #expect(ws.requestCount("globex") == 3)
    #expect(ws.isFollowingCustomer("acme") && !ws.isFollowingCustomer("globex"))
    #expect(ws.customerSettings?.excludedDomains == ["gmail.com"])
}

@MainActor @Test func customersAreOffWhenSwitchedOffAndForGuests() throws {
    #expect(try customersFixture(enabled: false).customersEnabled == false)
    #expect(try customersFixture(me: "u3").customersEnabled == false)
}

@MainActor @Test func theCustomersListSearchesNamesAndDomainsAndOrders() throws {
    let ws = try customersFixture()
    #expect(ws.customerList().map(\.id) == ["acme", "globex", "initech"])
    #expect(ws.customerList(search: "globex.io").map(\.id) == ["globex"])
    #expect(ws.customerList(search: "crm-1").map(\.id) == ["acme"])
    #expect(ws.customerList(ordering: .revenue).map(\.id) == ["acme", "globex", "initech"])
    #expect(ws.customerList(ordering: .requests).first?.id == "globex")
    #expect(ws.customerList(ordering: .created).first?.id == "initech")
    #expect(ws.searchCustomers("acm").first?.id == "acme")
}

@MainActor @Test func theCustomerPageGroupsItsIssuesAndListsItsProjects() throws {
    let ws = try customersFixture()
    let groups = ws.customerIssueGroups("globex")
    #expect(groups.map(\.type) == [.started, .unstarted])
    #expect(groups.flatMap(\.issues).map(\.id) == ["i2", "i1"])
    #expect(ws.customerProjects("globex").map(\.id) == ["p1"])
    #expect(ws.customerIssues("initech").map(\.id) == ["i3"])
}

@MainActor @Test func issueFiltersByCustomerCountTierRevenueSizeAndStatus() throws {
    let ws = try customersFixture()
    func ids(_ c: FilterCondition) -> [String] {
        ws.issues.values.filter { ViewFilter(conditions: [c]).matches($0, in: ws) }.map(\.id).sorted()
    }
    #expect(ids(FilterCondition(.customer, .in, ["acme"])) == ["i1"])
    #expect(ids(FilterCondition(.customer, .empty)) == ["i4"])
    #expect(ids(FilterCondition(.customerCount, .gt, ["1"])) == ["i1"])
    #expect(ids(FilterCondition(.customerCount, .lt, ["1"])) == ["i4"])
    #expect(ids(FilterCondition(.customerImportantCount, .gt, ["0"])) == ["i1"])
    #expect(ids(FilterCondition(.customerTier, .in, ["tier2"])) == ["i1", "i2"])
    #expect(ids(FilterCondition(.customerStatus, .in, ["churned"])) == ["i1", "i2"])
    #expect(ids(FilterCondition(.customerRevenue, .gt, ["100000"])) == ["i1"])
    #expect(ids(FilterCondition(.customerSize, .lt, ["100"])) == ["i3"])
    #expect(ViewFilter.ops(for: .customerCount) == [.gt, .lt])
    #expect(ViewFilter.opTitle(.gt, field: .customerRevenue) == "more than")
    #expect(FilterCondition.Field.customerTier.isCustomer && !FilterCondition.Field.label.isCustomer)
}

@MainActor @Test func issuesGroupByCustomerAndSortByCustomerCountAndRevenue() throws {
    let ws = try customersFixture()
    var display = DisplayOptions(grouping: .customer)
    let sections = ws.sections(IssueFilter(teamId: "t1"), display: display)
    #expect(sections.map(\.title) == ["Globex", "Acme Corp", "Initech", "No customer"])
    #expect(sections[0].issues.map(\.id).sorted() == ["i1", "i2"])
    #expect(sections.last?.issues.map(\.id) == ["i4"])
    // Dropping into a customer group changes nothing.
    #expect(ws.fields(moving: try #require(ws.issues["i4"]), to: .customer("acme")) == nil)
    display = DisplayOptions(grouping: .none, ordering: .customerCount)
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: display)[0].issues.map(\.id) == ["i1", "i2", "i3", "i4"])
    display.ordering = .customerRevenue
    // i1: Acme + Globex (326K), i2: Globex (86K), i3: Initech (12K), i4: none.
    #expect(ws.sections(IssueFilter(teamId: "t1"), display: display)[0].issues.map(\.id) == ["i1", "i2", "i3", "i4"])
    // A grouping and an ordering a saved view stores round-trip.
    let json = ViewJSON.encode(DisplayOptions(grouping: .customer, ordering: .customerRevenue))
    #expect(ViewJSON.decode(DisplayOptions.self, json)?.grouping == .customer)
}

@MainActor @Test func addingARequestQueuesOneMutationAndANewIssueGoesToTheDefaultTeam() throws {
    let ws = try customersFixture()
    #expect(ws.addCustomerRequest(customerId: "acme", body: "x") == nil, "needs an issue or a project")
    #expect(ws.addCustomerRequest(customerId: "acme", issueId: "i1", projectId: "p1", body: "x") == nil)
    let id = try #require(ws.addCustomerRequest(customerId: "acme", issueId: "i4", body: "Please", sourceURL: " https://help.example.com/1 ", requesterName: "Dana", important: true))
    let m = try #require(ws.store.outbox().last)
    #expect(m.entity == "customer_requests" && m.id == id && m.data["important"] == .bool(true) && m.data["source_url"] == "https://help.example.com/1")
    #expect(ws.requests(onIssue: "i4").map(\.id) == [id])
    // From a customer page: the issue goes to the default team (Support).
    let issue = try #require(ws.createIssueWithRequest(customerId: "globex", title: "Bulk edit", body: "We need it"))
    #expect(ws.issues[issue]?.teamId == "t2")
    #expect(ws.requests(onIssue: issue).first?.customerId == "globex")
    // Without a default it falls back to my team.
    let ws2 = try customersFixture(defaultTeam: nil)
    #expect(ws2.requestTeam == "t1")
}

@MainActor @Test func mergeImportantFollowAndSettingsAreMutations() throws {
    let ws = try customersFixture()
    ws.mergeCustomer("initech", into: "acme")
    #expect(ws.store.outbox().last?.data["merge_into"] == "acme")
    ws.mergeCustomer("acme", into: "acme")
    #expect(ws.store.outbox().count == 1, "merging into itself sends nothing")
    ws.toggleImportant("r2")
    #expect(ws.customerRequests["r2"]?.important == true)
    ws.toggleFollowCustomer("acme")
    #expect(!ws.isFollowingCustomer("acme"))
    ws.toggleFollowCustomer("globex")
    #expect(ws.isFollowingCustomer("globex"))
    ws.updateCustomerSettings(["default_team_id": "t1"])
    #expect(ws.customerSettings?.defaultTeamId == "t1")
}

@MainActor @Test func customerAlertsReadAsSentences() throws {
    let ws = try customersFixture()
    let n = try #require(InboxNotification(row: ["id": "n1", "user_id": "u1", "actor_id": "u1", "kind": "customer_request_important", "issue_id": "i1",
                                                 "data": ["customer_name": "Acme Corp"], "created_at": "2026-12-02T00:00:00.000Z"]))
    #expect(n.kind == .customerRequestImportant && n.kind.isCustomerKind)
    #expect(ws.projectSentence(n) == "marked a request from Acme Corp on TNG-1 as important")
    #expect(NotificationCategory.of(kind: "customer_request_completed") == "customers")
}

@MainActor @Test func customerSourcesAreIndependentAndSurviveTheWorkspaceSwitch() throws {
    let ws = try customersFixture()
    #expect(CustomerRequestSource.allCases.count == 11)
    #expect(try #require(ws.customerSettings).disabledSources.isEmpty)
    ws.setCustomerSource(.slackAsks, enabled: false)
    ws.setCustomerSource(.slackAsks, enabled: false)
    #expect(ws.store.outbox().count == 1)
    ws.setCustomerSource(.intercom, enabled: false)
    #expect(ws.store.outbox().last?.data["disabled_sources"] == ["intercom", "slack_asks"])
    ws.updateCustomerSettings(["enabled": false])
    ws.updateCustomerSettings(["enabled": true])
    #expect(ws.customerSettings?.usesSource(.slack) == true)
    #expect(ws.customerSettings?.usesSource(.slackAsks) == false)
    ws.setCustomerSource(.intercom, enabled: true)
    #expect(ws.customerSettings?.disabledSources == ["slack_asks"])
    let newer = try #require(CustomerSettings(row: ["id":"customers", "disabled_sources":["future"]]))
    #expect(newer.disabledSources == ["future"])
}

@MainActor @Test func syncedCustomerFieldsStayReadOnlyAndSourceChangesDropOldKeys() throws {
    let ws = try customersFixture()
    #expect(ws.canEditCustomerField("name"))
    #expect(ws.customerSettings?.usesCaseMapping == true)
    var mapping = CustomerAttributeMapping(source: "intercom")
    mapping.fields = ["size":"size", "tier":"custom_attributes.plan"]
    ws.setCustomerAttributeMapping(mapping)
    #expect(ws.customerSettings?.mapping == mapping)
    #expect(!ws.renameCustomer("acme", "Override"))
    #expect(!ws.setCustomerDomains("acme", "wrong.test"))
    #expect(!ws.canEditCustomerField("owner_id"))
    #expect(ws.canEditCustomerField("logo_url"))
    mapping.allowManual = true
    ws.setCustomerAttributeMapping(mapping)
    #expect(ws.canEditCustomerField("owner_id"))
    #expect(!ws.canEditCustomerField("tier_id"))
    ws.updateCustomer("acme", ["size": 12, "revenue": 123])
    #expect(ws.store.outbox().last?.data == ["revenue":123])
    #expect(ws.customers["acme"]?.size == 1200)
    ws.setCustomerAttributeMapping(CustomerAttributeMapping(source: "front"))
    #expect(ws.customerSettings?.mapping.fields.isEmpty == true)
    ws.setCustomerAttributeMapping(CustomerAttributeMapping())
    #expect(ws.canEditCustomerField("size"))
    #expect(ws.customerSettings?.usesCaseMapping == false)
    #expect(ws.renameCustomer("acme", "New name"))
}
