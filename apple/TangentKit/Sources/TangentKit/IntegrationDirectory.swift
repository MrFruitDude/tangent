import Foundation

/// The integration directory (`GET /api/integrations/directory`): the server's checked-in
/// catalog (docs/integrations/catalog.json) with each listing's health on this server.
public struct IntegrationDirectory: Decodable, Sendable, Equatable {
    public struct Category: Decodable, Sendable, Equatable, Identifiable {
        public var id: String
        public var name: String
    }

    public struct Install: Decodable, Sendable, Equatable {
        /// `settings` (a section of Settings › Integrations), `docs` (a page in the repository), `setup` (native instructions and a shareable path) or `url`.
        public var kind: String
        public var target: String
    }

    /// An install published by an administrator. Only a reviewed catalog ID can attach
    /// a client to a built-in entry. The client's display name is never an install key.
    public struct Published: Decodable, Sendable, Equatable, Identifiable {
        public var clientId: String
        public var catalogId: String?
        public var name: String
        public var description: String?
        public var developer: String?
        public var developerUrl: String?
        public var scopes: [String]
        public var workspace: Bool
        public var id: String { clientId }
        public var connected: Bool? = nil

        public func url(on server: URL, install: Bool) -> URL? {
            guard !clientId.isEmpty, clientId.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0)
                || (97...122).contains($0) || $0 == 45 || $0 == 95 }) else { return nil }
            let details = server.appendingPathComponent("apps").appendingPathComponent(clientId)
            return install ? details.appendingPathComponent("install") : details
        }
    }

    public struct Setup: Decodable, Sendable, Equatable {
        public var method: String
        public var instructions: String
        public var registrationPath: String?

        public func registrationURL(on server: URL) -> URL? {
            guard let path = registrationPath, path.hasPrefix("/oauth/apps/new?"),
                  let url = URL(string: path, relativeTo: server)?.absoluteURL,
                  url.path == "/oauth/apps/new", url.host == server.host else { return nil }
            return url
        }
    }

    public struct Health: Decodable, Sendable, Equatable {
        public enum State: String, Decodable, Sendable { case connected, attention, available, unavailable }
        public var key: String?
        public var state: State
        public var detail: String
    }

    public struct Entry: Decodable, Sendable, Equatable, Identifiable {
        public var id: String
        public var name: String
        public var category: String
        /// `first` (Tangent's own) or `third`.
        public var party: String
        public var publisher: String
        public var summary: String
        public var mode: String
        public var via: [String]
        public var install: Install
        public var docs: String
        public var health: Health
        public var dir: String?
        public var website: String?
        public var setup: Setup? = nil
        public var reviewed: [Published]? = nil

        public var publisherURL: URL? {
            guard let website, let url = URL(string: website), url.scheme == "https",
                  url.host != nil, url.user == nil, url.password == nil else { return nil }
            return url
        }

        /// How an OAuth app or authorization is recognised as this listing when it registers
        /// under another name (Attio Agents registers as "Attio"): its client names and the
        /// prefixes of its redirect URIs (`withApps`).
        public var clients: Clients? = nil

        public struct Clients: Decodable, Sendable, Equatable {
            public var names: [String]?
            public var redirects: [String]?
            public init(names: [String]? = nil, redirects: [String]? = nil) {
                self.names = names
                self.redirects = redirects
            }
        }

        public var isFirstParty: Bool { party == "first" }
        /// A third-party listing that works through a connection method others share (an
        /// inbound address, the API): its health says the method is ready, not that this
        /// product was set up.
        public var sharesHealth: Bool { !isFirstParty && health.key != id }
    }

    /// Optional operator-selected directory shared by independent workspaces.
    public var marketplaceUrl: String? = nil
    public var marketplaceURL: URL? {
        guard let value = marketplaceUrl, let url = URL(string: value),
              let host = url.host, !host.isEmpty, url.user == nil, url.password == nil,
              url.query == nil, url.fragment == nil,
              url.scheme == "https" || (url.scheme == "http" && ["localhost", "127.0.0.1", "[::1]"].contains(host))
        else { return nil }
        return url
    }

    public var published: [Published]? = nil
    public var categories: [Category]
    public var entries: [Entry]

    public init(categories: [Category], entries: [Entry]) {
        self.categories = categories
        self.entries = entries
    }

    /// Join the two directories without hiding a reviewed app when no catalog entry
    /// exists. Only the current person's grants and workspace installs mean connected.
    public func includingPublished(apps: [OAuthApp], authorizations: [AppAuthorization]) -> Self {
        guard let published, !published.isEmpty else { return self }
        var result = self
        let grants = Set(authorizations.map(\.clientId))
        let installed = Set(apps.filter { $0.installed != nil }.map(\.clientId))
        let group = "published-apps"
        for var client in published {
            let connected = client.workspace ? installed.contains(client.id) : grants.contains(client.id)
            client.connected = connected
            let info = connected ? (client.workspace ? "Installed for the workspace" : "Authorized by you") : "Approved by a workspace admin"
            if let key = client.catalogId, let i = result.entries.firstIndex(where: { $0.id == key && !$0.isFirstParty && $0.via.contains("oauth") }) {
                result.entries[i].reviewed = (result.entries[i].reviewed ?? []) + [client]
                if connected {
                    result.entries[i].health = Health(key: key, state: .connected, detail: info)
                }
            } else {
                if !result.categories.contains(where: { $0.id == group }) {
                    result.categories.insert(Category(id: group, name: "Published apps"), at: 0)
                }
                let id = "published-" + client.id
                result.entries.append(Entry(id: id, name: client.name, category: group, party: "third",
                    publisher: client.developer ?? "Independent developer", summary: client.description ?? "",
                    mode: "client", via: ["oauth"], install: Install(kind: "setup", target: "/apps/" + client.id),
                    docs: "", health: Health(key: id, state: connected ? .connected : .available, detail: info),
                    website: client.developerUrl, reviewed: [client]))
            }
        }
        result.published = nil
        return result
    }

    /// Listings matching `query` (name, publisher, summary or category, ignoring case) in
    /// `category` (nil: all), grouped by category in catalog order; first-party listings
    /// first within a group, then by name.
    public func grouped(query: String = "", category: String? = nil) -> [(category: Category, entries: [Entry])] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        let names = Dictionary(uniqueKeysWithValues: categories.map { ($0.id, $0.name) })
        let hits = entries.filter { e in
            guard category == nil || e.category == category else { return false }
            if q.isEmpty { return true }
            let fields = [e.name, e.publisher, e.summary, names[e.category] ?? ""]
                + (e.reviewed ?? []).flatMap { [$0.name, $0.developer ?? ""] }
            return fields.contains { $0.lowercased().contains(q) }
        }
        return categories.compactMap { c in
            let list = hits.filter { $0.category == c.id }.sorted {
                ($0.isFirstParty ? 0 : 1, $0.name.lowercased()) < ($1.isFirstParty ? 0 : 1, $1.name.lowercased())
            }
            return list.isEmpty ? nil : (c, list)
        }
    }

    /// How many listings are set up (connected) and how many need attention. Listings that only
    /// share a connection method (`sharesHealth`) count for neither: one inbound address does not
    /// set up every form tool.
    public var summary: (connected: Int, attention: Int) {
        let own = entries.filter { !$0.sharesHealth }
        return (own.filter { $0.health.state == .connected }.count, own.filter { $0.health.state == .attention }.count)
    }
}

extension SyncEngine {
    public func integrationDirectory() async throws -> IntegrationDirectory {
        guard let req = request("/api/integrations/directory") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(IntegrationDirectory.self, from: try await send(req))
    }
}
