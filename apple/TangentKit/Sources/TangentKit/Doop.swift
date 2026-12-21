import Foundation

/// Doop (github.com/MrFruitDude/doop), the open-source design canvas, as a Tangent integration
/// (server/src/doop.rs, docs/integrations/doop.md).
///
/// Links to a Doop canvas (`/c/<id>`, `?page=`) or frame (`?frame=`) on one of the workspace's
/// Doop servers preview like Figma links: the server takes a snapshot of the frame's render or
/// the canvas's card image (`RichEmbed`, provider `doop`). Which servers are Doop's is the
/// workspace setting `GET|PUT /api/integrations/doop` `{"hosts": [...]}`, seeded with
/// `doop.design`. A pattern is a host, optionally with a port; `*` stands for part of the
/// first label (`*-doop.example.com` for the team servers Doop's launch flow names
/// `<team>-doop.example.com`). Links must be https unless the pattern is written as
/// `http://host[:port]`. The matching here is the server's, so the editor draws exactly the
/// links the server will preview.
public enum DoopLinks {
    public static let defaultHosts = ["doop.design"]

    private static let lock = NSLock()
    nonisolated(unsafe) private static var current = defaultHosts

    /// The signed-in workspace's Doop servers; the app sets it when it loads the setting.
    public static var hosts: [String] {
        get { lock.lock(); defer { lock.unlock() }; return current }
        set { lock.lock(); current = newValue; lock.unlock() }
    }

    private struct Pattern {
        var http: Bool
        var host: String
        var port: Int?
    }

    private static func split(_ raw: String) -> Pattern? {
        var rest = raw.trimmingCharacters(in: .whitespaces)
        var http = false
        if rest.hasPrefix("http://") { http = true; rest.removeFirst(7) } else if rest.hasPrefix("https://") { rest.removeFirst(8) }
        if rest.hasSuffix("/") { rest.removeLast() }
        if let colon = rest.lastIndex(of: ":") {
            guard let port = Int(rest[rest.index(after: colon)...]), port > 0, port < 65536 else { return nil }
            return Pattern(http: http, host: String(rest[..<colon]), port: port)
        }
        return Pattern(http: http, host: rest, port: nil)
    }

