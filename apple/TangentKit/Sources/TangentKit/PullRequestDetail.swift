import Foundation

/// A pull request the PR view opens: `owner/name` and number, on a GitHub host.
public struct PRRef: Hashable, Sendable, CustomStringConvertible {
    public var repo: String
    public var number: Int
    public var host: String?

    public init(repo: String, number: Int, host: String? = nil) {
        self.repo = repo; self.number = number; self.host = host
    }

    /// `owner/name#21`, or a GitHub pull request address.
    public init?(_ text: String) {
        let t = text.trimmingCharacters(in: .whitespaces)
        if let u = URL(string: t), let h = u.host, u.pathComponents.count >= 5, u.pathComponents[3] == "pull", let n = Int(u.pathComponents[4]) {
            self.init(repo: "\(u.pathComponents[1])/\(u.pathComponents[2])", number: n, host: h == "github.com" ? nil : h)
            return
        }
        let parts = t.split(separator: "#")
        guard parts.count == 2, let n = Int(parts[1]), n > 0, parts[0].split(separator: "/").count == 2 else { return nil }
        self.init(repo: String(parts[0]), number: n)
    }

    /// The pull request an attachment links to (GitHub only).
    public init?(attachment a: Attachment) {
        guard a.kind == .pullRequest, let repo = a.prRepo, let n = a.prNumber else { return nil }
        let host = a.url.flatMap { URL(string: $0)?.host }
        self.init(repo: repo, number: n, host: host == "github.com" ? nil : host)
    }

    public var description: String { "\(repo)#\(number)" }

    var path: String { "/api/github/pr/\(repo)/\(number)" }
}

// MARK: - The detail

public struct PRPerson: Decodable, Equatable, Sendable {
    public var login: String
    public var avatarUrl: String?
    public var type: String?

    public init(login: String, avatarUrl: String? = nil, type: String? = nil) {
        self.login = login; self.avatarUrl = avatarUrl; self.type = type
    }

    /// Without GitHub's "[bot]", which the page says in its own way.
    public var name: String { login.replacingOccurrences(of: "[bot]", with: "") }
    public var isBot: Bool { type == "Bot" || login.hasSuffix("[bot]") }
}

/// The agent that wrote a comment for a person (REV-32), as the server read the block.
public struct PRAgentTag: Decodable, Equatable, Sendable {
    public var agent: String
    public var rawAgent: String?
    public var model: String?
}

public struct PRComment: Decodable, Equatable, Sendable, Identifiable {
    public var kind: String
    public var id: Int
    public var author: PRPerson
    public var body: String
    public var createdAt: String?
    public var url: String?
    public var reactions: [String: Int]
    /// The reactions I left, when the server says (`my_reactions`); nil when it doesn't.
    public var myReactions: Set<String>?
    public var hidden: Bool

    enum CodingKeys: String, CodingKey { case kind, id, author, body, createdAt, url, reactions, hidden, myReactions, viewerReactions }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind)
        id = try c.decode(Int.self, forKey: .id)
        author = try c.decode(PRPerson.self, forKey: .author)
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt)
        url = try c.decodeIfPresent(String.self, forKey: .url)
        reactions = (try? c.decode([String: Int].self, forKey: .reactions)) ?? [:]
        myReactions = PRReactionToggle.decodeMine(c, .myReactions, .viewerReactions)
        hidden = try c.decodeIfPresent(Bool.self, forKey: .hidden) ?? false
    }

    /// The text to show, metadata blocks removed, and the agent attribution.
    public var parsed: PRExtension.Parsed { PRExtension.parse(body) }
}

/// One entry of the conversation: a comment or a submitted review (with its threads).
public struct PRActivity: Decodable, Equatable, Sendable, Identifiable {
    public var kind: String
    public var id: Int
    public var author: PRPerson
    public var body: String
    public var createdAt: String?
    public var state: String?
    public var threads: [Int]
    public var reactions: [String: Int]
    public var myReactions: Set<String>?
    public var hidden: Bool

    enum CodingKeys: String, CodingKey { case kind, id, author, body, createdAt, state, threads, reactions, hidden, myReactions, viewerReactions }

    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind)
        id = try c.decode(Int.self, forKey: .id)
        author = try c.decode(PRPerson.self, forKey: .author)
        body = try c.decodeIfPresent(String.self, forKey: .body) ?? ""
        createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt)
        state = try c.decodeIfPresent(String.self, forKey: .state)
        threads = try c.decodeIfPresent([Int].self, forKey: .threads) ?? []
        reactions = (try? c.decode([String: Int].self, forKey: .reactions)) ?? [:]
        myReactions = PRReactionToggle.decodeMine(c, .myReactions, .viewerReactions)
        hidden = try c.decodeIfPresent(Bool.self, forKey: .hidden) ?? false
    }

    public var parsed: PRExtension.Parsed { PRExtension.parse(body) }

    /// "approved", "requested changes", "reviewed" or "commented".
    public var verb: String {
        switch state {
        case "APPROVED": "approved"
        case "CHANGES_REQUESTED": "requested changes"
        case "DISMISSED": "reviewed (dismissed)"
        case "COMMENTED": "reviewed"
        default: "commented"
        }
    }
}

