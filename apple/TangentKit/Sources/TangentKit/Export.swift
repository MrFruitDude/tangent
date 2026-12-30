import Foundation

// Exports from the app (IMP-02, IMP-03, IMP-06, IMP-07): issue views, project lists and
// initiative lists as CSV, issues and pages as Markdown, and an issue laid out for print with
// absolute activity times. The workspace issue export and the admin tables are built on the
// server (server/src/exports.rs) with the same issue columns as here.

/// CSV text: RFC 4180 quoting, CRLF line ends, formulas defused (a cell starting with `=`, `+`,
/// `-` or `@` gets a leading `'`).
public enum CSV {
    /// A grouped list can show an item more than once. Match the first visible
    /// occurrence and never expand an explicit selection to include hidden rows.
    public static func visibleRows<Row: Identifiable>(_ rows: [Row], selection: Set<String>) -> [Row] where Row.ID == String {
        var seen = Set<String>()
        return rows.filter { (selection.isEmpty || selection.contains($0.id)) && seen.insert($0.id).inserted }
    }

    public static func cell(_ s: String) -> String {
        let s = s.first.map { "=+-@".contains($0) } == true ? "'" + s : s
        guard s.contains(where: { $0 == "," || $0 == "\"" || $0 == "\n" || $0 == "\r" }) else { return s }
        return "\"" + s.replacingOccurrences(of: "\"", with: "\"\"") + "\""
    }

    public static func line(_ cells: [String]) -> String { cells.map(cell).joined(separator: ",") + "\r\n" }

    public static func document(header: [String], rows: [[String]]) -> String {
        ([header] + rows).map(line).joined()
    }

    nonisolated(unsafe) private static let iso: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        f.timeZone = TimeZone(identifier: "UTC")
        return f
    }()

    /// The server's timestamp format, in UTC: `2026-12-01T12:00:00.000Z`.
    public static func timestamp(_ d: Date?) -> String { d.map { iso.string(from: $0) } ?? "" }
}

/// Who is exporting, for the row caps.
public enum ExportRole: Sendable, Equatable {
    case guest, member, admin, owner

    public init(_ user: User?) {
        guard let user else { self = .guest; return }
        self = user.isOwner ? .owner : user.isAdmin ? .admin : user.isGuest ? .guest : .member
    }
}

/// What is exported, with its row cap per role.
public enum ExportKind: String, Sendable {
    case issues, projects, initiatives

    /// The most rows one export holds; nil for no cap. Guests export nothing.
    public func cap(_ role: ExportRole) -> Int? {
        switch (self, role) {
        case (_, .guest): 0
        // Large view exports (up to 2,000 issues) are an owner power. Tangent always has owners
        // (MEM-07), so admins export as members do.
        case (.issues, .member), (.issues, .admin): 250
        case (.issues, .owner): 2000
        case (_, .member): 200
        case (_, .admin), (_, .owner): nil
        }
    }
}

public enum ExportRefusal: Error, Equatable, Sendable {
    case guestsCannotExport
    case nothingToExport
    /// Descriptions are still on their way from the server; the export follows by itself.
    case reading

    public var message: String {
        switch self {
        case .guestsCannotExport: "Guests can't export."
        case .nothingToExport: "There is nothing to export here."
        case .reading: "Reading the full text…"
        }
    }
}

/// A finished CSV export.
public struct CSVExport: Equatable, Sendable {
    public var kind: ExportKind
    public var csv: String
    /// Rows in the file, and rows there were before the cap.
    public var rows: Int
    public var total: Int
    public var fileName: String
    public var truncated: Bool { rows < total }
    public var data: Data { Data(csv.utf8) }

    /// "Exported 250 of 1,204 issues (members export up to 250)."
    public var summary: String {
        let noun = rows == 1 && total == 1 ? String(kind.rawValue.dropLast()) : kind.rawValue
        let f = NumberFormatter()
        f.numberStyle = .decimal
        let n = { (i: Int) in f.string(from: NSNumber(value: i)) ?? "\(i)" }
        return truncated ? "Exported \(n(rows)) of \(n(total)) \(kind.rawValue): the first \(n(rows)) in this view." : "Exported \(n(rows)) \(noun)."
    }
}

