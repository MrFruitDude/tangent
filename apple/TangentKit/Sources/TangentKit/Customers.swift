import Foundation

// Customers and customer requests (server/src/customers.rs). The server owns the rules (unique
// domains, excluded free-mail providers, merging, alerts, guests never seeing any of it); these
// types decode its rows, and `Workspace` reads them from the replica's raw rows, so customers
// need no table of their own in `Workspace.swift`.

/// Sources that can attach feedback automatically. Stored keys are shared
/// with the customer settings validator on the server.
public enum CustomerRequestSource: String, CaseIterable, Sendable {
    case intercom, zendesk, front, salesforce, slack, slackAsks = "slack_asks", email, asks, canny, featurebase, gong

    public var title: String {
        switch self {
        case .slackAsks: "Slack Asks"
        case .email: "Email Asks"
        case .asks: "Asks portal and API"
        default: rawValue.capitalized
        }
    }
}

/// The workspace switch and its settings (one row, id `customers`). Guests never receive it, so
/// for them customers are simply off.
public struct CustomerSettings: Record {
    public static let entity = "customer_settings"
    public static let rowId = "customers"
    public let id: String
    public var enabled: Bool
    /// `annual` or `monthly`: how revenue reads (ARR or MRR).
    public var revenueUnit: String
    /// The team that receives issues made from a customer page.
    public var defaultTeamId: String?
    public var excludedDomains: [String]
    public var excludedEmails: [String]
    public var disabledSources: Set<String>
    public var mapping: CustomerAttributeMapping
    public let usesCaseMapping: Bool

    public func usesSource(_ source: CustomerRequestSource) -> Bool {
        !disabledSources.contains(source.rawValue)
    }

    public init?(row: Row) {
        guard let id = row["id"]?.string else { return nil }
        self.id = id
        enabled = row["enabled"]?.bool ?? false
        revenueUnit = row["revenue_unit"]?.string ?? "annual"
        defaultTeamId = row["default_team_id"]?.string
        excludedDomains = (row["excluded_domains"]?.array ?? []).compactMap(\.string)
        excludedEmails = (row["excluded_emails"]?.array ?? []).compactMap(\.string)
        mapping = CustomerAttributeMapping(row["attribute_sync"]?.object ?? [:])
        usesCaseMapping = row["attribute_sync"]?.object?["source"] == nil
        disabledSources = Set((row["disabled_sources"]?.array ?? []).compactMap(\.string))
    }

    public var revenueSuffix: String { revenueUnit == "monthly" ? "MRR" : "ARR" }
}

/// A configurable customer tier or status (admins edit them in settings).
public struct CustomerAttribute: Hashable, Sendable, Identifiable {
    public let id: String
    public var name: String
    public var color: String
    public var position: Double

    init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        color = row["color"]?.string ?? "#95A2B3"
        position = row["position"]?.double ?? 0
    }
}

public struct Customer: Record {
    public static let entity = "customers"
    public let id: String
    public var name: String
    public var logoURL: String?
    public var domains: [String]
    public var externalIds: [String]
    public var revenue: Int?
    public var size: Int?
    public var tierId: String?
    public var statusId: String?
    public var ownerId: String?
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        logoURL = row["logo_url"]?.string
        domains = (row["domains"]?.array ?? []).compactMap(\.string)
        externalIds = (row["external_ids"]?.array ?? []).compactMap(\.string)
        revenue = row["revenue"]?.int
        size = row["size"]?.int
        tierId = row["tier_id"]?.string
        statusId = row["status_id"]?.string
        ownerId = row["owner_id"]?.string
        creatorId = row["creator_id"]?.string
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    /// Initials for the logo placeholder ("Acme Corp" → "AC").
    public var initials: String {
        let words = name.split(separator: " ").prefix(2)
        return words.compactMap(\.first).map { String($0).uppercased() }.joined()
    }

    /// The hue (0..<1) of the initials' square: from the customer's id, so it stays the same
    /// across launches, devices, renames and list orders.
    public var logoHue: Double { Self.logoHue(id: id) }

    /// FNV-1a over the id's UTF-8 bytes (Swift's `hashValue` is seeded per launch).
    public static func logoHue(id: String) -> Double {
        var h: UInt64 = 0xcbf2_9ce4_8422_2325
        for b in id.utf8 { h = (h ^ UInt64(b)) &* 0x0000_0100_0000_01b3 }
        return Double(h % 360) / 360
    }