public struct PRThread: Decodable, Equatable, Sendable, Identifiable {
    public var id: Int
    public var reviewId: Int?
    public var path: String
    public var line: Int?
    public var side: String
    public var diffHunk: String?
    public var outdated: Bool
    /// Marked as resolved on GitHub; nil from an older server.
    public var resolved: Bool?
    public var comments: [PRComment]

    /// The last lines of the hunk the thread is anchored on.
    public func hunkTail(_ n: Int = 4) -> [DiffLine] {
        guard let h = diffHunk else { return [] }
        return Array(DiffLine.parse(h).filter { $0.kind != .hunk }.suffix(n))
    }
}

/// A commit on the pull request's branch, for the timeline.
public struct PRHistoryCommit: Decodable, Equatable, Sendable, Identifiable {
    public var sha: String
    public var title: String?
    public var at: String?
    public var url: String?
    public var author: PRPerson
    public var id: String { sha }
}

public struct PRCheck: Decodable, Equatable, Sendable {
    public var name: String
    public var state: String
    public var required: Bool
    public var url: String?
}

public struct PRChecks: Decodable, Equatable, Sendable {
    public var state: String
    public var total: Int
    public var passed: Int
    public var failed: Int
    public var pending: Int
    public var items: [PRCheck]

    /// "2 of 3 checks passed", "No checks".
    public var summary: String {
        if total == 0 { return "No checks" }
        if failed > 0 { return "\(failed) failing, \(passed) of \(total) passed" }
        if pending > 0 { return "\(pending) running, \(passed) of \(total) passed" }
        return "All \(total) checks passed"
    }
}

public struct PRMergeStatus: Decodable, Equatable, Sendable {
    public var state: String
    public var ready: Bool
    public var unmet: [String]
    public var canBypass: Bool
    public var allowed: [String]
    public var preference: String
    public var `default`: String?
    public var reviewDecision: String?
}

public struct PRStackItem: Decodable, Equatable, Sendable, Identifiable {
    public var number: Int
    public var title: String
    public var state: String
    public var head: String?
    public var base: String?
    public var current: Bool?
    public var review: String?
    public var checks: String?
    public var id: Int { number }
}

public struct PRStack: Decodable, Equatable, Sendable {
    public var kind: String
    public var position: Int
    public var items: [PRStackItem]
    /// Only GitHub-native stacks include other PRs in a merge.
    public var mergeNumbers: [Int]?
    public var mergeSummary: String? {
        guard kind == "native", let numbers = mergeNumbers, !numbers.isEmpty else { return nil }
        return "Merging this stack includes " + numbers.map { "#\($0)" }.joined(separator: ", ") + "."
    }
}

public struct PRRiskArea: Decodable, Equatable, Sendable {
    public var name: String
    public var level: Int
    public var explanation: String?
}

public struct PRRisk: Decodable, Equatable, Sendable {
    public var level: Int
    public var title: String
    public var explanations: [String]
    public var areas: [PRRiskArea]
    public var reporter: PRPerson?
    public var updatedAt: String?
}

public struct PRLabel: Decodable, Equatable, Sendable, Identifiable {
    public var name: String
    public var color: String?
    public var description: String?
    public var id: String { name }
}

public struct PullRequestDetail: Decodable, Equatable, Sendable {
    public struct Branch: Decodable, Equatable, Sendable { public var ref: String?; public var sha: String? }
    public struct Acting: Decodable, Equatable, Sendable { public var mode: String; public var login: String? }
    public struct Can: Decodable, Equatable, Sendable { public var comment: Bool; public var review: Bool; public var merge: Bool; public var react: Bool; public var labels: Bool }

    public var host: String
    public var repo: String
    public var number: Int
    public var url: String?
    public var title: String
    public var body: String?
    public var state: String
    public var draft: Bool
    public var author: PRPerson
    public var head: Branch
    public var base: Branch
    public var additions: Int?
    public var deletions: Int?
    public var changedFiles: Int?
    public var labels: [PRLabel]
    public var repoLabels: [PRLabel]
    public var requestedReviewers: [PRPerson]
    public var actingAs: Acting
    public var can: Can
    public var activity: [PRActivity]
    public var threads: [PRThread]
    public var checks: PRChecks
    public var merge: PRMergeStatus
    public var risk: PRRisk?
    public var stack: PRStack?
    /// Only the first part: checks, comments and whether it can merge are still being read.
    public var partial: Bool?
    /// The repository is private.
    public var `private`: Bool?
    public var history: [PRHistoryCommit]?
    public var createdAt: String?
    public var updatedAt: String?
    public var mergedAt: String?
    public var closedAt: String?
    public var mergedBy: PRPerson?

