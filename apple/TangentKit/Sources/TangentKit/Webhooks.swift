import Foundation

// Settings › API › Webhooks (API-16, API-36, API-37): create, label, scope to one team or all
// public teams, pick resource types, see failures, turn off, delete and rotate the signing
// secret. The server side is the GraphQL API (`server/src/compat/mutation.rs`,
// `webhook_streams.rs`); webhooks are not synced, so the page asks for them.

/// A webhook as the settings page shows it.
public struct Webhook: Decodable, Sendable, Identifiable, Hashable {
    public struct Failure: Decodable, Sendable, Hashable, Identifiable {
        public var id: String
        public var createdAt: String
        public var executionId: String
        public var httpStatus: Double?
        public var responseOrError: String?
    }
    public struct TeamRef: Decodable, Sendable, Hashable { public var id: String; public var key: String; public var name: String }
    public struct UserRef: Decodable, Sendable, Hashable { public var id: String; public var name: String }
    public var id: String
    public var label: String?
    public var url: String?
    public var secret: String?
    public var enabled: Bool
    public var allPublicTeams: Bool
    public var resourceTypes: [String]
    public var team: TeamRef?
    public var createdAt: String
    public var failures: [Failure]
    /// Failed deliveries since the last one that succeeded (servers that don't send it: nil).
    public var consecutiveFailures: Int? = nil
    /// The OAuth app that owns the webhook (managed on the app's page, not here); nil for a
    /// webhook an admin made.
    public var appClientId: String? = nil
    /// A member's REST hook (an automation platform's trigger, `/api/hooks`): it delivers what
    /// its creator can see, so it follows their teams rather than all public teams.
    public var followsCreator: Bool = false
    public var creator: UserRef? = nil

    public init(id: String, label: String?, url: String?, secret: String?, enabled: Bool, allPublicTeams: Bool, resourceTypes: [String],
                team: TeamRef?, createdAt: String, failures: [Failure], consecutiveFailures: Int? = nil, appClientId: String? = nil,
                followsCreator: Bool = false, creator: UserRef? = nil) {
        (self.id, self.label, self.url, self.secret, self.enabled, self.allPublicTeams, self.resourceTypes) = (id, label, url, secret, enabled, allPublicTeams, resourceTypes)
        (self.team, self.createdAt, self.failures, self.consecutiveFailures, self.appClientId) = (team, createdAt, failures, consecutiveFailures, appClientId)
        (self.followsCreator, self.creator) = (followsCreator, creator)
    }

    enum CodingKeys: String, CodingKey {
        case id, label, url, secret, enabled, allPublicTeams, resourceTypes, team, createdAt, failures, consecutiveFailures, appClientId, followsCreator, creator
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        label = try c.decodeIfPresent(String.self, forKey: .label)
        url = try c.decodeIfPresent(String.self, forKey: .url)
        secret = try c.decodeIfPresent(String.self, forKey: .secret)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        allPublicTeams = try c.decodeIfPresent(Bool.self, forKey: .allPublicTeams) ?? false
        resourceTypes = try c.decodeIfPresent([String].self, forKey: .resourceTypes) ?? []
        team = try c.decodeIfPresent(TeamRef.self, forKey: .team)
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
        failures = try c.decodeIfPresent([Failure].self, forKey: .failures) ?? []
        let streak: Double? = try? c.decodeIfPresent(Double.self, forKey: .consecutiveFailures)
        consecutiveFailures = streak.map { Int($0) }
        let app: String? = try? c.decodeIfPresent(String.self, forKey: .appClientId)
        appClientId = app
        followsCreator = (try? c.decodeIfPresent(Bool.self, forKey: .followsCreator)) ?? false
        creator = try? c.decodeIfPresent(UserRef.self, forKey: .creator)
    }

    /// Made by an OAuth app: not listed or counted on the settings page.
    public var isAppWebhook: Bool { appClientId.map { !$0.isEmpty } ?? false }

    /// The failure badge's count: the current streak of failed deliveries, or (from a server
    /// that doesn't report the streak) the failures it lists. Zero: no badge.
    public var failureStreak: Int { consecutiveFailures ?? failures.count }