    /// Domains or external IDs typed as one string: commas, spaces or lines between them.
    public static func list(_ s: String) -> [String] {
        s.split(whereSeparator: { $0 == "," || $0 == "\n" || $0 == " " }).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}

/// Uploading a customer logo: images only, through `/api/files`.
public enum CustomerLogoUpload {
    /// The content type to upload `filename` as, or nil when it is not an image the app takes.
    public static func contentType(for filename: String) -> String? {
        switch (filename as NSString).pathExtension.lowercased() {
        case "png": "image/png"
        case "jpg", "jpeg": "image/jpeg"
        case "gif": "image/gif"
        case "webp": "image/webp"
        default: nil
        }
    }
}

/// Where "Export customer requests as CSV" writes: the person picks the
/// place (a save panel); an automated run, or a device without one, writes to a temporary
/// folder, never to Downloads.
public enum ExportDestination: Equatable, Sendable {
    case ask(fileName: String)
    case file(URL)
}

public enum CustomerCSVExport {
    public static func fileName(_ name: String) -> String {
        name.replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-") + " customer requests.csv"
    }

    public static func destination(name: String, automated: Bool, canAsk: Bool,
                                   temporaryDirectory: URL = FileManager.default.temporaryDirectory) -> ExportDestination {
        let file = fileName(name)
        guard automated || !canAsk else { return .ask(fileName: file) }
        return .file(temporaryDirectory.appendingPathComponent("tangent-exports", isDirectory: true).appendingPathComponent(file))
    }
}

/// How the customer page groups its issues.
public enum CustomerPageGrouping: String, Codable, CaseIterable, Sendable {
    case status, priority, assignee, team, project, none

    public var title: String { issueGrouping.title }

    var issueGrouping: IssueGrouping {
        switch self {
        case .status: .status
        case .priority: .priority
        case .assignee: .assignee
        case .team: .team
        case .project: .project
        case .none: .none
        }
    }
}

/// How the customer page orders the issues in each group.
public enum CustomerPageOrdering: String, Codable, CaseIterable, Sendable {
    case requests, priority, updated, created

    public var title: String {
        switch self {
        case .requests: "Request count"
        case .priority: "Priority"
        case .updated: "Last updated"
        case .created: "Created"
        }
    }
}

/// The customer page's display options, kept per person in `view_preferences` (view key
/// `customer-page`).
public struct CustomerPageDisplay: Codable, Hashable, Sendable {
    public static let viewKey = "customer-page"
    public var grouping: CustomerPageGrouping = .status
    public var ordering: CustomerPageOrdering = .requests

    public init(grouping: CustomerPageGrouping = .status, ordering: CustomerPageOrdering = .requests) {
        self.grouping = grouping
        self.ordering = ordering
    }

    enum CodingKeys: String, CodingKey { case grouping = "customerGrouping", ordering = "customerOrdering" }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        grouping = (try? c.decodeIfPresent(CustomerPageGrouping.self, forKey: .grouping)) ?? .status
        ordering = (try? c.decodeIfPresent(CustomerPageOrdering.self, forKey: .ordering)) ?? .requests
    }
}

/// A piece of customer feedback on one issue or project.
public struct CustomerRequest: Record {
    public static let entity = "customer_requests"
    public let id: String
    public var customerId: String
    public var issueId: String?
    public var projectId: String?
    /// The quoted text (Markdown).
    public var body: String
    public var sourceURL: String?
    public var requesterName: String?
    public var requesterEmail: String?
    public var important: Bool
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let customerId = row["customer_id"]?.string else { return nil }
        self.id = id
        self.customerId = customerId
        issueId = row["issue_id"]?.string
        projectId = row["project_id"]?.string
        body = row["body"]?.string ?? ""
        sourceURL = row["source_url"]?.string
        requesterName = row["requester_name"]?.string
        requesterEmail = row["requester_email"]?.string
        important = row["important"]?.bool ?? false
        creatorId = row["creator_id"]?.string
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

public struct CustomerSubscription: Record {
    public static let entity = "customer_subscriptions"
    public let id: String
    public var customerId: String
    public var userId: String