    public var isPartial: Bool { partial == true }

    public var ref: PRRef { PRRef(repo: repo, number: number, host: host == "github.com" ? nil : host) }

    /// The thread with this id.
    public func thread(_ id: Int) -> PRThread? { threads.first { $0.id == id } }

    /// Entries the feed shows: hidden metadata-only comments are left out.
    public var visibleActivity: [PRActivity] { activity.filter { !$0.hidden } }

    /// "Draft", "Open", "Merged", "Closed".
    public var stateTitle: String { draft && state == "open" ? "Draft" : state.prefix(1).uppercased() + state.dropFirst() }

    public static func decode(_ data: Data) throws -> PullRequestDetail {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return try d.decode(PullRequestDetail.self, from: data)
    }
}

// MARK: - Timeline

/// One row of the Timeline tab: opened, commits, comments and reviews, merged or closed.
public enum PRTimelineItem: Equatable, Sendable, Identifiable {
    case opened(PRPerson, at: String?)
    case commit(PRHistoryCommit)
    case entry(PRActivity)
    case thread(PRThread)
    case merged(PRPerson?, at: String?)
    case closed(at: String?)

    public var id: String {
        switch self {
        case .opened: "opened"
        case .commit(let c): "commit-\(c.sha)"
        case .entry(let e): "\(e.kind)-\(e.id)"
        case .thread(let t): "thread-\(t.id)"
        case .merged: "merged"
        case .closed: "closed"
        }
    }

    public var at: String? {
        switch self {
        case .opened(_, let at), .merged(_, let at), .closed(let at): at
        case .commit(let c): c.at
        case .entry(let e): e.createdAt
        case .thread(let t): t.comments.first?.createdAt
        }
    }
}

extension PullRequestDetail {
    /// Comments people and tools wrote: in the conversation, on code, and reviews with text.
    public var commentCount: Int { visibleActivity.filter { !$0.parsed.text.isEmpty }.count + threads.reduce(0) { $0 + $1.comments.count } }

    /// Threads that no shown review carries.
    public var looseThreads: [PRThread] {
        let carried = Set(visibleActivity.flatMap(\.threads))
        return threads.filter { !carried.contains($0.id) }
    }

    /// What happened, oldest first. Commits written before the pull request opened come after its
    /// opening, as on GitHub.
    public var timeline: [PRTimelineItem] {
        let opened = PRTimelineItem.opened(author, at: createdAt)
        let start = createdAt ?? ""
        var rows: [(String, Int, PRTimelineItem)] = []
        func add(_ item: PRTimelineItem) { rows.append((max(item.at ?? "", start), rows.count, item)) }
        (history ?? []).forEach { add(.commit($0)) }
        visibleActivity.forEach { add(.entry($0)) }
        looseThreads.forEach { add(.thread($0)) }
        if let mergedAt { add(.merged(mergedBy, at: mergedAt)) } else if let closedAt { add(.closed(at: closedAt)) }
        // GitHub's times are ISO 8601 in UTC, so their text sorts by time.
        return [opened] + rows.sorted { ($0.0, $0.1) < ($1.0, $1.1) }.map(\.2)
    }
}

// MARK: - Calls

/// What a merge attempt came to.
public enum PRMergeOutcome: Equatable, Sendable {
    case merged(method: String, bypassed: Bool)
    case pending(String)
    case enqueued
    case failed(String)
    /// Branch protection isn't met: these requirements, and whether I may bypass them.
    case blocked(unmet: [String], canBypass: Bool, message: String)
}

public enum PRActions {
    static func call(_ c: ServerConfig, _ path: String, method: String, body: [String: Any]?, session: URLSession) async throws -> (Int, Data) {
        guard let url = URL(string: path, relativeTo: c.url) else { throw Membership.Failure(status: 0, message: "Bad server address") }
        var req = URLRequest(url: url)
        req.httpMethod = method
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(c.token)", forHTTPHeaderField: "Authorization")
        if let body { req.httpBody = try JSONSerialization.data(withJSONObject: body, options: .sortedKeys) }
        req.timeoutInterval = 40
        let (data, response) = try await session.data(for: req)
        return ((response as? HTTPURLResponse)?.statusCode ?? 0, data)
    }

    static func failure(_ status: Int, _ data: Data) -> Membership.Failure {
        struct E: Decodable { struct Inner: Decodable { var message: String; var code: String? }; var error: Inner }
        guard let e = (try? JSONDecoder().decode(E.self, from: data))?.error else { return .bare(status) }
        return Membership.Failure(status: status, message: e.message, code: e.code)
    }

    static func send(_ c: ServerConfig, _ path: String, method: String, body: [String: Any]?, session: URLSession) async throws -> Data {
        let (status, data) = try await call(c, path, method: method, body: body, session: session)
        guard (200..<300).contains(status) else { throw failure(status, data) }
        return data
    }

