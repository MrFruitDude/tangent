import Foundation

// Email Asks and the request portal, as Settings › Asks shows them (server/src/ask_email.rs,
// ask_portal.rs). These live behind settings routes, not in the synced replica.

/// One DNS record the server asks for, with what it found.
public struct AskDNSRecord: Decodable, Sendable, Hashable {
    public var kind: String?
    public var type: String
    public var name: String
    public var value: String
    /// `verified`, `missing`, `wrong`, `strict`, `unchecked` or `pending`.
    public var status: String
    public var purpose: String?
    public var note: String?
}

public struct AskSenderDomain: Decodable, Sendable, Hashable {
    public var domain: String
    public var verified: Bool
    public var checkedAt: String?
    public var records: [AskDNSRecord]
}

public struct AskAutoReply: Decodable, Sendable, Hashable {
    public var enabled: Bool
    public var text: String
    public var custom: Bool
    public var defaultText: String
}

public struct AskForwardingConfirmation: Decodable, Sendable, Hashable {
    public var provider: String
    public var code: String?
    public var subject: String?
}

/// An Asks intake email address.
public struct AskEmailChannel: Decodable, Sendable, Hashable, Identifiable {
    public var id: String { channelId }
    public var channelId: String
    public var name: String
    public var alias: String
    public var address: String?
    public var teamId: String?
    public var templateId: String?
    public var syncReplies: Bool
    public var customerRequests: Bool
    public var autoReplies: [String: AskAutoReply]
    public var senderAddress: String?
    public var forwardingAddress: String?
    public var forwardingConfirmation: AskForwardingConfirmation?
    public var senderDomain: AskSenderDomain?
    public var repliesFrom: String
    public var repliesReplyTo: String?
    public var usesCompanySender: Bool
}

public struct AskForwardingGuide: Decodable, Sendable, Hashable, Identifiable {
    public var id: String { provider }
    public var provider: String
    public var name: String
    public var steps: [String]
}

public struct AskEmailList: Decodable, Sendable, Hashable {
    public var channels: [AskEmailChannel]
    public var inboundDomain: String?
    public var intakeReady: Bool
    public var defaultSender: String
    public var guidance: [AskForwardingGuide]
    public var canManage: Bool
}

public struct PortalForm: Decodable, Sendable, Hashable, Identifiable {
    public var id: String { templateId }
    public var templateId: String
    public var teamId: String
    public var name: String
    public var kind: String
}

public struct PortalPage: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var slug: String
    public var description: String
    public var replyFormat: String?
    public var position: Int
    public var forms: [PortalForm]
}

public struct PortalServiceProvider: Decodable, Sendable, Hashable {
    public var entityId: String
    public var acsUrl: String
    public var metadataUrl: String
    public var startUrl: String
    public var nameIdFormat: String
}

public struct PortalSAML: Decodable, Sendable, Hashable {
    public var serviceProvider: PortalServiceProvider
    public var configured: Bool
    public var idpEntityId: String?
    public var idpSsoUrl: String?
    public var idpMetadataUrl: String?
    public var certificates: Int
}

public struct PortalLimits: Decodable, Sendable, Hashable {
    public var pages: Int
    public var formsPerPage: Int
}

public struct PortalSettings: Decodable, Sendable, Hashable {
    public var enabled: Bool
    public var webForms: Bool
    public var level: String
    public var portalUrl: String
    public var intakeAddress: String?
    public var domain: String?
    public var domainVerified: Bool
    public var domainRecord: AskDNSRecord?
    public var senderAddress: String?
    public var senderDomain: AskSenderDomain?
    public var repliesFrom: String
    public var saml: PortalSAML
    public var pages: [PortalPage]
    public var limits: PortalLimits
}

public enum AskEmailRules {
    public static let replyKinds: [(key: String, title: String, detail: String)] = [
        ("created", "Request received", "Sent when an email files a new request."),
        ("completed", "Request completed", "Sent when the issue is marked done."),
        ("canceled", "Request canceled", "Sent when the issue is canceled."),
    ]

    public static let placeholders = ["{requester_name}", "{identifier}", "{issue_title}", "{team}"]

    public static func statusTitle(_ status: String) -> String {
        switch status {
        case "verified": return "Verified"
        case "missing": return "Not found"
        case "wrong": return "Wrong value"
        case "strict": return "Strict alignment"
        case "pending": return "Pending"
        default: return "Not checked"
        }
    }