    public init?(row: Row) {
        guard let id = row["id"]?.string, let c = row["customer_id"]?.string, let u = row["user_id"]?.string else { return nil }
        self.id = id
        customerId = c
        userId = u
    }
}

/// How the customer page and the requests tab order their lists.
public enum CustomerOrdering: String, CaseIterable, Sendable {
    case name, revenue, size, requests, created

    public var title: String {
        switch self {
        case .name: "Name"
        case .revenue: "Revenue"
        case .size: "Size"
        case .requests: "Request count"
        case .created: "Created"
        }
    }
}

extension Workspace {
    // MARK: Reading

    public var customerSettings: CustomerSettings? {
        indexed("customerSettings", on: [CustomerSettings.entity]) { rawRows(CustomerSettings.entity)[CustomerSettings.rowId].flatMap(CustomerSettings.init(row:)) }
    }

    /// Customers are on, and this person may see them (guests never get the settings row).
    public var customersEnabled: Bool { customerSettings?.enabled == true && me?.isGuest != true }

    public var customers: [String: Customer] {
        indexed("customers", on: [Customer.entity]) { rawRows(Customer.entity).compactMapValues(Customer.init(row:)) }
    }

    public var customerRequests: [String: CustomerRequest] {
        indexed("customerRequests", on: [CustomerRequest.entity]) { rawRows(CustomerRequest.entity).compactMapValues(CustomerRequest.init(row:)) }
    }

    public var customerTiers: [CustomerAttribute] {
        indexed("customerTiers", on: ["customer_tiers"]) { rawRows("customer_tiers").values.compactMap(CustomerAttribute.init(row:)).sorted { ($0.position, $0.name) < ($1.position, $1.name) } }
    }

    public var customerStatuses: [CustomerAttribute] {
        indexed("customerStatuses", on: ["customer_statuses"]) { rawRows("customer_statuses").values.compactMap(CustomerAttribute.init(row:)).sorted { ($0.position, $0.name) < ($1.position, $1.name) } }
    }

    public var customerSubscriptions: [String: CustomerSubscription] {
        indexed("customerSubscriptions", on: [CustomerSubscription.entity]) { rawRows(CustomerSubscription.entity).compactMapValues(CustomerSubscription.init(row:)) }
    }

    public func customerTier(_ id: String?) -> CustomerAttribute? { id.flatMap { i in customerTiers.first { $0.id == i } } }
    public func customerStatus(_ id: String?) -> CustomerAttribute? { id.flatMap { i in customerStatuses.first { $0.id == i } } }

    /// Requests grouped by issue, project and customer, newest first.
    private var requestIndex: (issue: [String: [CustomerRequest]], project: [String: [CustomerRequest]], customer: [String: [CustomerRequest]]) {
        indexed("customerRequestIndex") {
            let all = customerRequests.values.sorted { ($0.createdAt, $0.id) > ($1.createdAt, $1.id) }
            var i: [String: [CustomerRequest]] = [:], p: [String: [CustomerRequest]] = [:], c: [String: [CustomerRequest]] = [:]
            for r in all {
                if let id = r.issueId { i[id, default: []].append(r) }
                if let id = r.projectId { p[id, default: []].append(r) }
                c[r.customerId, default: []].append(r)
            }
            return (i, p, c)
        }
    }

    public func requests(onIssue id: String) -> [CustomerRequest] { requestIndex.issue[id] ?? [] }
    public func requests(onProject id: String) -> [CustomerRequest] { requestIndex.project[id] ?? [] }
    public func requests(forCustomer id: String) -> [CustomerRequest] { requestIndex.customer[id] ?? [] }

    /// The customers who asked for an issue, in order of first request.
    public func customers(ofIssue id: String) -> [Customer] {
        var seen: [String] = []
        for r in requests(onIssue: id).reversed() where !seen.contains(r.customerId) { seen.append(r.customerId) }
        return seen.compactMap { customers[$0] }
    }

