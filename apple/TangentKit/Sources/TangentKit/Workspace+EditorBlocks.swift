import Foundation

/// The workspace side of editor blocks: what `@` offers besides people (issues, projects and
/// pull requests), what a pasted issue key links to, and sub-issues made from text (PROP-31).
extension Workspace {
    public typealias MentionObject = MarkdownBlocks.MentionObject

    /// An issue's mention: its identifier and title, linking by identifier.
    public func mention(issue: Issue) -> MentionObject {
        let key = identifier(issue)
        return MentionObject(kind: .issue, label: "\(key) \(issue.title)", detail: states[issue.stateId]?.name ?? "", url: "tangent://issue/\(key)")
    }

    public func mention(project: Project) -> MentionObject {
        MentionObject(kind: .project, label: project.name, detail: "Project", url: "tangent://project/\(project.id)")
    }

    /// Issues, projects and pull requests (from issues' Git attachments) for an `@query`:
    /// identifier and name starts first, then words, then fuzzy matches. Archived and
    /// deleted ones are left out. An empty query offers the most recently updated issues.
    public func mentionObjects(matching query: String, limit: Int = 6) -> [MentionObject] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        func rank(_ name: String) -> Int? {
            let n = name.lowercased()
            if q.isEmpty || n.hasPrefix(q) { return 0 }
            if n.contains(" " + q) || n.contains(q) { return 1 }
            if q.count >= 2, Fuzzy.matches(q, n) { return 2 }
            return nil
        }
        var scored: [(Int, Int, String, MentionObject)] = []
        let live = issues.values.filter { $0.archivedAt == nil && $0.trashedAt == nil }
        for issue in live {
            let key = identifier(issue)
            guard let r = [rank(key), rank(issue.title).map { $0 + 1 }].compactMap({ $0 }).min() else { continue }
            scored.append((r, 0, String(format: "%015.0f", 1e14 - issue.updatedAt.timeIntervalSince1970), mention(issue: issue)))
        }
        if !q.isEmpty {
            for p in sortedProjects {
                guard let r = rank(p.name) else { continue }
                scored.append((r, 1, p.name, mention(project: p)))
            }
            for a in attachments.values where a.kind == .pullRequest {
                let title = a.title ?? a.url ?? ""
                let number = a.url.flatMap { u in u.split(separator: "/").last.flatMap { Int($0) }.map { CodeHostReference.number($0, host: CodeHostReference.host(ofURL: u)) } } ?? ""
                guard let url = a.url, let r = [rank(title), rank(number)].compactMap({ $0 }).min() else { continue }
                let label = number.isEmpty ? title : "\(number) \(title)"
                scored.append((r, 2, label, MentionObject(kind: .pullRequest, label: label, detail: "Pull request", url: url)))
            }
            // Pull requests the server keeps for me (Reviews), linked to an issue or not.
            for pr in pullRequests.values {
                let number = CodeHostReference.number(pr.number, host: CodeHostReference.host(ofURL: pr.url))
                guard !pr.url.isEmpty, let r = [rank(pr.title), rank(number), rank(pr.repo)].compactMap({ $0 }).min() else { continue }
                let label = "\(number) \(pr.title)"
                scored.append((r, 2, label, MentionObject(kind: .pullRequest, label: label, detail: pr.repo, url: pr.url)))
            }
        }
        var seen = Set<String>()
        return scored.sorted { ($0.0, $0.1, $0.2) < ($1.0, $1.1, $1.2) }.map(\.3).filter { seen.insert(Self.pullRequestKey($0.url)).inserted }.prefix(limit).map { $0 }
    }

    /// What a mention chip shows: the object's current text and icon, read from the replica,
    /// or the label stored in the Markdown when the object is unknown, trashed or deleted.
    public struct MentionDisplay: Equatable, Sendable {
        public enum Icon: Equatable, Sendable {
            /// An issue's status (drawn like the status icon in lists).
            case status(StateType)
            case project, page
            /// A pull request's state: open, draft, merged or closed.
            case pullRequest(String)
        }
        public var text: String
        public var icon: Icon?
        /// Read from the replica (false: the stored label).
        public var isLive: Bool
        public init(text: String, icon: Icon?, isLive: Bool) {
            self.text = text
            self.icon = icon
            self.isLive = isLive
        }
    }

    /// The issue a mention address points at: `tangent://issue/<KEY-n or id>` or an issue's web
    /// address (`…/issue/KEY-n/slug`). Old identifiers of moved issues still resolve; trashed
    /// issues do not.
    public func mentionedIssue(_ url: String) -> Issue? {
        let ref: String
        if url.hasPrefix("tangent://issue/") {
            ref = String(url.dropFirst("tangent://issue/".count).prefix { $0 != "/" && $0 != "?" && $0 != "#" }).removingPercentEncoding ?? ""
        } else if let key = MarkdownBlocks.pastedIssueKey(url) {
            ref = key
        } else {
            return nil
        }
        guard !ref.isEmpty, let issue = issues[ref] ?? issue(forKey: ref), issue.trashedAt == nil else { return nil }
        return issue
    }

    /// The chip text for a mention: an issue's current identifier, status
    /// and title, a project's current name, a page's current title.
    public func mentionDisplay(kind: MarkdownBlocks.ChipLink.Kind, url: String, stored: String) -> MentionDisplay {
        let fallback = MentionDisplay(text: stored, icon: nil, isLive: false)
        func ref(_ prefix: String) -> String? {
            guard url.hasPrefix(prefix) else { return nil }
            return String(url.dropFirst(prefix.count).prefix { $0 != "/" && $0 != "?" && $0 != "#" })
        }
        switch kind {
        case .issue:
            guard let issue = mentionedIssue(url) else { return fallback }
            return MentionDisplay(text: "\(identifier(issue)) \(issue.title)", icon: states[issue.stateId].map { .status($0.type) }, isLive: true)
        case .project:
            guard let id = ref("tangent://project/"), let p = projects[id], p.deletedAt == nil else { return fallback }
            return MentionDisplay(text: p.name, icon: .project, isLive: true)
        case .page:
            guard let id = ref("tangent://document/"), let d = documents[id] else { return fallback }
            return MentionDisplay(text: d.title.isEmpty ? "Untitled" : d.title, icon: .page, isLive: true)
        case .pullRequest:
            guard let pr = mentionedPullRequest(url) else { return fallback }
            return MentionDisplay(text: "\(pr.number) \(pr.title)", icon: .pullRequest(pr.state), isLive: true)
        case .person, .date:
            return fallback
        }
    }

    /// One address for a pull request however it was written: no fragment, query or trailing
    /// slash, host in lower case.
    static func pullRequestKey(_ url: String) -> String {
        var s = url.trimmingCharacters(in: .whitespaces)
        if let i = s.firstIndex(where: { $0 == "#" || $0 == "?" }) { s = String(s[..<i]) }
        while s.hasSuffix("/") { s.removeLast() }
        guard let u = URL(string: s), let host = u.host else { return s }
        return s.replacingOccurrences(of: host, with: host.lowercased())
    }

    /// The pull request a mention points at, from the issues' Git attachments or the pull
    /// requests the server keeps for me: its number as the host writes it, current title and
    /// state (`draft` for an open draft).
    public func mentionedPullRequest(_ url: String) -> (number: String, title: String, state: String)? {
        let key = Self.pullRequestKey(url)
        guard key.contains("/pull/") || key.contains("/merge_requests/"), let n = key.split(separator: "/").last.flatMap({ Int($0) }) else { return nil }
        let number = CodeHostReference.number(n, host: CodeHostReference.host(ofURL: key))
        if let a = attachments.values.first(where: { $0.kind == .pullRequest && $0.url.map(Self.pullRequestKey) == key }) {
            let draft = a.metadata["draft"]?.bool == true
            let state = a.prState ?? "open"
            return (number, a.title ?? number, state == "open" && draft ? "draft" : state)
        }
        if let pr = pullRequests.values.first(where: { Self.pullRequestKey($0.url) == key }) {
            return (number, pr.title, pr.state == "open" && pr.draft ? "draft" : pr.state)
        }
        return nil
    }

    /// `mentionDisplay` for a chip found in `text`.
    public func mentionDisplay(_ chip: MarkdownBlocks.ChipLink, in text: String) -> MentionDisplay {
        mentionDisplay(kind: chip.kind, url: chip.url, stored: (text as NSString).substring(with: chip.label))
    }

    /// A pasted issue key (or issue address) as a mention, when that issue exists.
    public func pastedMention(_ text: String) -> MentionObject? {
        guard let key = MarkdownBlocks.pastedIssueKey(text), let issue = issue(forKey: key) else { return nil }
        return mention(issue: issue)
    }

    /// Creates one sub-issue of `parentId` per title, in order, each inheriting what a new
    /// sub-issue inherits; with a template, each also takes the template's fields and its own
    /// sub-issues. Returns the new issues' ids.
    @discardableResult
    public func createSubIssues(parent parentId: String, titles: [String], templateId: String? = nil) -> [String] {
        guard let inherit = subIssueDefaults(parent: parentId) else { return [] }
        let template = templateId.flatMap { templates[$0] }
        var ids: [String] = []
        let base = issues.values.map(\.sortOrder).max() ?? 0
        for (i, title) in titles.enumerated() {
            var f = IssueFields(teamId: inherit.teamId)
            f.title = title
            f.priority = inherit.priority.rawValue
            f.projectId = inherit.projectId
            f.cycleId = inherit.cycleId
            f.assigneeId = inherit.assigneeId
            if let template { f = apply(template, to: f) }
            f.title = title
            f.parentId = parentId
            let id = createIssue(from: f, children: template?.children ?? [])
            // First line first: each later one sorts below the one before.
            updateIssues([id], ["sort_order": .number(base + Double(titles.count - i))])
            ids.append(id)
        }
        return ids
    }

    /// Turns the list items (or lines) of `markdown` inside `selection` into sub-issues of
    /// `parentId` and returns the text with each item replaced by its new issue's mention.
    public func subIssues(from markdown: String, selection: NSRange?, parent parentId: String, templateId: String? = nil) -> (text: String, ids: [String]) {
        let items = MarkdownBlocks.contentItems(markdown, selection: selection)
        guard !items.isEmpty else { return (markdown, []) }
        let ids = createSubIssues(parent: parentId, titles: items.map(\.title), templateId: templateId)
        let mentions = ids.compactMap { issues[$0].map { mention(issue: $0).markdown } }
        guard mentions.count == items.count else { return (markdown, ids) }
        return (MarkdownBlocks.replaceItems(markdown, items, with: mentions), ids)
    }
}