    static func q(_ ref: PRRef) -> String { ref.host.map { "?host=\($0)" } ?? "" }

    /// Everything the view shows, or with `summary` only what one call to GitHub gives (the
    /// title, description, branches and size), for a page that has nothing to show yet.
    public static func fetch(_ c: ServerConfig, _ ref: PRRef, summary: Bool = false, session: URLSession = .shared) async throws -> PullRequestDetail {
        let part = summary ? (ref.host == nil ? "?" : "&") + "part=summary" : ""
        return try PullRequestDetail.decode(try await send(c, ref.path + q(ref) + part, method: "GET", body: nil, session: session))
    }

    /// A comment in the conversation.
    public static func comment(_ c: ServerConfig, _ ref: PRRef, body: String, session: URLSession = .shared) async throws {
        _ = try await send(c, ref.path + "/comments" + q(ref), method: "POST", body: ["body": body], session: session)
    }

    /// The body of a new inline thread or a reply (REV-10).
    public static func reviewCommentBody(body: String, replyTo: Int? = nil, path: String? = nil, line: Int? = nil, side: String = "RIGHT") -> [String: Any] {
        if let replyTo { return ["body": body, "in_reply_to": replyTo] }
        return ["body": body, "path": path ?? "", "line": line ?? 0, "side": side]
    }

    public static func reviewComment(_ c: ServerConfig, _ ref: PRRef, _ body: [String: Any], session: URLSession = .shared) async throws {
        _ = try await send(c, ref.path + "/review-comments" + q(ref), method: "POST", body: body, session: session)
    }

    /// Adds a reaction as me; returns its GitHub id (`{id, content, comment_id}`), which takes it
    /// back exactly.
    @discardableResult
    public static func react(_ c: ServerConfig, _ ref: PRRef, commentId: Int, kind: String, content: String, session: URLSession = .shared) async throws -> Int? {
        struct R: Decodable { var id: Int? }
        let data = try await send(c, ref.path + "/reactions" + q(ref), method: "POST", body: ["comment_id": commentId, "kind": kind, "content": content], session: session)
        return (try? JSONDecoder().decode(R.self, from: data))?.id
    }

    /// Takes back my own reaction (`DELETE …/reactions`): by its id when known
    /// (`{comment_id, kind, reaction_id}`), else by content (`{comment_id, kind, content}`; the
    /// server finds mine). The answer says whether anything was removed (`removed: false`: I
    /// had none).
    @discardableResult
    public static func unreact(_ c: ServerConfig, _ ref: PRRef, commentId: Int, kind: String, content: String, reactionId: Int? = nil, session: URLSession = .shared) async throws -> PRReactionRemoval {
        var body: [String: Any] = ["comment_id": commentId, "kind": kind]
        if let reactionId { body["reaction_id"] = reactionId } else { body["content"] = content }
        let data = try await send(c, ref.path + "/reactions" + q(ref), method: "DELETE", body: body, session: session)
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        return (try? d.decode(PRReactionRemoval.self, from: data)) ?? PRReactionRemoval(removed: true, id: reactionId, commentId: commentId, content: content)
    }

    /// A tap on a reaction: adds it, or takes it back when it is mine. `reactionIds`: the ids of
    /// the reactions this window added, by content.
    @discardableResult
    public static func toggleReaction(_ c: ServerConfig, _ ref: PRRef, commentId: Int, kind: String, content: String, mine: Set<String>, reactionIds: [String: Int] = [:], session: URLSession = .shared) async throws -> PRReactionToggle.Outcome {
        switch PRReactionToggle.action(content, mine: mine) {
        case .add:
            let id = try await react(c, ref, commentId: commentId, kind: kind, content: content, session: session)
            return .init(action: .add, reactionId: id, removed: nil)
        case .remove:
            let r = try await unreact(c, ref, commentId: commentId, kind: kind, content: content, reactionId: reactionIds[content], session: session)
            return .init(action: .remove, reactionId: r.id, removed: r.removed)
        }
    }

    /// `approve`, `request_changes` or `comment` (REV-11).
    public static func review(_ c: ServerConfig, _ ref: PRRef, event: String, body: String, session: URLSession = .shared) async throws {
        var b: [String: Any] = ["event": event]
        if !body.isEmpty { b["body"] = body }
        _ = try await send(c, ref.path + "/reviews" + q(ref), method: "POST", body: b, session: session)
    }