extension Workspace {
    /// The issue columns, the same as the server's workspace export.
    public static let issueCSVHeader = [
        "ID", "Team", "Title", "Description", "Status", "Estimate", "Priority", "Project ID", "Project", "Creator", "Assignee", "Labels",
        "Cycle Number", "Cycle Name", "Cycle Start", "Cycle End", "Created", "Updated", "Started", "Triaged", "Completed", "Canceled",
        "Archived", "Due Date", "Parent issue", "Initiatives", "Project Milestone ID", "Project Milestone", "SLA Status",
    ]

    public static let projectCSVHeader = [
        "Name", "Summary", "Status", "Milestones", "Creator", "Lead", "Members", "Created At", "Started At", "Target Date", "Completed At",
        "Canceled At", "Teams", "Initiatives",
    ]

    public static let initiativeCSVHeader = [
        "Name", "Description", "Details", "Status", "Creator", "Owner", "Target Date", "Created At", "Started At", "Completed At", "Projects",
        "Teams", "Health", "Latest Update", "Latest Update Date",
    ]

    private func name(_ userId: String?) -> String { userId.flatMap { users[$0]?.name } ?? "" }

    private func day(_ d: Date) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "yyyy-MM-dd"
        return f.string(from: d)
    }

    /// One issue as a CSV row, in `issueCSVHeader` order.
    public func issueCSVRow(_ i: Issue, now: Date = Date()) -> [String] {
        let cycle = i.cycleId.flatMap { cycles[$0] }
        let parent = i.parentId.flatMap { issues[$0] }.map(identifier) ?? ""
        let project = i.projectId.flatMap { projects[$0] }
        let inits = i.projectId.map { initiatives(forProject: $0).map(\.name).joined(separator: ", ") } ?? ""
        let labelNames = i.labelIds.compactMap { labels[$0]?.name }.sorted { $0.lowercased() < $1.lowercased() }
        return [
            identifier(i), teams[i.teamId]?.name ?? "", i.title, i.description, states[i.stateId]?.name ?? "",
            i.estimate.map(String.init) ?? "", i.priority.title, project?.id ?? "", project?.name ?? "", name(i.creatorId), name(i.assigneeId),
            labelNames.joined(separator: ", "), cycle.map { String($0.number) } ?? "", cycle?.name ?? "", CSV.timestamp(cycle?.startsAt),
            CSV.timestamp(cycle?.endsAt), CSV.timestamp(i.createdAt), CSV.timestamp(i.updatedAt), CSV.timestamp(i.startedAt),
            "", // Triaged: when an issue left triage is not recorded yet.
            CSV.timestamp(i.completedAt), CSV.timestamp(i.canceledAt), CSV.timestamp(i.archivedAt), i.dueDate ?? "", parent, inits,
            i.milestoneId ?? "", i.milestoneId.flatMap { milestones[$0]?.name } ?? "", slaStatus(i, now: now)?.title ?? "",
        ]
    }

    private func capped<T>(_ items: [T], _ kind: ExportKind, _ role: ExportRole) -> Result<[T], ExportRefusal> {
        if role == .guest { return .failure(.guestsCannotExport) }
        if items.isEmpty { return .failure(.nothingToExport) }
        return .success(kind.cap(role).map { Array(items.prefix($0)) } ?? items)
    }

    private func fileName(_ what: String, _ now: Date) -> String {
        let slug = what.lowercased().map { $0.isLetter || $0.isNumber ? $0 : "-" }.reduce(into: "") { s, c in if !(c == "-" && s.hasSuffix("-")) { s.append(c) } }
        return "\(slug.trimmingCharacters(in: CharacterSet(charactersIn: "-")))-\(day(now)).csv"
    }

    /// The issues of a view (its sections, flattened in order, each issue once) as CSV, capped
    /// by role. `title` names the file.
    public func exportIssues(_ sections: [IssueSection], title: String, role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        var seen = Set<String>()
        let list = sections.flatMap { $0.lanes.isEmpty ? $0.issues : $0.lanes.flatMap(\.issues) }.filter { seen.insert($0.id).inserted }
        return exportIssues(list, title: title, role: role, now: now)
    }

    public func exportIssues(_ list: [Issue], title: String, role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        capped(list, .issues, role).map { rows in
            CSVExport(kind: .issues, csv: CSV.document(header: Self.issueCSVHeader, rows: rows.map { issueCSVRow(issues[$0.id] ?? $0, now: now) }),
                      rows: rows.count, total: list.count, fileName: fileName(title, now))
        }
    }

    public func projectCSVRow(_ p: Project) -> [String] {
        let teamNames = p.teamIds.compactMap { teams[$0]?.name }
        return [
            p.name, p.description, p.status.title, milestones(of: p.id).map(\.name).joined(separator: ", "), name(p.creatorId), name(p.leadId),
            p.memberIds.compactMap { users[$0]?.name }.joined(separator: ", "), CSV.timestamp(p.createdAt), p.startDate ?? "", p.targetDate ?? "",
            CSV.timestamp(p.completedAt), CSV.timestamp(p.canceledAt), teamNames.joined(separator: ", "),
            initiatives(forProject: p.id).map(\.name).joined(separator: ", "),
        ]
    }

    /// A project list (or the selected projects) as CSV; members export up to 200.
    public func exportProjects(_ list: [Project], title: String = "Projects", role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        capped(list, .projects, role).map { rows in
            CSVExport(kind: .projects, csv: CSV.document(header: Self.projectCSVHeader, rows: rows.map(projectCSVRow)),
                      rows: rows.count, total: list.count, fileName: fileName(title, now))
        }
    }

    public func initiativeCSVRow(_ i: Initiative) -> [String] {
        let linked = projects(inInitiative: i.id)
        var teamIds: [String] = i.leadTeamId.map { [$0] } ?? []
        for t in linked.flatMap(\.teamIds) where !teamIds.contains(t) { teamIds.append(t) }
        let latest = latestInitiativeUpdate(i.id)
        return [
            i.name, i.description, "", i.status.title, name(i.creatorId), name(i.ownerId), i.targetDate ?? "", CSV.timestamp(i.createdAt),
            CSV.timestamp(i.startedAt), CSV.timestamp(i.completedAt), linked.map(\.name).joined(separator: ", "),
            teamIds.compactMap { teams[$0]?.name }.joined(separator: ", "), (latest?.health ?? i.health)?.title ?? "", latest?.body ?? "",
            CSV.timestamp(latest?.createdAt ?? i.lastUpdateAt),
        ]
    }

    /// One initiative from its page: its row (the Projects column names its projects).
    public func exportInitiative(_ id: String, role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        guard let i = initiatives[id] else { return role == .guest ? .failure(.guestsCannotExport) : .failure(.nothingToExport) }
        return exportInitiatives([i], title: i.name, role: role, now: now)
    }

    /// An initiative's projects from its page, in the page's order, as the project CSV.
    public func exportInitiativeProjects(_ id: String, role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        guard let i = initiatives[id] else { return role == .guest ? .failure(.guestsCannotExport) : .failure(.nothingToExport) }
        return exportProjects(projects(inInitiative: id), title: "\(i.name) projects", role: role, now: now)
    }

    /// What the Initiatives page lists for an open initiative view, or for the unsaved filter
    /// over every initiative, ordered: the list an export from that page holds.
    public func initiativesListed(viewId: String?, filter: InitiativeFilter, ordering: ProjectOrdering, reverse: Bool) -> [Initiative] {
        var all = Array(initiatives.values)
        if let viewId { all = initiatives(all, matching: viewId) }
        if !filter.isEmpty { all = initiatives(all, matching: filter) }
        return orderInitiatives(all, by: ordering, reverse: reverse)
    }

    /// The initiatives an export from the Initiatives page holds: the selected ones (in the
    /// page's order) when any are selected, else everything the page shows: the open view's
    /// list (`arranged`) or the section's.
    public func initiativesToExport(section: InitiativeSection, arranged: [Initiative]?, selection: Set<String>) -> [Initiative] {
        CSV.visibleRows(arranged ?? initiatives(in: section), selection: selection)
    }

    /// An initiative list (or the selected initiatives) as CSV; members export up to 200.
    public func exportInitiatives(_ list: [Initiative], title: String = "Initiatives", role: ExportRole, now: Date = Date()) -> Result<CSVExport, ExportRefusal> {
        capped(list, .initiatives, role).map { rows in
            CSVExport(kind: .initiatives, csv: CSV.document(header: Self.initiativeCSVHeader, rows: rows.map(initiativeCSVRow)),
                      rows: rows.count, total: list.count, fileName: fileName(title, now))
        }
    }
}