    /// Why a pattern can't be used, or nil (the server's `pattern_problem`).
    public static func patternProblem(_ raw: String) -> String? {
        guard let p = split(raw) else { return "The port must be a number." }
        let trimmed = raw.trimmingCharacters(in: .whitespaces)
        if let range = trimmed.range(of: "://") {
            let after = trimmed[range.upperBound...]
            if after.trimmingCharacters(in: CharacterSet(charactersIn: "/")).contains("/") { return "Give a host, not a page address." }
        }
        let labels = p.host.split(separator: ".", omittingEmptySubsequences: false).map(String.init)
        if p.host.isEmpty || p.host.count > 253 || (labels.count < 2 && p.host != "localhost") {
            return "Give a host name such as doop.example.com."
        }
        for (i, l) in labels.enumerated() {
            let stars = l.filter { $0 == "*" }.count
            if stars > 0 && i != 0 { return "`*` may only be in the first part of the host." }
            if stars > 1 { return "Use one `*` per pattern." }
            let ok = !l.isEmpty && l.count <= 63 && l.unicodeScalars.allSatisfy { ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-" || $0 == "*" }
            if !ok { return "Hosts use lower-case letters, digits, `-` and `*`." }
        }
        if labels[0].contains("*") && labels.count < 3 { return "A wildcard needs at least two fixed parts after it (*.example.com)." }
        return nil
    }

    private static func labelMatches(_ pattern: String, _ label: String) -> Bool {
        guard let star = pattern.firstIndex(of: "*") else { return pattern == label }
        let pre = String(pattern[..<star]), post = String(pattern[pattern.index(after: star)...])
        guard label.count > pre.count + post.count, label.hasPrefix(pre), label.hasSuffix(post) else { return false }
        let middle = label.dropFirst(pre.count).dropLast(post.count)
        return middle.unicodeScalars.allSatisfy { ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-" }
    }

    /// Whether a link on `scheme://host[:port]` is on the server a pattern names.
    public static func matches(_ pattern: String, scheme: String, host: String, port: Int?) -> Bool {
        guard let p = split(pattern), patternProblem(pattern) == nil else { return false }
        let scheme = scheme.lowercased()
        guard scheme == "https" || (scheme == "http" && p.http) else { return false }
        let fallback = scheme == "http" ? 80 : 443
        guard (p.port ?? fallback) == (port ?? fallback) else { return false }
        let want = p.host.split(separator: ".", omittingEmptySubsequences: false).map(String.init)
        let got = host.lowercased().split(separator: ".", omittingEmptySubsequences: false).map(String.init)
        return want.count == got.count && zip(want, got).allSatisfy(labelMatches)
    }

    /// Whether `url` is on one of `hosts` (the workspace's, by default).
    public static func isDoopServer(_ url: URL, hosts: [String]? = nil) -> Bool {
        guard let scheme = url.scheme, let host = url.host else { return false }
        return (hosts ?? self.hosts).contains { matches($0, scheme: scheme, host: host, port: url.port) }
    }

    /// A Doop canvas or frame link: `/c/<canvas>` (or `/c/<canvas>/proto`) on a Doop server, with
    /// ids of Doop's letters, digits, `-` and `_`.
    public static func isCanvasLink(_ s: String, hosts: [String]? = nil) -> Bool {
        guard let u = URL(string: s.trimmingCharacters(in: .whitespaces)), isDoopServer(u, hosts: hosts) else { return false }
        let parts = u.path.split(separator: "/").map(String.init)
        guard parts.first == "c", parts.count == 2 || (parts.count == 3 && parts[2] == "proto"), isID(parts[1], min: 4) else { return false }
        let items = URLComponents(url: u, resolvingAgainstBaseURL: false)?.queryItems ?? []
        for key in ["frame", "page"] {
            if let v = items.first(where: { $0.name == key })?.value, !isID(v, min: 1) { return false }
        }
        return true
    }

    /// The frame a link points at, if any.
    public static func frame(_ s: String) -> String? {
        URLComponents(string: s.trimmingCharacters(in: .whitespaces))?.queryItems?.first { $0.name == "frame" }?.value
    }

    static func isID(_ s: String, min: Int) -> Bool {
        (min...64).contains(s.count) && s.unicodeScalars.allSatisfy { CharacterSet.alphanumerics.contains($0) && $0.isASCII || $0 == "-" || $0 == "_" }
    }
}

/// Settings › Integrations › Doop: the workspace's Doop servers and the Doop app registered from
/// one of them (`GET|PUT /api/integrations/doop`).
public struct DoopState: Decodable, Equatable, Sendable {
    public struct App: Decodable, Equatable, Sendable {
        public var clientId: String?
        public var name: String
        public var redirectHost: String?
        public var installed: Bool
        public var webhook: Bool
        public var sessions: Int
    }

    public struct Health: Decodable, Equatable, Sendable {
        public var state: String
        public var detail: String
    }

    public var hosts: [String]
    public var defaultHosts: [String]
    public var editable: Bool
    /// Nil for guests: they learn the servers (to draw links), not the workspace's apps.
    public var apps: [App]?
    public var health: Health?

    /// The Doop app as the listing reads it.
    public var installedApp: App? { apps?.first { $0.installed } }

    /// One line on whether Doop is installed.
    public var appSummary: String {
        if let h = health { return h.detail }
        return "Links to these servers show a preview."
    }

    public static func fetch(_ c: ServerConfig, session: URLSession = .shared) async throws -> DoopState {
        try JSONDecoder().decode(DoopState.self, from: try await Membership.send(c.url, "/api/integrations/doop", method: "GET", body: nil, token: c.token, session: session))
    }

    /// Save the list; nil restores the default.
    public static func save(_ c: ServerConfig, hosts: [String]?, session: URLSession = .shared) async throws -> DoopState {
        let body = try JSONSerialization.data(withJSONObject: ["hosts": hosts.map { $0 as Any } ?? NSNull()])
        return try JSONDecoder().decode(DoopState.self, from: try await Membership.send(c.url, "/api/integrations/doop", method: "PUT", body: body, token: c.token, session: session))
    }

    /// The list with `host` added (trimmed, lower-cased, without a trailing slash), or why not.
    public static func adding(_ host: String, to hosts: [String]) -> Result<[String], DoopHostProblem> {
        var h = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        while h.hasSuffix("/") { h.removeLast() }
        if h.isEmpty { return .failure(DoopHostProblem(message: "Type a Doop server's host, such as doop.example.com.")) }
        if let p = DoopLinks.patternProblem(h) { return .failure(DoopHostProblem(message: p)) }
        if hosts.contains(h) { return .failure(DoopHostProblem(message: "\(h) is already in the list.")) }
        return .success(hosts + [h])
    }
}

public struct DoopHostProblem: Error, Equatable, Sendable {
    public var message: String
}
