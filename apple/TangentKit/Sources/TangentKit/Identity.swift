import Foundation

// Enterprise identity (server: identity/, docs/identity.md): SAML single sign-on, claimed
// domains, allowed sign-in methods, SCIM provisioning and enterprise-managed MCP sign-in
// (SEC-04, SEC-11 to SEC-16, API-34). The models mirror `GET /api/identity`; `IdentityRules`
// holds the page's wording and checks so they are tested.

/// Everything Settings › Identity shows (`GET /api/identity`, admins).
public struct IdentityConfig: Decodable, Sendable, Equatable {
    public var samlEnabled: Bool
    public var allowOtherDomains: Bool
    public var methods: LoginMethods
    public var sp: ServiceProvider
    public var identityProviders: [IdentityProvider]
    public var domains: [ClaimedDomain]
    public var scim: ScimConfig
    public var mcpVendor: VendorSignIn
    public var tokenEndpoint: String
    /// A SCIM token, present only in the answer that generated it.
    public var token: String?
}

/// Which sign-in methods the workspace allows (SEC-04).
public struct LoginMethods: Codable, Sendable, Equatable {
    public var email: Bool
    public var google: Bool
    public var passkey: Bool
    public var saml: Bool
    public init(email: Bool = true, google: Bool = true, passkey: Bool = true, saml: Bool = true) {
        self.email = email; self.google = google; self.passkey = passkey; self.saml = saml
    }
}

/// Tangent's side of SAML: what the admin copies into the identity provider.
public struct ServiceProvider: Decodable, Sendable, Equatable {
    public var entityId: String
    public var acsUrl: String
    public var metadataUrl: String
    public var signInUrl: String
}

public struct CertificateInfo: Decodable, Sendable, Equatable, Hashable {
    public var sha256: String
    public var notAfter: String
}

public struct McpSignIn: Decodable, Sendable, Equatable {
    public var enabled: Bool
    public var issuer: String?
}

public struct IdentityProvider: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var entityId: String
    public var ssoUrl: String
    public var certificates: [CertificateInfo]
    public var metadataUrl: String?
    public var mcp: McpSignIn
    public var domains: [String]
}

public struct DnsRecord: Decodable, Sendable, Equatable {
    public var type: String
    public var name: String
    public var value: String
}

public struct ClaimedDomain: Decodable, Sendable, Equatable, Identifiable {
    public var domain: String
    public var idpId: String?
    public var verified: Bool
    public var verifiedAt: String?
    public var checkedAt: String?
    public var checkError: String?
    public var record: DnsRecord
    public var id: String { domain }
}

public struct RoleGroup: Decodable, Sendable, Equatable, Identifiable {
    public var role: String
    public var groupName: String
    public var linked: Bool
    public var linkedName: String?
    public var members: Int
    public var id: String { role }
}

public struct ScimTeam: Decodable, Sendable, Equatable, Identifiable {
    public var teamId: String
    public var key: String
    public var name: String
    public var `private`: Bool
    public var groupMapping: String?
    public var linked: Bool
    public var linkedGroup: String?
    public var id: String { teamId }
}

public struct ScimGuest: Decodable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var email: String?
    public var provisioned: Bool
    public var unlinked: Bool
}

public struct ScimConfig: Decodable, Sendable, Equatable {
    public var enabled: Bool
    public var baseUrl: String
    public var tokenSet: Bool
    public var roleGroups: [RoleGroup]
    public var defaultTeams: [String]
    public var overrideBy: String?
    public var overrideByName: String?
    public var teams: [ScimTeam]
    public var guests: [ScimGuest]
    public var provisioned: Int
}

public struct VendorSignIn: Decodable, Sendable, Equatable {
    public var enabled: Bool
    public var issuer: String?
    public var tenantId: String
}

/// The sections of Settings › Identity, in page order.
public enum IdentitySection: String, CaseIterable, Sendable {
    case methods, saml, domains, scim, mcp

    public var title: String {
        switch self {
        case .methods: "Authentication methods"
        case .saml: "SAML single sign-on"
        case .domains: "Domains"
        case .scim: "SCIM provisioning"
        case .mcp: "AI clients (MCP)"
        }
    }
}

public enum IdentityRules {
    /// SEC-15: while any role group is linked, roles come from the identity provider and the
    /// server refuses a change by hand. The reason the Members page shows on its role menus, or
    /// nil when roles may be changed.
    public static func rolesLockedReason(_ c: IdentityConfig?) -> String? {
        guard let scim = c?.scim, scim.enabled else { return nil }
        let linked = scim.roleGroups.filter(\.linked)
        guard !linked.isEmpty else { return nil }
        return "Roles come from your identity provider's role groups (\(linked.map { $0.linkedName ?? $0.groupName }.joined(separator: ", "))). Change them there."
    }