// MARK: Markdown

extension Workspace {
    private static func stamp(_ d: Date) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "yyyy-MM-dd HH:mm 'UTC'"
        return f.string(from: d)
    }

    private func authorName(_ c: Comment) -> String { c.createdAs?.name ?? author(c.userId, agent: c.agentId)?.signature ?? "Someone" }

    /// A thread as Markdown: the comment, its quote when inline, then its replies.
    private func threadMarkdown(_ c: Comment) -> String {
        var out = "### \(authorName(c)), \(Self.stamp(c.createdAt))\(c.isResolved ? " (resolved)" : "")\n\n"
        if let q = c.anchorQuote, !q.isEmpty { out += q.split(separator: "\n", omittingEmptySubsequences: false).map { "> " + $0 }.joined(separator: "\n") + "\n\n" }
        out += c.body.trimmingCharacters(in: .whitespacesAndNewlines) + "\n"
        for r in replies(to: c.id) {
            out += "\n**Reply from \(authorName(r)), \(Self.stamp(r.createdAt)):**\n\n" + r.body.trimmingCharacters(in: .whitespacesAndNewlines) + "\n"
        }
        return out
    }

    /// One issue as Markdown for an AI chat: identifier and title, its properties, the
    /// description, then every comment thread with replies, oldest first.
    public func issueMarkdown(_ id: String) -> String? {
        guard let i = issues[id] else { return nil }
        var props: [(String, String)] = [("Status", states[i.stateId]?.name ?? ""), ("Priority", i.priority.title), ("Team", teams[i.teamId]?.name ?? "")]
        if let a = i.assigneeId.flatMap({ users[$0]?.name }) { props.append(("Assignee", a)) }
        let labelNames = i.labelIds.compactMap { labels[$0]?.name }.sorted()
        if !labelNames.isEmpty { props.append(("Labels", labelNames.joined(separator: ", "))) }
        if let p = i.projectId.flatMap({ projects[$0]?.name }) { props.append(("Project", p)) }
        if let c = i.cycleId.flatMap({ cycles[$0] }) { props.append(("Cycle", c.name.map { "\(c.number) (\($0))" } ?? "\(c.number)")) }
        if let e = i.estimate { props.append(("Estimate", "\(e)")) }
        if let d = i.dueDate { props.append(("Due date", d)) }
        if let p = i.parentId.flatMap({ issues[$0] }) { props.append(("Parent", "\(identifier(p)) \(p.title)")) }
        if let c = author(i.creatorId, agent: i.agentId)?.signature { props.append(("Created by", c)) }
        props.append(("Created", Self.stamp(i.createdAt)))
        var out = "# \(identifier(i)): \(i.title)\n\n"
        out += props.map { "- **\($0.0):** \($0.1)" }.joined(separator: "\n") + "\n"
        let body = i.description.trimmingCharacters(in: .whitespacesAndNewlines)
        out += "\n## Description\n\n" + (body.isEmpty ? "_No description._" : body) + "\n"
        let threads = topLevelComments(id)
        if !threads.isEmpty {
            out += "\n## Comments\n\n" + threads.map(threadMarkdown).joined(separator: "\n")
        }
        return out
    }

    /// Several issues, in the given order, separated by rules.
    public func issuesMarkdown(_ ids: [String]) -> String? {
        let parts = ids.compactMap(issueMarkdown)
        return parts.isEmpty ? nil : parts.joined(separator: "\n---\n\n")
    }

    /// A page as Markdown: its title, body, then its comment threads (resolved ones marked).
    public func documentMarkdown(_ id: String) -> String? {
        guard let d = documents[id] else { return nil }
        var out = "# \(d.title)\n\n"
        let body = d.body.trimmingCharacters(in: .whitespacesAndNewlines)
        if !body.isEmpty { out += body + "\n" }
        let threads = documentThreads(id, includeResolved: true)
        if !threads.isEmpty { out += "\n## Comments\n\n" + threads.map(threadMarkdown).joined(separator: "\n") }
        return out
    }
}

