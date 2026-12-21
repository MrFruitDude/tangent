import Foundation

/// TMetric REST v3. The active workspace is selected by the person in TMetric.
/// Bind every operation to that workspace, even if a different one becomes active later.
public struct TMetric: Sendable {
    public struct Profile: Decodable, Sendable {
        public let activeAccountId: Int
        public let name: String
    }

    public struct Entry: Decodable, Sendable {
        public struct TaskInfo: Decodable, Sendable {
            public struct External: Decodable, Sendable { public let link: String? }
            public let externalLink: External?
        }
        public let id: Int64
        public let endTime: String?
        public let task: TaskInfo?
        public var link: String? { task?.externalLink?.link }
    }

    public enum Failure: Error, LocalizedError {
        case rejected, unavailable, changed, unconfirmed
        public var errorDescription: String? {
            switch self {
            case .rejected: "Check your TMetric token and permissions."
            case .unavailable: "Couldn’t read the TMetric timeline. Refresh to try again."
            case .changed: "The active timer changed. Refresh before trying again."
            case .unconfirmed: "Check TMetric to confirm the timer, then refresh."
            }
        }
    }

    private final class NoRedirects: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }
    private static let session = URLSession(configuration: .ephemeral)
    private let token: String
    private let base: URL

    public init(token: String) {
        self.token = token
        base = URL(string: "https://app.tmetric.com/api/v3")!
    }

    #if DEBUG
    /// The automated Mac app supplies a disposable token and a loopback fixture.
    public init(fixturePort: UInt16) {
        token = "local-timer-test"
        base = URL(string: "http://127.0.0.1:\(fixturePort)/api/v3")!
    }
    #endif

    private func request(_ path: String, method: String = "GET", body: Data? = nil) async throws -> Data {
        var request = URLRequest(url: base.appendingPathComponent(path), cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 12)
        request.httpMethod = method
        request.httpBody = body
        request.httpShouldHandleCookies = false
        request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if body != nil { request.setValue("application/json", forHTTPHeaderField: "Content-Type") }
        let (data, response) = try await Self.session.data(for: request, delegate: NoRedirects())
        guard let http = response as? HTTPURLResponse else { throw Failure.unavailable }
        switch http.statusCode {
        case 200: return data
        case 204 where method == "GET": return Data("null".utf8)
        case 401, 403: throw Failure.rejected
        default: throw method == "GET" ? Failure.unavailable : Failure.unconfirmed
        }
    }

    public func profile() async throws -> Profile {
        try JSONDecoder().decode(Profile.self, from: await request("user"))
    }

    public func running(account: Int) async throws -> Entry? {
        let data = try await request("accounts/\(account)/timeentries/latest")
        let latest = try JSONDecoder().decode(Entry?.self, from: data)
        return latest?.endTime == nil ? latest : nil
    }

    static func startBody(identifier: String, title: String, link: String) throws -> Data {
        let external: [String: Any] = ["issueId": identifier, "caption": identifier, "link": link, "iconUrl": NSNull()]
        let task: [String: Any] = ["name": String(title.prefix(400)), "externalLink": external]
        return try JSONSerialization.data(withJSONObject: ["startTime": NSNull(), "endTime": NSNull(), "task": task])
    }

    /// Read again immediately before writing. Never convert a stale Start click to Stop
    /// or stop a different entry when the person switches tasks in the TMetric app.
    public func change(account: Int, identifier: String, title: String, link: String, stopping: Int64?) async throws -> Entry? {
        let current = try await running(account: account)
        guard current?.id == stopping else { throw Failure.changed }
        let path = "accounts/\(account)/timeentries"
        if let stopping {
            guard current?.link == link else { throw Failure.changed }
            let body = try JSONEncoder().encode(["endTime": Date.now.ISO8601Format()])
            let response = try await request(path + "/\(stopping)", method: "PUT", body: body)
            let stopped = try JSONDecoder().decode(Entry.self, from: response)
            guard stopped.id == stopping, stopped.endTime != nil else { throw Failure.unconfirmed }
            return nil
        }
        let response = try await request(path, method: "POST", body: Self.startBody(identifier: identifier, title: title, link: link))
        let entries = try JSONDecoder().decode([Entry].self, from: response)
        guard let started = entries.first(where: { $0.endTime == nil && $0.link == link }) else { throw Failure.unconfirmed }
        return started
    }
}

extension IntegrationDirectory {
    /// This connection exists on one device. Never advertise another member’s timer via server health.
    public mutating func showTMetric(connected: Bool) {
        let status = Health(key: "tmetric", state: connected ? .connected : .available,
                            detail: connected ? "Connected on this device" : "Personal timer on issues")
        if let index = entries.firstIndex(where: { $0.id == "tmetric" }) {
            entries[index].health = status
            return
        }
        if !categories.contains(where: { $0.id == "time" }) {
            categories.append(Category(id: "time", name: "Time tracking"))
        }
        entries.append(Entry(id: "tmetric", name: "TMetric", category: "time", party: "third",
                             publisher: "TMetric", summary: "Start and stop a personal timer from an issue. Time entries link back to Tangent.",
                             mode: "connector", via: ["api-key"], install: Install(kind: "settings", target: "tmetric"),
                             docs: "docs/integrations/tmetric.md", health: status, dir: "DIR-105", website: "https://tmetric.com"))
    }
}
