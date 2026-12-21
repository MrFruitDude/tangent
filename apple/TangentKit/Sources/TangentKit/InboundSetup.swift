import Foundation
import Security

// Setting up an inbound adapter from Settings › Integrations (Vercel, Netlify, Canny,
// Featurebase, the meeting note-takers, the form tools): an address for one team with the vendor's signing secret, and
// the adapter URL to paste into the vendor. The server side is `server/src/inbound.rs`
// (`/api/inbound-tokens`) and `adapters.rs` (`/api/inbound/<token>/<adapter>`).

public enum InboundSetup {
    /// The adapters the server accepts (`adapters::NAMES`), apart from the generic `form`.
    public static let adapters: Set<String> = [
        "tally", "jotform", "fillout", "formspree", "formcrafts", "survicate",
        "posthog", "incidentio", "rootly", "betterstack", "groundcover", "allquiet", "aikido", "orca",
        "vercel", "netlify", "canny", "featurebase",
        "fireflies", "readai", "circleback",
    ]

    /// The adapter a directory listing is set up with, when it takes deliveries through an
    /// inbound address: its id names the adapter.
    public static func adapter(for entry: IntegrationDirectory.Entry) -> String? {
        guard !entry.isFirstParty, entry.via.contains("inbound"), adapters.contains(entry.id) else { return nil }
        return entry.id
    }

    /// The URL the vendor sends to: the address plus `/<adapter>`. Only known when the address
    /// was just made (the server shows the token once).
    public static func adapterURL(_ token: InboundToken, adapter: String) -> String? {
        guard let url = token.url, !url.isEmpty else { return nil }
        return url.hasSuffix("/") ? url + adapter : url + "/" + adapter
    }

    /// A random secret for vendors that let you choose one: 32 random bytes as hex.
    public static func generateSecret() -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        if SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) != errSecSuccess {
            bytes = (0..<32).map { _ in UInt8.random(in: 0...255) }
        }
        return bytes.map { String(format: "%02x", $0) }.joined()
    }

    /// The server's rule for a signing secret: 8 to 200 characters, spaces around ignored.
    public static func validSecret(_ s: String) -> Bool {
        (8...200).contains(s.trimmingCharacters(in: .whitespacesAndNewlines).count)
    }

    public static func validAllQuietKey(_ key: String) -> Bool {
        let value = key.trimmingCharacters(in: .whitespacesAndNewlines)
        return (8...4096).contains(value.utf8.count) && value.utf8.allSatisfy { (33...126).contains($0) }
    }

    /// Only the UUID is templated. Tangent reads the incident with its separate API key.
    public static func allQuietTemplate(url: String, secret: String) -> String? {
        guard validSecret(secret), !secret.contains("{{"), !url.contains("{{"),
              secret.utf8.allSatisfy({ (33...126).contains($0) }) else { return nil }
        let request: [String: Any] = [
            "method": "POST", "url": url,
            "headers": ["Content-Type": "application/json", "X-Tangent-Secret": secret],
            "body": ["json": ["id": "{{id}}"]]
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: request, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]) else { return nil }
        return String(decoding: data, as: UTF8.self)
    }

    /// Where the secret comes from for this vendor.
    public static func secretHint(_ adapter: String) -> String {
        switch adapter {
        case "betterstack": "Generate a shared secret for incident and error webhooks."
        case "vercel": "Vercel shows the webhook's secret when you add the webhook. Paste it here."
        case "netlify": "Generate a secret here and enter it as the JWS secret of Netlify's notification."
        case "canny": "Canny shows a whsec_ secret for the webhook. Paste it here."
        case "featurebase": "Featurebase shows the webhook's signing secret. Paste it here."
        case "circleback": "Circleback shows a signing secret when you add the webhook automation. Paste it here."
        case "readai": "Read AI shows the webhook's signing secret. Paste it here."
        case "fireflies": "Set this secret in Fireflies' webhook settings. Tangent also needs the workspace's Fireflies API key to read action items."
        case "survicate", "formcrafts", "tally": "Paste the webhook's signing secret from the form tool."
        default: "Paste the vendor's signing secret, or generate one and enter it there."
        }
    }

    /// Addresses made for a listing: their label starts with the listing's name.
    public static func addresses(for name: String, in tokens: [InboundToken]) -> [InboundToken] {
        let n = name.lowercased()
        return tokens.filter { t in
            guard let l = t.label?.lowercased() else { return false }
            return l == n || l.hasPrefix(n + " ")
        }
    }
}

/// Inbound address calls with an explicit server and session (Settings › Integrations).
public enum InboundAPI {
    public static func list(_ c: ServerConfig, session: URLSession = .shared) async throws -> [InboundToken] {
        struct R: Decodable { var tokens: [InboundToken] }
        return try JSONDecoder().decode(R.self, from: try await Membership.send(c.url, "/api/inbound-tokens", method: "GET", body: nil, token: c.token, session: session)).tokens
    }

