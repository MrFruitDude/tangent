import Foundation

/// A personal, read-only feed. No imported records, server connection or outbox.
public struct LinearReader: Sendable {
    public struct Team: Codable, Identifiable, Equatable, Sendable {
        public let id, key, name: String
    }
    public struct Organization: Codable, Identifiable, Equatable, Sendable {
        public let id, name: String
    }
    public struct Issue: Decodable, Identifiable, Sendable {
        public struct Name: Decodable, Sendable { public let name: String }
        public struct State: Decodable, Sendable { public let name, color: String }
        public let id, identifier, title, updatedAt: String
        public let team: Team
        public let state: State
        public let project, assignee: Name?
        public let description: String?
        private let url: String
        public var link: URL? {
            guard let u = URL(string: url), u.scheme == "https", u.host == "linear.app",
                  u.user == nil, u.password == nil, u.port == nil else { return nil }
            return u
        }
    }

    public struct Connection: Codable, Identifiable, Sendable {
        public var id: String { organization.id }
        public let organization: Organization
        public let teams: [Team]
        private let key: String
        public init(organization: Organization, teams: [Team], key: String) {
            self.organization = organization
            self.teams = teams
            self.key = key
        }
        public var reader: LinearReader { LinearReader(key: key) }
        public func selecting(_ teams: [Team]) -> Connection {
            Connection(organization: organization, teams: teams, key: key)
        }
    }

    public enum Failure: Error, LocalizedError {
        case denied, busy, unavailable, invalidResponse, teamAccess
        public var errorDescription: String? {
            switch self {
            case .denied: "Check the Linear key and its read permissions."
            case .busy: "Linear’s rate limit was reached. Try again in a few minutes."
            case .unavailable: "Couldn’t reach Linear. Check your connection and retry."
            case .invalidResponse: "Linear couldn’t return this list. Reload teams or check the key."
            case .teamAccess: "Team access changed. Choose your teams again."
            }
        }
    }

    private struct Page<T: Decodable>: Decodable {
        struct Info: Decodable { let hasNextPage: Bool; let endCursor: String? }
        let nodes: [T]
        let pageInfo: Info
        func next(after previous: String?) throws -> String? {
            guard pageInfo.hasNextPage else { return nil }
            guard let next = pageInfo.endCursor, !next.isEmpty, next != previous else { throw Failure.invalidResponse }
            return next
        }
    }
    private struct Directory: Decodable { let organization: Organization; let teams: Page<Team> }
    private struct Issues: Decodable { let organization: Organization; let issues: Page<Issue> }
    private struct Response<T: Decodable>: Decodable {
        struct Problem: Decodable {
            struct Code: Decodable { let code: String? }
            let extensions: Code?
        }
        let data: T?
        let errors: [Problem]?
    }
    private final class Direct: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }

    private static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.urlCache = nil
        config.urlCredentialStorage = nil
        return URLSession(configuration: config, delegate: Direct(), delegateQueue: nil)
    }()
    private let key: String
    private let send: @Sendable (URLRequest) async throws -> (Data, Int)

    public init(key: String) {
        self.init(key: key) { request in
            let (data, response) = try await Self.session.data(for: request)
            return (data, (response as? HTTPURLResponse)?.statusCode ?? 0)
        }
    }

    init(key: String, send: @escaping @Sendable (URLRequest) async throws -> (Data, Int)) {
        self.key = key.trimmingCharacters(in: .whitespacesAndNewlines)
        self.send = send
    }

    private func query<T: Decodable>(_ query: String, variables: [String: Any]) async throws -> T {
        guard !key.isEmpty, !key.contains(where: { $0.isWhitespace || $0.isNewline }) else { throw Failure.denied }
        var request = URLRequest(url: URL(string: "https://api.linear.app/graphql")!, timeoutInterval: 25)
        request.httpMethod = "POST"
        request.setValue(key, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONSerialization.data(withJSONObject: ["query": query, "variables": variables])
        try Task.checkCancellation()
        let result: (Data, Int)
        do { result = try await send(request) } catch { throw Failure.unavailable }
        try Task.checkCancellation()
        let (data, status) = result
        if status == 401 || status == 403 { throw Failure.denied }
        let response = try? JSONDecoder().decode(Response<T>.self, from: data)
        let codes = response?.errors?.compactMap { $0.extensions?.code } ?? []
        if status == 429 || codes.contains("RATELIMITED") { throw Failure.busy }
        if status >= 500 { throw Failure.unavailable }
        guard status == 200, response?.errors?.isEmpty != false, let data = response?.data else {
            throw Failure.invalidResponse
        }
        return data
    }

    public func directory() async throws -> (organization: Organization, teams: [Team]) {
        var teams = [String: Team](), seen = Set<String>()
        var organization: Organization?
        var cursor: String?
        repeat {
            let page: Directory = try await query("""
                query TangentTeams($after: String) {
                  organization { id name }
                  teams(first: 50, after: $after) { nodes { id name key } pageInfo { hasNextPage endCursor } }
                }
                """, variables: cursor.map { ["after": $0] } ?? [:])
            if let organization, organization.id != page.organization.id { throw Failure.teamAccess }
            organization = page.organization
            for team in page.teams.nodes { teams[team.id] = team }
            cursor = try page.teams.next(after: cursor)
            if let cursor, !seen.insert(cursor).inserted { throw Failure.invalidResponse }
        } while cursor != nil
        guard let organization else { throw Failure.invalidResponse }
        return (organization, teams.values.sorted { $0.key < $1.key })
    }

    public func issues(organizationID: String, teams: Set<String>, after: String? = nil) async throws -> (rows: [Issue], next: String?) {
        guard !teams.isEmpty else { throw Failure.teamAccess }
        var variables: [String: Any] = ["teams": teams.sorted()]
        if let after { variables["after"] = after }
        let page: Issues = try await query("""
            query TangentIssues($teams: [ID!]!, $after: String) {
              organization { id name }
              issues(first: 50, after: $after, orderBy: updatedAt, filter: { team: { id: { in: $teams } } }) {
                nodes {
                  id identifier title description updatedAt url team { id name key }
                  state { name color } assignee { name } project { name }
                }
                pageInfo { hasNextPage endCursor }
              }
            }
            """, variables: variables)
        guard page.organization.id == organizationID, page.issues.nodes.allSatisfy({ teams.contains($0.team.id) })
        else { throw Failure.teamAccess }
        return (page.issues.nodes, try page.issues.next(after: after))
    }
}
