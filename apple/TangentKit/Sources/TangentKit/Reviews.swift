import Foundation

// Reviews (server/src/reviews.rs): the pull requests I wrote, was asked to review or joined
// (REV-01), personal reviews (REV-02), the Awaiting and Authored tabs (REV-03), grouping
// (REV-04), sort, filters and fields (REV-05), team requests (REV-06), snooze (REV-07) and
// search (REV-40). Rows are private to me; the server writes them from GitHub.

/// One pull request as it concerns me.
public struct PullRequest: Record {
    public static let entity = "pull_requests"

    public struct Reviewer: Hashable, Sendable {
        public var login: String
        public var userId: String?
        /// requested, approved, changes_requested, commented, dismissed
        public var state: String
    }

    public struct TeamRequest: Hashable, Sendable {
        public var slug: String
        public var name: String
        /// I am in this team.
        public var mine: Bool
    }

    public struct LabelChip: Hashable, Sendable {
        public var name: String
        public var color: String
    }

    public let id: String
    public var userId: String
    public var key: String
    public var host: String
    public var repo: String
    public var number: Int
    public var title: String
    public var preview: String
    public var url: String
    /// open, closed or merged.
    public var state: String
    public var draft: Bool
    public var isPrivate: Bool
    public var authorLogin: String
    public var authorId: String?
    public var authorBot: Bool
    public var reviewers: [Reviewer]
    public var teamRequests: [TeamRequest]
    /// success, failure or pending; nil without checks.
    public var checks: String?
    public var failingChecks: [String]
    public var checkCount: Int
    public var labels: [LabelChip]
    public var additions: Int
    public var deletions: Int
    public var changedFiles: Int
    public var issueIds: [String]
    public var authored: Bool
    public var requested: Bool
    public var teamRequested: Bool
    public var participant: Bool
    public var myReview: String?
    public var queued: Bool
    public var mergeState: MergeState?
    /// `approved`, `changes_requested` or `review_required`, as the repository's rules count it.
    public var reviewDecision: String?
    public var createdAt: Date?
    public var updatedAt: Date?
    public var mergedAt: Date?
    public var closedAt: Date?
    public var lastCommentAt: Date?
    public var snoozedUntil: Date?
    public var snoozeMode: SnoozeMode?

