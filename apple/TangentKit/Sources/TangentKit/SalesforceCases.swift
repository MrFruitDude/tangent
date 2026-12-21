import Foundation

// Salesforce (INT-60 to INT-66, server/src/support/salesforce.rs). A case linked to an issue is
// an external link with source `salesforce`; its properties (status, priority, origin, type,
// reason) ride on the link as `metadata.case`, so views and triage rules can filter on them
// ("Salesforce case properties" in the filter menu). The settings the admin keeps in Tangent
// (restricted search, the status a case reopens to, the Account → customer attribute mapping)
// are `GET/PUT /api/salesforce/config`.

extension FilterCondition.Field {
    /// The Salesforce case fields, in menu order.
    public static let salesforceCase: [Self] = [.salesforceCaseStatus, .salesforceCasePriority, .salesforceCaseOrigin, .salesforceCaseType, .salesforceCaseReason]

    /// The key in a link's `metadata.case` this field reads; nil for other fields.
    public var salesforceCaseKey: String? {
        switch self {
        case .salesforceCaseStatus: "status"
        case .salesforceCasePriority: "priority"
        case .salesforceCaseOrigin: "origin"
        case .salesforceCaseType: "type"
        case .salesforceCaseReason: "reason"
        default: nil
        }
    }
}

extension Attachment {
    /// A linked Salesforce case's properties (`metadata.case`), empty for other links.
    public var salesforceCase: [String: String] {
        guard source == "salesforce", let c = metadata["case"]?.object else { return [:] }
        return c.compactMapValues { $0.string.flatMap { $0.isEmpty ? nil : $0 } }
    }
}

extension Workspace {
    /// issue id → the properties of each Salesforce case linked to it.
    public var salesforceCases: [String: [[String: String]]] {
        indexed("salesforceCases") {
            var out: [String: [[String: String]]] = [:]
            for a in attachments.values where a.source == "salesforce" { out[a.issueId, default: []].append(a.salesforceCase) }
            return out
        }
    }

    /// Whether any issue links a Salesforce case (the filter menu then offers the case fields).
    public var hasSalesforceCases: Bool { !salesforceCases.isEmpty }

    /// The issue's values for a case field: one per linked case that has it; `[nil]` when none.
    public func salesforceCaseValues(_ field: FilterCondition.Field, _ issueId: String) -> [String?] {
        guard let key = field.salesforceCaseKey else { return [nil] }
        let vals = Set((salesforceCases[issueId] ?? []).compactMap { $0[key] })
        return vals.isEmpty ? [nil] : vals.sorted().map { $0 }
    }

    /// The values the filter menu offers for a case field: those the linked cases hold.
    public func salesforceCaseOptions(_ field: FilterCondition.Field) -> [String] {
        guard let key = field.salesforceCaseKey else { return [] }
        return Set(salesforceCases.values.flatMap { $0.compactMap { $0[key] } }).sorted()
    }
}

/// `GET/PUT /api/salesforce/config`: the settings only Salesforce has.
public struct SalesforceConfig: Equatable, Sendable {
    public struct Field: Equatable, Sendable, Identifiable {
        public let name: String
        public let label: String
        public let type: String
        /// The customer attributes this field's type fits (`owner`, `tier`, `status`, `revenue`, `size`).
        public let fits: [String]
        public var id: String { name }
    }

    /// The customer attributes an Account field can feed, in the order Settings lists them.
    public static let attributes: [(key: String, title: String, kind: String)] = [
        ("owner", "Owner", "Text (an email address)"), ("tier", "Tier", "Text"), ("status", "Status", "Text"),
        ("revenue", "Revenue", "Number"), ("size", "Size", "Number"),
    ]

    public var restrictSearch = false
    public var reopenStatus = "New"
    public var reopenOnCompleted = false
    public var reopenOnCanceled = false
    public var noteOnClosed = false
    /// attribute → Account field API name.
    public var mapping: [String: String] = [:]
    /// The case status picklist, read live from Salesforce.
    public var caseStatuses: [String] = []
    public var accountFields: [Field] = []
    /// Why the live lists are empty, if Salesforce could not be read.
    public var liveError: String?

    public init() {}

    public static func decode(_ data: Data) throws -> SalesforceConfig {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw SupportError.message("Unexpected answer from the server") }
        var c = SalesforceConfig()
        c.restrictSearch = o["restrict_search"] as? Bool ?? false
        c.reopenStatus = o["reopen_status"] as? String ?? "New"
        c.reopenOnCompleted = o["reopen_on_completed"] as? Bool ?? false
        c.reopenOnCanceled = o["reopen_on_canceled"] as? Bool ?? false
        c.noteOnClosed = o["note_on_closed"] as? Bool ?? false
        for (k, v) in o["account_mapping"] as? [String: Any] ?? [:] { if let f = v as? String, !f.isEmpty { c.mapping[k] = f } }
        c.caseStatuses = o["case_statuses"] as? [String] ?? []
        c.accountFields = (o["account_fields"] as? [[String: Any]] ?? []).compactMap { f in
            guard let n = f["name"] as? String else { return nil }
            return Field(name: n, label: f["label"] as? String ?? n, type: f["type"] as? String ?? "", fits: f["fits"] as? [String] ?? [])
        }
        c.liveError = o["live_error"] as? String
        return c
    }

    /// The Account fields an attribute may be mapped to (their type fits).
    public func fields(for attribute: String) -> [Field] {
        accountFields.filter { $0.fits.contains(attribute) }.sorted { $0.label.localizedCaseInsensitiveCompare($1.label) == .orderedAscending }
    }

    /// The mapping with one attribute changed (nil clears it), as the server takes it.
    public func mapping(setting attribute: String, to field: String?) -> [String: Any] {
        var m: [String: Any] = mapping
        if let field, !field.isEmpty { m[attribute] = field } else { m[attribute] = NSNull() }
        return m
    }

    /// One line for the automation readout and the section's summary.
    public var summary: String {
        let map = SalesforceConfig.attributes.compactMap { a in mapping[a.key].map { "\(a.key)=\($0)" } }
        return "restrict \(restrictSearch ? "on" : "off") · reopen to \(reopenStatus) (completed \(reopenOnCompleted ? "on" : "off"), canceled \(reopenOnCanceled ? "on" : "off")) · notes \(noteOnClosed ? "on" : "off") · mapping \(map.isEmpty ? "none" : map.joined(separator: ",")) · statuses \(caseStatuses.joined(separator: "/"))"
    }
}

extension SyncEngine {
    private func salesforceCall(method: String = "GET", body: [String: Any]? = nil) async throws -> SalesforceConfig {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request("/api/salesforce/config", method: method, body: data) else { throw SupportError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw SupportError.message(message ?? "Server returned \(status)")
        }
        return try SalesforceConfig.decode(answer)
    }

    public func salesforceConfig() async throws -> SalesforceConfig { try await salesforceCall() }

    /// Change some settings: `restrict_search`, `reopen_status`, `reopen_on_completed`,
    /// `reopen_on_canceled`, `note_on_closed`, `account_mapping`.
    public func salesforceUpdate(_ patch: [String: Any]) async throws -> SalesforceConfig {
        try await salesforceCall(method: "PUT", body: patch)
    }
}
