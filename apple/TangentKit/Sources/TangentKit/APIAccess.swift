import Foundation

// Settings › API: personal and scoped API keys (API-03/04), the workspace's keys for admins
// (API-05), OAuth apps a person authorized (SEC-10), app install requests (SEC-17) and the apps a
// person registered (API-06/07/11). The server side is `server/src/compat/keys.rs` and `apps.rs`.

/// An API key as listed (never its secret).
public struct APIKey: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var label: String
    /// Permission levels; nil for a full-access key.
    public var scopes: [String]?
    /// Team ids; nil for every team the person sees.
    public var teamIds: [String]?
    public var createdAt: String
    public var userId: String
    public var userName: String
    public var userEmail: String?
}

/// A newly minted key: the secret, shown once, and its id.
public struct MintedKey: Decodable, Sendable, Hashable {
    public var key: String
    public var id: String
    public var label: String
}

/// An OAuth app the signed-in person granted access to.
public struct AppAuthorization: Decodable, Sendable, Identifiable, Hashable {
    public var clientId: String
    public var name: String
    public var developer: String?
    public var iconUrl: String?
    public var scopes: [String]
    public var authorizedAt: String
    /// The teams the connection may see, when it was limited at consent (MCP team scoping).
    public var teamIds: [String]? = nil
    /// Where the app's sign-in returns to (tells apart products that share a name).
    public var redirectUris: [String]? = nil
    public var id: String { clientId }
}

/// A member's request to use an outside app, and its decision.
public struct AppRequest: Decodable, Sendable, Identifiable, Hashable {
    public var id: String
    public var clientId: String
    public var appName: String
    public var requesterId: String
    public var requesterName: String
    public var reason: String
    public var scopes: [String]
    public var status: String
    public var decidedBy: String?
    public var createdAt: String
    public var isPending: Bool { status == "pending" }
}

/// An OAuth app as its owner or an admin manages it.
public struct OAuthApp: Decodable, Sendable, Identifiable, Hashable {
    public struct Install: Decodable, Sendable, Hashable { public var scopes: [String]; public var teamIds: [String] }
    public var clientId: String
    public var name: String
    public var redirectUris: [String]
    public var ownerId: String?
    public var description: String?
    public var developer: String?
    public var webhookUrl: String?
    /// Missing on older servers, where changing the selection isn't supported.
    public var webhookEvents: [String]?
    public var scopes: [String]
    public var `public`: Bool
    public var clientCredentials: Bool
    public var listing: String
    public var listingRevision: String?
    public var iconUrl: String?
    public var developerUrl: String?
    public var marketplaceInstallUrl: String?
    public var catalogId: String?
    public var showcase: [String]?
    public var installed: Install?
    public var authorizedUsers: Int
    public var id: String { clientId }
}

/// Someone outside the workspace an installed app filed an issue or comment for
/// (`createAsUser`, `displayIconUrl`).
public struct OutsideAuthor: Sendable, Hashable {
    public var name: String
    public var iconUrl: String?
    /// An outside person's email (an Ask's requester, ask_email.rs).
    public var email: String?

    /// App-supplied portraits are external web images, never local files or authenticated API paths.
    public var portraitURL: URL? {
        guard let iconUrl, let url = URL(string: iconUrl),
              let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              url.host?.isEmpty == false, url.user == nil, url.password == nil else { return nil }
        return url
    }

    public var initials: String {
        name.split(whereSeparator: { $0.isWhitespace }).prefix(2).compactMap { $0.first.map(String.init) }.joined().uppercased()
    }

    /// From the synced `created_as` column (`{name, icon_url}`, as an object or as JSON text).
    public init?(_ value: JSON?) {
        var obj = value?.object
        if obj == nil, let s = value?.string { obj = FastJSON.parse(Data(s.utf8))?.object }
        guard let name = obj?["name"]?.string, !name.isEmpty else { return nil }
        self.name = name
        self.iconUrl = obj?["icon_url"]?.string
        self.email = obj?["email"]?.string
    }
}

/// Rules the API settings page follows. The server checks the same ones (`keys::Limits::parse`).
public enum APIAccessRules {
    /// Permission levels a key can carry, in menu order.
    public static let levels: [(key: String, title: String)] = [
        ("read", "Read"), ("write", "Write"), ("issues:create", "Create issues"), ("comments:create", "Comment"), ("admin", "Admin"),
    ]