    /// Where its page is.
    public var ref: PRRef { PRRef(repo: repo, number: number, host: host == "github.com" ? nil : host) }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let user = row["user_id"]?.string, let repo = row["repo"]?.string, let n = row["number"]?.int else { return nil }
        self.id = id
        userId = user
        key = row["pr_key"]?.string ?? ""
        host = row["host"]?.string ?? "github.com"
        self.repo = repo
        number = n
        title = row["title"]?.string ?? ""
        preview = row["preview"]?.string ?? ""
        url = row["url"]?.string ?? ""
        state = row["state"]?.string ?? "open"
        draft = row["draft"]?.bool ?? false
        isPrivate = row["private"]?.bool ?? false
        authorLogin = row["author_login"]?.string ?? ""
        authorId = row["author_id"]?.string
        authorBot = row["author_bot"]?.bool ?? false
        reviewers = row["reviewers"]?.array?.compactMap { r in
            guard let o = r.object, let l = o["login"]?.string else { return nil }
            return Reviewer(login: l, userId: o["user_id"]?.string, state: o["state"]?.string ?? "requested")
        } ?? []
        teamRequests = row["team_requests"]?.array?.compactMap { t in
            guard let o = t.object, let s = o["slug"]?.string else { return nil }
            return TeamRequest(slug: s, name: o["name"]?.string ?? s, mine: o["mine"]?.bool ?? false)
        } ?? []
        let c = row["checks"]?.object
        checks = c?["state"]?.string
        failingChecks = c?["failing"]?.array?.compactMap(\.string) ?? []
        checkCount = c?["total"]?.int ?? 0
        labels = row["labels"]?.array?.compactMap { l in
            guard let o = l.object, let name = o["name"]?.string else { return nil }
            return LabelChip(name: name, color: o["color"]?.string ?? "8A8F98")
        } ?? []
        additions = row["additions"]?.int ?? 0
        deletions = row["deletions"]?.int ?? 0
        changedFiles = row["changed_files"]?.int ?? 0
        issueIds = row["issue_ids"]?.array?.compactMap(\.string) ?? []
        authored = row["authored"]?.bool ?? false
        requested = row["requested"]?.bool ?? false
        teamRequested = row["team_requested"]?.bool ?? false
        participant = row["participant"]?.bool ?? false
        myReview = row["my_review"]?.string
        queued = row["queued"]?.bool ?? false
        mergeState = row["merge_state"]?.string.flatMap(MergeState.init(rawValue:))
        reviewDecision = row["review_decision"]?.string
        createdAt = Dates.parse(row["created_at"]?.string)
        updatedAt = Dates.parse(row["updated_at"]?.string)
        mergedAt = Dates.parse(row["merged_at"]?.string)
        closedAt = Dates.parse(row["closed_at"]?.string)
        lastCommentAt = Dates.parse(row["last_comment_at"]?.string)
        snoozedUntil = Dates.parse(row["snoozed_until"]?.string)
        snoozeMode = row["snooze_mode"]?.string.flatMap(SnoozeMode.init(rawValue:))
    }

    /// `owner/name#12`.
    public var reference: String { "\(repo)#\(number)" }
    public var isFinished: Bool { state != "open" }
    public var size: Int { additions + deletions }

    public func isSnoozed(at now: Date = Date()) -> Bool {
        switch snoozeMode {
        case .none: false
        case .time: snoozedUntil.map { $0 > now } ?? false
        case .comment, .rerequest: true
        }
    }

    /// The pull request's review status, as the list shows and groups it.
    public var status: ReviewStatus {
        if state == "merged" { return .merged }
        if state == "closed" { return .closed }
        if draft { return .draft }
        // The repository's own rules know best: one approval of two is still waiting.
        switch reviewDecision {
        case "changes_requested": return .changesRequested
        case "approved": return queued ? .queued : .approved
        case "review_required": return .reviewRequired
        default: break
        }
        let verdicts = reviewers.map(\.state)
        if verdicts.contains("changes_requested") { return .changesRequested }
        if verdicts.contains("approved") { return .approved }
        if queued { return .queued }
        if reviewers.contains(where: { $0.state == "requested" }) || !teamRequests.isEmpty { return .reviewRequired }
        return .open
    }

    public var sizeBucket: ReviewSize { ReviewSize.of(size) }

    /// It waits on my review now; otherwise it is mine, or one I reviewed before.
    public var waitsOnMe: Bool { !authored && !isFinished && (requested || teamRequested) }

    /// Whether search text matches: title, repository, number, branch-free reference, author or labels.
    public func matches(_ text: String) -> Bool {
        let q = text.trimmingCharacters(in: .whitespaces).lowercased()
        if q.isEmpty { return true }
        let num = q.hasPrefix("#") ? String(q.dropFirst()) : q
        return title.lowercased().contains(q) || repo.lowercased().contains(q) || "\(number)" == num || reference.lowercased().contains(q)
            || authorLogin.lowercased().contains(q) || labels.contains { $0.name.lowercased().contains(q) }
    }
}

/// Whether a pull request can merge, in the server's words.
public enum MergeState: String, Sendable {
    case clean, conflicts, behind, blocked, unstable
}

public enum SnoozeMode: String, CaseIterable, Sendable {
    /// Hidden until a time.
    case time
    /// Hidden until someone else comments.
    case comment
    /// Hidden until review is requested from me again.
    case rerequest
}

/// Snooze presets, as the menu offers them.
public enum SnoozeChoice: String, CaseIterable, Sendable {
    case hour, tomorrow, nextWeek, comment, rerequest

    public var title: String {
        switch self {
        case .hour: "For an hour"
        case .tomorrow: "Until tomorrow"
        case .nextWeek: "Until next week"
        case .comment: "Until someone comments"
        case .rerequest: "Until review is requested again"
        }
    }

