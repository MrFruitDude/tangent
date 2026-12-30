import Foundation

// The built-in workspace agent (AI-01..07, AI-11..13, AI-60, AI-62, MEM-16): chats, live
// progress, inline answers to `@Tangent` in comments and descriptions, guidance and switches.
// The server side is `server/src/agent/`.

private let decoder: JSONDecoder = {
    let d = JSONDecoder()
    d.keyDecodingStrategy = .convertFromSnakeCase
    return d
}()

/// A proposal lives in one personal chat. Confirmations carry only the
/// displayed offset, so a repeated click cannot consume the next batch.
public struct AgentDocumentImport: Decodable, Sendable, Hashable {
    public struct Reader: Decodable, Sendable, Hashable { public let name: String }
    public struct Destination: Decodable, Sendable, Hashable { public let kind: String; public let id: String? }
    public struct Page: Decodable, Sendable, Hashable, Identifiable { public let id: String; public let title: String }
    public let reader: Reader
    public let source: String
    public let destination: Destination
    public let offset: Int
    public let pages: [Page]
    public let imported: [Page]
    public let gaps: [String]
    public var next: [Page] { Array(pages.dropFirst(max(0, offset)).prefix(5)) }
    public var complete: Bool { offset >= pages.count }
    public var action: String { offset == 0 ? "Import" : "Continue importing" }
}

/// Extra facts on a chat row: a progress line's tool and state, or what a question was about.
public struct AgentMeta: Decodable, Sendable, Hashable {
    public struct Context: Decodable, Sendable, Hashable { public var kind: String?; public var id: String? }
    public var documentImport: AgentDocumentImport?
    public var tool: String?
    /// `running`, `done` or `failed` (progress lines).
    public var state: String?
    public var detail: String?
    public var context: Context?
    public var selection: String?
}

public struct AgentMessage: Decodable, Sendable, Hashable, Identifiable {
    public var id: Int
    public var chatId: String
    /// `user`, `assistant`, `progress` or `error`.
    public var role: String
    public var content: String
    public var meta: AgentMeta?
    /// Sent while a turn ran; waits for it to end (AI-60).
    public var queued: Bool
    public var createdAt: String

    public init(id: Int, chatId: String, role: String, content: String, meta: AgentMeta? = nil, queued: Bool = false, createdAt: String = "") {
        self.id = id; self.chatId = chatId; self.role = role; self.content = content; self.meta = meta; self.queued = queued; self.createdAt = createdAt
    }
}

public struct AgentChat: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var title: String
    /// `idle` or `working`.
    public var status: String
    public var createdAt: String
    public var updatedAt: String
    public var messages: [AgentMessage]?
    public var preview: String?
    /// An answer arrived after its owner last read the chat (AI-03).
    public var unread: Bool?
    /// The pages its messages were about: `issue:<id>`, `project:<id>`, … (AI-04).
    public var contexts: [String]?
    /// The project draft this chat shapes (AI-59).
    public var projectDraftId: String?
    /// Search hits: the matching text (AI-61).
    public var snippet: String?

    public var working: Bool { status == "working" }

    public init(id: String, title: String, status: String = "idle", createdAt: String = "", updatedAt: String = "", messages: [AgentMessage]? = nil, preview: String? = nil,
                unread: Bool? = nil, contexts: [String]? = nil, projectDraftId: String? = nil, snippet: String? = nil) {
        self.id = id; self.title = title; self.status = status; self.createdAt = createdAt; self.updatedAt = updatedAt; self.messages = messages; self.preview = preview
        self.unread = unread; self.contexts = contexts; self.projectDraftId = projectDraftId; self.snippet = snippet
    }
}

/// Host-qualified repository IDs avoid conflating identical owner/name pairs on different hosts.
public struct CodeIntelligence: Codable, Sendable, Hashable {
    public var enabled = false
    public var allRepositories = true
    public var repositories: [String] = []
    public var extend = false
    public var extendAll = false
    public var shared: [String] = []
    public var slack = false
    public var teams = false
    public init() {}

    public func selected(from connected: [String]) -> [String] {
        allRepositories ? connected : connected.filter(Set(repositories).contains)
    }

