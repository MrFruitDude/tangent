import Foundation

// Project updates (status reports with a health), following a project, and reactions. The
// server owns the rules (server/src/project_updates.rs); these types only decode its rows.

/// How a project is doing, as its latest update says.
public enum ProjectHealth: String, CaseIterable, Sendable {
    case onTrack = "on_track"
    case atRisk = "at_risk"
    case offTrack = "off_track"

    public var title: String {
        switch self {
        case .onTrack: "On track"
        case .atRisk: "At risk"
        case .offTrack: "Off track"
        }
    }
}

/// Whether a project owes an update under its reminder schedule. Only started projects with a
/// schedule have one (`nil` otherwise).
public enum UpdateStaleness: String, Sendable {
    /// Posted within the current period.
    case current
    /// The due time passed without an update.
    case overdue
    /// Still nothing a few days after the due time: the health shows as "update missing".
    case missing
}

/// When the leads of in-progress projects are reminded to post an update: every `weeks` weeks
/// (Monday-based) on `day` (0 = Sunday) at `hour` (UTC). `weeks == 0` never reminds.
public struct UpdateSchedule: Hashable, Sendable, Codable {
    public var weeks: Int
    public var day: Int
    public var hour: Int

    public init(weeks: Int, day: Int = 5, hour: Int = 9) {
        (self.weeks, self.day, self.hour) = (weeks, day, hour)
    }

    public static let never = UpdateSchedule(weeks: 0)

    public init?(json: JSON?) {
        guard let o = json?.object, let weeks = o["weeks"]?.int else { return nil }
        self.init(weeks: weeks, day: o["day"]?.int ?? 5, hour: o["hour"]?.int ?? 9)
    }

    public var json: JSON { ["weeks": .from(weeks), "day": .from(day), "hour": .from(hour)] }

    public static let dayNames = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"]

    /// "Every week on Friday at 09:00 UTC", "Every 2 weeks on Monday at 08:00 UTC", "Never".
    public var title: String {
        guard weeks > 0 else { return "Never" }
        let every = weeks == 1 ? "Every week" : "Every \(weeks) weeks"
        let day = Self.dayNames.indices.contains(day) ? Self.dayNames[day] : "?"
        return "\(every) on \(day) at \(String(format: "%02d:00", hour)) UTC"
    }
}

/// A status report on a project: a health and a Markdown body, with what changed since the one
/// before (computed by the server when it was posted).
public struct ProjectUpdate: Record {
    public static let entity = "project_updates"
    public let id: String
    public var projectId: String
    public var userId: String?
    /// The person's agent that posted it (`AgentIdentity.swift`).
    public var agentId: String?
    public var health: ProjectHealth
    /// Markdown; files are `/api/files/<id>` links.
    public var body: String
    public var summary: UpdateSummary
    public var createdAt: Date
    /// Set when the author changed the body or health after posting.
    public var editedAt: Date?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let projectId = row["project_id"]?.string else { return nil }
        self.id = id
        self.projectId = projectId
        self.userId = row["user_id"]?.string
        self.agentId = row["agent_id"]?.string
        self.health = row["health"]?.string.flatMap(ProjectHealth.init(rawValue:)) ?? .onTrack
        self.body = row["body"]?.string ?? ""
        self.summary = UpdateSummary(diff: row["diff"]?.object ?? [:])
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.editedAt = Dates.parse(row["edited_at"]?.string)
    }
}

/// What changed in a project between two updates (`project_updates.diff`).
public struct UpdateSummary: Hashable, Sendable {
    public struct Change<T: Hashable & Sendable>: Hashable, Sendable {
        public var from: T?
        public var to: T?
    }

    public struct MilestoneChange: Hashable, Sendable {
        /// added, renamed, target_date, completed or removed.
        public var change: String
        public var name: String
        public var from: String?
        public var to: String?
    }

    /// When the previous update was posted; nil for a project's first update.
    public var since: Date?
    /// Percent of in-scope issues completed.
    public var percent: Change<Int>
    public var completed: Change<Int>
    public var scope: Change<Int>
    public var targetDate: Change<String>?
    /// Days the target moved later (negative: earlier).
    public var delayDays: Int?
    public var lead: Change<String>?
    public var milestones: [MilestoneChange]