    /// The mode and time this choice means at `now` (tomorrow and next week: 08:00 local).
    public func resolve(now: Date = Date(), calendar: Calendar = .current) -> (SnoozeMode, Date?) {
        switch self {
        case .hour: return (.time, now.addingTimeInterval(3600))
        case .tomorrow:
            let d = calendar.date(byAdding: .day, value: 1, to: calendar.startOfDay(for: now))!
            return (.time, calendar.date(byAdding: .hour, value: 8, to: d))
        case .nextWeek:
            var c = DateComponents(); c.weekday = 2; c.hour = 8
            return (.time, calendar.nextDate(after: now, matching: c, matchingPolicy: .nextTime))
        case .comment: return (.comment, nil)
        case .rerequest: return (.rerequest, nil)
        }
    }
}

public enum ReviewStatus: String, CaseIterable, Sendable {
    case changesRequested, reviewRequired, open, approved, queued, draft, merged, closed

    public var title: String {
        switch self {
        case .changesRequested: "Changes requested"
        case .reviewRequired: "Review required"
        case .open: "Open"
        case .approved: "Approved"
        case .queued: "In merge queue"
        case .draft: "Draft"
        case .merged: "Merged"
        case .closed: "Closed"
        }
    }

    public var isFinished: Bool { self == .merged || self == .closed }
}

public enum ReviewSize: Int, CaseIterable, Sendable, Comparable {
    case xs, s, m, l, xl

    public static func of(_ lines: Int) -> ReviewSize {
        switch lines {
        case ..<10: .xs
        case ..<100: .s
        case ..<500: .m
        case ..<1000: .l
        default: .xl
        }
    }

    public var title: String { ["XS", "S", "M", "L", "XL"][rawValue] }
    public static func < (a: ReviewSize, b: ReviewSize) -> Bool { a.rawValue < b.rawValue }
}

public enum ReviewTab: String, CaseIterable, Sendable {
    case awaiting, authored

    public var title: String {
        switch self {
        case .awaiting: "Awaiting review"
        case .authored: "Authored"
        }
    }
}

public enum ReviewGrouping: String, CaseIterable, Sendable {
    case none, status, author, repository, team, size, priority

    public var title: String {
        switch self {
        case .none: "No grouping"
        case .status: "Status"
        case .author: "Author"
        case .repository: "Repository"
        case .team: "Team"
        case .size: "Size"
        case .priority: "Priority"
        }
    }
}

public enum ReviewSort: String, CaseIterable, Sendable {
    case updated, created, size, priority, repository

    public var title: String {
        switch self {
        case .updated: "Last updated"
        case .created: "Created"
        case .size: "Size"
        case .priority: "Priority"
        case .repository: "Repository"
        }
    }
}

/// Which dates a date filter looks at (REV-40).
public enum ReviewDateField: String, CaseIterable, Sendable {
    case opened, updated, merged, closed

    public var title: String {
        switch self {
        case .opened: "Opened"
        case .updated: "Updated"
        case .merged: "Merged"
        case .closed: "Closed"
        }
    }

    func value(_ pr: PullRequest) -> Date? {
        switch self {
        case .opened: pr.createdAt
        case .updated: pr.updatedAt
        case .merged: pr.mergedAt
        case .closed: pr.closedAt ?? pr.mergedAt
        }
    }
}

public struct ReviewDateFilter: Hashable, Sendable {
    public var field: ReviewDateField
    /// An exact range: `from` and `to` are both inclusive instants.
    public var from: Date?
    public var to: Date?
    /// A preset ("in the last week"): counted back from now each time the list is drawn, so a
    /// saved preset still means the last week after a restart.
    public var withinDays: Int?
    public init(_ field: ReviewDateField, from: Date? = nil, to: Date? = nil, withinDays: Int? = nil) {
        self.field = field; self.from = from; self.to = to; self.withinDays = withinDays
    }

    /// An exact range from the date picker (REV-40): from the start of `from`'s day to the end
    /// of `to`'s day, where the Mac is; the two swap if given backwards. Nil when both are nil.
    public static func range(_ field: ReviewDateField, from: Date?, to: Date?, calendar: Calendar = .current) -> ReviewDateFilter? {
        var a = from.map { calendar.startOfDay(for: $0) }
        var b = to.map { calendar.startOfDay(for: $0) }
        if let x = a, let y = b, x > y { (a, b) = (y, x) }
        guard a != nil || b != nil else { return nil }
        // The last whole second of the day, so a saved range reads back exactly.
        let end = b.flatMap { calendar.date(byAdding: .day, value: 1, to: $0)?.addingTimeInterval(-1) }
        return ReviewDateFilter(field, from: a, to: end)
    }

