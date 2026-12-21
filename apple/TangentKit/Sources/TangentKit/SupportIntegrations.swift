import Foundation

/// The support connectors (INT-46 to INT-59) as Settings › Integrations shows them:
/// `GET/PUT /api/support/{provider}/settings`, `POST/DELETE /api/support/{provider}/connection`
/// (server/src/support/mod.rs). Agents work in the vendor's sidebar app; admins connect the vendor
/// here and choose when tickets reopen, which notes they get, AI drafting and the form's templates.
public enum SupportProvider: String, CaseIterable, Sendable, Identifiable {
    case zendesk, intercom, front, salesforce

    public var id: String { rawValue }

    public var name: String {
        switch self {
        case .zendesk: "Zendesk"
        case .intercom: "Intercom"
        case .front: "Front"
        case .salesforce: "Salesforce"
        }
    }

    /// What the vendor calls one support thread.
    public var noun: String { self == .zendesk ? "ticket" : self == .salesforce ? "case" : "conversation" }

    /// Front's issue form has no templates.
    public var supportsTemplates: Bool { self != .front }

    /// One credential the Connect form asks for.
    public struct Field: Equatable, Sendable {
        public let key: String
        public let label: String
        public let prompt: String
        public let secure: Bool
        public let optional: Bool
    }

    /// What connecting needs, in the vendor's own terms.
    public var fields: [Field] {
        switch self {
        case .zendesk:
            [Field(key: "subdomain", label: "Subdomain", prompt: "acme (from acme.zendesk.com)", secure: false, optional: false),
             Field(key: "email", label: "Admin email", prompt: "you@company.com", secure: false, optional: false),
             Field(key: "api_token", label: "API token", prompt: "Admin Center › Apps and integrations › Zendesk API", secure: true, optional: false),
             Field(key: "app_secret", label: "Shared secret", prompt: "A long random value; enter the same one in the Zendesk app's settings", secure: true, optional: false)]
        case .intercom:
            [Field(key: "access_token", label: "Access token", prompt: "Developer Hub › your app › Authentication", secure: true, optional: false),
             Field(key: "client_secret", label: "Client secret", prompt: "Developer Hub › your app › Basic information", secure: true, optional: false)]
        case .front:
            [Field(key: "api_token", label: "API token", prompt: "Settings › Developers › API tokens", secure: true, optional: false)]
        case .salesforce:
            [Field(key: "instance_url", label: "Salesforce address", prompt: "Any page of your org, such as https://acme.my.salesforce.com", secure: false, optional: false),
             Field(key: "client_id", label: "Consumer key", prompt: "Setup › App Manager › your connected app (client credentials flow)", secure: false, optional: false),
             Field(key: "client_secret", label: "Consumer secret", prompt: "The same connected app", secure: true, optional: false),
             Field(key: "app_secret", label: "Shared secret", prompt: "A long random value; enter the same one in the Tangent component's settings in Salesforce", secure: true, optional: false)]
        }
    }

    /// A short line for the section heading.
    public var detail: String {
        switch self {
        case .zendesk: "Agents file and link issues from the ticket sidebar. Linked tickets can reopen with an internal note when the issue changes."
        case .intercom: "Agents file and link issues from a conversation, and see each linked issue's status and assignee in the inbox."
        case .front: "Agents file and link issues from a conversation's sidebar. Linked conversations can reopen with a comment when the issue changes."
        case .salesforce: "Create issues from templates or link issues and projects from a case page. Linked cases show each issue's live status and priority, and can reopen when the issue is done."
        }
    }
}

/// What one vendor's connector does (`support::Settings` on the server).
public struct SupportSettings: Equatable, Sendable, Codable {
    public var reopenOnCompleted = false
    public var reopenOnCanceled = false
    public var reopenOnComment = false
    public var noteOnCreated = false
    public var noteOnClosed = false
    public var noteOnStatus = false
    public var noteOnComment = false
    public var aiDrafting = false
    public var routingNotes = ""
    public var templateIds: [String] = []

    public init() {}

    enum CodingKeys: String, CodingKey {
        case reopenOnCompleted = "reopen_on_completed", reopenOnCanceled = "reopen_on_canceled", reopenOnComment = "reopen_on_comment"
        case noteOnCreated = "note_on_created", noteOnClosed = "note_on_closed", noteOnStatus = "note_on_status", noteOnComment = "note_on_comment"
        case aiDrafting = "ai_drafting", routingNotes = "routing_notes", templateIds = "template_ids"
    }