    /// Where replies come from, in one line.
    public static func senderLine(_ c: AskEmailChannel) -> String {
        if c.usesCompanySender { return "Replies come from \(c.senderAddress ?? c.repliesFrom)." }
        if let s = c.senderAddress, let d = c.senderDomain?.domain {
            return "Replies come from the default sender until \(d) passes its DNS checks; then from \(s)."
        }
        return "Replies come from the default sender, with replies routed back to this address."
    }

    /// An auto-reply as the requester reads it (the server fills the same placeholders).
    public static func preview(_ text: String, requester: String, identifier: String, title: String, team: String) -> String {
        text.replacingOccurrences(of: "{requester_name}", with: requester)
            .replacingOccurrences(of: "{identifier}", with: identifier)
            .replacingOccurrences(of: "{issue_title}", with: title)
            .replacingOccurrences(of: "{team}", with: team)
    }

    /// The body renaming an address sends, or why it can't: a name of 1 to 80 characters, the
    /// server's rule for a channel. Nil when nothing changed.
    public static func rename(_ c: AskEmailChannel, to draft: String) -> Result<[String: String], PortalRules.EditError>? {
        let name = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        if name == c.name { return nil }
        if name.isEmpty { return .failure(.init(message: "An address needs a name.")) }
        if name.count > 80 { return .failure(.init(message: "A name is at most 80 characters.")) }
        return .success(["name": name])
    }

    /// Templates an email address can use: the team's own standard templates (form templates
    /// need answers an email cannot give).
    public static func templates(team: String, in all: [IssueTemplate]) -> [IssueTemplate] {
        all.filter { $0.teamId == team && !$0.isForm }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }
}

public enum PortalRules {
    /// Templates a page can offer as forms: any team template, standard or form.
    public static func formTemplates(in all: [IssueTemplate], teams: Set<String>) -> [IssueTemplate] {
        all.filter { $0.teamId.map(teams.contains) == true }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    public static func canAddPage(_ s: PortalSettings) -> Bool { s.pages.count < s.limits.pages }

    /// Toggle a form on a page, keeping the page under its limit. Nil when the limit is reached.
    public static func toggling(_ template: String, in forms: [String], limit: Int) -> [String]? {
        if forms.contains(template) { return forms.filter { $0 != template } }
        guard forms.count < limit else { return nil }
        return forms + [template]
    }

    public struct EditError: Error, Equatable, Sendable {
        public var message: String
        public init(message: String) { self.message = message }
    }

    /// Addresses the portal itself uses, which no page may take (`ask_portal.rs`).
    public static let reservedSlugs: Set<String> = ["saml", "sign-in", "sign-out", "requests"]

    /// Whether `slug` is a page address the server takes: 1 to 48 of a-z, 0-9 and "-", not
    /// starting with "-", and not one the portal uses itself.
    public static func validSlug(_ slug: String) -> Bool {
        (1...48).contains(slug.utf8.count) && !slug.hasPrefix("-") && !reservedSlugs.contains(slug)
            && slug.utf8.allSatisfy { ($0 >= 97 && $0 <= 122) || ($0 >= 48 && $0 <= 57) || $0 == 45 }
    }

    /// The fields a page edit sends: only what changed, checked as the server checks it. Nil
    /// when nothing changed. Another page's address is refused here too.
    public static func edit(_ page: PortalPage, name: String, description: String, slug: String, others: [PortalPage]) -> Result<[String: String], EditError>? {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let description = description.trimmingCharacters(in: .whitespacesAndNewlines)
        let slug = slug.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var out: [String: String] = [:]
        if name != page.name {
            if name.isEmpty { return .failure(.init(message: "A page needs a name.")) }
            if name.count > 80 { return .failure(.init(message: "A name is at most 80 characters.")) }
            out["name"] = name
        }
        if description != page.description { out["description"] = description }
        if slug != page.slug {
            guard validSlug(slug) else { return .failure(.init(message: "The address may use lowercase letters, digits and \"-\", at most 48.")) }
            if others.contains(where: { $0.id != page.id && $0.slug == slug }) { return .failure(.init(message: "Another page has that address.")) }
            out["slug"] = slug
        }
        return out.isEmpty ? nil : .success(out)
    }

    /// Pages in the order the portal shows them: by position, then as they came.
    public static func ordered(_ pages: [PortalPage]) -> [PortalPage] {
        pages.enumerated().sorted { ($0.element.position, $0.offset) < ($1.element.position, $1.offset) }.map(\.element)
    }

    /// Move a page up (-1) or down (+1): the new positions, 0 to n-1, for the pages whose
    /// position changes. Empty when the page can't move that way.
    public static func moving(_ id: String, by offset: Int, in pages: [PortalPage]) -> [(id: String, position: Int)] {
        var list = ordered(pages)
        guard let from = list.firstIndex(where: { $0.id == id }) else { return [] }
        let to = from + offset
        guard list.indices.contains(to), to != from else { return [] }
        list.insert(list.remove(at: from), at: to)
        return list.enumerated().compactMap { i, p in p.position == i ? nil : (p.id, i) }
    }

    /// What the SAML block says, in one line.
    public static func samlLine(_ s: PortalSettings) -> String {
        guard s.saml.configured, let idp = s.saml.idpEntityId else { return "Not set up. Create a SAML app for the portal in your identity provider, then import its metadata here." }
        return "Signing in through \(idp) (\(s.saml.certificates) certificate\(s.saml.certificates == 1 ? "" : "s"))."
    }
}

/// Synced email threads on an issue: the thread the server opened for an Ask's requester.
public enum AskThreadRules {
    /// Whether this top-level comment is an Ask's synced email thread.
    public static func isSyncedThread(_ c: Comment, ask: AskRecord?) -> Bool {
        guard c.parentId == nil, let ask, let email = ask.requesterEmail, let author = c.createdAs else { return false }
        return author.email?.lowercased() == email.lowercased()
    }
}

public enum AskEmailAPI {
    private static func decode<T: Decodable>(_ t: T.Type, _ data: Data) throws -> T {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(t, from: data)
    }