    /// The earliest instant that passes at `now`.
    public func lowerBound(now: Date) -> Date? {
        withinDays.map { now.addingTimeInterval(-Double($0) * 86_400) } ?? from
    }

    public func contains(_ d: Date, now: Date) -> Bool {
        if let f = lowerBound(now: now), d < f { return false }
        if let t = to, d > t { return false }
        return true
    }

    /// "in the last 7 days", "Dec 1 – Dec 9", "after Dec 1", "before Dec 9".
    public func summary(_ format: (Date) -> String) -> String {
        if let n = withinDays { return n == 1 ? "in the last day" : "in the last \(n) days" }
        switch (from, to) {
        case let (f?, t?): return "\(format(f)) – \(format(t))"
        case let (f?, nil): return "after \(format(f))"
        case let (nil, t?): return "before \(format(t))"
        default: return ""
        }
    }
}

/// My review settings (`review_settings`, private to me), with defaults.
public struct ReviewSettings: Record {
    public static let entity = "review_settings"
    public let id: String
    public var userId: String
    public var enabled: Bool
    public var tabOrder: [ReviewTab]
    public var teamRequests: Bool
    public var autoReady: Bool
    /// all, no_bots or none.
    public var notifyComments: String
    public var notifyRequests: Bool
    public var notifyTeamRequests: Bool
    public var notifyChecks: Bool
    public var notifyQueue: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string, let u = row["user_id"]?.string else { return nil }
        self.id = id
        userId = u
        enabled = row["enabled"]?.bool ?? false
        let order = row["tab_order"]?.array?.compactMap { $0.string.flatMap(ReviewTab.init(rawValue:)) } ?? []
        tabOrder = Set(order) == Set(ReviewTab.allCases) && order.count == 2 ? order : [.awaiting, .authored]
        teamRequests = row["team_requests"]?.bool ?? true
        autoReady = row["auto_ready"]?.bool ?? false
        notifyComments = row["notify_comments"]?.string ?? "all"
        notifyRequests = row["notify_requests"]?.bool ?? true
        notifyTeamRequests = row["notify_team_requests"]?.bool ?? true
        notifyChecks = row["notify_checks"]?.bool ?? true
        notifyQueue = row["notify_queue"]?.bool ?? true
    }

    /// Before I saved anything.
    public static func defaults(user: String) -> ReviewSettings {
        ReviewSettings(row: ["id": .string("rs-\(user)"), "user_id": .string(user)])!
    }
}

/// The Reviews list's options: tab, grouping, sort, filters, fields and search (REV-03..REV-07, REV-40).
public struct ReviewQuery: Equatable, Sendable {
    public var tab: ReviewTab = .awaiting
    public var grouping: ReviewGrouping = .status
    public var subgrouping: ReviewGrouping = .none
    public var sort: ReviewSort = .updated
    /// Finished groups (merged, closed) last.
    public var finishedLast = true
    public var showDrafts = true
    public var showClosed = false
    public var showSnoozed = false
    // Fields on each row.
    public var showRepository = true
    public var showChecks = true
    public var showPreview = false
    public var showLabels = true
    public var showSize = true
    // Filters.
    public var text = ""
    public var labels: Set<String> = []
    public var authors: Set<String> = []
    public var reviewers: Set<String> = []
    public var repositories: Set<String> = []
    public var statuses: Set<ReviewStatus> = []
    public var failingChecksOnly = false
    public var dates: [ReviewDateFilter] = []

    public init() {}

    public var hasFilters: Bool {
        !text.isEmpty || !labels.isEmpty || !authors.isEmpty || !reviewers.isEmpty || !repositories.isEmpty || !statuses.isEmpty || failingChecksOnly || !dates.isEmpty
    }
}

/// One group of the list, with its subgroups when subgrouped.
public struct ReviewGroup: Identifiable, Equatable, Sendable {
    public var id: String
    public var title: String
    public var items: [PullRequest]
    public var subgroups: [ReviewGroup]
    public var finished: Bool
}

extension Workspace {
    public var pullRequests: [String: PullRequest] { indexed("pullRequests", on: [PullRequest.entity]) { rawRows(PullRequest.entity).compactMapValues(PullRequest.init(row:)) } }