// MARK: Printing an issue

extension Workspace {
    /// "Dec 1, 2026 at 12:00 PM GMT+1": activity times on paper are absolute, never "2 days ago".
    public static func absoluteTime(_ d: Date, timeZone: TimeZone = .current) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = timeZone
        f.dateFormat = "MMM d, yyyy 'at' h:mm a zzz"
        return f.string(from: d)
    }

    /// An issue laid out for print (`DocumentPrinter` draws it): its properties, description and
    /// activity (creation, history and comments, oldest first), every time absolute.
    public func printable(issue id: String, history: [HistoryEntry], timeZone: TimeZone = .current) -> PrintableDocument? {
        guard let i = issues[id] else { return nil }
        var props = [states[i.stateId]?.name ?? "", i.priority.title]
        if let a = i.assigneeId.flatMap({ users[$0]?.name }) { props.append(a) }
        let labelNames = i.labelIds.compactMap { labels[$0]?.name }.sorted()
        if !labelNames.isEmpty { props.append(labelNames.joined(separator: ", ")) }
        if let p = i.projectId.flatMap({ projects[$0]?.name }) { props.append(p) }
        if let d = i.dueDate { props.append("Due \(d)") }
        var doc = PrintableDocument.layout(title: "\(identifier(i)) \(i.title)", byline: props.filter { !$0.isEmpty }.joined(separator: " · "), markdown: i.description, notes: [])
        let time = { (d: Date) in Self.absoluteTime(d, timeZone: timeZone) }
        var items: [(Date, [PrintableDocument.Block])] = [(i.createdAt, [.paragraph("**\(author(i.creatorId, agent: i.agentId)?.signature ?? "Someone")** created the issue · \(time(i.createdAt))")])]
        for e in history {
            guard let text = describe(e) else { continue }
            let who = author(e.actorId, agent: e.agentId)?.signature ?? "Tangent"
            items.append((e.date, [.paragraph("**\(who)** \(text) · \(time(e.date))")]))
        }
        for c in comments.values where c.issueId == id {
            let verb = c.parentId == nil ? "commented" : "replied"
            var blocks: [PrintableDocument.Block] = [.paragraph("**\(authorName(c))** \(verb) · \(time(c.createdAt))")]
            if let q = c.anchorQuote, !q.isEmpty { blocks.append(.quote(q)) }
            blocks += PrintableDocument.blocks(c.body, maxColumns: PrintableDocument.maxColumns)
            items.append((c.createdAt, blocks))
        }
        doc.blocks.append(.heading(level: 2, text: "Activity"))
        for (_, blocks) in items.sorted(by: { $0.0 < $1.0 }) { doc.blocks += blocks }
        return doc
    }
}