    /// The customers of a project: those who asked for it and for its issues.
    public func customers(ofProject id: String) -> [Customer] {
        projectCustomerIds(id).compactMap { customers[$0] }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// The ids of a project's customers (its own requests' and its issues'), sorted: what a
    /// project view's customer filter and grouping read (CUST-17).
    public func projectCustomerIds(_ projectId: String) -> [String] {
        let index: [String: [String]] = indexed("projectCustomerIds") {
            var by: [String: Set<String>] = [:]
            for r in customerRequests.values {
                if let p = r.projectId { by[p, default: []].insert(r.customerId) }
                // A trashed issue's requests don't count (the server's project_views.rs neither).
                if let i = r.issueId, let issue = issues[i], issue.trashedAt == nil, let p = issue.projectId { by[p, default: []].insert(r.customerId) }
            }
            return by.mapValues { $0.sorted() }
        }
        return index[projectId] ?? []
    }

    /// The customers of an initiative's projects: what an initiative view's customer filter and
    /// grouping read (the server's project_views.rs does the same).
    public func initiativeCustomerIds(_ initiativeId: String) -> [String] {
        var ids = Set<String>()
        for link in initiativeProjects.values where link.initiativeId == initiativeId { ids.formUnion(projectCustomerIds(link.projectId)) }
        return ids.sorted()
    }

    /// How many requests a customer made.
    public func requestCount(_ customerId: String) -> Int { requests(forCustomer: customerId).count }

    public var sortedCustomers: [Customer] {
        customers.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// The customers list: search over name and domains, then the chosen order.
    public func customerList(search: String = "", ordering: CustomerOrdering = .name) -> [Customer] {
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        var list = sortedCustomers
        if !q.isEmpty {
            list = list.filter { c in c.name.lowercased().contains(q) || c.domains.contains { $0.contains(q) } || c.externalIds.contains { $0.lowercased() == q } }
        }
        switch ordering {
        case .name: break
        case .revenue: list.sort { ($0.revenue ?? -1) > ($1.revenue ?? -1) }
        case .size: list.sort { ($0.size ?? -1) > ($1.size ?? -1) }
        case .requests: list.sort { requestCount($0.id) > requestCount($1.id) }
        case .created: list.sort { $0.createdAt > $1.createdAt }
        }
        return list
    }

    /// Customers matching a query (command menu, pickers): exact, prefix, contains, domain, fuzzy.
    public func searchCustomers(_ query: String, limit: Int = 50) -> [Customer] {
        Self.rank(query, customers.values, name: \.name, detail: { $0.domains.joined(separator: " ") }).prefix(limit).map { $0 }
    }

    /// The issues and projects a customer asked for: the customer page's two lists.
    public func customerIssues(_ customerId: String) -> [Issue] {
        var seen = Set<String>()
        return requests(forCustomer: customerId).compactMap { r in r.issueId.flatMap { seen.insert($0).inserted ? issues[$0] : nil } }
    }

    public func customerProjects(_ customerId: String) -> [Project] {
        var seen = Set<String>()
        return requests(forCustomer: customerId).compactMap { r in r.projectId.flatMap { seen.insert($0).inserted ? projects[$0] : nil } }
    }

    /// The customer page's issues grouped by status type (open work first), each group ordered
    /// by how many requests the issue has, then by priority.
    public func customerIssueGroups(_ customerId: String) -> [(type: StateType, issues: [Issue])] {
        let list = customerIssues(customerId)
        let by = Dictionary(grouping: list) { states[$0.stateId]?.type ?? .backlog }
        let order: [StateType] = [.started, .unstarted, .triage, .backlog, .completed, .canceled]
        return order.compactMap { t in
            guard let items = by[t], !items.isEmpty else { return nil }
            return (t, items.sorted { (requests(onIssue: $0.id).count, -$0.priority.rank) > (requests(onIssue: $1.id).count, -$1.priority.rank) })
        }
    }

    public func isFollowingCustomer(_ customerId: String) -> Bool {
        customerSubscriptions.values.contains { $0.customerId == customerId && $0.userId == meId }
    }

    /// "$240K ARR".
    public func revenueText(_ revenue: Int?) -> String? {
        guard let revenue else { return nil }
        return "$" + Self.compactNumber(revenue) + " " + (customerSettings?.revenueSuffix ?? "ARR")
    }

    nonisolated public static func compactNumber(_ n: Int) -> String {
        func trim(_ d: Double) -> String {
            let s = String(format: "%.1f", d)
            return s.hasSuffix(".0") ? String(s.dropLast(2)) : s
        }
        switch n {
        case 1_000_000...: return trim(Double(n) / 1_000_000) + "M"
        case 1_000...: return trim(Double(n) / 1_000) + "K"
        default: return String(n)
        }
    }

    // MARK: Writing

    @discardableResult
    public func createCustomer(name: String, domains: [String] = [], externalIds: [String] = [], revenue: Int? = nil, size: Int? = nil,
                               tierId: String? = nil, statusId: String? = nil, ownerId: String? = nil, logoURL: String? = nil) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["name": .string(name), "domains": .from(domains), "external_ids": .from(externalIds)]
        if let revenue { data["revenue"] = .from(revenue) }
        if let size { data["size"] = .from(size) }
        if let tierId { data["tier_id"] = .string(tierId) }
        if let statusId { data["status_id"] = .string(statusId) }
        if let ownerId { data["owner_id"] = .string(ownerId) }
        if let logoURL { data["logo_url"] = .string(logoURL) }
        data = data.filter { $0.key == "name" || $0.key == "domains" || canEditCustomerField($0.key) }
        submit([Mutation(entity: Customer.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Customer.entity, id: id, ["created_at": .string(Dates.now()), "creator_id": .from(meId)])
        return id
    }

    public func updateCustomer(_ id: String, _ fields: Row) {
        let fields = fields.filter { canEditCustomerField($0.key) }
        guard customers[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Customer.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteCustomer(_ id: String) {
        guard customers[id] != nil else { return }
        submit([Mutation(entity: Customer.entity, id: id, kind: "delete")])
    }

    /// Merges `source` into `target`: its requests, followers, domains and external IDs move
    /// over and `source` is deleted (the server does the work; locally the rows follow).
    public func mergeCustomer(_ source: String, into target: String) {
        guard source != target, customers[source] != nil, customers[target] != nil else { return }
        submit([Mutation(entity: Customer.entity, id: source, kind: "update", data: ["merge_into": .string(target)])])
    }

    /// Adds a request to an issue or a project.
    @discardableResult
    public func addCustomerRequest(customerId: String, issueId: String? = nil, projectId: String? = nil, body: String,
                                   sourceURL: String? = nil, requesterName: String? = nil, requesterEmail: String? = nil, important: Bool = false) -> String? {
        guard let m = requestCreateMutation(customerId: customerId, issueId: issueId, projectId: projectId, body: body, sourceURL: sourceURL,
                                            requesterName: requesterName, requesterEmail: requesterEmail, important: important) else { return nil }
        submit([m])
        patchLocal(entity: CustomerRequest.entity, id: m.id, ["created_at": .string(Dates.now()), "creator_id": .from(meId)])
        return m.id
    }

    private func requestCreateMutation(customerId: String, issueId: String?, projectId: String?, body: String, sourceURL: String?,
                                       requesterName: String?, requesterEmail: String?, important: Bool) -> Mutation? {
        guard (issueId == nil) != (projectId == nil) else { return nil }
        var data: Row = ["customer_id": .string(customerId), "body": .string(body), "important": .bool(important)]
        if let issueId { data["issue_id"] = .string(issueId) }
        if let projectId { data["project_id"] = .string(projectId) }
        if let s = Self.trimmed(sourceURL) { data["source_url"] = .string(s) }
        if let s = Self.trimmed(requesterName) { data["requester_name"] = .string(s) }
        if let s = Self.trimmed(requesterEmail) { data["requester_email"] = .string(s) }
        return Mutation(entity: CustomerRequest.entity, id: UUID().uuidString.lowercased(), kind: "create", data: data)
    }

    nonisolated static func trimmed(_ s: String?) -> String? {
        guard let t = s?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty else { return nil }
        return t
    }

    /// From a customer page: a new issue in the default team (or the first team I am on) with
    /// the request on it, sent as one batch (the server makes both or neither). The request keeps
    /// who asked and where (requester name, email, source link). Returns the issue id.
    @discardableResult
    public func createIssueWithRequest(customerId: String, title: String, body: String, teamId: String? = nil, important: Bool = false,
                                       sourceURL: String? = nil, requesterName: String? = nil, requesterEmail: String? = nil) -> String? {
        guard let team = teamId ?? requestTeam else { return nil }
        let issue = issueCreateMutation(teamId: team, title: title)
        guard let request = requestCreateMutation(customerId: customerId, issueId: issue.id, projectId: nil, body: body, sourceURL: sourceURL,
                                                  requesterName: requesterName, requesterEmail: requesterEmail, important: important) else { return nil }
        submit([issue, request])
        stampNewIssue(issue.id)
        patchLocal(entity: CustomerRequest.entity, id: request.id, ["created_at": .string(Dates.now()), "creator_id": .from(meId)])
        return issue.id
    }

    // MARK: Editing a customer (CUST-02)

    /// Renames a customer; false (nothing sent) when the name is blank or unchanged.
    @discardableResult
    public func renameCustomer(_ id: String, _ name: String) -> Bool {
        guard canEditCustomerField("name"), let c = customers[id], let n = Self.trimmed(name), n != c.name else { return false }
        updateCustomer(id, ["name": .string(n)])
        return true
    }

    /// Replaces a customer's external IDs with those in `text` (commas, spaces or lines between
    /// them); false when they are unchanged.
    @discardableResult
    public func setCustomerExternalIds(_ id: String, _ text: String) -> Bool {
        guard let c = customers[id] else { return false }
        let ids = Customer.list(text)
        guard ids != c.externalIds else { return false }
        updateCustomer(id, ["external_ids": .array(ids.map(JSON.string))])
        return true
    }

    /// Replaces a customer's domains (the server normalizes them); false when unchanged.
    @discardableResult
    public func setCustomerDomains(_ id: String, _ text: String) -> Bool {
        guard let c = customers[id] else { return false }
        let list = Customer.list(text)
        guard canEditCustomerField("domains"), list != c.domains else { return false }
        updateCustomer(id, ["domains": .array(list.map(JSON.string))])
        return true
    }

    /// Sets the logo to an uploaded file (`/api/files/…`), or removes it (nil).
    public func setCustomerLogo(_ id: String, url: String?) {
        guard let c = customers[id], c.logoURL != url else { return }
        updateCustomer(id, ["logo_url": .from(url)])
    }

    // MARK: Editing a request (CUST-08)

    /// Changes a request's quote, source, requester or customer. Only what differs is sent;
    /// a cleared source or requester becomes null. Returns why nothing was sent, or nil.
    @discardableResult
    public func editCustomerRequest(_ id: String, body: String? = nil, sourceURL: String? = nil, requesterName: String? = nil,
                                    requesterEmail: String? = nil, customerId: String? = nil) -> String? {
        guard let r = customerRequests[id] else { return "This request no longer exists." }
        var data: Row = [:]
        if let body, body != r.body {
            guard Self.trimmed(body) != nil else { return "A request needs a quote." }
            data["body"] = .string(body)
        }
        if let sourceURL {
            let s = Self.trimmed(sourceURL)
            if let s, !(s.lowercased().hasPrefix("http://") || s.lowercased().hasPrefix("https://")) { return "The source must be an http or https link." }
            if s != r.sourceURL { data["source_url"] = .from(s) }
        }
        if let requesterName, Self.trimmed(requesterName) != r.requesterName { data["requester_name"] = .from(Self.trimmed(requesterName)) }
        if let requesterEmail, Self.trimmed(requesterEmail) != r.requesterEmail { data["requester_email"] = .from(Self.trimmed(requesterEmail)) }
        if let customerId, customerId != r.customerId {
            guard customers[customerId] != nil else { return "Pick a customer." }
            data["customer_id"] = .string(customerId)
        }
        guard !data.isEmpty else { return "Nothing changed." }
        updateCustomerRequest(id, data)
        return nil
    }

    // MARK: The customer page's display options (CUST-03)

    /// The customer page's display options, mine (synced, private to me), else the defaults.
    public var customerPageDisplay: CustomerPageDisplay {
        guard let me = meId, let row = viewPreferences.values.first(where: { $0.viewKey == CustomerPageDisplay.viewKey && $0.userId == me }) else {
            return CustomerPageDisplay()
        }
        return ViewJSON.decode(CustomerPageDisplay.self, JSONCoding.encodeString(row.display)) ?? CustomerPageDisplay()
    }

    /// Keeps my customer page display options (one setting for every customer page).
    public func setCustomerPageDisplay(_ display: CustomerPageDisplay) {
        guard let me = meId else { return }
        let json = Self.parseObject(ViewJSON.encode(display))
        if let row = viewPreferences.values.first(where: { $0.viewKey == CustomerPageDisplay.viewKey && $0.userId == me }) {
            guard row.display != json else { return }
            submit([Mutation(entity: ViewPreference.entity, id: row.id, kind: "update", data: ["display": json])])
        } else {
            submit([Mutation(entity: ViewPreference.entity, id: UUID().uuidString.lowercased(), kind: "create",
                             data: ["view_key": .string(CustomerPageDisplay.viewKey), "user_id": .string(me), "display": json])])
        }
    }

    /// The customer page's issues in groups, ordered as `display` says.
    public func customerIssueSections(_ customerId: String, display: CustomerPageDisplay) -> [IssueSection] {
        let list = customerIssues(customerId)
        var out = group(list, by: display.grouping.issueGrouping, teamId: nil, showEmpty: false)
        let count = Dictionary(uniqueKeysWithValues: list.map { ($0.id, requests(onIssue: $0.id).count) })
        let less: (Issue, Issue) -> Bool
        switch display.ordering {
        case .requests: less = { (count[$0.id] ?? 0, -$0.priority.rank, $0.id) > (count[$1.id] ?? 0, -$1.priority.rank, $1.id) }
        case .priority: less = { ($0.priority.rank, -(count[$0.id] ?? 0), $0.id) < ($1.priority.rank, -(count[$1.id] ?? 0), $1.id) }
        case .updated: less = { ($0.updatedAt, $0.id) > ($1.updatedAt, $1.id) }
        case .created: less = { ($0.createdAt, $0.id) > ($1.createdAt, $1.id) }
        }
        for i in out.indices { out[i].issues.sort(by: less) }
        return out
    }

    /// The team new issues from a customer page go to: the workspace default when it is in use,
    /// else the composer's usual team.
    public var requestTeam: String? { composerTeam(preferring: [customerSettings?.defaultTeamId]) }

    public func updateCustomerRequest(_ id: String, _ fields: Row) {
        guard customerRequests[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: CustomerRequest.entity, id: id, kind: "update", data: fields)])
    }

    public func toggleImportant(_ requestId: String) {
        guard let r = customerRequests[requestId] else { return }
        updateCustomerRequest(requestId, ["important": .bool(!r.important)])
    }

    public func deleteCustomerRequest(_ id: String) {
        guard customerRequests[id] != nil else { return }
        submit([Mutation(entity: CustomerRequest.entity, id: id, kind: "delete")])
    }

    /// Follows or stops following a customer page.
    public func toggleFollowCustomer(_ customerId: String) {
        if let s = customerSubscriptions.values.first(where: { $0.customerId == customerId && $0.userId == meId }) {
            submit([Mutation(entity: CustomerSubscription.entity, id: s.id, kind: "delete")])
        } else {
            submit([Mutation(entity: CustomerSubscription.entity, id: UUID().uuidString.lowercased(), kind: "create", data: ["customer_id": .string(customerId), "user_id": .from(meId)])])
        }
    }

    /// Admin settings: the switch, revenue unit, default team, exclusions.
    public func setCustomerSource(_ source: CustomerRequestSource, enabled: Bool) {
        guard let settings = customerSettings, settings.usesSource(source) != enabled else { return }
        var disabled = settings.disabledSources
        if enabled { disabled.remove(source.rawValue) } else { disabled.insert(source.rawValue) }
        updateCustomerSettings(["disabled_sources": .array(disabled.sorted().map(JSON.string))])
    }

    public func updateCustomerSettings(_ fields: Row) {
        guard customerSettings != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: CustomerSettings.entity, id: CustomerSettings.rowId, kind: "update", data: fields)])
    }