    /// "1 failure", "3 failures in a row", or nil when the last delivery worked.
    public var failureBadge: String? {
        let n = failureStreak
        guard n > 0 else { return nil }
        if consecutiveFailures != nil { return n == 1 ? "1 failure" : "\(n) failures in a row" }
        return n == 1 ? "1 failure" : "\(n) failures"
    }

    /// The label, or the URL's host when it has none.
    public var title: String {
        if let l = label, !l.trimmingCharacters(in: .whitespaces).isEmpty { return l }
        return url.flatMap { URL(string: $0)?.host } ?? url ?? "Webhook"
    }

    /// The team's name, "Follows <creator>'s teams" for a member's REST hook, or "All public teams".
    public var scope: String {
        if let team { return team.name }
        if followsCreator { return creator.map { "Follows \($0.name)'s teams" } ?? "Follows its creator's teams" }
        return "All public teams"
    }
}

/// Rules the page follows. The server checks the same ones.
public enum WebhookRules {
    /// Resource types in menu order, with Tangent's names for them.
    public static let resourceTypes: [(key: String, title: String)] = [
        ("Issue", "Issues"), ("Comment", "Comments"), ("IssueLabel", "Issue labels"), ("Attachment", "Attachments"), ("Reaction", "Emoji reactions"),
        ("Project", "Projects"), ("ProjectUpdate", "Project updates"), ("ProjectLabel", "Project labels"), ("Cycle", "Cycles"),
        ("Document", "Documents"), ("Initiative", "Initiatives"), ("InitiativeUpdate", "Initiative updates"), ("User", "Users"), ("IssueSLA", "Issue SLA"),
    ]
    /// Types that belong to the whole workspace: a webhook for one team never receives them.
    public static let workspaceOnly: Set<String> = ["User", "Initiative", "InitiativeUpdate", "ProjectLabel"]
    public static let perTeam = 30
    public static let perWorkspace = 50
    public static let maxLabel = 64

    public static func title(_ type: String) -> String { resourceTypes.first { $0.key == type }?.title ?? type }

    /// "Issues, Comments" or "3 resource types".
    public static func summary(_ types: [String]) -> String {
        let ordered = resourceTypes.map(\.key).filter(types.contains)
        if ordered.isEmpty { return "No resource types" }
        return ordered.count <= 3 ? ordered.map(title).joined(separator: ", ") : "\(ordered.count) resource types"
    }

    /// Why the new-webhook form can't be sent yet, or nil.
    public static func problem(label: String, url: String, types: Set<String>, teamId: String?, existing: [Webhook]) -> String? {
        let u = url.trimmingCharacters(in: .whitespaces)
        guard let parsed = URL(string: u), let scheme = parsed.scheme?.lowercased(), ["http", "https"].contains(scheme), parsed.host?.isEmpty == false else {
            return "Enter an http(s) URL"
        }
        if label.count > maxLabel { return "A label is at most \(maxLabel) characters" }
        if label.contains("://") { return "A label can't contain a URL" }
        if types.isEmpty { return "Pick at least one resource type" }
        if teamId != nil, types.isSubset(of: workspaceOnly) {
            return "A team webhook never receives \(types.sorted().map(title).joined(separator: ", ")). Pick a team resource type, or send it for all public teams"
        }
        // Members' REST hooks have their own quota on the server; only admins' webhooks count here.
        let mine = listed(existing).filter { $0.url != nil && !$0.followsCreator }
        if mine.contains(where: { $0.url == u && $0.team?.id == teamId }) { return "This URL already has a webhook for that scope" }
        if let t = teamId, mine.filter({ $0.team?.id == t }).count >= perTeam { return "A team can have at most \(perTeam) webhooks" }
        if mine.count >= perWorkspace { return "A workspace can have at most \(perWorkspace) webhooks" }
        return nil
    }

    /// The webhooks the settings page lists and counts: admins' own, not OAuth apps'.
    public static func listed(_ hooks: [Webhook]) -> [Webhook] { hooks.filter { !$0.isAppWebhook } }

    /// The `WebhookCreateInput` the form sends.
    public static func createInput(label: String, url: String, types: Set<String>, teamId: String?) -> [String: Any] {
        var input: [String: Any] = ["url": url.trimmingCharacters(in: .whitespaces), "resourceTypes": resourceTypes.map(\.key).filter(types.contains)]
        let l = label.trimmingCharacters(in: .whitespaces)
        if !l.isEmpty { input["label"] = l }
        if let teamId { input["teamId"] = teamId } else { input["allPublicTeams"] = true }
        return input
    }

