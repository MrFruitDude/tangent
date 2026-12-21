import Foundation

/// Sentry and the two-way monitoring connectors (server/src/monitoring/): what Settings ›
/// Integrations › Monitoring shows, and the Sentry indicator in list and board rows (INT-45).
public struct MonitoringVendor: Identifiable, Equatable, Sendable {
    public struct Field: Equatable, Sendable {
        public var key: String
        public var label: String
        public var required: Bool
        public var secret: Bool
    }

    public var id: String
    public var name: String
    /// What the vendor's record is called ("fault", "incident", "case").
    public var noun: String
    public var connected: Bool
    public var account: String?
    /// `active`, `error` or `disconnected`; with the last error (status only).
    public var status: String?
    public var lastError: String?
    /// How many issues link a record of this vendor.
    public var links: Int
    public var syncStatus: Bool
    public var syncComments: Bool
    public var hasSettings: Bool
    /// What the write-back tells the vendor (`resolve`, `reopen`, `cancel`, `start`, `comment`,
    /// `assign`, `link`, `unlink`).
    public var writes: [String]
    public var fields: [Field]
    /// The inbound adapter name for vendors that file through an inbound address.
    public var inboundAdapter: String?
    /// Sentry: what to enter when registering the integration in Sentry.
    public var webhookURL: String?
    public var schemaURL: String?
    public var organization: String?
    public var installation: String?
    /// Returned only after a manual Spike import or refresh.
    public var syncedIssue: String?

    /// One line under the vendor's name.
    public var summary: String {
        if !connected { return fields.isEmpty ? "Files issues through an inbound address" : "Not connected" }
        var parts = [account ?? name]
        if status == "error" { parts.append(lastError ?? "Needs attention") }
        parts.append(links == 1 ? "1 linked issue" : "\(links) linked issues")
        return parts.joined(separator: " · ")
    }

    /// What the write-back does, in words ("Resolves, reopens, ignores and comments").
    public var writesLine: String {
        let words: [(String, String)] = [("resolve", "resolves"), ("reopen", "reopens"), ("cancel", id == "rollbar" ? "mutes" : id == "flare" ? "snoozes" : id == "datadog" ? "archives" : "ignores"),
                                         ("start", id == "spike" ? "acknowledges" : "starts"), ("comment", "copies comments"), ("assign", "syncs the assignee by email"), ("link", "shows links in \(name)")]
        let on = words.filter { writes.contains($0.0) }.map(\.1)
        guard !on.isEmpty else { return "Nothing is written back to \(name)" }
        let text = on.count == 1 ? on[0] : on.dropLast().joined(separator: ", ") + " and " + on.last!
        return text.prefix(1).uppercased() + text.dropFirst()
    }

    static func decode(_ o: [String: Any]) -> MonitoringVendor {
        let conn = o["connection"] as? [String: Any]
        let settings = o["settings"] as? [String: Any] ?? [:]
        let sentry = o["sentry"] as? [String: Any]
        let fields = (o["fields"] as? [[String: Any]] ?? []).map {
            Field(key: $0["key"] as? String ?? "", label: $0["label"] as? String ?? "", required: $0["required"] as? Bool ?? false, secret: $0["secret"] as? Bool ?? false)
        }
        return MonitoringVendor(
            id: o["id"] as? String ?? "", name: o["name"] as? String ?? "", noun: o["noun"] as? String ?? "issue",
            connected: o["connected"] as? Bool ?? false, account: conn?["account"] as? String, status: conn?["status"] as? String,
            lastError: conn?["last_error"] as? String, links: (o["links"] as? NSNumber)?.intValue ?? 0,
            syncStatus: settings["sync_status"] as? Bool ?? true, syncComments: settings["sync_comments"] as? Bool ?? true,
            hasSettings: o["has_settings"] as? Bool ?? false, writes: o["writes"] as? [String] ?? [], fields: fields,
            inboundAdapter: o["inbound_adapter"] as? String,
            webhookURL: sentry?["webhook_url"] as? String, schemaURL: sentry?["schema_url"] as? String,
            organization: sentry?["organization"] as? String, installation: sentry?["installation"] as? String,
            syncedIssue: o["synced_issue"] as? String)
    }

    /// Decode `GET /api/monitoring` (`{vendors: [...]}`) or one vendor's answer.
    public static func decodeList(_ data: Data) throws -> [MonitoringVendor] {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [] }
        if let list = o["vendors"] as? [[String: Any]] { return list.map(decode) }
        return [decode(o)]
    }
}

public enum MonitoringError: Error, LocalizedError {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func monitoringCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> [MonitoringVendor] {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request("/api/monitoring\(path)", method: method, body: data) else { throw MonitoringError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw MonitoringError.message(message ?? "Server returned \(status)")
        }
        return try MonitoringVendor.decodeList(answer)
    }

    public func monitoringVendors() async throws -> [MonitoringVendor] { try await monitoringCall("") }

    /// Check the credentials with the vendor and keep them; `apiURL` points at another API host.
    public func monitoringConnect(_ vendor: String, fields: [String: String], apiURL: String? = nil) async throws -> MonitoringVendor? {
        var body: [String: Any] = fields
        if let apiURL, !apiURL.isEmpty { body["api_url"] = apiURL }
        return try await monitoringCall("/\(vendor)/connection", method: "POST", body: body).first
    }

    public func syncSpikeIncident(_ counterId: String, teamId: String) async throws -> MonitoringVendor? {
        try await monitoringCall("/spike/sync", method: "POST", body: ["counter_id": counterId, "team_id": teamId]).first
    }

    public func monitoringDisconnect(_ vendor: String) async throws -> MonitoringVendor? {
        try await monitoringCall("/\(vendor)/connection", method: "DELETE").first
    }

    /// `sync_status` / `sync_comments`.
    public func monitoringSettings(_ vendor: String, _ patch: [String: Bool]) async throws -> MonitoringVendor? {
        try await monitoringCall("/\(vendor)/settings", method: "PUT", body: patch).first
    }
}

extension Workspace {
    /// The Sentry issue an issue links (the first linked Sentry attachment), for the row and card
    /// indicator (display property "Sentry"). Clicking it opens this URL.
    public func sentryLink(_ issueId: String) -> String? {
        let links: [String: String] = indexed("sentryLinks") {
            var out: [String: (String, Date)] = [:]
            for a in attachments.values where a.source == "sentry" && a.isLinked {
                guard let url = a.url, !url.isEmpty else { continue }
                if let have = out[a.issueId], have.1 <= a.createdAt { continue }
                out[a.issueId] = (url, a.createdAt)
            }
            return out.mapValues(\.0)
        }
        return links[issueId]
    }
}