    @discardableResult
    public func createCustomerAttribute(_ entity: String, name: String, color: String) -> String {
        let id = UUID().uuidString.lowercased()
        submit([Mutation(entity: entity, id: id, kind: "create", data: ["name": .string(name), "color": .string(color)])])
        return id
    }

    public func deleteCustomerAttribute(_ entity: String, id: String) {
        submit([Mutation(entity: entity, id: id, kind: "delete")])
    }

    // MARK: Alerts

    /// What a customer-request alert says after the actor's name.
    public func customerSentence(_ n: InboxNotification) -> String? {
        let customer = n.data["customer_name"]?.string ?? "a customer"
        let place = n.issueId.flatMap { issues[$0] }.map { identifier($0) } ?? n.projectId.flatMap { projects[$0]?.name } ?? "an issue"
        switch n.kind {
        case .customerRequest: return "added a request from \(customer) to \(place)"
        case .customerRequestAdded: return "added a request from \(customer) to \(place)"
        case .customerRequestImportant: return "marked a request from \(customer) on \(place) as important"
        case .customerRequestCompleted: return "completed \(place), requested by \(customer)"
        case .customerRequestCanceled: return "canceled \(place), requested by \(customer)"
        default: return nil
        }
    }
}

extension SyncEngine {
    /// The CSV of the requests on one issue, project or customer (IMP-05).
    public func customerRequestsCSV(issue: String? = nil, project: String? = nil, customer: String? = nil) async throws -> String {
        let q = issue.map { "issue=\($0)" } ?? project.map { "project=\($0)" } ?? customer.map { "customer=\($0)" } ?? ""
        guard let req = request("/api/customer-requests.csv?\(q)") else { throw SyncError.badResponse(0) }
        return String(decoding: try await send(req), as: UTF8.self)
    }
}

extension Workspace {
    /// An issue's values for a customer filter field (`[nil]` when it has none; counts are "0").
    func customerValues(_ field: FilterCondition.Field, _ issueId: String) -> [String?] {
        let reqs = requests(onIssue: issueId)
        var ids: [String] = []
        for r in reqs.reversed() where !ids.contains(r.customerId) { ids.append(r.customerId) }
        func orNone(_ v: [String?]) -> [String?] { v.isEmpty ? [nil] : v }
        let list = ids.compactMap { customers[$0] }
        switch field {
        case .customer: return orNone(ids.map { $0 })
        case .customerCount: return [String(ids.count)]
        case .customerImportantCount: return [String(Set(reqs.filter(\.important).map(\.customerId)).count)]
        case .customerTier: return orNone(list.compactMap(\.tierId))
        case .customerStatus: return orNone(list.compactMap(\.statusId))
        case .customerRevenue: return orNone(list.compactMap { $0.revenue.map(String.init) })
        case .customerSize: return orNone(list.compactMap { $0.size.map(String.init) })
        default: return [nil]
        }
    }
}

// MARK: Synced customer attributes (CUST-14)

public struct CustomerAttributeMapping: Hashable, Sendable {
    public static let sources = ["intercom", "zendesk", "front", "salesforce"]
    public static let attributes = ["owner", "revenue", "size", "status", "tier"]
    public let source: String
    public var fields: [String: String] = [:]
    public var allowManual = false

