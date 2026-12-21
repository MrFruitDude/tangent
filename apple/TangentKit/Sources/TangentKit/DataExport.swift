import Foundation

/// The Google Sheets export (INT-67, INT-68, INT-69) as Settings › Integrations shows it:
/// `GET /api/integrations/google-sheets` (server/src/google_sheets.rs). Tangent keeps a
/// spreadsheet of every public-team issue (and optionally projects and initiatives) in an
/// admin's Google Drive, rewriting it every hour when something changed.
public struct GoogleSheetsStatus: Equatable, Sendable {
    /// Whether the server has a Google OAuth client.
    public var configured: Bool
    public var connected: Bool
    /// The Google account's address.
    public var account: String?
    public var projects: Bool
    public var initiatives: Bool
    public var sheets: [Sheet]
    public var lastSyncAt: Date?
    public var nextSyncAt: Date?
    public var lastError: String?
    /// What the update just done wrote, when this answers one.
    public var lastSync: [Written]?

    public struct Sheet: Equatable, Sendable, Identifiable {
        /// `issues`, `projects` or `initiatives`.
        public var kind: String
        public var title: String
        public var enabled: Bool
        public var url: URL?
        public var rows: Int
        public var updatedAt: Date?
        public var id: String { kind }

        /// "1,204 issues", or that the spreadsheet comes with the next update.
        public var rowsLine: String {
            guard url != nil else { return "Created on the next update" }
            return GoogleSheetsStatus.count(rows, kind)
        }
    }

    public struct Written: Equatable, Sendable {
        public var kind: String
        public var rows: Int
        public var created: Bool
        public init(kind: String, rows: Int, created: Bool) { self.kind = kind; self.rows = rows; self.created = created }
    }

    public init(configured: Bool = false, connected: Bool = false, account: String? = nil, projects: Bool = false, initiatives: Bool = false, sheets: [Sheet] = [], lastSyncAt: Date? = nil, nextSyncAt: Date? = nil, lastError: String? = nil, lastSync: [Written]? = nil) {
        self.configured = configured; self.connected = connected; self.account = account; self.projects = projects; self.initiatives = initiatives
        self.sheets = sheets; self.lastSyncAt = lastSyncAt; self.nextSyncAt = nextSyncAt; self.lastError = lastError; self.lastSync = lastSync
    }

    static func count(_ n: Int, _ kind: String) -> String {
        let one = kind.hasSuffix("ies") ? String(kind.dropLast(3)) + "y" : String(kind.dropLast())
        let f = NumberFormatter()
        f.numberStyle = .decimal
        f.locale = Locale(identifier: "en_US")
        return "\(f.string(from: NSNumber(value: n)) ?? String(n)) \(n == 1 ? one : kind)"
    }

    static func date(_ v: Any?) -> Date? {
        guard let s = v as? String else { return nil }
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: s) ?? ISO8601DateFormatter().date(from: s)
    }

    public static func decode(_ data: Data) throws -> GoogleSheetsStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw DataExportError.message("Unexpected answer from the server") }
        let settings = o["settings"] as? [String: Any] ?? [:]
        let sheets = (o["sheets"] as? [[String: Any]] ?? []).map { s in
            Sheet(kind: s["kind"] as? String ?? "", title: s["title"] as? String ?? "", enabled: s["enabled"] as? Bool ?? false,
                  url: (s["url"] as? String).flatMap(URL.init(string:)), rows: s["rows"] as? Int ?? 0, updatedAt: date(s["updated_at"]))
        }
        let sync = ((o["sync"] as? [String: Any])?["sheets"] as? [[String: Any]])?.map {
            Written(kind: $0["kind"] as? String ?? "", rows: $0["rows"] as? Int ?? 0, created: $0["created"] as? Bool ?? false)
        }
        return GoogleSheetsStatus(
            configured: o["configured"] as? Bool ?? false,
            connected: o["connected"] as? Bool ?? false,
            account: o["account"] as? String,
            projects: settings["projects"] as? Bool ?? false,
            initiatives: settings["initiatives"] as? Bool ?? false,
            sheets: sheets,
            lastSyncAt: date(o["last_sync_at"]),
            nextSyncAt: date(o["next_sync_at"]),
            lastError: (o["last_error"] as? String) ?? ((o["connection"] as? [String: Any])?["last_error"] as? String),
            lastSync: sync
        )
    }

    /// The line under the account.
    public var summary: String {
        if !connected { return configured ? "Not connected" : "The server has no Google OAuth client yet" }
        if let lastError { return "Last update failed: \(lastError)" }
        return "Updated every hour when something changes"
    }

    /// The notice after "Update now" or the command menu's update.
    public static func updatedNotice(_ written: [Written]) -> String {
        "Google Sheets updated: " + written.map { count($0.rows, $0.kind) }.joined(separator: ", ") + "."
    }
}