    /// The allowed methods in page order: (key, label, detail).
    public static let methods: [(String, String, String)] = [
        ("email", "Email", "A code or link sent to the person's address"),
        ("google", "Google", "Sign in with a Google account that has the same address"),
        ("passkey", "Passkey", "Touch ID, a security key or a password manager"),
        ("saml", "SAML single sign-on", "Through an identity provider below, for claimed domains"),
    ]

    public static func allows(_ m: LoginMethods, _ key: String) -> Bool {
        switch key {
        case "email": m.email
        case "google": m.google
        case "passkey": m.passkey
        case "saml": m.saml
        default: false
        }
    }

    /// The methods with one changed; `nil` when that would leave none (the server refuses it too).
    public static func toggled(_ m: LoginMethods, _ key: String, _ on: Bool) -> LoginMethods? {
        var n = m
        switch key {
        case "email": n.email = on
        case "google": n.google = on
        case "passkey": n.passkey = on
        case "saml": n.saml = on
        default: return nil
        }
        return methods.contains { allows(n, $0.0) } ? n : nil
    }

    /// "Email, Passkey" for the Security page's summary row.
    public static func summary(_ m: LoginMethods) -> String {
        let on = methods.filter { allows(m, $0.0) }.map(\.1)
        return on.count == methods.count ? "Every method is allowed" : on.joined(separator: ", ")
    }

    /// The Security page's SAML & SCIM row.
    public static func ssoSummary(_ c: IdentityConfig) -> String {
        var parts: [String] = []
        let idps = c.identityProviders.count
        parts.append(idps == 0 ? "No identity provider" : "\(idps) identity provider\(idps == 1 ? "" : "s")")
        parts.append(c.samlEnabled ? "SAML on" : "SAML off")
        parts.append(c.scim.enabled ? "SCIM on" : "SCIM off")
        return parts.joined(separator: " · ")
    }

    /// The domain's state, as its row shows it.
    public static func domainStatus(_ d: ClaimedDomain) -> String {
        if d.verified { return "Verified" }
        return d.checkedAt == nil ? "Waiting for the TXT record" : "Not verified yet"
    }

    /// The identity provider a claimed domain signs in through, or how people there sign in.
    public static func domainDetail(_ d: ClaimedDomain, idps: [IdentityProvider], samlOn: Bool) -> String {
        guard d.verified else { return "Add a TXT record named \(d.record.name) with the value below, then verify." }
        guard let id = d.idpId, let p = idps.first(where: { $0.id == id }) else { return "Claimed. Not tied to an identity provider." }
        return samlOn ? "Signs in with \(p.name)" : "Tied to \(p.name); SAML is off"
    }

    /// A domain as the server accepts it (`example.com`), or `nil`.
    public static func normalizedDomain(_ raw: String) -> String? {
        var d = raw.trimmingCharacters(in: .whitespaces).lowercased()
        if d.hasPrefix("@") { d.removeFirst() }
        while d.hasSuffix(".") { d.removeLast() }
        let labels = d.split(separator: ".", omittingEmptySubsequences: false)
        guard d.count <= 253, labels.count >= 2 else { return nil }
        for l in labels {
            guard !l.isEmpty, l.count <= 63, !l.hasPrefix("-"), !l.hasSuffix("-"),
                  l.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }) else { return nil }
        }
        return d
    }

    public static func roleTitle(_ role: String) -> String {
        switch role {
        case "owner": "Owners"
        case "admin": "Admins"
        case "guest": "Guests"
        default: role.capitalized
        }
    }

    /// A role group's row detail.
    public static func roleDetail(_ g: RoleGroup) -> String {
        if g.linked { return "Linked as \(g.linkedName ?? g.groupName) · \(g.members) \(g.members == 1 ? "member" : "members"). Rename it in your identity provider." }
        return "Push a group with this name to grant the role."
    }

    /// A team's SCIM state.
    public static func teamDetail(_ t: ScimTeam) -> String {
        if t.linked { return "Linked to \(t.linkedGroup ?? t.name). Members come from your identity provider." }
        if let m = t.groupMapping { return "Links when the group \(m) is pushed" }
        return "Not linked"
    }

    /// "Valid until 15 Jan 2047" from a certificate's expiry.
    public static func certificateDetail(_ c: CertificateInfo) -> String {
        let short = c.sha256.split(separator: ":").prefix(4).joined(separator: ":")
        return "SHA-256 \(short)… · valid until \(String(c.notAfter.prefix(10)))"
    }

    /// The override row's state.
    public static func overrideDetail(_ s: ScimConfig) -> String {
        guard let name = s.overrideByName ?? s.overrideBy else { return "Off. Your identity provider decides who is active." }
        return "On: \(name) can suspend people by hand."
    }
}