    private static func body(_ v: [String: Any]) throws -> Data { try JSONSerialization.data(withJSONObject: v) }

    public static func list(_ c: ServerConfig, session: URLSession = .shared) async throws -> AskEmailList {
        try decode(AskEmailList.self, try await Membership.send(c.url, "/api/asks/email", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func create(_ c: ServerConfig, name: String, team: String, template: String?, session: URLSession = .shared) async throws -> AskEmailChannel {
        var b: [String: Any] = ["name": name, "team_id": team]
        if let template { b["template_id"] = template }
        return try decode(AskEmailChannel.self, try await Membership.send(c.url, "/api/asks/email", method: "POST", body: try body(b), token: c.token, session: session))
    }

    public static func update(_ c: ServerConfig, channel: String, _ fields: [String: Any], session: URLSession = .shared) async throws -> AskEmailChannel {
        try await update(c, channel: channel, json: try body(fields), session: session)
    }

    public static func update(_ c: ServerConfig, channel: String, json: Data, session: URLSession = .shared) async throws -> AskEmailChannel {
        try decode(AskEmailChannel.self, try await Membership.send(c.url, "/api/asks/email/\(channel)", method: "PUT", body: json, token: c.token, session: session))
    }

    public static func verifySender(_ c: ServerConfig, domain: String, session: URLSession = .shared) async throws -> AskSenderDomain {
        try decode(AskSenderDomain.self, try await Membership.send(c.url, "/api/asks/sender-domains/\(domain)/verify", method: "POST", body: nil, token: c.token, session: session))
    }

    public static func portal(_ c: ServerConfig, session: URLSession = .shared) async throws -> PortalSettings {
        try decode(PortalSettings.self, try await Membership.send(c.url, "/api/asks/portal", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func updatePortal(_ c: ServerConfig, json: Data, session: URLSession = .shared) async throws -> PortalSettings {
        try decode(PortalSettings.self, try await Membership.send(c.url, "/api/asks/portal", method: "PUT", body: json, token: c.token, session: session))
    }

    public static func verifyPortalDomain(_ c: ServerConfig, session: URLSession = .shared) async throws -> PortalSettings {
        try decode(PortalSettings.self, try await Membership.send(c.url, "/api/asks/portal/domain/verify", method: "POST", body: nil, token: c.token, session: session))
    }

    public static func createPage(_ c: ServerConfig, json: Data, session: URLSession = .shared) async throws -> PortalPage {
        try decode(PortalPage.self, try await Membership.send(c.url, "/api/asks/portal/pages", method: "POST", body: json, token: c.token, session: session))
    }

    public static func updatePage(_ c: ServerConfig, id: String, json: Data, session: URLSession = .shared) async throws -> PortalPage {
        try decode(PortalPage.self, try await Membership.send(c.url, "/api/asks/portal/pages/\(id)", method: "PUT", body: json, token: c.token, session: session))
    }

    /// A JSON body for the calls above.
    public static func json(_ fields: [String: Any]) -> Data { (try? JSONSerialization.data(withJSONObject: fields)) ?? Data("{}".utf8) }

    /// Remove an intake address (people who manage Asks).
    public static func delete(_ c: ServerConfig, channel: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/asks/email/\(channel)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    public static func deletePage(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/asks/portal/pages/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }
}
