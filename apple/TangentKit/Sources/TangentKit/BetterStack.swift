import Foundation

/// Read-only AI SRE access for the native issue composer. The credential
/// stays on this device. A list response never supplies a request URL.
public struct BetterStack: Sendable {
    public enum Failure: LocalizedError {
        case rejected, unavailable, mismatch, invalid, tooLarge
        public var errorDescription: String? {
            switch self {
            case .rejected: "Check the API token and your View chats permission in Better Stack."
            case .unavailable: "Couldn’t load investigations. Try again."
            case .mismatch: "The investigation or team changed. Refresh the list and try again."
            case .invalid: "Better Stack returned an unexpected investigation."
            case .tooLarge: "This investigation is too large to open here."
            }
        }
    }

    public struct Chat: Identifiable, Sendable, Equatable {
        public let id: String
        public let teamID: String
        public let team: String
        public let name: String
        public let status: String
    }
    public struct Page: Sendable {
        public let chats: [Chat]
        public let hasMore: Bool
    }
    public struct Finding: Identifiable, Sendable {
        public let id: String
        public let title: String
        public let text: String
        public let isReport: Bool
        public let source: String
        public var description: String { text + "\n\n---\n\n" + source }
    }

    private struct Record: Decodable {
        let id: String
        let type: String
        let attributes: Attributes
        struct Attributes: Decodable {
            let name: String?
            let status: String
            let team_id: String
            let team_name: String
            let messages: [Message]?
        }
        struct Message: Decodable {
            let id: String
            let message_type: String
            let text: String?
            let artifacts: [Artifact]?
        }
        struct Artifact: Decodable {
            let type: String
            let title: String?
            let content: String?
        }
        func summary() throws -> Chat {
            guard type == "chat", BetterStack.validID(id), BetterStack.validID(attributes.team_id),
                  ["idle", "processing", "awaiting_confirmation"].contains(attributes.status)
            else { throw Failure.invalid }
            return Chat(id: id, teamID: attributes.team_id, team: attributes.team_name,
                        name: BetterStack.clean(attributes.name) ?? "Investigation " + id, status: attributes.status)
        }
    }

    private static func clean(_ value: String?) -> String? {
        guard let s = value?.trimmingCharacters(in: .whitespacesAndNewlines), !s.isEmpty else { return nil }
        return s
    }

    private static func validID(_ value: String) -> Bool {
        !value.isEmpty && value.utf8.count <= 128 &&
            value.utf8.allSatisfy { (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95 }
    }

    static func decodeList(_ data: Data) throws -> Page {
        struct List: Decodable {
            struct Pagination: Decodable { let next: String? }
            let data: [Record]
            let pagination: Pagination
        }
        let list = try JSONDecoder().decode(List.self, from: data)
        let chats = try list.data.map { try $0.summary() }
        guard Set(chats.map(\.id)).count == chats.count else { throw Failure.invalid }
        return Page(chats: chats, hasMore: list.pagination.next != nil)
    }

    /// Only a selected AI answer or report is copied. Omit prompts, files,
    /// tool input and pending confirmations, even if they look like reports.
    static func decodeFindings(_ data: Data, for chat: Chat) throws -> [Finding] {
        struct Detail: Decodable { let data: Record }
        let row = try JSONDecoder().decode(Detail.self, from: data).data
        let current = try row.summary()
        guard current.id == chat.id, current.teamID == chat.teamID else { throw Failure.mismatch }
        guard current.status == "idle" else { throw Failure.mismatch }
        guard let messages = row.attributes.messages else { throw Failure.invalid }
        var results: [Finding] = []
        var seen = Set<String>()
        for message in messages.reversed() where message.message_type == "ai" {
            guard validID(message.id), seen.insert(message.id).inserted else { throw Failure.invalid }
            let prefix = "Better Stack AI SRE · \(chat.teamID) · Chat \(chat.id) · Message \(message.id)"
            for (i, report) in (message.artifacts ?? []).enumerated() where report.type == "report" {
                guard let content = clean(report.content) else { continue }
                results.append(Finding(id: "\(message.id)-\(i)", title: clean(report.title) ?? current.name,
                                       text: content, isReport: true, source: prefix + " · Report \(i + 1)"))
            }
            if let answer = clean(message.text) {
                results.append(Finding(id: message.id, title: current.name, text: answer, isReport: false, source: prefix))
            }
        }
        return results
    }

    private let base: URL
    private let token: String

    public init(token: String) {
        base = URL(string: "https://chat.betterstack.com/api/v4/chats")!
        self.token = token.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    #if DEBUG
    public init(fixturePort: UInt16) {
        base = URL(string: "http://127.0.0.1:\(fixturePort)/api/v4/chats")!
        token = "local-betterstack-fixture"
    }
    #endif

    private final class NoRedirects: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }
    private static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        return URLSession(configuration: config)
    }()

    private func get(_ url: URL) async throws -> Data {
        guard !token.isEmpty, token.utf8.count <= 4096, token.utf8.allSatisfy({ (33...126).contains($0) }) else { throw Failure.rejected }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
        request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        let (bytes, response) = try await Self.session.bytes(for: request, delegate: NoRedirects())
        guard let http = response as? HTTPURLResponse else { throw Failure.unavailable }
        switch http.statusCode {
        case 200: break
        case 401, 403: throw Failure.rejected
        case 404: throw Failure.mismatch
        default: throw Failure.unavailable
        }
        let limit = 8 * 1024 * 1024
        guard response.expectedContentLength <= limit else { throw Failure.tooLarge }
        var data = Data()
        for try await byte in bytes {
            guard data.count < limit else { throw Failure.tooLarge }
            data.append(byte)
        }
        return data
    }

    public func list(page: Int) async throws -> Page {
        guard page > 0 else { throw Failure.invalid }
        let url = base.appending(queryItems: [.init(name: "page", value: String(page)), .init(name: "per_page", value: "5")])
        return try Self.decodeList(await get(url))
    }

    public func findings(for chat: Chat) async throws -> [Finding] {
        guard chat.status == "idle", Self.validID(chat.id), Self.validID(chat.teamID) else { throw Failure.invalid }
        let url = base.appendingPathComponent(chat.id).appending(queryItems: [.init(name: "team_id", value: chat.teamID)])
        return try Self.decodeFindings(await get(url), for: chat)
    }
}