    /// Every review settings row the replica has (only mine reach me), by id.
    public var reviewSettingsRows: [ReviewSettings] {
        indexed("reviewSettings", on: [ReviewSettings.entity]) { rawRows(ReviewSettings.entity).values.compactMap(ReviewSettings.init(row:)).sorted { $0.id < $1.id } }
    }

    /// My review settings, defaults until saved.
    public var reviewSettings: ReviewSettings {
        guard let me = meId else { return .defaults(user: "") }
        return reviewSettingsRows.first { $0.userId == me } ?? .defaults(user: me)
    }

    /// The pull request my row for `owner/repo#n` is (REV-21 links).
    public func pullRequest(repo: String, number: Int) -> PullRequest? {
        pullRequests.values.first { $0.repo.lowercased() == repo.lowercased() && $0.number == number && $0.userId == meId }
    }

    /// Which tab a pull request belongs to: mine, or waiting on me (asked, through a team when
    /// those show, or joined).
    public func reviewTab(_ pr: PullRequest, settings: ReviewSettings? = nil) -> ReviewTab? {
        let s = settings ?? reviewSettings
        if pr.authored { return .authored }
        if pr.requested || pr.participant || (pr.teamRequested && s.teamRequests) { return .awaiting }
        return nil
    }

    /// The pull requests a query shows, sorted, before grouping.
    public func reviewItems(_ q: ReviewQuery, now: Date = Date()) -> [PullRequest] {
        let s = reviewSettings
        let all = pullRequests.values.filter { $0.userId == meId && reviewTab($0, settings: s) == q.tab }
        let items = all.filter { pr in
            if !q.showDrafts && pr.draft { return false }
            if !q.showClosed && pr.isFinished { return false }
            if !q.showSnoozed && pr.isSnoozed(at: now) { return false }
            if !pr.matches(q.text) { return false }
            if !q.labels.isEmpty && !pr.labels.contains(where: { q.labels.contains($0.name) }) { return false }
            if !q.authors.isEmpty && !q.authors.contains(where: { $0.caseInsensitiveCompare(pr.authorLogin) == .orderedSame }) { return false }
            if !q.reviewers.isEmpty && !pr.reviewers.contains(where: { r in q.reviewers.contains { $0.caseInsensitiveCompare(r.login) == .orderedSame } }) { return false }
            if !q.repositories.isEmpty && !q.repositories.contains(where: { $0.caseInsensitiveCompare(pr.repo) == .orderedSame }) { return false }
            if !q.statuses.isEmpty && !q.statuses.contains(pr.status) { return false }
            if q.failingChecksOnly && pr.checks != "failure" { return false }
            for d in q.dates {
                guard let v = d.field.value(pr), d.contains(v, now: now) else { return false }
            }
            return true
        }
        return items.sorted { a, b in
            switch q.sort {
            case .updated: return (a.updatedAt ?? .distantPast, a.id) > (b.updatedAt ?? .distantPast, b.id)
            case .created: return (a.createdAt ?? .distantPast, a.id) > (b.createdAt ?? .distantPast, b.id)
            case .size: return (a.size, a.id) > (b.size, b.id)
            case .priority: return (priorityRank(a), a.updatedAt ?? .distantPast) < (priorityRank(b), b.updatedAt ?? .distantPast)
            case .repository: return (a.repo.lowercased(), -a.number) < (b.repo.lowercased(), -b.number)
            }
        }
    }

    /// The highest priority among the pull request's linked issues (urgent first, none last).
    public func reviewPriority(_ pr: PullRequest) -> Priority {
        let ps = pr.issueIds.compactMap { issues[$0]?.priority }.filter { $0 != .none }
        return ps.min { $0.rawValue < $1.rawValue } ?? .none
    }

    private func priorityRank(_ pr: PullRequest) -> Int {
        let p = reviewPriority(pr)
        return p == .none ? 9 : p.rawValue
    }

