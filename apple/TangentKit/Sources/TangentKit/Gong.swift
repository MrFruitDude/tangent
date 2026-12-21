import Foundation

/// The Gong connector (INT-81, INT-82) as Settings › Integrations shows it:
/// `GET /api/integrations/gong` (server/src/gong.rs). Customer calls recorded in Gong are
/// reviewed and their findings filed as triage issues; this is the connection, its settings and
/// what the last polls did.
public struct GongStatus: Equatable, Sendable {
    public var connected: Bool
    /// The Gong workspace's name.
    public var account: String?
    /// `active`, `error` or `disconnected`.
    public var status: String?
    public var lastError: String?
    public var settings: Settings
    public var reviewed: Int
    public var skipped: Int
    public var issues: Int
    public var recent: [Call]
    public var agentEnabled: Bool
    /// What the poll just done found, when this answers a sync.
    public var lastSync: SyncResult?

    public struct Settings: Equatable, Sendable {
        public var intake: Bool
        public var teamId: String?
        public var guidance: String
        public var mentionParticipants: Bool
        public init(intake: Bool = false, teamId: String? = nil, guidance: String = "", mentionParticipants: Bool = false) {
            self.intake = intake; self.teamId = teamId; self.guidance = guidance; self.mentionParticipants = mentionParticipants
        }
    }

    /// One call Tangent looked at.
    public struct Call: Equatable, Sendable, Identifiable {
        public var id: String
        public var title: String
        /// `filed`, `no findings` or `skipped`.
        public var status: String
        public var reason: String?
        public var issues: [String]
        /// The line Settings shows: "Filed TNG-15, TNG-16", "Skipped: internal", "Nothing to file".
        public var outcome: String {
            switch status {
            case "filed": "Filed \(issues.joined(separator: ", "))"
            case "skipped": "Skipped: \(reason ?? "not reviewed")"
            case "failed": "Failed, will retry: \(reason ?? "unknown error")"
            default: "Nothing actionable"
            }
        }
    }

    public struct SyncResult: Equatable, Sendable {
        public var calls: Int
        public var reviewed: Int
        public var skipped: Int
        public var issues: [String]
        public var waiting: String?
    }

    public init(connected: Bool = false, account: String? = nil, status: String? = nil, lastError: String? = nil, settings: Settings = Settings(), reviewed: Int = 0, skipped: Int = 0, issues: Int = 0, recent: [Call] = [], agentEnabled: Bool = true, lastSync: SyncResult? = nil) {
        self.connected = connected; self.account = account; self.status = status; self.lastError = lastError; self.settings = settings
        self.reviewed = reviewed; self.skipped = skipped; self.issues = issues; self.recent = recent; self.agentEnabled = agentEnabled; self.lastSync = lastSync
    }

    public static func decode(_ data: Data) throws -> GongStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw GongError.message("Unexpected answer from the server") }
        let c = o["connection"] as? [String: Any]
        let s = o["settings"] as? [String: Any] ?? [:]
        let counts = o["counts"] as? [String: Any] ?? [:]
        let recent = (o["recent"] as? [[String: Any]] ?? []).map { r in
            Call(id: r["call_id"] as? String ?? "", title: r["title"] as? String ?? "Untitled call", status: r["status"] as? String ?? "", reason: r["reason"] as? String, issues: r["issues"] as? [String] ?? [])
        }
        let sync = (o["sync"] as? [String: Any]).map {
            SyncResult(calls: $0["calls"] as? Int ?? 0, reviewed: $0["reviewed"] as? Int ?? 0, skipped: $0["skipped"] as? Int ?? 0, issues: $0["issues"] as? [String] ?? [], waiting: $0["waiting"] as? String)
        }
        return GongStatus(
            connected: o["connected"] as? Bool ?? false,
            account: c?["account"] as? String,
            status: c?["status"] as? String,
            lastError: c?["last_error"] as? String,
            settings: Settings(intake: s["intake"] as? Bool ?? false, teamId: s["team_id"] as? String, guidance: s["guidance"] as? String ?? "", mentionParticipants: s["mention_participants"] as? Bool ?? false),
            reviewed: counts["reviewed"] as? Int ?? 0,
            skipped: counts["skipped"] as? Int ?? 0,
            issues: counts["issues"] as? Int ?? 0,
            recent: recent,
            agentEnabled: o["agent_enabled"] as? Bool ?? true,
            lastSync: sync
        )
    }

    /// The line under the workspace name.
    public var summary: String {
        if status == "error", let lastError { return "Polling failed: \(lastError)" }
        if !settings.intake { return "Recording intake is off" }
        if !agentEnabled { return "The workspace agent is off; calls wait until it is on" }
        let calls = reviewed == 1 ? "1 call reviewed" : "\(reviewed) calls reviewed"
        let filed = issues == 1 ? "1 issue filed" : "\(issues) issues filed"
        var parts = [calls, filed]
        if skipped > 0 { parts.append("\(skipped) skipped") }
        return parts.joined(separator: " · ")
    }
}

/// Who Settings › Integrations › Gong is for.
public enum GongRules {
    /// The server answers `/api/integrations/gong` only for `manage_integrations`.
    public static func mayManage(me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_integrations", me: me, permissions: permissions)
    }

    /// Recording intake can be switched on only once a team is picked (the server's rule).
    public static func mayTurnOnIntake(_ s: GongStatus.Settings) -> Bool {
        s.teamId != nil
    }

    /// Routing guidance is limited to 4,000 characters (the server's rule).
    public static let guidanceLimit = 4000

    /// Guidance length as the server counts it: Unicode scalars (Rust's `chars()`), not the
    /// grapheme clusters `String.count` gives, so an emoji with a skin tone counts as two.
    public static func guidanceLength(_ s: String) -> Int { s.unicodeScalars.count }

    /// Whether the server takes this guidance.
    public static func guidanceFits(_ s: String) -> Bool { guidanceLength(s) <= guidanceLimit }
}

public enum GongError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func gongCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> GongStatus? {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw GongError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw GongError.message(message ?? "Server returned \(status)")
        }
        return status == 204 ? nil : try GongStatus.decode(answer)
    }

    public func gongStatus() async throws -> GongStatus {
        try await gongCall("/api/integrations/gong") ?? GongStatus()
    }

    /// Check the access key against Gong and keep it.
    public func gongConnect(accessKey: String, secret: String, baseURL: String? = nil) async throws -> GongStatus {
        var body: [String: Any] = ["accessKey": accessKey, "accessKeySecret": secret]
        if let baseURL, !baseURL.isEmpty { body["baseUrl"] = baseURL }
        return try await gongCall("/api/integrations/gong", method: "POST", body: body) ?? GongStatus()
    }

    /// Change any of the settings; `nil` leaves one as it is.
    public func gongSettings(intake: Bool? = nil, teamId: String? = nil, guidance: String? = nil, mentionParticipants: Bool? = nil) async throws -> GongStatus {
        var body: [String: Any] = [:]
        if let intake { body["intake"] = intake }
        if let teamId { body["teamId"] = teamId }
        if let guidance { body["guidance"] = guidance }
        if let mentionParticipants { body["mentionParticipants"] = mentionParticipants }
        return try await gongCall("/api/integrations/gong/settings", method: "PUT", body: body) ?? GongStatus()
    }

    public func gongSync() async throws -> GongStatus {
        try await gongCall("/api/integrations/gong/sync", method: "POST", body: [:]) ?? GongStatus()
    }

    public func gongDisconnect() async throws {
        _ = try await gongCall("/api/integrations/gong", method: "DELETE")
    }
}