    public func normalized(for connected: [String]) -> Self {
        var copy = self
        copy.repositories = connected.filter(Set(repositories).contains)
        copy.shared = selected(from: connected).filter(Set(shared).contains)
        return copy
    }

    public func request(for connected: [String]) throws -> Data {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        return try encoder.encode(["code_intelligence": normalized(for: connected)])
    }
}

public struct AgentSettings: Decodable, Sendable, Hashable {
    public var codeIntelligence: CodeIntelligence?
    public var codeRepositories: [String]?
    public var enabled = true
    public var blockGuests = true
    public var workspaceGuidance = ""
    public var personalGuidance = ""
    public var canManage = false
    public var canEditWorkspaceGuidance = false
    public var available = true
    public var unavailableReason: String?
    /// The server can answer by itself, with an API key. Nil from a server that doesn't say.
    public var modelReady: Bool?
    public init() {}
}

public struct AgentInlineAnswer: Decodable, Sendable, Hashable {
    public var text: String
    public var request: String
}

/// An event from `GET /api/agent/stream`.
public enum AgentEvent: Sendable, Equatable {
    case ready
    case status(chatId: String, status: String)
    case message(AgentMessage)
    /// Queued messages went out (and moved after the answer they waited for): reload the chat.
    case delivered(chatId: String)
    case resync
    /// A project draft changed (the agent wrote into it, or it was published) (AI-59).
    case draft(AgentProjectDraft)

    public static func parse(_ data: Data) -> AgentEvent? {
        struct Raw: Decodable { var type: String; var chatId: String?; var status: String?; var message: AgentMessage?; var draft: AgentProjectDraft? }
        guard let raw = try? decoder.decode(Raw.self, from: data) else { return nil }
        switch raw.type {
        case "ready": return .ready
        case "status": return raw.chatId.flatMap { c in raw.status.map { .status(chatId: c, status: $0) } }
        case "message": return raw.message.map(AgentEvent.message)
        case "delivered": return raw.chatId.map { .delivered(chatId: $0) }
        case "resync": return .resync
        case "draft": return raw.draft.map(AgentEvent.draft)
        default: return nil
        }
    }
}

/// Pure rules for the chat panel and the inline `@Tangent` flow.
public enum AgentRules {
    /// The names the agent answers to in comments and descriptions.
    public static let mentions = ["@tangent", "@agent"]

    /// The request after the first `@Tangent` / `@agent` in `text`, and the range to replace with
    /// the answer: from the mention to the end of its paragraph.
    public static func mention(in text: String) -> (request: String, range: NSRange)? {
        let ns = text as NSString
        let lower = text.lowercased() as NSString
        var best: (Int, Int)?
        for m in mentions {
            let r = lower.range(of: m)
            if r.location != NSNotFound, best.map({ r.location < $0.0 }) ?? true { best = (r.location, r.length) }
        }
        guard let (at, len) = best else { return nil }
        // A mention needs a word boundary before it ("me@tangent.dev" is an address).
        if at > 0, let prev = Unicode.Scalar(ns.character(at: at - 1)), CharacterSet.alphanumerics.contains(prev) { return nil }
        let afterMention = at + len
        if afterMention < ns.length, let next = Unicode.Scalar(ns.character(at: afterMention)), CharacterSet.alphanumerics.contains(next) { return nil }
        let blank = ns.range(of: "\n\n", range: NSRange(location: afterMention, length: ns.length - afterMention))
        let end = blank.location == NSNotFound ? ns.length : blank.location
        var request = ns.substring(with: NSRange(location: afterMention, length: end - afterMention))
        request = request.trimmingCharacters(in: CharacterSet(charactersIn: ",:").union(.whitespacesAndNewlines))
        return (request.isEmpty ? "Help with this." : request, NSRange(location: at, length: end - at))
    }

    /// `text` with the mention's paragraph replaced by the agent's answer, and where the caret goes.
    public static func applyAnswer(_ answer: String, to text: String) -> (text: String, caret: Int)? {
        guard let m = mention(in: text) else { return nil }
        let ns = text as NSString
        let out = answer.trimmingCharacters(in: .whitespacesAndNewlines)
        let replaced = ns.replacingCharacters(in: m.range, with: out)
        return (replaced, m.range.location + (out as NSString).length)
    }