    /// Merge (REV-12). Without `bypass`, a blocked pull request comes back as `.blocked` with
    /// the unmet requirements; the confirm step calls again with `bypass: true`.
    public static func merge(_ c: ServerConfig, _ ref: PRRef, method: String?, bypass: Bool, mergeNumbers: [Int]? = nil, session: URLSession = .shared) async throws -> PRMergeOutcome {
        var b: [String: Any] = ["bypass": bypass]
        if let mergeNumbers { b["merge_numbers"] = mergeNumbers }
        if let method { b["method"] = method }
        let (status, data) = try await call(c, ref.path + "/merge" + q(ref), method: "PUT", body: b, session: session)
        struct Blocked: Decodable { struct Inner: Decodable { var message: String }; var error: Inner; var unmet: [String]; var can_bypass: Bool }
        if (200..<300).contains(status) {
            return try mergeResult(data)
        }
        if status == 409, let b = try? JSONDecoder().decode(Blocked.self, from: data) {
            return .blocked(unmet: b.unmet, canBypass: b.can_bypass, message: b.error.message)
        }
        throw failure(status, data)
    }

    /// Polling only reads the result. Never repeat the write when a response is delayed.
    public static func mergeProgress(_ c: ServerConfig, _ ref: PRRef, id: String, method: String, bypassed: Bool,
                                     session: URLSession = .shared) async throws -> PRMergeOutcome {
        guard !id.isEmpty, id.utf8.count <= 80, id.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }) else {
            return .failed("Invalid merge request ID.")
        }
        let data = try await send(c, ref.path + "/merge-async/" + id + q(ref), method: "GET", body: nil, session: session)
        return try mergeResult(data, id: id, method: method, bypassed: bypassed)
    }

    static func mergeResult(_ data: Data, id: String? = nil, method: String? = nil, bypassed: Bool = false) throws -> PRMergeOutcome {
        struct Result: Decodable {
            var method: String?
            var bypassed: Bool?
            var status: String?
            var merged: Bool?
            var uuid: String?
            var message: String?
        }
        let r = try JSONDecoder().decode(Result.self, from: data)
        switch r.status {
        case "pending":
            guard let request = r.uuid ?? id, !request.isEmpty else { return .failed("Missing merge request ID. Refresh to check the result.") }
            return .pending(request)
        case "enqueued": return .enqueued
        case "merged": return .merged(method: r.method ?? method ?? "merge", bypassed: r.bypassed ?? bypassed)
        case nil where r.merged == true: return .merged(method: r.method ?? method ?? "merge", bypassed: r.bypassed ?? bypassed)
        default: return .failed(r.message ?? "GitHub did not confirm the merge.")
        }
    }

    /// Apply or strip GitHub labels (REV-14). Returns the labels now on the pull request.
    @discardableResult
    public static func labels(_ c: ServerConfig, _ ref: PRRef, add: [String], remove: [String], session: URLSession = .shared) async throws -> [PRLabel] {
        struct R: Decodable { var labels: [PRLabel] }
        return try JSONDecoder().decode(R.self, from: try await send(c, ref.path + "/labels" + q(ref), method: "PUT", body: ["add": add, "remove": remove], session: session)).labels
    }
}

// MARK: - Merge methods (REV-13)

public enum MergeMethod: String, CaseIterable, Sendable {
    case squash, merge, rebase, ask

    public var title: String {
        switch self {
        case .squash: "Squash and merge"
        case .merge: "Merge with a merge commit"
        case .rebase: "Rebase and merge"
        case .ask: "Ask every time"
        }
    }

    /// My method within what the repository allows: my preference when allowed, nothing to
    /// pick for "ask", else the repository's default for me, else the first allowed method.
    /// The server applies the same rule (`pr_detail.rs`, `default_method`).
    public static func effective(preference: String, allowed: [String], repoDefault: String?) -> String? {
        if preference == "ask" || allowed.isEmpty { return nil }
        if allowed.contains(preference) { return preference }
        if let d = repoDefault?.lowercased(), allowed.contains(d) { return d }
        return allowed.first
    }
}

/// GitHub's reaction names and the emoji the app draws for them.
public enum PRReaction {
    public static let all: [(String, String)] = [("+1", "👍"), ("-1", "👎"), ("laugh", "😄"), ("hooray", "🎉"), ("confused", "😕"), ("heart", "❤️"), ("rocket", "🚀"), ("eyes", "👀")]
    public static func emoji(_ name: String) -> String { all.first { $0.0 == name }?.1 ?? name }
    public static func name(_ emoji: String) -> String? { all.first { $0.1 == emoji || $0.0 == emoji }?.0 }
}

// MARK: - The metadata block (REV-34)

/// Versioned plugin data external tools hide in an HTML comment on a pull request, a review or
/// a review comment:
///
///     <!-- tangent:extension {"version":1,"plugins":[{"plugin":"onBehalfOf","agent":"claude"}]} -->
///
/// The `linear:extension` marker reads the same, for tools that already write it. Only version
/// 1 counts, and `plugins` must hold at least one object with a `plugin` name. Same rules as
/// the server (`pr_extension.rs`).
public enum PRExtension {
    public static let markers = ["tangent:extension", "linear:extension"]
    public static let knownAgents = ["claude", "codex", "linear", "pi", "opencode"]