// MARK: Server exports (server/src/exports.rs)

/// The answer to a workspace issue export: the link went by email, or (without email on the
/// server) comes back here.
public struct WorkspaceExportResult: Decodable, Equatable, Sendable {
    public var id: String
    public var rows: Int
    public var teams: Int
    public var includePrivate: Bool
    public var emailedTo: String?
    public var link: String?
    public var expiresAt: String
    /// Why the link was not emailed: `not_configured` (no email on the server) or `no_address`
    /// (the admin's account has no email address).
    public var notEmailed: String?

    /// "We emailed a download link to ada@example.com. It works for 12 hours."
    public var summary: String {
        let what = "\(rows) issue\(rows == 1 ? "" : "s") from \(teams) team\(teams == 1 ? "" : "s")"
        if let to = emailedTo { return "Export of \(what) is ready. A download link was emailed to \(to); it works for 12 hours." }
        let why = notEmailed == "no_address" ? "Your account has no email address" : "Email isn't set up on this server"
        return "Export of \(what) is ready. \(why), so here is the link; it works for 12 hours."
    }
}

extension WorkspaceExportResult {
    /// The download link the settings page shows (with Copy and Open) because the server
    /// couldn't email it; nil when it went by email.
    public var linkToShow: URL? {
        guard emailedTo == nil, notEmailed != nil, let s = link, let u = URL(string: s), u.scheme?.hasPrefix("http") == true else { return nil }
        return u
    }
}