    /// "HTTP 503 · the server answered HTTP 503" or the error alone.
    public static func failureLine(_ f: Webhook.Failure) -> String {
        let status = f.httpStatus.map { "HTTP \(Int($0))" }
        return [status, f.responseOrError].compactMap { $0 }.joined(separator: " · ")
    }
}

/// GraphQL calls behind the webhooks section. Errors come back as `Membership.Failure`.
public enum WebhooksAPI {
    static let fields = "id label url secret enabled allPublicTeams resourceTypes createdAt team { id key name } failures { id createdAt executionId httpStatus responseOrError }"
    /// Asked for too; a server without them refuses the query, and the list is asked again
    /// without them.
    static let newerFields = "consecutiveFailures followsCreator creator { id name }"

    static func graphql(_ c: ServerConfig, _ query: String, _ variables: [String: Any] = [:], session: URLSession) async throws -> [String: Any] {
        let body = try JSONSerialization.data(withJSONObject: ["query": query, "variables": variables])
        let data = try await Membership.send(c.url, "/graphql", method: "POST", body: body, token: c.token, session: session)
        let obj = (try JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
        if let errors = obj["errors"] as? [[String: Any]], let first = errors.first {
            throw Membership.Failure(status: 200, message: first["message"] as? String ?? "The server refused the request")
        }
        return obj["data"] as? [String: Any] ?? [:]
    }

    static func decode<T: Decodable>(_ value: Any?, _ type: T.Type) throws -> T {
        try JSONDecoder().decode(T.self, from: JSONSerialization.data(withJSONObject: value ?? NSNull(), options: .fragmentsAllowed))
    }

    /// The admins' webhooks (OAuth apps' are left out; newer servers leave them out too).
    public static func list(_ c: ServerConfig, session: URLSession = .shared) async throws -> [Webhook] {
        let d: [String: Any]
        do {
            d = try await graphql(c, "{ webhooks(first: 100) { nodes { \(fields) \(newerFields) } } }", session: session)
        } catch let f as Membership.Failure where f.status == 200 {
            d = try await graphql(c, "{ webhooks(first: 100) { nodes { \(fields) } } }", session: session)
        }
        return WebhookRules.listed(try decode((d["webhooks"] as? [String: Any])?["nodes"], [Webhook].self))
    }

    public static func create(_ c: ServerConfig, input: [String: Any], session: URLSession = .shared) async throws -> Webhook {
        let d = try await graphql(c, "mutation($i: WebhookCreateInput!) { webhookCreate(input: $i) { webhook { \(fields) } } }", ["i": input], session: session)
        return try decode((d["webhookCreate"] as? [String: Any])?["webhook"], Webhook.self)
    }

    public static func update(_ c: ServerConfig, id: String, input: [String: Any], session: URLSession = .shared) async throws -> Webhook {
        let d = try await graphql(c, "mutation($id: String!, $i: WebhookUpdateInput!) { webhookUpdate(id: $id, input: $i) { webhook { \(fields) } } }", ["id": id, "i": input], session: session)
        return try decode((d["webhookUpdate"] as? [String: Any])?["webhook"], Webhook.self)
    }

    public static func delete(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await graphql(c, "mutation($id: String!) { webhookDelete(id: $id) { success } }", ["id": id], session: session)
    }

    /// A new signing secret; the old one stops verifying at once.
    public static func rotateSecret(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> String {
        let d = try await graphql(c, "mutation($id: String!) { webhookRotateSecret(id: $id) { success secret } }", ["id": id], session: session)
        return (d["webhookRotateSecret"] as? [String: Any])?["secret"] as? String ?? ""
    }
}

extension InboxNotification {
    /// "Tangent turned off the webhook Deploy bot: 10 deliveries in a row failed".
    public var webhookDisabledSentence: String {
        let name = data["label"]?.string.flatMap { $0.isEmpty ? nil : $0 } ?? data["url"]?.string ?? "a webhook"
        let n = data["failed_deliveries"]?.int ?? 0
        return "Tangent turned off the webhook \(name): \(n) deliveries in a row failed"
    }
}