    public static func title(_ scope: String) -> String {
        if let l = levels.first(where: { $0.key == scope }) { return l.title }
        switch scope {
        case "customer:read": return "Read customers"
        case "customer:write": return "Change customers"
        case "initiative:read": return "Read initiatives"
        case "initiative:write": return "Change initiatives"
        case "app:mentionable": return "Mentionable"
        case "app:assignable": return "Delegatable"
        default: return scope
        }
    }

    /// "Full access", or the levels and teams it is limited to: "Read, Create issues · TNG".
    public static func summary(scopes: [String]?, teamIds: [String]?, teamKey: (String) -> String?) -> String {
        if scopes == nil && teamIds == nil { return "Full access" }
        let levels = scopes.map { $0.map(title).joined(separator: ", ") } ?? "Every level"
        guard let teamIds else { return levels + " · All teams" }
        return levels + " · " + teamIds.map { teamKey($0) ?? "Hidden team" }.joined(separator: ", ")
    }

    /// The levels a mint request sends: none for a full-access key (no levels, no teams). A key
    /// limited to teams never carries `admin`, and defaults to read and write.
    public static func scopes(levels: Set<String>, teamIds: [String]) -> [String]? {
        var chosen = levels
        if !teamIds.isEmpty {
            chosen.remove("admin")
            if chosen.isEmpty { chosen = ["read", "write"] }
        }
        if chosen.isEmpty { return nil }
        return Self.levels.map(\.key).filter { chosen.contains($0) }
    }

    /// The body for `POST /api/api-keys`.
    public static func mintBody(label: String, levels: Set<String>, teamIds: [String]) -> [String: Any] {
        let name = label.trimmingCharacters(in: .whitespaces)
        var body: [String: Any] = ["label": name.isEmpty ? "API key" : name]
        if let s = scopes(levels: levels, teamIds: teamIds) { body["scopes"] = s }
        if !teamIds.isEmpty { body["teamIds"] = teamIds }
        return body
    }
}

/// HTTP calls behind Settings › API.
public enum DirectoryAction: Sendable {
    case submit(catalog: String, install: String, images: String)
    case review(approve: Bool, revision: String)
    case withdraw

    var payload: [String: Any] {
        switch self {
        case let .submit(catalog, install, images):
            let urls = images.components(separatedBy: .newlines).map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            var result: [String: Any] = ["showcase": urls]
            for (key, value) in [("catalogId", catalog), ("marketplaceInstallUrl", install)] {
                let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty { result[key] = trimmed }
            }
            return result
        case let .review(approve, revision): return ["approve": approve, "ifRevision": revision]
        case .withdraw: return ["withdraw": true]
        }
    }
}

public enum APIAccessAPI {
    private static func get<T: Decodable>(_ c: ServerConfig, _ path: String, _ type: T.Type, session: URLSession) async throws -> T {
        try JSONDecoder().decode(T.self, from: try await Membership.send(c.url, path, method: "GET", body: nil, token: c.token, session: session))
    }

    private static func post(_ c: ServerConfig, _ path: String, session: URLSession) async throws -> Data {
        try await Membership.send(c.url, path, method: "POST", body: Data("{}".utf8), token: c.token, session: session)
    }

    public static func myKeys(_ c: ServerConfig, session: URLSession = .shared) async throws -> [APIKey] {
        struct R: Decodable { var keys: [APIKey] }
        return try await get(c, "/api/api-keys", R.self, session: session).keys
    }

    /// Every key in the workspace, with its owner (admins).
    public static func allKeys(_ c: ServerConfig, session: URLSession = .shared) async throws -> [APIKey] {
        struct R: Decodable { var keys: [APIKey] }
        return try await get(c, "/api/admin/api-keys", R.self, session: session).keys
    }

    public static func mint(_ c: ServerConfig, label: String, levels: Set<String>, teamIds: [String], session: URLSession = .shared) async throws -> MintedKey {
        let body = try JSONSerialization.data(withJSONObject: APIAccessRules.mintBody(label: label, levels: levels, teamIds: teamIds))
        return try JSONDecoder().decode(MintedKey.self, from: try await Membership.send(c.url, "/api/api-keys", method: "POST", body: body, token: c.token, session: session))
    }