    /// Merge a new or updated row into a transcript (by id, keeping order).
    public static func merge(_ message: AgentMessage, into list: [AgentMessage]) -> [AgentMessage] {
        var out = list
        if let i = out.firstIndex(where: { $0.id == message.id }) { out[i] = message; return out }
        out.append(message)
        out.sort { $0.id < $1.id }
        return out
    }

    /// One exchange in the transcript: the question(s), the progress lines, then the answer.
    public struct Turn: Equatable, Sendable, Identifiable {
        public var id: Int
        public var asks: [AgentMessage] = []
        public var steps: [AgentMessage] = []
        public var answer: AgentMessage?
    }

    /// Group rows into turns. Queued questions form a last turn of their own.
    public static func turns(_ list: [AgentMessage]) -> [Turn] {
        var out: [Turn] = []
        for m in list {
            let startsTurn = m.role == "user" && (out.last.map { !$0.steps.isEmpty || $0.answer != nil || ($0.asks.last?.queued ?? false) != m.queued } ?? true)
            if startsTurn || out.isEmpty { out.append(Turn(id: m.id)) }
            switch m.role {
            case "user": out[out.count - 1].asks.append(m)
            case "progress": out[out.count - 1].steps.append(m)
            default: out[out.count - 1].answer = m
            }
        }
        return out
    }

    /// The line under the composer while the agent works and messages wait.
    public static func queueNote(_ list: [AgentMessage]) -> String? {
        let n = list.filter(\.queued).count
        switch n {
        case 0: return nil
        case 1: return "1 message queued. It goes out when the current reply is done."
        default: return "\(n) messages queued. They go out when the current reply is done."
        }
    }

    /// History sections, newest first: Today, Yesterday, Previous 7 days, Previous 30 days, Older.
    /// With `page` (`issue:<id>`, `project:<id>`, …), chats about that page come first, under
    /// "Related to this page", and leave their age section (AI-04).
    public static func historySections(_ chats: [AgentChat], now: Date, calendar: Calendar = .current, page: String? = nil) -> [(title: String, chats: [AgentChat])] {
        let order = ["Today", "Yesterday", "Previous 7 days", "Previous 30 days", "Older"]
        var groups: [String: [AgentChat]] = [:]
        let today = calendar.startOfDay(for: now)
        var related: [AgentChat] = []
        for chat in chats {
            if let page, chat.contexts?.contains(page) == true { related.append(chat); continue }
            guard let d = parseDate(chat.updatedAt) else { groups["Older", default: []].append(chat); continue }
            let days = calendar.dateComponents([.day], from: calendar.startOfDay(for: d), to: today).day ?? 99
            let key = days <= 0 ? "Today" : days == 1 ? "Yesterday" : days < 8 ? "Previous 7 days" : days < 31 ? "Previous 30 days" : "Older"
            groups[key, default: []].append(chat)
        }
        let aged = order.compactMap { k in groups[k].map { (k, $0) } }
        return related.isEmpty ? aged : [(relatedTitle, related)] + aged
    }

    public static let relatedTitle = "Related to this page"
    public static let draftsTitle = "Drafts"

    /// One row of the history list: a chat, or an unpublished project draft (AI-59).
    public enum HistoryItem: Hashable, Sendable, Identifiable {
        case chat(AgentChat)
        case draft(AgentProjectDraft)
        public var id: String {
            switch self {
            case .chat(let c): "chat:\(c.id)"
            case .draft(let d): "draft:\(d.id)"
            }
        }
    }

    /// History with my unpublished project drafts: "Related to this page" first, then "Drafts"
    /// (newest first), then chats by age. A chat that shapes a listed draft is shown through
    /// its draft, which reopens both, so it leaves the age sections.
    public static func history(_ chats: [AgentChat], drafts: [AgentProjectDraft], now: Date, calendar: Calendar = .current,
                               page: String? = nil) -> [(title: String, items: [HistoryItem])] {
        let open = drafts.filter { !$0.published }
        let draftIds = Set(open.map(\.id))
        let draftChats = Set(open.compactMap(\.chatId))
        let rest = chats.filter { c in !(c.projectDraftId.map(draftIds.contains) ?? false) && !draftChats.contains(c.id) }
        var sections = historySections(rest, now: now, calendar: calendar, page: page).map { (title: $0.title, items: $0.chats.map(HistoryItem.chat)) }
        if !open.isEmpty {
            let sorted = open.sorted { ($0.updatedAt ?? "", $0.id) > ($1.updatedAt ?? "", $1.id) }
            let at = sections.first?.title == relatedTitle ? 1 : 0
            sections.insert((draftsTitle, sorted.map(HistoryItem.draft)), at: at)
        }
        return sections
    }

