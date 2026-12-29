import Foundation

// Comment threads beyond posting and replying (server/src/comments.rs): resolving a thread,
// inline comments on a description, comment links, a new issue from a comment, the workspace's
// own emoji, emoji choices for the picker and `:shortcode:` completion, and following issues in
// bulk or on someone else's behalf.

/// A workspace's own emoji: an image an admin uploaded, used as `:name:`.
public struct CustomEmoji: Record {
    public static let entity = "custom_emoji"
    public let id: String
    public var name: String
    public var fileId: String
    public var url: String
    public var creatorId: String?

    public var shortcode: String { ":\(name):" }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string, let fileId = row["file_id"]?.string else { return nil }
        self.id = id
        self.name = name
        self.fileId = fileId
        self.url = row["url"]?.string ?? "/api/files/\(fileId)"
        self.creatorId = row["creator_id"]?.string
    }
}

/// Where an inline comment's quoted text is in a description now.
public enum InlineAnchor {
    /// The range of `quote` in `text` (UTF-16), the occurrence nearest to where it was when the
    /// comment was left (`offset`), so edits elsewhere move it along and repeated wording does not
    /// confuse it. Nil when the quote is no longer there.
    public static func locate(quote: String, offset: Int, in text: String) -> NSRange? {
        guard !quote.isEmpty else { return nil }
        let ns = text as NSString
        var best: NSRange?
        var search = NSRange(location: 0, length: ns.length)
        while search.length > 0 {
            let r = ns.range(of: quote, options: [], range: search)
            guard r.location != NSNotFound else { break }
            if best.map({ abs($0.location - offset) > abs(r.location - offset) }) ?? true { best = r }
            let next = r.location + 1
            search = NSRange(location: next, length: ns.length - next)
        }
        return best
    }
}

/// How many of the chosen issues someone follows.
public enum FollowState: Sendable, Equatable { case none, some, all }

extension Workspace {
    // MARK: Resolving threads (ISS-29)

    /// Resolves a thread; `answer` is a reply in it to show as the answer.
    public func resolveThread(_ rootId: String, answer: String? = nil) {
        guard let root = comments[rootId], root.parentId == nil else { return }
        var data: Row = ["resolved_at": stamp]
        if let answer, comments[answer]?.parentId == rootId { data["resolving_comment_id"] = .string(answer) }
        submit([Mutation(entity: Comment.entity, id: rootId, kind: "update", data: data)])
        overwriteLocal(entity: Comment.entity, id: rootId, ["resolved_by": .from(meId)])
    }

    public func reopenThread(_ rootId: String) {
        guard comments[rootId]?.isResolved == true else { return }
        submit([Mutation(entity: Comment.entity, id: rootId, kind: "update", data: ["resolved_at": .null])])
        overwriteLocal(entity: Comment.entity, id: rootId, ["resolved_by": .null, "resolved_by_agent_id": .null, "resolving_comment_id": .null])
    }

    /// The reply shown as a resolved thread's answer.
    public func answer(of rootId: String) -> Comment? {
        comments[rootId]?.resolvingCommentId.flatMap { comments[$0] }
    }

    // MARK: Inline comments (ISS-33)