    /// Missing keys keep their defaults (an older server, or a partial answer).
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        reopenOnCompleted = try c.decodeIfPresent(Bool.self, forKey: .reopenOnCompleted) ?? false
        reopenOnCanceled = try c.decodeIfPresent(Bool.self, forKey: .reopenOnCanceled) ?? false
        reopenOnComment = try c.decodeIfPresent(Bool.self, forKey: .reopenOnComment) ?? false
        noteOnCreated = try c.decodeIfPresent(Bool.self, forKey: .noteOnCreated) ?? false
        noteOnClosed = try c.decodeIfPresent(Bool.self, forKey: .noteOnClosed) ?? false
        noteOnStatus = try c.decodeIfPresent(Bool.self, forKey: .noteOnStatus) ?? false
        noteOnComment = try c.decodeIfPresent(Bool.self, forKey: .noteOnComment) ?? false
        aiDrafting = try c.decodeIfPresent(Bool.self, forKey: .aiDrafting) ?? false
        routingNotes = try c.decodeIfPresent(String.self, forKey: .routingNotes) ?? ""
        templateIds = try c.decodeIfPresent([String].self, forKey: .templateIds) ?? []
    }

    /// The server's key for a switch, for a partial update.
    public static func key(_ path: WritableKeyPath<SupportSettings, Bool>) -> String {
        switch path {
        case \.reopenOnCompleted: "reopen_on_completed"
        case \.reopenOnCanceled: "reopen_on_canceled"
        case \.reopenOnComment: "reopen_on_comment"
        case \.noteOnCreated: "note_on_created"
        case \.noteOnClosed: "note_on_closed"
        case \.noteOnStatus: "note_on_status"
        case \.noteOnComment: "note_on_comment"
        default: "ai_drafting"
        }
    }
}

/// One vendor's connection and settings.
public struct SupportState: Equatable, Sendable {
    public struct Template: Equatable, Sendable, Identifiable {
        public let id: String
        public let name: String
        public let teamKey: String?
    }

    public var provider: SupportProvider
    public var connected = false
    public var account: String?
    /// `active`, `error` or `disconnected`.
    public var status: String?
    public var lastError: String?
    public var settings = SupportSettings()
    /// Every issue template an admin may offer.
    public var templates: [Template] = []
    public var maxTemplates = 10
    /// Tickets or conversations linked to issues.
    public var links = 0
    /// The sidebar app's address, for the vendor's app setup.
    public var appURL: String?
    /// Zendesk: where the app package downloads (`GET /api/support/zendesk/app-package`).
    public var packageURL: String?
    /// Intercom: the inbox app's Canvas Kit initialize and submit URLs.
    public var initializeURL: String?
    public var submitURL: String?
    /// Front: the sidebar plugin's address.
    public var pluginURL: String?
    /// Salesforce: the page the case component frames.
    public var componentURL: String?

    public init(provider: SupportProvider) { self.provider = provider }

    public static func decode(_ data: Data, provider: SupportProvider) throws -> SupportState {
        guard let o = try JSONSerialization.jsonObject(with: data) as? [String: Any] else { throw SupportError.message("Unexpected answer from the server") }
        var s = SupportState(provider: provider)
        s.connected = o["connected"] as? Bool ?? false
        let c = o["connection"] as? [String: Any]
        s.account = c?["account"] as? String
        s.status = c?["status"] as? String
        s.lastError = c?["last_error"] as? String
        if let raw = o["settings"], let d = try? JSONSerialization.data(withJSONObject: raw) {
            s.settings = (try? JSONDecoder().decode(SupportSettings.self, from: d)) ?? SupportSettings()
        }
        s.templates = (o["templates"] as? [[String: Any]] ?? []).compactMap { t in
            guard let id = t["id"] as? String, let name = t["name"] as? String else { return nil }
            return Template(id: id, name: name, teamKey: t["team_key"] as? String)
        }
        s.maxTemplates = o["max_templates"] as? Int ?? 10
        s.links = o["links"] as? Int ?? 0
        s.appURL = o["app_url"] as? String
        let setup = o["setup"] as? [String: Any]
        s.packageURL = setup?["package_url"] as? String
        s.initializeURL = setup?["initialize_url"] as? String
        s.submitURL = setup?["submit_url"] as? String
        s.pluginURL = setup?["plugin_url"] as? String
        s.componentURL = setup?["component_url"] as? String
        return s
    }

