import Foundation

/// The Clockify connector (DIR-109) as Settings › Integrations shows it: `GET /api/integrations/clockify`
/// (server/src/clockify.rs). Hours logged in Clockify against an issue's identifier show on the
/// issue as a "Clockify" attachment; this is the connection and its last sync.
public struct ClockifyStatus: Equatable, Sendable {
    public var connected: Bool
    /// The Clockify workspace's name.
    public var account: String?
    /// `active`, `error` or `disconnected`.
    public var status: String?
    public var lastError: String?
    public var lastSuccessAt: String?
    /// Issues that show Clockify hours.
    public var issues: Int
    /// What the sync just done found, when this answers a connect or a sync.
    public var lastSync: SyncCounts?

    public struct SyncCounts: Equatable, Sendable {
        public var entries: Int
        public var matched: Int
        public var issues: Int
    }

    public init(connected: Bool = false, account: String? = nil, status: String? = nil, lastError: String? = nil, lastSuccessAt: String? = nil, issues: Int = 0, lastSync: SyncCounts? = nil) {
        self.connected = connected; self.account = account; self.status = status; self.lastError = lastError
        self.lastSuccessAt = lastSuccessAt; self.issues = issues; self.lastSync = lastSync
    }

    public static func decode(_ data: Data) throws -> ClockifyStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw ClockifyError.message("Unexpected answer from the server") }
        let c = o["connection"] as? [String: Any]
        let sync = (o["sync"] as? [String: Any]).map {
            SyncCounts(entries: $0["entries"] as? Int ?? 0, matched: $0["matched"] as? Int ?? 0, issues: $0["issues"] as? Int ?? 0)
        }
        return ClockifyStatus(
            connected: o["connected"] as? Bool ?? false,
            account: c?["account"] as? String,
            status: c?["status"] as? String,
            lastError: c?["last_error"] as? String,
            lastSuccessAt: c?["last_success_at"] as? String,
            issues: o["issues"] as? Int ?? 0,
            lastSync: sync
        )
    }

    /// The line under the workspace name: how many issues show hours, and the last sync or error.
    public var summary: String {
        if status == "error", let lastError { return "Sync failed: \(lastError)" }
        var parts = [issues == 1 ? "Hours on 1 issue" : "Hours on \(issues) issues"]
        if let s = lastSync { parts.append("last sync read \(s.entries) \(s.entries == 1 ? "entry" : "entries"), \(s.matched) named an issue") }
        return parts.joined(separator: " · ")
    }
}

/// Who Settings › Integrations › Clockify is for.
public enum ClockifyRules {
    /// Whether this person may read and change the connection. The server answers
    /// `/api/integrations/clockify` only for the `manage_integrations` permission, so the section
    /// asks for it only then; everyone else sees who manages it.
    public static func mayManage(me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_integrations", me: me, permissions: permissions)
    }
}

public enum ClockifyError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func clockifyCall(_ path: String, method: String = "GET", body: [String: String]? = nil) async throws -> ClockifyStatus? {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw ClockifyError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw ClockifyError.message(message ?? "Server returned \(status)")
        }
        return status == 204 ? nil : try ClockifyStatus.decode(answer)
    }

    public func clockifyStatus() async throws -> ClockifyStatus {
        try await clockifyCall("/api/integrations/clockify") ?? ClockifyStatus()
    }

    /// Check the key against the workspace, keep it, and sync once.
    public func clockifyConnect(apiKey: String, workspaceId: String, baseURL: String? = nil) async throws -> ClockifyStatus {
        var body = ["apiKey": apiKey, "workspaceId": workspaceId]
        if let baseURL, !baseURL.isEmpty { body["baseUrl"] = baseURL }
        return try await clockifyCall("/api/integrations/clockify", method: "POST", body: body) ?? ClockifyStatus()
    }

    public func clockifySync() async throws -> ClockifyStatus {
        try await clockifyCall("/api/integrations/clockify/sync", method: "POST", body: [:]) ?? ClockifyStatus()
    }

    public func clockifyDisconnect() async throws {
        _ = try await clockifyCall("/api/integrations/clockify", method: "DELETE")
    }
}