/// What Settings › Import / Export shows under "Workspace issues" after an export request.
public struct WorkspaceExportStatus: Equatable, Sendable {
    public var detail: String?
    /// The link with Copy and Open buttons, when it wasn't emailed.
    public var link: URL?

    public init(result: WorkspaceExportResult?, error: String?) {
        detail = result?.summary ?? error
        link = result?.linkToShow
    }
}

/// Which issue ⌘P (and "Print issue…") prints: the open issue, or on a page that lists issues
/// the one selected or focused issue that page shows. Never an issue left focused from a page
/// before (a document, a project overview, settings).
public enum PrintTarget {
    public static func issue(openIssueId: String?, pageListsIssues: Bool, selection: [String], focusedIssueId: String?, visibleIssueIds: [String]) -> String? {
        let ids = issues(openIssueId: openIssueId, pageListsIssues: pageListsIssues, selection: selection, focusedIssueId: focusedIssueId, visibleIssueIds: visibleIssueIds)
        return ids.count == 1 ? ids[0] : nil
    }

    /// The issues the page's issue commands act on (⌥⌘C copies these): the open issue, or the
    /// selected (else focused) issues of the list the page shows.
    public static func issues(openIssueId: String?, pageListsIssues: Bool, selection: [String], focusedIssueId: String?, visibleIssueIds: [String]) -> [String] {
        if let openIssueId { return [openIssueId] }
        guard pageListsIssues else { return [] }
        let visible = Set(visibleIssueIds)
        if !selection.isEmpty { return selection.allSatisfy(visible.contains) ? selection : [] }
        guard let f = focusedIssueId, visible.contains(f) else { return [] }
        return [f]
    }
}

public struct WorkspaceExportRecord: Decodable, Equatable, Sendable, Identifiable {
    public var id: String
    public var kind: String
    public var includePrivate: Bool
    public var rows: Int
    public var teams: Int
    public var emailedTo: String?
    public var downloads: Int
    public var createdAt: String
    public var expiresAt: String
    public var expired: Bool
    public var requester: String?
}

/// Admin tables the server exports as CSV.
public enum AdminTable: String, CaseIterable, Sendable {
    case members, teams, teamMembers = "team-members", apiKeys = "api-keys"

    public var title: String {
        switch self {
        case .members: "Members"
        case .teams: "Teams"
        case .teamMembers: "Team members"
        case .apiKeys: "API keys"
        }
    }

    public func fileName(now: Date = Date()) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return "tangent-\(rawValue)-\(f.string(from: now)).csv"
    }
}

public enum ExportAPI {
    /// `POST /api/exports/issues` (admins).
    public static func requestIssueExport(_ c: ServerConfig, includePrivate: Bool, session: URLSession = .shared) async throws -> WorkspaceExportResult {
        let body = try JSONSerialization.data(withJSONObject: ["includePrivate": includePrivate])
        return try JSONDecoder().decode(WorkspaceExportResult.self, from: try await Membership.send(c.url, "/api/exports/issues", method: "POST", body: body, token: c.token, session: session))
    }

    /// `GET /api/exports` (admins): recent workspace exports.
    public static func recent(_ c: ServerConfig, session: URLSession = .shared) async throws -> [WorkspaceExportRecord] {
        struct R: Decodable { var exports: [WorkspaceExportRecord] }
        return try JSONDecoder().decode(R.self, from: try await Membership.send(c.url, "/api/exports", method: "GET", body: nil, token: c.token, session: session)).exports
    }

    /// `GET /api/admin/export/<table>.csv` (admins); `team` narrows team rosters to one team.
    public static func adminTable(_ c: ServerConfig, _ table: AdminTable, team: String? = nil, session: URLSession = .shared) async throws -> Data {
        let q = team.flatMap { $0.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) }.map { "?team=\($0)" } ?? ""
        return try await Membership.send(c.url, "/api/admin/export/\(table.rawValue).csv\(q)", method: "GET", body: nil, token: c.token, session: session)
    }
}