    /// The group key and title of a pull request under one grouping.
    public func reviewGroupKey(_ pr: PullRequest, _ g: ReviewGrouping) -> (key: String, title: String, order: Int) {
        switch g {
        case .none: return ("all", "", 0)
        case .status:
            // Joined or reviewed before, waiting on someone else now: below what waits on me.
            if !pr.authored && !pr.isFinished && !pr.requested && !pr.teamRequested { return ("reviewed", "Reviewed by you", 90) }
            let s = pr.status
            return (s.rawValue, s.title, ReviewStatus.allCases.firstIndex(of: s) ?? 0)
        case .author:
            let name = pr.authorId.flatMap { users[$0]?.name } ?? pr.authorLogin
            return ("a:" + pr.authorLogin.lowercased(), name, 0)
        case .repository: return ("r:" + pr.repo.lowercased(), pr.repo, 0)
        case .team:
            if let t = pr.issueIds.compactMap({ issues[$0]?.teamId }).first, let team = teams[t] { return ("t:" + t, team.name, 0) }
            return ("t:none", "No team", 1)
        case .size:
            let b = pr.sizeBucket
            return ("s:\(b.rawValue)", b.title, b.rawValue)
        case .priority:
            let p = reviewPriority(pr)
            return ("p:\(p.rawValue)", p.title, p == .none ? 9 : p.rawValue)
        }
    }

    /// The list as groups (and subgroups), finished groups last when asked (REV-04).
    public func reviewGroups(_ q: ReviewQuery, now: Date = Date()) -> [ReviewGroup] {
        func group(_ items: [PullRequest], by g: ReviewGrouping, sub: ReviewGrouping?, prefix: String) -> [ReviewGroup] {
            var order: [String] = []
            var buckets: [String: (title: String, order: Int, items: [PullRequest])] = [:]
            for pr in items {
                let k = reviewGroupKey(pr, g)
                if buckets[k.key] == nil { order.append(k.key); buckets[k.key] = (k.title, k.order, []) }
                buckets[k.key]!.items.append(pr)
            }
            var groups: [ReviewGroup] = order.map { key in
                let b = buckets[key]!
                let finished = b.items.allSatisfy(\.isFinished)
                let subs = sub.map { s in s == .none ? [] : group(b.items, by: s, sub: nil, prefix: prefix + key + "/") } ?? []
                return ReviewGroup(id: prefix + key, title: b.title, items: b.items, subgroups: subs, finished: finished)
            }
            groups.sort { a, b in
                if q.finishedLast && a.finished != b.finished { return !a.finished }
                let oa = buckets[String(a.id.dropFirst(prefix.count))]?.order ?? 0
                let ob = buckets[String(b.id.dropFirst(prefix.count))]?.order ?? 0
                if oa != ob { return oa < ob }
                return a.title.localizedCaseInsensitiveCompare(b.title) == .orderedAscending
            }
            return groups
        }
        let items = reviewItems(q, now: now)
        if q.grouping == .none { return items.isEmpty ? [] : [ReviewGroup(id: "all", title: "", items: items, subgroups: [], finished: false)] }
        return group(items, by: q.grouping, sub: q.subgrouping == q.grouping ? nil : q.subgrouping, prefix: "")
    }

    /// The sidebar badge: open, ready pull requests waiting on my review now (team requests only
    /// when they count), not snoozed (REV-01, REV-06).
    public func reviewBadge(now: Date = Date()) -> Int {
        let s = reviewSettings
        guard s.enabled else { return 0 }
        return pullRequests.values.filter { pr in
            pr.userId == meId && !pr.authored && !pr.isFinished && !pr.draft && !pr.isSnoozed(at: now) && (pr.requested || (pr.teamRequested && s.teamRequests))
        }.count
    }