    public struct Block: Equatable, Sendable {
        public var plugins: [[String: JSON]]
        public var visible: Bool?
    }

    /// The agent that wrote a comment for someone (REV-32).
    public struct Agent: Equatable, Sendable {
        /// One of `knownAgents`, or `generic`.
        public var agent: String
        public var model: String?

        public var name: String {
            switch agent {
            case "claude": "Claude"
            case "codex": "Codex"
            case "linear": "Linear"
            case "pi": "Pi"
            case "opencode": "OpenCode"
            default: "Agent"
            }
        }

        /// Its monogram colour, as hex: from Tangent's own palette (`TangentPalette`), never a
        /// vendor's brand colour.
        public var color: String { TangentPalette.agent(agent) }
    }

    public struct Parsed: Equatable, Sendable {
        /// The body without its blocks, trimmed.
        public var text: String
        public var blocks: [Block]

        func plugins(_ name: String) -> [[String: JSON]] {
            blocks.flatMap(\.plugins).filter { $0["plugin"]?.string == name }
        }

        /// Shown in the feed: it has text of its own, or a block or plugin says `visible: true`.
        public var visible: Bool {
            !text.isEmpty || blocks.isEmpty || blocks.contains { $0.visible == true || $0.plugins.contains { $0["visible"] == .bool(true) } }
        }

        public var onBehalfOf: Agent? {
            guard let p = plugins("onBehalfOf").first(where: { $0["visible"] != .bool(false) }),
                  let raw = p["agent"]?.string?.trimmingCharacters(in: .whitespaces).lowercased(), !raw.isEmpty else { return nil }
            let model = p["model"]?.string?.trimmingCharacters(in: .whitespaces)
            return Agent(agent: knownAgents.contains(raw) ? raw : "generic", model: model.flatMap { $0.isEmpty || $0.count > 200 ? nil : $0 })
        }

        public var risk: RiskScore? { plugins("riskScore").lazy.compactMap(RiskScore.init(plugin:)).first }
    }

    public static func parse(_ body: String) -> Parsed {
        var text = ""
        var blocks: [Block] = []
        var rest = Substring(body)
        while let start = rest.range(of: "<!--") {
            let after = rest[start.upperBound...]
            guard let end = after.range(of: "-->") else { break }
            let inner = after[..<end.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines)
            if let m = markers.first(where: { inner.hasPrefix($0) }) {
                text += rest[..<start.lowerBound]
                if let b = block(String(inner.dropFirst(m.count)).trimmingCharacters(in: .whitespacesAndNewlines)) { blocks.append(b) }
            } else {
                text += rest[..<end.upperBound]
            }
            rest = after[end.upperBound...]
        }
        text += rest
        return Parsed(text: text.trimmingCharacters(in: .whitespacesAndNewlines), blocks: blocks)
    }

    static func block(_ raw: String) -> Block? {
        guard let data = raw.data(using: .utf8), let v = try? JSONDecoder().decode([String: JSON].self, from: data),
              v["version"] == .number(1), case .array(let list)? = v["plugins"] else { return nil }
        let plugins: [[String: JSON]] = list.compactMap { item in
            guard case .object(let o) = item, let name = o["plugin"]?.string, !name.isEmpty else { return nil }
            return o
        }
        let visible: Bool? = if case .bool(let b)? = v["visible"] { b } else { nil }
        return plugins.isEmpty ? nil : Block(plugins: plugins, visible: visible)
    }

    /// A provider's risk rating (REV-33): 1 Low, 2 Typical, 3 High, 4 Very high. Strict: an
    /// unknown key, or any bad area, discards the whole score.
    public struct RiskScore: Equatable, Sendable {
        public struct Area: Equatable, Sendable { public var name: String; public var level: Int; public var explanation: String? }
        public var level: Int
        public var overrides: Bool
        public var sha: String?
        public var explanations: [String]
        /// Highest first; equal levels keep their order.
        public var areas: [Area]

        static let keys: Set<String> = ["plugin", "level", "override", "sha", "explanations", "areas", "visible"]
        static let areaKeys: Set<String> = ["name", "level", "explanation"]

        public static func title(_ level: Int) -> String {
            switch level {
            case 1: "Low risk"
            case 2: "Typical risk"
            case 3: "High risk"
            default: "Very high risk"
            }
        }

        static func level(_ v: JSON?) -> Int? {
            guard case .number(let d)? = v, d == d.rounded(), (1...4).contains(Int(d)) else { return nil }
            return Int(d)
        }