    /// Revoke one of your keys or, as an admin (`anyone`), anybody's.
    public static func revokeKey(_ c: ServerConfig, id: String, anyone: Bool = false, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, anyone ? "/api/admin/api-keys/\(id)" : "/api/api-keys/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// Revoke every key in the workspace (admins). Returns how many went.
    public static func revokeAll(_ c: ServerConfig, session: URLSession = .shared) async throws -> Int {
        struct R: Decodable { var revoked: Int }
        return try JSONDecoder().decode(R.self, from: try await post(c, "/api/admin/api-keys/revoke-all", session: session)).revoked
    }

    public static func authorizations(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AppAuthorization] {
        struct R: Decodable { var authorizations: [AppAuthorization] }
        return try await get(c, "/api/oauth/authorizations", R.self, session: session).authorizations
    }

    public static func revokeAuthorization(_ c: ServerConfig, clientId: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/oauth/authorizations/\(clientId)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// Admins and owners: every request. Members: their own.
    public static func requests(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AppRequest] {
        struct R: Decodable { var requests: [AppRequest] }
        return try await get(c, "/api/oauth/requests", R.self, session: session).requests
    }

    /// Approve or decline a request (workspace owners only).
    public static func decide(_ c: ServerConfig, id: String, approve: Bool, session: URLSession = .shared) async throws {
        _ = try await post(c, "/api/oauth/requests/\(id)/\(approve ? "approve" : "decline")", session: session)
    }

    /// Apps you registered (admins: every app).
    public static func apps(_ c: ServerConfig, session: URLSession = .shared) async throws -> [OAuthApp] {
        struct R: Decodable { var apps: [OAuthApp] }
        return try await get(c, "/api/oauth/apps", R.self, session: session).apps
    }

    public static func changeListing(_ c: ServerConfig, clientId: String, action: DirectoryAction, session: URLSession = .shared) async throws -> OAuthApp {
        var path = "/api/oauth/apps/\(clientId)/listing"
        if case .review = action { path += "/review" }
        let body = try JSONSerialization.data(withJSONObject: action.payload)
        let data = try await Membership.send(c.url, path, method: "POST", body: body, token: c.token, session: session)
        return try JSONDecoder().decode(OAuthApp.self, from: data)
    }

    /// Save only optional event streams, leaving data subscriptions untouched.
    public static func setWebhookEvents(_ c: ServerConfig, clientId: String, events: Set<String>, session: URLSession = .shared) async throws -> OAuthApp {
        let body = try JSONEncoder().encode(["webhookEvents": events.sorted()])
        let data = try await Membership.send(c.url, "/api/oauth/apps/\(clientId)", method: "PATCH", body: body, token: c.token, session: session)
        return try JSONDecoder().decode(OAuthApp.self, from: data)
    }

    /// A new client secret (shown once). The old one stops working.
    public static func rotateSecret(_ c: ServerConfig, clientId: String, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var clientSecret: String }
        return try JSONDecoder().decode(R.self, from: try await post(c, "/api/oauth/apps/\(clientId)/rotate-secret", session: session)).clientSecret
    }

    /// A new webhook signing secret (shown once).
    public static func rotateSigningSecret(_ c: ServerConfig, clientId: String, session: URLSession = .shared) async throws -> String {
        struct R: Decodable { var webhookSecret: String }
        return try JSONDecoder().decode(R.self, from: try await post(c, "/api/oauth/apps/\(clientId)/rotate-webhook-secret", session: session)).webhookSecret
    }

    public static let editorCallbacks = ["vscode", "vscode-insiders"].map { "\($0)://tangent.tangent-connect/callback" }

    public static func editorRegistrationURL(_ server: URL) -> URL? {
        guard let base = newAppURL(server) else { return nil }
        return base.appending(queryItems: [
            URLQueryItem(name: "name", value: "Tangent Connect"),
            URLQueryItem(name: "redirectUris", value: editorCallbacks.joined(separator: ",")),
            URLQueryItem(name: "scopes", value: "read")
        ])
    }

    /// A portable editor configuration containing only the server origin and public client ID.
    public static func editorSetup(_ server: URL, clientID: String, callbacks: [String]) -> String? {
        guard Set(callbacks) == Set(editorCallbacks), !clientID.isEmpty,
              var parts = URLComponents(url: server, resolvingAgainstBaseURL: true),
              let host = parts.host, parts.scheme == "https" ||
                (parts.scheme == "http" && ["localhost", "127.0.0.1", "[::1]"].contains(host)) else { return nil }
        parts.user = nil
        parts.password = nil
        parts.path = "/oauth/authorize"
        parts.fragment = nil
        parts.queryItems = [URLQueryItem(name: "client_id", value: clientID)]
        return parts.string
    }

    /// The browser page that registers a new app on this server.
    public static func newAppURL(_ server: URL) -> URL? { URL(string: "/oauth/apps/new", relativeTo: server)?.absoluteURL }
    /// The server's app directory page.
    public static func directoryURL(_ server: URL) -> URL? { URL(string: "/apps", relativeTo: server)?.absoluteURL }
}

extension InboxNotification {
    public var isAppRequest: Bool { [.appRequest, .appRequestApproved, .appRequestDeclined].contains(kind) }