    /// Distinct values for the filter menus.
    public func reviewFilterValues() -> (labels: [String], authors: [String], reviewers: [String], repositories: [String]) {
        let mine = pullRequests.values.filter { $0.userId == meId }
        func uniq(_ xs: [String]) -> [String] { Array(Set(xs)).sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending } }
        return (uniq(mine.flatMap { $0.labels.map(\.name) }), uniq(mine.map(\.authorLogin)), uniq(mine.flatMap { $0.reviewers.map(\.login) }), uniq(mine.map(\.repo)))
    }

    // MARK: Writing

    /// Save my review settings (created on first save).
    public func setReviewSettings(_ fields: Row) {
        guard let me = meId else { return }
        if let existing = rawRows(ReviewSettings.entity).values.first(where: { $0["user_id"]?.string == me }), let id = existing["id"]?.string {
            submit([Mutation(entity: ReviewSettings.entity, id: id, kind: "update", data: fields)])
        } else {
            var data = fields
            data["user_id"] = .string(me)
            submit([Mutation(entity: ReviewSettings.entity, id: "rs-" + UUID().uuidString.lowercased(), kind: "create", data: data)])
        }
    }

    /// Swap the two tabs (REV-03).
    public func moveReviewTab(_ tab: ReviewTab, toFront: Bool) {
        var order = reviewSettings.tabOrder.filter { $0 != tab }
        if toFront { order.insert(tab, at: 0) } else { order.append(tab) }
        setReviewSettings(["tab_order": .array(order.map { .string($0.rawValue) })])
    }

    /// A tab pill dropped onto another (REV-03): the dragged tab takes the target's place.
    /// Writes the same `tab_order` setting; nothing when the order doesn't change.
    public func dropReviewTab(_ tab: ReviewTab, onto target: ReviewTab) {
        let current = reviewSettings.tabOrder
        let order = ReviewSettings.reorder(current, moving: tab, onto: target)
        guard order != current else { return }
        setReviewSettings(["tab_order": .array(order.map { .string($0.rawValue) })])
    }

    /// Snooze a pull request (REV-07); `nil` wakes it.
    public func snoozeReview(_ id: String, _ choice: SnoozeChoice?, now: Date = Date()) {
        guard let choice else {
            submit([Mutation(entity: PullRequest.entity, id: id, kind: "update", data: ["snooze_mode": .null, "snoozed_until": .null])])
            return
        }
        let (mode, until) = choice.resolve(now: now)
        submit([Mutation(entity: PullRequest.entity, id: id, kind: "update", data: ["snooze_mode": .string(mode.rawValue), "snoozed_until": JSON.from(until)])])
    }
}

/// Reviews over HTTP: setup, refresh, reviewer suggestions and requests.
public enum ReviewsAPI {
    public struct Setup: Decodable, Sendable, Equatable {
        public var enabled: Bool
        public var githubLogin: String?
        public var missing: [String]
        public var ready: Bool
        /// GitHub still accepts my sign-in; nil from a server that keeps none.
        public var signedIn: Bool?
        public var sync: Sync?
        enum CodingKeys: String, CodingKey { case enabled, githubLogin = "github_login", missing, ready, signedIn = "signed_in", sync }

        /// How the last read of my pull requests went.
        public struct Sync: Decodable, Sendable, Equatable {
            public var at: String?
            public var code: String?
            public var message: String?
        }

        /// Reviews reads GitHub for me, so asking again brings news.
        public var readsForMe: Bool { signedIn == true }
        public var needsReconnect: Bool { missing.contains("sign_in") }
        /// Connected, and the first read is still under way.
        public var firstRead: Bool { signedIn == true && sync?.at == nil && sync?.code == nil }
    }

    /// One person to ask for review (REV-39): inside working hours first.
    public struct Candidate: Decodable, Sendable, Equatable, Identifiable {
        public var userId: String
        public var name: String
        public var login: String
        public var workingNow: Bool?
        public var localTime: String?
        public var timezone: String?
        public var requested: Bool
        public var id: String { userId }
        enum CodingKeys: String, CodingKey { case userId = "user_id", name, login, workingNow = "working_now", localTime = "local_time", timezone, requested }

        /// "16:00 · working hours", "07:00 · outside working hours", or nothing.
        public var hoursNote: String? {
            guard let w = workingNow else { return nil }
            return [localTime, w ? "working hours" : "outside working hours"].compactMap { $0 }.joined(separator: " · ")
        }
    }

    public static func setup(_ c: ServerConfig, session: URLSession = .shared) async throws -> Setup {
        try JSONDecoder().decode(Setup.self, from: try await Membership.send(c.url, "/api/reviews/setup", method: "GET", body: nil, token: c.token, session: session))
    }