    /// Makes an address for `team`. The result carries the token and URL, shown once.
    public static func create(_ c: ServerConfig, team: String, label: String, presets: InboundPresets? = nil, signingSecret: String? = nil, allQuiet: (region: String, key: String)? = nil, session: URLSession = .shared) async throws -> InboundToken {
        var object: [String: Any] = ["team": team, "label": label]
        if let presets, !presets.isEmpty, let data = try? JSONEncoder().encode(presets), let t = try? JSONSerialization.jsonObject(with: data) {
            object["template"] = t
        }
        if let s = signingSecret?.trimmingCharacters(in: .whitespacesAndNewlines), !s.isEmpty { object["signing_secret"] = s }
        if let allQuiet {
            object["allquiet"] = ["region": allQuiet.region, "api_key": allQuiet.key.trimmingCharacters(in: .whitespacesAndNewlines)]
        }
        let body = try JSONSerialization.data(withJSONObject: object)
        return try JSONDecoder().decode(InboundToken.self, from: try await Membership.send(c.url, "/api/inbound-tokens", method: "POST", body: body, token: c.token, session: session))
    }

    public static func revoke(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/inbound-tokens/\(id)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// A new signing secret for an address, changed in place (`PUT
    /// /api/inbound-tokens/<id>/signing-secret`): the token and URL stay, so the vendor keeps its
    /// webhook address and only takes the new secret. With no secret the server makes one. The
    /// old secret stops verifying at once; the new one is in this answer only.
    public static func rotateSecret(_ c: ServerConfig, id: String, secret: String?, session: URLSession = .shared) async throws -> RotatedInboundSecret {
        var object: [String: Any] = [:]
        if let s = secret?.trimmingCharacters(in: .whitespacesAndNewlines), !s.isEmpty { object["signing_secret"] = s }
        let body = try JSONSerialization.data(withJSONObject: object)
        return try JSONDecoder().decode(RotatedInboundSecret.self,
                                        from: try await Membership.send(c.url, "/api/inbound-tokens/\(id)/signing-secret", method: "PUT", body: body, token: c.token, session: session))
    }
}

/// The answer to rotating an address's signing secret.
public struct RotatedInboundSecret: Decodable, Sendable {
    public var id: String
    public var signed: Bool?
    public var signingSecret: String

    enum CodingKeys: String, CodingKey { case id, signed, signingSecret = "signing_secret" }
}

// MARK: Directory health from OAuth apps

extension IntegrationDirectory {
    /// The listings whose OAuth app is installed or authorized here read as set up,
    /// instead of showing only the shared method's health ("Through
    /// webhooks: No webhooks yet"). `apps` are the workspace's registered apps (all of them for
    /// admins, your own otherwise); `authorizations` the ones you granted.
    ///
    /// An app is a listing's when its name is the listing's, or one of the listing's `clients`
    /// names that no other listing has as its own name, or its developer is the publisher and
    /// its name contains the listing's. Redirect URIs decide first: an app whose sign-in
    /// returns to a listing's `clients.redirects` is that listing's and no other's, and a listing
    /// with redirects never takes an app whose known redirects are elsewhere. So Notion's preview
    /// connection and Notion's agents, or Attio's CRM app and Attio's agents, stay apart.
    public func withApps(_ apps: [OAuthApp], authorizations: [AppAuthorization]) -> IntegrationDirectory {
        func norm(_ s: String?) -> String { (s ?? "").lowercased().filter { $0.isLetter || $0.isNumber } }
        func redirects(_ e: Entry) -> [String] { (e.clients?.redirects ?? []).map { $0.lowercased() }.filter { !$0.isEmpty } }
        let ownNames = Set(entries.map { norm($0.name) })
        /// The listing whose `clients.redirects` the app's sign-in returns to.
        func redirectOwner(_ uris: [String]?) -> String? {
            guard let uris, !uris.isEmpty else { return nil }
            return entries.first { e in uris.contains { u in redirects(e).contains { u.lowercased().hasPrefix($0) } } }?.id
        }
        var copy = self
        for i in copy.entries.indices {
            let e = copy.entries[i]
            guard !e.isFirstParty, e.via.contains("oauth") else { continue }
            let name = norm(e.name), publisher = norm(e.publisher)
            guard !name.isEmpty else { continue }
            let aliases = Set((e.clients?.names ?? []).map(norm).filter { !$0.isEmpty && !ownNames.contains($0) })
            let hasRedirects = !redirects(e).isEmpty
            func matches(_ appName: String, _ developer: String?, _ redirectUris: [String]?) -> Bool {
                if let owner = redirectOwner(redirectUris) { return owner == e.id }
                if hasRedirects, let uris = redirectUris, !uris.isEmpty { return false }
                let a = norm(appName)
                return a == name || aliases.contains(a) || (norm(developer) == publisher && a.contains(name))
            }
            let app = apps.first { matches($0.name, $0.developer, $0.redirectUris) }
            let mine = authorizations.first { a in a.clientId == app?.clientId || matches(a.name, a.developer, a.redirectUris) }
            guard app != nil || mine != nil else { continue }
            let people = app?.authorizedUsers ?? 0
            let others = people == 1 ? "1 person authorized" : "\(people) people authorized"
            var h = Health(key: e.id, state: .connected, detail: "")
            if app?.installed != nil {
                h.detail = "Installed for the workspace" + (people > 0 ? " · \(others)" : "")
            } else if mine != nil {
                h.detail = people > 1 ? "Authorized by you · \(others)" : "Authorized by you"
            } else if people > 0 {
                h.detail = "Authorized by " + (people == 1 ? "1 person" : "\(people) people")
            } else {
                h = Health(key: e.health.key, state: e.health.state == .connected ? .available : e.health.state, detail: "App registered, not installed yet")
            }
            copy.entries[i].health = h
        }
        return copy
    }
}