    /// "Mia Member asks to use Clipper: I clip support threads", "Adam Admin approved Clipper".
    public func appRequestSentence(who: String) -> String {
        let app = data["app_name"]?.string ?? "an app"
        switch kind {
        case .appRequest:
            let reason = data["reason"]?.string.map { ": \($0)" } ?? ""
            return "\(who) asks to use \(app)\(reason)"
        case .appRequestApproved: return "\(who) approved \(app)"
        case .appRequestDeclined: return "\(who) declined \(app)"
        default: return "\(who) updated \(app)"
        }
    }
}

extension APIAccessRules {
    /// Approving or declining an app request is an owner power above admins (MEM-07); the server
    /// answers 403 to admins, so they get no Approve/Decline buttons.
    public static func canDecideAppRequests(_ me: User?) -> Bool { me?.isOwner == true }
    /// Admins and owners see every request; members see their own.
    public static func seesAllAppRequests(_ me: User?) -> Bool { me?.isAdmin == true }

    /// Who wrote an issue or comment: the author's name, or "Dana Customer via Helpdesk" when an
    /// installed app filed it for an outside person.
    public static func byline(_ author: String?, _ createdAs: OutsideAuthor?) -> String {
        guard let createdAs else { return author ?? "Someone" }
        return author.map { "\(createdAs.name) via \($0)" } ?? createdAs.name
    }

    /// The activity's creation line: "Ada created the issue", "Dana Customer via Helpdesk created
    /// the issue" (an install filing for an outside person) or "Ada created the issue via
    /// CodeRabbit" (Ada's own OAuth grant, `created_via`).
    public static func createdLine(_ author: String?, createdAs: OutsideAuthor?, createdVia: OutsideAuthor?, noun: String = "issue") -> String {
        let who = byline(author, createdAs)
        guard createdAs == nil, let app = createdVia?.name, app != author else { return "\(who) created the \(noun)" }
        return "\(who) created the \(noun) via \(app)"
    }
}

/// One action published by an installed app. The issue and the app are both checked again
/// by the server when the person uses the action.
public struct IssueAppAction: Decodable, Identifiable, Sendable {
    public let appId: String
    public let app: String
    public let key: String
    public let label: String
    public let description: String?
    public var id: String { appId + "/" + key }

    enum CodingKeys: String, CodingKey {
        case appId = "app_id"
        case app, key, label, description
    }
}

extension APIAccessAPI {
    public static func issueActions(_ c: ServerConfig, issue: String, session: URLSession = .shared) async throws -> [IssueAppAction] {
        struct Listing: Decodable { let actions: [IssueAppAction] }
        return try await get(c, "/api/issues/\(issue)/app-actions", Listing.self, session: session).actions
    }

    public static func trigger(_ c: ServerConfig, issue: String, action: IssueAppAction, session: URLSession = .shared) async throws {
        _ = try await post(c, "/api/issues/\(issue)/app-actions/\(action.id)", session: session)
    }
}