    /// Reads GitHub now. `mine`: only my own lists, for the page's regular look. Older servers
    /// answer without a state.
    @discardableResult
    public static func refresh(_ c: ServerConfig, mine: Bool = false, session: URLSession = .shared) async throws -> Setup? {
        let data = try await Membership.send(c.url, "/api/reviews/refresh" + (mine ? "?mine=1" : ""), method: "POST", body: Data("{}".utf8), token: c.token, session: session)
        return try? JSONDecoder().decode(Setup.self, from: data)
    }

    public static func candidates(_ c: ServerConfig, pullRequest id: String, session: URLSession = .shared) async throws -> [Candidate] {
        struct Out: Decodable { var candidates: [Candidate] }
        return try JSONDecoder().decode(Out.self, from: try await Membership.send(c.url, "/api/reviews/\(id)/reviewers", method: "GET", body: nil, token: c.token, session: session)).candidates
    }

    @discardableResult
    public static func request(_ c: ServerConfig, pullRequest id: String, logins: [String], session: URLSession = .shared) async throws -> Requested {
        let body = try JSONSerialization.data(withJSONObject: ["logins": logins])
        let data = try await Membership.send(c.url, "/api/reviews/\(id)/reviewers", method: "POST", body: body, token: c.token, session: session)
        return (try? JSONDecoder().decode(Requested.self, from: data)) ?? Requested(requested: logins, as: nil)
    }

    /// `POST /api/reviews/{id}/reviewers`'s answer: who was asked, and the GitHub account that
    /// asked (`as`: always the person's own; the server never asks as the app).
    public struct Requested: Decodable, Equatable, Sendable {
        public var requested: [String]
        public var `as`: String?
    }

    /// What the Reviews list says after asking.
    public static func requestedNotice(_ r: Requested) -> String {
        let who = r.requested.joined(separator: ", ")
        return r.as.map { "Asked \(who) for review as @\($0)." } ?? "Asked \(who) for review."
    }

    /// What it says when asking failed: the server's own message (a 403 says where to connect
    /// GitHub, or that the author or write access is needed), shown as it is.
    public static func failureNotice(_ error: Error) -> String {
        if let f = error as? Membership.Failure { return f.message }
        return "Couldn't ask for a review: \(error.localizedDescription)"
    }

    /// `https://github.com/owner/repo/pull/12` (or the server's own address, or
    /// `tangent://review/owner/repo/12`) → (`owner/repo`, 12) (REV-21).
    public static func parsePullURL(_ url: URL) -> (repo: String, number: Int)? {
        var parts = url.pathComponents.filter { $0 != "/" }
        if url.scheme == "tangent" {
            guard url.host == "review" else { return nil }
            guard parts.count == 3, let n = Int(parts[2]) else { return nil }
            return ("\(parts[0])/\(parts[1])", n)
        }
        if parts.count > 4 { parts = Array(parts.prefix(4)) }  // …/pull/12/files
        guard parts.count == 4, parts[2] == "pull", let n = Int(parts[3]) else { return nil }
        return ("\(parts[0])/\(parts[1])", n)
    }
}

extension InboxNotification {
    /// "tangent-dev/tangent#41 Resume sync after sleep" for a pull request notification.
    public var pullRequestTitle: String? {
        guard kind.isPullRequestKind, let repo = data["repo"]?.string else { return nil }
        return "\(repo)#\(data["number"]?.int ?? 0) \(data["title"]?.string ?? "")"
    }

    /// What happened on the pull request, named by the GitHub login that did it (REV-23).
    public var pullRequestSentence: String {
        let who = data["actor"]?.string ?? "Someone"
        switch kind {
        case .prReviewRequested: return "\(who) asked for your review"
        case .prTeamReviewRequested: return "\(who) asked \(data["team"]?.string ?? "your team") for review"
        case .prComment:
            let body = data["body"]?.string ?? ""
            return body.isEmpty ? "\(who) commented" : "\(who) commented: \(body)"
        case .prReview:
            switch data["review"]?.string {
            case "approved": return "\(who) approved"
            case "changes_requested": return "\(who) requested changes"
            default: return "\(who) reviewed"
            }
        case .prChecks: return "Checks failed: " + (data["failing"]?.array?.compactMap(\.string).joined(separator: ", ") ?? "")
        case .prQueue: return data["queue"]?.string == "added" ? "Added to the merge queue" : "Removed from the merge queue"
        default: return "\(who) updated it"
        }
    }
}