        public init?(plugin p: [String: JSON]) {
            guard p.keys.allSatisfy({ Self.keys.contains($0) }), let supplied = Self.level(p["level"]) else { return nil }
            switch p["override"] {
            case nil, .null?: overrides = false
            case .bool(let b)?: overrides = b
            default: return nil
            }
            switch p["sha"] {
            case nil, .null?: sha = nil
            case .string(let s)? where s.count == 40 && s.allSatisfy(\.isHexDigit): sha = s.lowercased()
            default: return nil
            }
            explanations = []
            if let e = p["explanations"], e != .null {
                guard case .array(let list) = e, list.count <= 8 else { return nil }
                for item in list {
                    guard case .string(let s) = item else { return nil }
                    let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !t.isEmpty, t.count <= 200 else { return nil }
                    explanations.append(t)
                }
            }
            var areas: [Area] = []
            if let a = p["areas"], a != .null {
                guard case .array(let list) = a, list.count <= 8 else { return nil }
                for item in list {
                    guard case .object(let o) = item, o.keys.allSatisfy({ Self.areaKeys.contains($0) }),
                          case .string(let rawName)? = o["name"], let lvl = Self.level(o["level"]) else { return nil }
                    let name = rawName.trimmingCharacters(in: .whitespacesAndNewlines)
                    guard !name.isEmpty, name.count <= 60, !name.contains(where: \.isNewline) else { return nil }
                    var explanation: String?
                    switch o["explanation"] {
                    case nil, .null?: explanation = nil
                    case .string(let s)?:
                        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !t.isEmpty, t.count <= 200 else { return nil }
                        explanation = t
                    default: return nil
                    }
                    areas.append(Area(name: name, level: lvl, explanation: explanation))
                }
            }
            // A stable sort: equal levels keep the order they came in.
            self.areas = areas.enumerated().sorted { ($0.element.level, -$0.offset) > ($1.element.level, -$1.offset) }.map(\.element)
            let top = areas.map(\.level).max() ?? 0
            level = overrides ? supplied : max(supplied, top)
        }
    }
}

// MARK: - Diff rows with line numbers (REV-10)

/// One row of a pull request's diff with the file it belongs to and its line numbers, so a
/// click on a line can open a thread there (GitHub anchors threads on the new file's line, the
/// RIGHT side, or the old file's line for removed lines, the LEFT side).
public struct PRDiffRow: Equatable, Sendable, Identifiable {
    /// `meta`: a file header line worth showing (rename, similarity, mode, binary) that no
    /// thread can be anchored on.
    public enum Kind: Sendable, Equatable { case file, hunk, added, removed, context, meta }
    public var id: Int
    public var kind: Kind
    public var text: String
    public var path: String
    public var oldLine: Int?
    public var newLine: Int?
    /// Where the server says a thread on this row goes (`commentable`, `line`, `side` of
    /// `GET /api/github/code/diff`'s rows); nil for rows parsed here.
    public var server: ServerAnchor?

    public struct ServerAnchor: Equatable, Sendable {
        public var commentable: Bool
        public var line: Int?
        public var side: String?
    }

    public init(id: Int, kind: Kind, text: String, path: String, oldLine: Int? = nil, newLine: Int? = nil, server: ServerAnchor? = nil) {
        self.id = id; self.kind = kind; self.text = text; self.path = path; self.oldLine = oldLine; self.newLine = newLine; self.server = server
    }

    /// Where a thread on this row goes: the line and side GitHub expects. The server's word
    /// when it gave one; otherwise worked out from the parse.
    public var anchor: (line: Int, side: String)? {
        if let s = server {
            guard s.commentable, let l = s.line, let side = s.side else { return nil }
            return (l, side)
        }
        switch kind {
        case .added, .context: return newLine.map { ($0, "RIGHT") }
        case .removed: return oldLine.map { ($0, "LEFT") }
        default: return nil
        }
    }

    /// One row of the server's `rows`.
    struct Wire: Decodable {
        var kind: String
        var text: String
        var path: String?
        var oldLine: Int?
        var newLine: Int?
        var commentable: Bool?
        var line: Int?
        var side: String?
    }

    /// Header lines the diff leaves out (the file row already names the file).
    static let hiddenHeaderPrefixes = ["index ", "--- ", "+++ "]

    /// `GET /api/github/code/diff`'s answer as rows: the server's `rows` when it sent them
    /// (`header` rows show, never commentable, except `index` and `---`/`+++`; `\ No newline`
    /// notes stay hidden, as the parser does), else `diff` parsed here.
    public static func decode(_ data: Data, limit: Int = 4000) throws -> [PRDiffRow] {
        struct Answer: Decodable { var diff: String?; var rows: [Wire]? }
        let d = JSONDecoder(); d.keyDecodingStrategy = .convertFromSnakeCase
        let a = try d.decode(Answer.self, from: data)
        guard let wire = a.rows else { return parse(a.diff ?? "", limit: limit) }
        var out: [PRDiffRow] = []
        for w in wire {
            if out.count >= limit { break }
            let kind: Kind
            switch w.kind {
            case "file": kind = .file
            case "hunk": kind = .hunk
            case "added": kind = .added
            case "removed": kind = .removed
            case "context": kind = .context
            case "header":
                // `index` and `---`/`+++` say nothing the file row doesn't; the rest show.
                guard !hiddenHeaderPrefixes.contains(where: { w.text.hasPrefix($0) }) else { continue }
                kind = .meta
            default: continue  // `note`, and kinds this app doesn't know
            }
            let path = w.path ?? ""
            let text = kind == .file ? (path.isEmpty ? DiffLine.fileName(w.text) : path) : w.text
            let anchor = ServerAnchor(commentable: (w.commentable ?? false) && [.added, .removed, .context].contains(kind), line: w.line, side: w.side)
            out.append(PRDiffRow(id: out.count, kind: kind, text: text, path: path, oldLine: w.oldLine, newLine: w.newLine, server: anchor))
        }
        return out
    }