    /// Leaves a comment on `quote`, a span of the issue's description starting at `offset`.
    @discardableResult
    public func addInlineComment(issueId: String, body: String, quote: String, offset: Int) -> String? {
        guard let issue = issues[issueId], !quote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, issue.description.contains(quote) else { return nil }
        let id = makeId()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create", data: [
            "issue_id": .string(issueId), "body": .string(body), "anchor_quote": .string(quote), "anchor_offset": .number(Double(offset)),
        ])])
        patchLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    /// The issue's inline comments with where each quote is in the description now (nil: the
    /// quoted text was edited away). Resolved threads are left out of the highlights.
    public func inlineAnchors(issueId: String) -> [(comment: Comment, range: NSRange?)] {
        let text = issues[issueId]?.description ?? ""
        return topLevelComments(issueId).filter(\.isInline).map { c in
            (c, InlineAnchor.locate(quote: c.anchorQuote ?? "", offset: c.anchorOffset ?? 0, in: text))
        }
    }

    // MARK: Comment links and issues from comments (ISS-26, ISS-27)

    public static let commentLinkPrefix = "tangent://comment/"

    /// A comment's address: on the server when there is one (it opens the app), else the app's own.
    public func commentLink(_ id: String, server: URL?) -> String {
        guard let server else { return Self.commentLinkPrefix + id }
        let base = server.absoluteString.hasSuffix("/") ? String(server.absoluteString.dropLast()) : server.absoluteString
        return base + "/comment/" + id
    }

    /// The comment a `tangent://comment/<id>` or `https://<server>/comment/<id>` link names.
    public static func commentId(fromLink url: URL) -> String? {
        if url.scheme == "tangent", url.host == "comment" { return url.pathComponents.dropFirst().first }
        let parts = url.path.split(separator: "/").map(String.init)
        if ["http", "https"].contains(url.scheme ?? ""), parts.count == 2, parts[0] == "comment" { return parts[1] }
        return nil
    }

    /// A new issue's fields from a comment: in the comment's team, titled from its first line,
    /// quoting it with a link back to it.
    public func issueFields(fromComment id: String, server: URL?) -> IssueFields? {
        guard let c = comments[id], let issue = c.issueId.flatMap({ issues[$0] }) else { return nil }
        var f = IssueFields(teamId: issue.teamId)
        let firstLine = c.body.split(separator: "\n").first.map(String.init) ?? ""
        let plain = firstLine.replacingOccurrences(of: #"^[#>\-*\s]+"#, with: "", options: .regularExpression)
        f.title = plain.count > 80 ? String(plain.prefix(79)) + "…" : plain
        let author = self.author(c.userId, agent: c.agentId)?.signature ?? "Someone"
        let quoted = c.body.split(separator: "\n", omittingEmptySubsequences: false).map { "> " + $0 }.joined(separator: "\n")
        f.description = "\(quoted)\n\n— \(author) in [\(identifier(issue))](\(commentLink(id, server: server)))"
        f.projectId = issue.projectId
        return f
    }

    // MARK: Reactions on issues and comments (ISS-31)

    /// What a reaction or emoji value shows: the custom emoji when it is one.
    public func customEmoji(for value: String) -> CustomEmoji? {
        guard value.hasPrefix(":"), value.hasSuffix(":") else { return nil }
        let name = value.trimmingCharacters(in: CharacterSet(charactersIn: ":"))
        return customEmoji.values.first { $0.name == name }
    }

    /// Emoji for the picker and `:` completion: the workspace's own first, then Unicode ones.
    public func emojiChoices(matching query: String, limit: Int = .max) -> [EmojiChoice] {
        let q = query.trimmingCharacters(in: CharacterSet(charactersIn: ": ")).lowercased()
        let custom = customEmoji.values.filter { q.isEmpty || $0.name.contains(q) }.sorted { ($0.name.hasPrefix(q) ? 0 : 1, $0.name) < ($1.name.hasPrefix(q) ? 0 : 1, $1.name) }
            .map { EmojiChoice(value: $0.shortcode, name: $0.name, imageURL: $0.url) }
        var out = custom
        // Typed or pasted an emoji itself: offer it as is (any Unicode emoji works).
        let raw = query.trimmingCharacters(in: .whitespaces)
        if EmojiCatalog.isEmoji(raw), EmojiCatalog.name(of: raw) == nil { out.append(EmojiChoice(value: raw, name: raw, imageURL: nil)) }
        out += EmojiCatalog.search(q).map { EmojiChoice(value: $0.emoji, name: $0.names[0], imageURL: nil) }
        return Array(out.prefix(limit))
    }

    // MARK: Custom emoji (ISS-32)

    /// Adds an emoji from an uploaded file (admins only; the server checks the image).
    @discardableResult
    public func addCustomEmoji(name: String, fileId: String) -> String? {
        guard me?.isAdmin == true else { return nil }
        let clean = name.trimmingCharacters(in: CharacterSet(charactersIn: ": ")).lowercased()
        guard !clean.isEmpty else { return nil }
        let id = makeId()
        submit([Mutation(entity: CustomEmoji.entity, id: id, kind: "create", data: ["name": .string(clean), "file_id": .string(fileId)])])
        patchLocal(entity: CustomEmoji.entity, id: id, ["url": .string("/api/files/\(fileId)"), "creator_id": .from(meId)])
        return id
    }

    public func removeCustomEmoji(_ id: String) {
        guard let e = customEmoji[id], me?.isAdmin == true || e.creatorId == meId else { return }
        submit([Mutation(entity: CustomEmoji.entity, id: id, kind: "delete")])
    }

    public var sortedCustomEmoji: [CustomEmoji] { customEmoji.values.sorted { $0.name < $1.name } }

    // MARK: Following in bulk and for others (ISS-41)

    /// Whether `userId` (default: me) follows none, some or all of `issueIds`.
    public func followState(_ issueIds: [String], userId: String? = nil) -> FollowState {
        let n = issueIds.filter { isSubscribed($0, userId: userId) }.count
        return n == 0 ? .none : n == issueIds.count ? .all : .some
    }

    /// Makes `userId` (default: me) follow, or stop following, every one of `issueIds`, in one batch.
    public func setFollowing(_ issueIds: [String], _ on: Bool, userId: String? = nil) {
        guard let who = userId ?? meId else { return }
        var muts: [Mutation] = []
        for id in issueIds where issues[id] != nil {
            if on, !isSubscribed(id, userId: who) {
                muts.append(Mutation(entity: IssueSubscription.entity, id: makeId(), kind: "create", data: ["issue_id": .string(id), "user_id": .string(who)]))
            } else if !on {
                muts += subscriptions.values.filter { $0.issueId == id && $0.userId == who }.map { Mutation(entity: IssueSubscription.entity, id: $0.id, kind: "delete") }
            }
        }
        if !muts.isEmpty { submit(muts) }
    }

    /// People who could follow these issues (people who see every one of them), by name.
    public func possibleFollowers(_ issueIds: [String]) -> [User] {
        let teamIds = Set(issueIds.compactMap { issues[$0]?.teamId })
        return users.values.filter { u in
            !u.isSystem && u.active && teamIds.allSatisfy { t in
                // Guests and outsiders of a private team see only teams they belong to.
                guard u.isGuest || teams[t]?.isPrivate == true else { return true }
                return isMember(u.id, of: t)
            }
        }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }
}