    public init(source: String = "none") { self.source = source }

    init(_ row: Row) {
        source = row["source"]?.string ?? "none"
        fields = row["fields"]?.object?.compactMapValues(\.string) ?? [:]
        allowManual = row["allow_manual"]?.bool ?? false
    }

    public var active: Bool { source != "none" }

    public var json: JSON {
        .object(["source": .string(source), "fields": .object(fields.mapValues(JSON.string)), "allow_manual": .bool(allowManual)])
    }

    public func canEdit(_ field: String) -> Bool {
        guard active else { return true }
        if field == "name" || field == "domains" { return false }
        let key = field.hasSuffix("_id") ? String(field.dropLast(3)) : field
        return !Self.attributes.contains(key) || (allowManual && fields[key] == nil)
    }
}

extension Workspace {
    public func setCustomerAttributeMapping(_ mapping: CustomerAttributeMapping) {
        guard customerSettings?.mapping != mapping else { return }
        updateCustomerSettings(["attribute_sync": mapping.json])
    }

    public func canEditCustomerField(_ key: String) -> Bool {
        customerSettings?.mapping.canEdit(key) ?? true
    }
}

extension SyncEngine {
    public func customerAttributeStatus(refresh: Bool = false) async throws -> Row {
        guard let req = request("/api/customer-attributes", method: refresh ? "POST" : "GET") else {
            throw SupportError.message("Not connected to a server")
        }
        let (data, status) = try await sendForAnswer(req)
        let row = try JSONDecoder().decode(Row.self, from: data)
        guard (200..<300).contains(status) else {
            throw SupportError.message(row["error"]?.object?["message"]?.string ?? "Server returned \(status)")
        }
        return row
    }
}