    /// Header lines between `diff --git` and the first hunk that the diff shows as `meta`.
    static let metaPrefixes = ["rename from ", "rename to ", "copy from ", "copy to ", "similarity index ", "dissimilarity index ",
                               "old mode ", "new mode ", "new file mode ", "deleted file mode ", "Binary files ", "GIT binary patch"]

    /// Whether a click on this row may open a thread (only lines of a hunk).
    public var commentable: Bool { anchor != nil }

    public static func parse(_ diff: String, limit: Int = 4000) -> [PRDiffRow] {
        var out: [PRDiffRow] = []
        var path = ""
        var old = 0, new = 0
        // Inside a hunk until the next file: header lines only come before the first @@.
        var inHunk = false
        for raw in diff.split(separator: "\n", omittingEmptySubsequences: false) {
            if out.count >= limit { break }
            let line = String(raw)
            let id = out.count
            if line.hasPrefix("diff --git") {
                path = DiffLine.fileName(line)
                inHunk = false
                out.append(PRDiffRow(id: id, kind: .file, text: path, path: path))
            } else if line.hasPrefix("@@") {
                // @@ -a,b +c,d @@
                let parts = line.split(separator: " ")
                if parts.count >= 3 {
                    old = Int(parts[1].dropFirst().split(separator: ",").first ?? "") ?? 0
                    new = Int(parts[2].dropFirst().split(separator: ",").first ?? "") ?? 0
                }
                inHunk = true
                out.append(PRDiffRow(id: id, kind: .hunk, text: line, path: path))
            } else if line.hasPrefix("\\") {
                continue  // "\ No newline at end of file"
            } else if !inHunk {
                // The file header: rename, mode and binary lines show but take no comments;
                // index, ---, +++ and anything else are left out.
                if metaPrefixes.contains(where: { line.hasPrefix($0) }) {
                    out.append(PRDiffRow(id: id, kind: .meta, text: line, path: path))
                }
            } else if line.hasPrefix("+") {
                out.append(PRDiffRow(id: id, kind: .added, text: line, path: path, newLine: new)); new += 1
            } else if line.hasPrefix("-") {
                out.append(PRDiffRow(id: id, kind: .removed, text: line, path: path, oldLine: old)); old += 1
            } else if line.hasPrefix(" ") || !line.isEmpty {
                out.append(PRDiffRow(id: id, kind: .context, text: line, path: path, oldLine: old, newLine: new)); old += 1; new += 1
            }
        }
        return out
    }
}

/// An update to one reviewed revision, never a request to create another draft.
public enum PullRequestTask: String, CaseIterable, Sendable {
    case review, lint, tests, rebase

    public var title: String {
        switch self {
        case .review: "Address review comments"
        case .lint: "Fix lint"
        case .tests: "Add tests"
        case .rebase: "Rebase branch"
        }
    }

    func body(issue: String, ref: PRRef, branch: String, head: String, instructions: String) -> Data? {
        guard ref.host == nil, ref.number > 0, !issue.isEmpty, !branch.isEmpty,
              head.utf8.count == 40, head.allSatisfy(\.isHexDigit) else { return nil }
        return AIGatewayAPI.json([
            "issue": issue, "repository": ref.repo, "draft_pull_request": false,
            "instructions": self == .rebase ? "" : instructions.trimmingCharacters(in: .whitespacesAndNewlines),
            "pull_request": ["number": ref.number, "head": head, "branch": branch, "task": rawValue] as [String: Any]
        ])
    }

    public func start(_ server: ServerConfig, issue: String, detail: PullRequestDetail, instructions: String) async throws -> String {
        struct Started: Decodable { let session: String }
        guard detail.state == "open", let branch = detail.head.ref, let head = detail.head.sha,
              let payload = body(issue: issue, ref: detail.ref, branch: branch, head: head, instructions: instructions)
        else { throw URLError(.badURL) }
        let data = try await Membership.send(server.url, "/api/ai/coding/sessions", method: "POST",
                                             body: payload, token: server.token, session: .shared)
        return try JSONDecoder().decode(Started.self, from: data).session
    }
}