    public init(diff: Row) {
        let p = diff["progress"]?.object ?? [:]
        func pair(_ o: [String: JSON]?) -> Change<Int> { Change(from: o?["from"]?.int, to: o?["to"]?.int) }
        since = Dates.parse(diff["since"]?.string)
        percent = Change(from: p["from"]?.int, to: p["to"]?.int)
        completed = pair(p["completed"]?.object)
        scope = pair(p["scope"]?.object)
        if let t = diff["target_date"]?.object {
            targetDate = Change(from: t["from"]?.string, to: t["to"]?.string)
            delayDays = t["delay_days"]?.int
        }
        if let l = diff["lead"]?.object { lead = Change(from: l["from"]?.string, to: l["to"]?.string) }
        milestones = (diff["milestones"]?.array ?? []).compactMap { m in
            guard let o = m.object, let change = o["change"]?.string else { return nil }
            func text(_ v: JSON?) -> String? {
                switch v {
                case .string(let s): s
                case .number(let n): String(Int(n))
                default: nil
                }
            }
            return MilestoneChange(change: change, name: o["name"]?.string ?? "", from: text(o["from"]), to: text(o["to"]))
        }
    }

    /// One sentence per change, for the update card and the shared Markdown.
    /// `name` turns a user id into a name.
    public func lines(name: (String) -> String) -> [String] {
        var out: [String] = []
        let to = percent.to ?? 0
        if let from = percent.from {
            let delta = to - from
            let moved = delta == 0 ? "unchanged at \(to)%" : "\(delta > 0 ? "up" : "down") \(abs(delta)) points to \(to)%"
            var line = "Progress \(moved)"
            if let a = completed.from, let b = completed.to, let s = scope.to {
                line += " (\(b - a) completed, \(b) of \(s) issues done"
                if let s0 = scope.from, s != s0 { line += ", scope \(s > s0 ? "+" : "")\(s - s0)" }
                line += ")"
            }
            out.append(line)
        } else {
            out.append("Progress \(to)%" + (completed.to.map { c in scope.to.map { " (\(c) of \($0) issues done)" } ?? "" } ?? ""))
        }
        if let t = targetDate {
            switch (t.from, t.to) {
            case (nil, let b?): out.append("Target date set to \(b)")
            case (_?, nil): out.append("Target date removed")
            case (let a?, let b?):
                let d = delayDays ?? 0
                let how = d > 0 ? "delayed \(d) day\(d == 1 ? "" : "s")" : d < 0 ? "moved \(-d) day\(d == -1 ? "" : "s") earlier" : "changed"
                out.append("Target date \(how): \(a) → \(b)")
            default: break
            }
        }
        if let l = lead {
            switch (l.from, l.to) {
            case (nil, let b?): out.append("\(name(b)) became the lead")
            case (let a?, nil): out.append("\(name(a)) is no longer the lead")
            case (let a?, let b?): out.append("Lead changed from \(name(a)) to \(name(b))")
            default: break
            }
        }
        for m in milestones {
            switch m.change {
            case "added": out.append("Milestone \(m.name) added")
            case "removed": out.append("Milestone \(m.name) removed")
            case "completed": out.append("Milestone \(m.name) completed")
            case "renamed": out.append("Milestone \(m.from ?? "?") renamed to \(m.name)")
            case "target_date": out.append("Milestone \(m.name) target " + (m.to.map { "moved to \($0)" } ?? "removed"))
            default: break
            }
        }
        return out
    }
}

/// Following a project: one per (project, user).
public struct ProjectSubscription: Record {
    public static let entity = "project_subscriptions"
    public let id: String
    public var projectId: String
    public var userId: String

    public init?(row: Row) {
        guard let id = row["id"]?.string, let projectId = row["project_id"]?.string, let userId = row["user_id"]?.string else { return nil }
        (self.id, self.projectId, self.userId) = (id, projectId, userId)
    }
}

/// What can carry reactions and comments besides an issue. One case per server target column
/// (`server/src/targets.rs`).
public enum ReactionTarget: Hashable, Sendable {
    case issue(String)
    case comment(String)
    case projectUpdate(String)
    case initiativeUpdate(String)