    /// A draft's row title.
    public static func draftTitle(_ d: AgentProjectDraft) -> String {
        let n = d.name.trimmingCharacters(in: .whitespacesAndNewlines)
        return n.isEmpty ? "Untitled project" : n
    }

    /// The context a message carries: the page on screen.
    public static func contextBody(kind: String?, id: String?) -> [String: Any]? {
        guard let kind, let id else { return nil }
        return ["kind": kind, "id": id]
    }

    /// A selection, tidied for sending: trimmed, capped at 4,000 characters, nil when empty.
    public static func selectionContext(_ s: String?) -> String? {
        guard let t = s?.trimmingCharacters(in: .whitespacesAndNewlines), !t.isEmpty else { return nil }
        return t.count > 4000 ? String(t.prefix(4000)) + "…" : t
    }

    public static func parseDate(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: s) ?? ISO8601DateFormatter().date(from: s)
    }
}

// MARK: HTTP

public enum AgentAPI {
    public static func json(_ body: [String: Any]) -> Data { (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8) }

    private static func call<T: Decodable>(_ c: ServerConfig, _ path: String, _ method: String, _ body: Data?, _ type: T.Type, session: URLSession) async throws -> T {
        let data = try await Membership.send(c.url, path, method: method, body: body, token: c.token, session: session)
        return try decoder.decode(T.self, from: data)
    }

    public static func settings(_ c: ServerConfig, session: URLSession = .shared) async throws -> AgentSettings {
        try await call(c, "/api/agent/settings", "GET", nil, AgentSettings.self, session: session)
    }