extension Workspace {
    /// The quote and offset for a comment on selected description text. `range` refers to the
    /// editor's live text (`liveText`), which may hold edits not saved yet: those are saved
    /// first, so the quote is in the description the comment anchors to. Nil when nothing
    /// (or only spaces) is selected.
    public func inlineQuote(issueId: String, liveText: String?, range: NSRange) -> (quote: String, offset: Int)? {
        guard let saved = issues[issueId]?.description else { return nil }
        let text = liveText ?? saved
        guard range.length > 0, range.location + range.length <= (text as NSString).length else { return nil }
        let quote = (text as NSString).substring(with: range)
        guard !quote.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        if text != saved { updateIssues([issueId], ["description": .string(text)]) }
        return (quote, range.location)
    }
}

/// When My issues › Activity fetches its list again: each time the tab comes into view (a
/// click, back or forward, another browser tab) and whenever the workspace changes while it
/// is shown. The list comes from the server, so local data alone cannot keep it current.
public struct MyActivityRefresh: Sendable {
    private var fetchedRevision: Int?

    public init() {}

    public mutating func shouldFetch(showing: Bool, revision: Int) -> Bool {
        guard showing else { fetchedRevision = nil; return false }
        guard fetchedRevision != revision else { return false }
        fetchedRevision = revision
        return true
    }
}

extension SyncEngine {
    /// My issues › Activity: the issues I most recently changed, commented on or reacted to,
    /// newest first (`GET /api/me/activity`).
    public func myActivity(limit: Int = 50) async throws -> [String] {
        try await myActivityItems(limit: limit).map(\.issue_id)
    }

    public struct ActivityItem: Decodable, Hashable, Sendable {
        public let issue_id: String
        public let at: String?
    }

    public func myActivityItems(limit: Int = 50) async throws -> [ActivityItem] {
        guard let req = request("/api/me/activity?limit=\(limit)") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var issues: [ActivityItem] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).issues
    }
}