    public var column: String {
        switch self {
        case .issue: "issue_id"
        case .comment: "comment_id"
        case .projectUpdate: "project_update_id"
        case .initiativeUpdate: "initiative_update_id"
        }
    }

    public var id: String {
        switch self {
        case .issue(let id), .comment(let id), .projectUpdate(let id), .initiativeUpdate(let id): id
        }
    }
}

/// One person's emoji on an issue, a comment or a project update.
public struct Reaction: Record {
    public static let entity = "reactions"
    public let id: String
    public var emoji: String
    public var userId: String?
    public var target: ReactionTarget
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let emoji = row["emoji"]?.string else { return nil }
        if let i = row["issue_id"]?.string { target = .issue(i) }
        else if let c = row["comment_id"]?.string { target = .comment(c) }
        else if let u = row["project_update_id"]?.string { target = .projectUpdate(u) }
        else if let u = row["initiative_update_id"]?.string { target = .initiativeUpdate(u) }
        else { return nil }
        self.id = id
        self.emoji = emoji
        self.userId = row["user_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// One emoji's reactions on a target, for a reactions row.
public struct ReactionGroup: Hashable, Sendable, Identifiable {
    public var emoji: String
    public var userIds: [String]
    public var mine: Bool
    public var id: String { emoji }
    public var count: Int { userIds.count }
}

/// One line of a project's history tab (`GET /api/projects/{id}/activity`).
public struct ProjectActivity: Decodable, Hashable, Sendable, Identifiable {
    /// created, changed, milestone or update.
    public var kind: String
    public var at: String
    public var actorId: String?
    public var agentId: String?
    public var field: String?
    public var from: JSON?
    public var to: JSON?
    /// milestone: added, renamed, target_date or removed.
    public var action: String?
    public var name: String?
    public var milestoneId: String?
    public var updateId: String?
    public var health: String?

    public var id: String { "\(at)|\(kind)|\(field ?? action ?? updateId ?? "")|\(milestoneId ?? "")" }
    public var date: Date { Dates.parse(at) ?? .distantPast }

    enum CodingKeys: String, CodingKey {
        case kind, at, field, from, to, action, name, health
        case actorId = "actor_id"
        case agentId = "agent_id"
        case milestoneId = "milestone_id"
        case updateId = "update_id"
    }
}

/// "Filter by latest update": when a project's most recent update was posted.
public enum LatestUpdateFilter: Hashable, Sendable {
    /// Posted in the last `days` days.
    case within(days: Int)
    /// No update in the last `days` days (including never).
    case notWithin(days: Int)
    /// Posted on or after this day (`YYYY-MM-DD`, UTC).
    case since(String)
    /// Posted before this day (`YYYY-MM-DD`, UTC), or never.
    case before(String)
    /// No update yet.
    case never

    public var title: String {
        switch self {
        case .within(let d): "Updated in the last \(d == 1 ? "day" : "\(d) days")"
        case .notWithin(let d): "No update in \(d == 1 ? "a day" : "\(d) days")"
        case .since(let day): "Updated since \(day)"
        case .before(let day): "Not updated since \(day)"
        case .never: "Never updated"
        }
    }

    /// The relative choices a menu offers.
    public static let presets: [LatestUpdateFilter] = [.within(days: 7), .within(days: 30), .notWithin(days: 14), .notWithin(days: 30), .never]

    /// Whether a project whose latest update was at `last` (nil: none yet) matches. A day the
    /// filter can't read matches nothing.
    public func matches(_ last: Date?, now: Date) -> Bool {
        func day(_ s: String) -> Date? { Dates.parse(s + "T00:00:00.000Z") }
        switch self {
        case .within(let d): return last.map { $0 >= now.addingTimeInterval(-Double(d) * 86_400) } ?? false
        case .notWithin(let d): return last.map { $0 < now.addingTimeInterval(-Double(d) * 86_400) } ?? true
        case .since(let s):
            guard let start = day(s), let last else { return false }
            return last >= start
        case .before(let s):
            guard let start = day(s) else { return false }
            return last.map { $0 < start } ?? true
        case .never: return last == nil
        }
    }
}