    /// Admins: `enabled`, `block_guests`.
    public static func putSettings(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> AgentSettings {
        try await call(c, "/api/agent/settings", "PUT", body, AgentSettings.self, session: session)
    }

    public static func setGuidance(_ c: ServerConfig, workspace: Bool, _ text: String, session: URLSession = .shared) async throws -> AgentSettings {
        try await call(c, "/api/agent/guidance/\(workspace ? "workspace" : "personal")", "PUT", json(["body": text]), AgentSettings.self, session: session)
    }

    public static func chats(_ c: ServerConfig, session: URLSession = .shared) async throws -> [AgentChat] {
        struct R: Decodable { var chats: [AgentChat] }
        return try await call(c, "/api/agent/chats", "GET", nil, R.self, session: session).chats
    }

    public static func chat(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> AgentChat {
        try await call(c, "/api/agent/chats/\(id)", "GET", nil, AgentChat.self, session: session)
    }

    public static func confirmImport(_ c: ServerConfig, message: AgentMessage, offset: Int, session: URLSession = .shared) async throws -> AgentMessage {
        try await call(c, "/api/agent/chats/\(message.chatId)/imports/\(message.id)", "POST", json(["offset": offset]), AgentMessage.self, session: session)
    }

    /// Start a chat with its first message.
    public static func start(_ c: ServerConfig, _ body: Data, session: URLSession = .shared) async throws -> AgentChat {
        try await call(c, "/api/agent/chats", "POST", body, AgentChat.self, session: session)
    }

    /// Send on a chat; `queued` when a turn is running.
    public static func send(_ c: ServerConfig, chat: String, _ body: Data, session: URLSession = .shared) async throws -> (AgentMessage, Bool) {
        struct R: Decodable { var message: AgentMessage; var queued: Bool }
        let r = try await call(c, "/api/agent/chats/\(chat)/messages", "POST", body, R.self, session: session)
        return (r.message, r.queued)
    }

    public static func stop(_ c: ServerConfig, chat: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent/chats/\(chat)/stop", method: "POST", body: nil, token: c.token, session: session)
    }

    public static func delete(_ c: ServerConfig, chat: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/agent/chats/\(chat)", method: "DELETE", body: nil, token: c.token, session: session)
    }

    /// The ready-to-post answer to an `@Tangent` request written on a page (AI-05).
    public static func inline(_ c: ServerConfig, text: String, kind: String?, id: String?, field: String, session: URLSession = .shared) async throws -> AgentInlineAnswer {
        var body: [String: Any] = ["text": text, "field": field]
        if let t = AgentRules.contextBody(kind: kind, id: id) { body["target"] = t }
        // A model turn with tools can take a while: wait up to three minutes.
        guard let url = URL(string: "/api/agent/inline", relativeTo: c.url) else { throw Membership.Failure(status: 0, message: "Bad server address") }
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(c.token)", forHTTPHeaderField: "Authorization")
        req.httpBody = json(body)
        req.timeoutInterval = 180
        let (data, response) = try await session.data(for: req)
        let code = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(code) else {
            struct E: Decodable { struct Inner: Decodable { var message: String }; var error: Inner }
            throw Membership.Failure(status: code, message: (try? JSONDecoder().decode(E.self, from: data))?.error.message ?? "Server returned \(code)")
        }
        return try decoder.decode(AgentInlineAnswer.self, from: data)
    }

    /// The URL of the live event stream (token in the query, like `/api/sync`).
    public static func streamURL(_ c: ServerConfig) -> URL? {
        guard var comps = URLComponents(url: c.url.appendingPathComponent("api/agent/stream"), resolvingAgainstBaseURL: false) else { return nil }
        comps.scheme = c.url.scheme == "https" ? "wss" : "ws"
        comps.queryItems = [URLQueryItem(name: "token", value: c.token)]
        return comps.url
    }
}

/// Everything the ⌘J agent chat holds for the signed-in person (AI-02): the open chat, its
/// transcript, the chat list, the draft, the selection sent as context and the settings. All of
/// it belongs to one account, so switching account or signing out starts from a fresh state, and
/// an answer to a request made for the previous account is dropped (`epoch`).
public struct AgentChatState: Hashable, Sendable {
    public var open = false
    public var maximized = false
    public var showHistory = false
    public var chats: [AgentChat] = []
    /// The chat on screen; nil for a new one.
    public var chat: AgentChat?
    public var messages: [AgentMessage] = []
    public var draft = ""
    /// Text sent along as context with the next message (AI-62).
    public var selection: String?
    public var error: String?
    public var sending = false
    public var settings = AgentSettings()
    public var settingsLoaded = false
    public var inlineError: String?
    /// Open chats as tabs in the panel's toolbar; `activeTab` is on screen (AI-03).
    public var tabs: [AgentTab] = []
    public var activeTab = 0
    /// Skills the person can run, and their teams (AI-08..10).
    public var skills: [AgentSkill] = []
    public var skillTeams: [AgentSkillTeam] = []
    /// The project draft the active tab shapes (AI-59).
    public var projectDraft: AgentProjectDraft?
    /// My unpublished project drafts, for history's Drafts section (AI-59).
    public var projectDrafts: [AgentProjectDraft] = []
    /// The `/` menu's highlighted row, and the text at which Esc closed it (AI-10).
    public var slashHighlight: SlashHighlight?
    public var slashDismissedDraft: String?
    /// Chats last active before this moment read as read (`AgentUnreadBaseline`).
    public var unreadBaseline: Date?
    /// The last chat search from the command menu: its words and hits (AI-61).
    public var searchQuery = ""
    public var searchHits: [AgentChat] = []
    /// Bumped on every account change; requests remember it and apply their answer only if it
    /// is unchanged.
    public private(set) var epoch = 0

    public init() {}

    /// Nothing of any account is held.
    public var isEmpty: Bool {
        var fresh = AgentChatState()
        fresh.epoch = epoch
        return self == fresh
    }

    /// Another account (or none) now: forget everything, and ignore answers still on their way.
    public mutating func resetForAccount() {
        let next = epoch + 1
        self = AgentChatState()
        epoch = next
    }

    /// Applies the answer to a request made at `epoch`; false (and nothing changes) when the
    /// account changed since.
    @discardableResult
    public mutating func apply(epoch: Int, _ change: (inout AgentChatState) -> Void) -> Bool {
        guard epoch == self.epoch else { return false }
        change(&self)
        return true
    }
}