/// The Airbyte export's key (INT-80): `GET /api/integrations/airbyte` (server/src/airbyte.rs).
/// The open-source source in `integrations/airbyte/` reads the workspace with it.
public struct AirbyteStatus: Equatable, Sendable {
    public var enabled: Bool
    public var keyOwner: String?
    public var keyCreatedAt: Date?
    public var graphqlURL: String
    /// Only in the answer that turned it on: shown once.
    public var apiKey: String?

    public init(enabled: Bool = false, keyOwner: String? = nil, keyCreatedAt: Date? = nil, graphqlURL: String = "", apiKey: String? = nil) {
        self.enabled = enabled; self.keyOwner = keyOwner; self.keyCreatedAt = keyCreatedAt; self.graphqlURL = graphqlURL; self.apiKey = apiKey
    }

    public static func decode(_ data: Data) throws -> AirbyteStatus {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw DataExportError.message("Unexpected answer from the server") }
        let key = o["key"] as? [String: Any]
        return AirbyteStatus(enabled: o["enabled"] as? Bool ?? false, keyOwner: key?["userName"] as? String, keyCreatedAt: GoogleSheetsStatus.date(key?["createdAt"]),
                             graphqlURL: o["graphqlUrl"] as? String ?? "", apiKey: o["apiKey"] as? String)
    }

    public var summary: String {
        guard enabled else { return "Off" }
        return keyOwner.map { "On · key issued by \($0)" } ?? "On"
    }
}

public enum GoogleSheetsRules {
    /// The sync copies every public issue into a spreadsheet, so it is a workspace export and
    /// the server answers its endpoints for owners only (MEM-07).
    public static func mayManage(me: User?) -> Bool { MemberRules.exportsWorkspace(me) }
}

public enum AirbyteRules {
    /// Only a workspace owner turns the Airbyte export on, regenerates or revokes its key.
    public static func mayTurnOn(me: User?) -> Bool { me?.isOwner == true }
    /// Who sees the section's state: people who manage integrations.
    public static func maySee(me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_integrations", me: me, permissions: permissions)
    }
}

public enum DataExportError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func dataExportCall(_ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> Data? {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request(path, method: method, body: data) else { throw DataExportError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw DataExportError.message(message ?? "Server returned \(status)")
        }
        return status == 204 ? nil : answer
    }

    public func googleSheetsStatus() async throws -> GoogleSheetsStatus {
        try await dataExportCall("/api/integrations/google-sheets").map(GoogleSheetsStatus.decode) ?? GoogleSheetsStatus()
    }

    /// The Google consent page to open in the browser.
    public func googleSheetsConnectURL() async throws -> URL {
        let data = try await dataExportCall("/api/integrations/google-sheets/connect", method: "POST", body: [:]) ?? Data()
        let o = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        guard let s = o?["url"] as? String, let url = URL(string: s) else { throw DataExportError.message("The server sent no Google page") }
        return url
    }

    /// Switch the project or initiative spreadsheet; `nil` leaves one as it is.
    public func googleSheetsSettings(projects: Bool? = nil, initiatives: Bool? = nil) async throws -> GoogleSheetsStatus {
        var body: [String: Any] = [:]
        if let projects { body["projects"] = projects }
        if let initiatives { body["initiatives"] = initiatives }
        return try await dataExportCall("/api/integrations/google-sheets/settings", method: "PUT", body: body).map(GoogleSheetsStatus.decode) ?? GoogleSheetsStatus()
    }

    /// Update the spreadsheets now.
    public func googleSheetsSync() async throws -> GoogleSheetsStatus {
        try await dataExportCall("/api/integrations/google-sheets/sync", method: "POST", body: [:]).map(GoogleSheetsStatus.decode) ?? GoogleSheetsStatus()
    }

    public func googleSheetsDisconnect() async throws {
        _ = try await dataExportCall("/api/integrations/google-sheets", method: "DELETE")
    }

    public func airbyteStatus() async throws -> AirbyteStatus {
        try await dataExportCall("/api/integrations/airbyte").map(AirbyteStatus.decode) ?? AirbyteStatus()
    }

    /// Turn the export on (or regenerate its key); the answer carries the key once.
    public func airbyteEnable() async throws -> AirbyteStatus {
        try await dataExportCall("/api/integrations/airbyte", method: "POST", body: [:]).map(AirbyteStatus.decode) ?? AirbyteStatus()
    }

    public func airbyteDisable() async throws {
        _ = try await dataExportCall("/api/integrations/airbyte", method: "DELETE")
    }
}