/// The admin calls behind Settings › Identity.
public enum IdentityAPI {
    public static var decoder: JSONDecoder {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }

    /// A request body (built on the caller's side, so only `Data` crosses into the request).
    public static func json(_ body: [String: Any]) -> Data {
        (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8)
    }

    private static func call(_ c: ServerConfig, _ path: String, method: String, body: [String: Any]? = nil, session: URLSession) async throws -> IdentityConfig {
        try await call(c, path, method: method, data: body.map(json), session: session)
    }

    private static func call(_ c: ServerConfig, _ path: String, method: String, data: Data?, session: URLSession) async throws -> IdentityConfig {
        try decoder.decode(IdentityConfig.self, from: try await Membership.send(c.url, path, method: method, body: data, token: c.token, session: session))
    }

    public static func load(_ c: ServerConfig, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity", method: "GET", session: session)
    }

    /// `methods`, `saml_enabled` and `allow_other_domains`.
    public static func settings(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/settings", method: "PUT", data: body, session: session)
    }

    public static func methodsBody(_ m: LoginMethods) -> [String: Any] {
        ["methods": ["email": m.email, "google": m.google, "passkey": m.passkey, "saml": m.saml]]
    }

    /// Add an identity provider from its metadata URL or pasted XML.
    public static func addProvider(_ c: ServerConfig, name: String, metadata: String, session: URLSession = .shared) async throws -> IdentityConfig {
        let t = metadata.trimmingCharacters(in: .whitespacesAndNewlines)
        let source: [String: Any] = t.hasPrefix("<") ? ["metadata_xml": t] : ["metadata_url": t]
        return try await call(c, "/api/identity/idps", method: "POST", body: source.merging(["name": name]) { a, _ in a }, session: session)
    }

    public static func updateProvider(_ c: ServerConfig, id: String, _ body: Data, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/idps/\(id)", method: "PATCH", data: body, session: session)
    }

    public static func removeProvider(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/idps/\(id)", method: "DELETE", session: session)
    }

    public static func addDomain(_ c: ServerConfig, domain: String, idp: String?, session: URLSession = .shared) async throws -> IdentityConfig {
        var body: [String: Any] = ["domain": domain]
        if let idp { body["idp_id"] = idp }
        return try await call(c, "/api/identity/domains", method: "POST", body: body, session: session)
    }

    public static func setDomainProvider(_ c: ServerConfig, domain: String, idp: String?, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/domains/\(domain)", method: "PATCH", body: ["idp_id": idp as Any? ?? NSNull()], session: session)
    }

    public static func verifyDomain(_ c: ServerConfig, domain: String, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/domains/\(domain)/verify", method: "POST", session: session)
    }

    public static func removeDomain(_ c: ServerConfig, domain: String, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/domains/\(domain)", method: "DELETE", session: session)
    }

    /// `enabled`, `role_names`, `default_teams` or `override`.
    public static func scim(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/scim", method: "PUT", data: body, session: session)
    }

    /// A new SCIM token (in `token`, shown once).
    public static func newScimToken(_ c: ServerConfig, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/scim/token", method: "POST", session: session)
    }

    public static func teamMapping(_ c: ServerConfig, team: String, groupName: String?, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/scim/teams/\(team)", method: "PUT", body: ["group_name": groupName as Any? ?? NSNull()], session: session)
    }

    public static func unlinkTeam(_ c: ServerConfig, team: String, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/scim/teams/\(team)/unlink", method: "POST", session: session)
    }

    public static func unlinkGuest(_ c: ServerConfig, user: String, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/scim/users/\(user)/unlink", method: "POST", session: session)
    }

    public static func vendor(_ c: ServerConfig, enabled: Bool, issuer: String?, session: URLSession = .shared) async throws -> IdentityConfig {
        try await call(c, "/api/identity/mcp-vendor", method: "PUT", body: ["enabled": enabled, "issuer": issuer as Any? ?? NSNull()], session: session)
    }
}