    /// The line under the account name.
    public var summary: String {
        if status == "error", let lastError { return "Needs attention: \(lastError)" }
        let noun = provider.noun
        return links == 1 ? "1 \(noun) linked to issues" : "\(links) \(noun)s linked to issues"
    }

    /// The templates heading: "3 of 10 templates in the form".
    public var templatesLine: String { "\(settings.templateIds.count) of \(maxTemplates) templates in the form" }
}

public enum SupportRules {
    /// The section needs `manage_integrations` (the server answers only then).
    public static func mayManage(me: User?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        MemberRules.may("manage_integrations", me: me, permissions: permissions)
    }

    /// Ticking a template in the menu: on or off, never past the limit (nil when it would be).
    public static func toggling(_ id: String, in ids: [String], max: Int) -> [String]? {
        if ids.contains(id) { return ids.filter { $0 != id } }
        guard ids.count < max else { return nil }
        return ids + [id]
    }
}

/// The Zendesk app package (a stored zip from the server): which files it holds.
public enum SupportPackage {
    /// File names in a zip, from its local headers, in order.
    public static func entries(_ zip: Data) -> [String] {
        let b = [UInt8](zip)
        var out: [String] = []
        var i = 0
        func u16(_ o: Int) -> Int { Int(b[o]) | Int(b[o + 1]) << 8 }
        func u32(_ o: Int) -> Int { u16(o) | u16(o + 2) << 16 }
        while i + 30 <= b.count, b[i] == 0x50, b[i + 1] == 0x4b, b[i + 2] == 0x03, b[i + 3] == 0x04 {
            let size = u32(i + 18), nameLen = u16(i + 26), extra = u16(i + 28)
            guard i + 30 + nameLen <= b.count else { break }
            out.append(String(decoding: b[(i + 30)..<(i + 30 + nameLen)], as: UTF8.self))
            i += 30 + nameLen + extra + size
        }
        return out
    }
}

public enum SupportError: Error, LocalizedError, Equatable {
    case message(String)
    public var errorDescription: String? { if case .message(let m) = self { m } else { nil } }
}

extension SyncEngine {
    private func supportCall(_ provider: SupportProvider, _ path: String, method: String = "GET", body: [String: Any]? = nil) async throws -> SupportState {
        let data = try body.map { try JSONSerialization.data(withJSONObject: $0) }
        guard let req = request("/api/support/\(provider.rawValue)/\(path)", method: method, body: data) else { throw SupportError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw SupportError.message(message ?? "Server returned \(status)")
        }
        return try SupportState.decode(answer, provider: provider)
    }

    public func supportState(_ provider: SupportProvider) async throws -> SupportState {
        try await supportCall(provider, "settings")
    }

    /// Change some settings (server keys, as in `SupportSettings.CodingKeys`).
    public func supportUpdate(_ provider: SupportProvider, _ patch: [String: Any]) async throws -> SupportState {
        try await supportCall(provider, "settings", method: "PUT", body: patch)
    }

    /// Check the credentials with the vendor and keep them. `apiURL` points at another API host
    /// (a regional Intercom host, or a test double).
    public func supportConnect(_ provider: SupportProvider, credentials: [String: String], apiURL: String? = nil) async throws -> SupportState {
        var body: [String: Any] = credentials
        if let apiURL, !apiURL.isEmpty { body["api_url"] = apiURL }
        return try await supportCall(provider, "connection", method: "POST", body: body)
    }

    /// The Zendesk app package to upload in Zendesk (a zip).
    public func supportAppPackage() async throws -> Data {
        guard let req = request("/api/support/zendesk/app-package") else { throw SupportError.message("Not connected to a server") }
        let (answer, status) = try await sendForAnswer(req)
        guard (200..<300).contains(status) else {
            let message = ((try? JSONSerialization.jsonObject(with: answer)) as? [String: Any]).flatMap { ($0["error"] as? [String: Any])?["message"] as? String }
            throw SupportError.message(message ?? "Server returned \(status)")
        }
        return answer
    }

    public func supportDisconnect(_ provider: SupportProvider) async throws -> SupportState {
        try await supportCall(provider, "connection", method: "DELETE")
    }
}
