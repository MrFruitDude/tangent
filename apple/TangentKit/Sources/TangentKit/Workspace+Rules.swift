import Foundation

// Triage rules, triage responsibility and SLAs (`server/src/rules.rs`). The server runs the
// rules; the apps edit them, warn about clashes, show who is on duty, and read an issue's SLA
// into a risk bucket.

/// What happens when an issue lands in triage with nobody assigned.
public enum TriageDutyMode: String, CaseIterable, Sendable {
    /// Assign it to the people on duty in turn.
    case assign
    /// Notify everyone on duty; assign nobody.
    case alert

    public var title: String { self == .assign ? "Assign in turn" : "Notify everyone on duty" }
}

/// The days business-day SLAs count.
public enum SLAWorkWeek: String, CaseIterable, Sendable {
    case monFri = "mon_fri", sunThu = "sun_thu"
    public var title: String { self == .monFri ? "Monday to Friday" : "Sunday to Thursday" }
}

/// An SLA's state: open ones by how close the deadline is, finished ones by whether they made it.
public enum SLAStatus: String, CaseIterable, Hashable, Sendable {
    case breached, highRisk = "high_risk", mediumRisk = "medium_risk", lowRisk = "low_risk", achieved, failed

    public var title: String {
        switch self {
        case .breached: "Breached"
        case .highRisk: "High risk"
        case .mediumRisk: "Medium risk"
        case .lowRisk: "Low risk"
        case .achieved: "Achieved"
        case .failed: "Failed"
        }
    }

    /// The colour of the SLA icon: it warms as the deadline nears.
    public var color: String {
        switch self {
        case .breached, .failed: "#EB5757"
        case .highRisk: "#F2994A"
        case .mediumRisk: "#F2C94C"
        case .lowRisk: "#8A8F98"
        case .achieved: "#4CB782"
        }
    }

    /// Open SLAs that need attention now (My issues' SLA bucket).
    public var isAtRisk: Bool { self == .breached || self == .highRisk }
}

public enum RuleKind: String, Sendable { case triage, sla }

public enum SLAUnit: String, CaseIterable, Sendable {
    case hours, days, businessDays = "business_days", weeks
    public func title(_ n: Int) -> String {
        switch self {
        case .hours: n == 1 ? "hour" : "hours"
        case .days: n == 1 ? "day" : "days"
        case .businessDays: n == 1 ? "business day" : "business days"
        case .weeks: n == 1 ? "week" : "weeks"
        }
    }
}

public struct SLADuration: Hashable, Sendable {
    public var value: Int
    public var unit: SLAUnit
    public init(_ value: Int, _ unit: SLAUnit) { self.value = value; self.unit = unit }
    public var title: String { "\(value) \(unit.title(value))" }
    public var json: JSON { .object(["value": .from(value), "unit": .string(unit.rawValue)]) }
    /// The windows offered before "Custom…".
    public static let presets: [SLADuration] = [.init(4, .hours), .init(24, .hours), .init(2, .days), .init(3, .businessDays), .init(1, .weeks), .init(2, .weeks)]
}

/// A team's triage or SLA rule. Rules run in `position` order.
public struct TeamRule: Record, Hashable {
    public static let entity = "rules"
    public let id: String
    public var teamId: String
    public var kind: RuleKind
    public var name: String
    public var position: Double
    public var enabled: Bool
    public var filter: ViewFilter
    public var actions: Row

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string, let kind = row["kind"]?.string.flatMap(RuleKind.init(rawValue:)) else { return nil }
        self.id = id
        self.teamId = teamId
        self.kind = kind
        self.name = row["name"]?.string ?? ""
        self.position = row["position"]?.double ?? 0
        self.enabled = row["enabled"]?.bool ?? true
        self.filter = row["filters"].flatMap { try? JSONCoding.decoder.decode(ViewFilter.self, from: JSONCoding.encode($0)) } ?? ViewFilter()
        self.actions = row["actions"]?.object ?? [:]
    }

    /// An SLA rule's window; nil for one that removes the SLA.
    public var slaDuration: SLADuration? {
        guard let d = actions["sla"]?.object, let v = d["value"]?.int, let u = d["unit"]?.string.flatMap(SLAUnit.init(rawValue:)) else { return nil }
        return SLADuration(v, u)
    }
}

/// One stretch of a team's custom triage schedule, set through the API (TRI-13).
public struct TriageShift: Record, Hashable {
    public static let entity = "triage_shifts"
    public let id: String
    public var teamId: String
    public var userId: String
    public var startsAt: Date
    public var endsAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string, let userId = row["user_id"]?.string,
              let s = Dates.parse(row["starts_at"]?.string), let e = Dates.parse(row["ends_at"]?.string) else { return nil }
        self.id = id; self.teamId = teamId; self.userId = userId; self.startsAt = s; self.endsAt = e
    }

    public func covers(_ now: Date) -> Bool { startsAt <= now && now < endsAt }
}

extension Workspace {
    private func ruleId() -> String { UUID().uuidString.lowercased() }

    // MARK: Rules

    var allRules: [String: TeamRule] { indexed("rules", on: [TeamRule.entity]) { rawRows(TeamRule.entity).compactMapValues(TeamRule.init(row:)) } }

    /// A team's rules of one kind, in the order they run.
    public func rules(team teamId: String, kind: RuleKind) -> [TeamRule] {
        allRules.values.filter { $0.teamId == teamId && $0.kind == kind }.sorted { ($0.position, $0.id) < ($1.position, $1.id) }
    }

    public func rule(_ id: String) -> TeamRule? { allRules[id] }

    /// Adds a rule at the end of the team's list.
    @discardableResult
    public func createRule(team teamId: String, kind: RuleKind, name: String, filter: ViewFilter, actions: Row) -> String {
        let id = ruleId()
        let last = rules(team: teamId, kind: kind).last?.position ?? 0
        submit([Mutation(entity: TeamRule.entity, id: id, kind: "create", data: [
            "team_id": .string(teamId), "kind": .string(kind.rawValue), "name": .string(name),
            "position": .number(last + 1), "filters": Self.filterJSON(filter), "actions": .object(actions),
        ])])
        return id
    }

    public func updateRule(_ id: String, name: String? = nil, filter: ViewFilter? = nil, actions: Row? = nil, enabled: Bool? = nil) {
        var data: Row = [:]
        if let name { data["name"] = .string(name) }
        if let filter { data["filters"] = Self.filterJSON(filter) }
        if let actions { data["actions"] = .object(actions) }
        if let enabled { data["enabled"] = .bool(enabled) }
        guard allRules[id] != nil, !data.isEmpty else { return }
        submit([Mutation(entity: TeamRule.entity, id: id, kind: "update", data: data)])
    }

    public func deleteRule(_ id: String) {
        guard allRules[id] != nil else { return }
        submit([Mutation(entity: TeamRule.entity, id: id, kind: "delete", data: [:])])
    }

    /// Moves a rule up (-1) or down (+1) in its list: it takes a position between its new neighbours.
    public func moveRule(_ id: String, by delta: Int) {
        guard let r = allRules[id] else { return }
        let list = rules(team: r.teamId, kind: r.kind)
        guard let i = list.firstIndex(where: { $0.id == id }) else { return }
        let j = i + delta
        guard list.indices.contains(j) else { return }
        let position: Double
        if delta < 0 {
            position = j == 0 ? list[0].position - 1 : (list[j - 1].position + list[j].position) / 2
        } else {
            position = j == list.count - 1 ? list[j].position + 1 : (list[j].position + list[j + 1].position) / 2
        }
        submit([Mutation(entity: TeamRule.entity, id: id, kind: "update", data: ["position": .number(position)])])
    }

    static func filterJSON(_ f: ViewFilter) -> JSON {
        FastJSON.parse(JSONCoding.encode(f)) ?? .object(["match": .string("all"), "conditions": .array([])])
    }

    /// Why a triage rule clashes with another, by rule id: an earlier rule sets the same
    /// property to something else (the earlier one wins when both match), or the rule sends
    /// issues to a team whose rules send them straight back (the chain stops there).
    public func triageRuleConflicts(team teamId: String) -> [String: String] {
        let list = rules(team: teamId, kind: .triage).filter(\.enabled)
        var out: [String: String] = [:]
        for (j, r) in list.enumerated() {
            for i in 0..<j {
                let earlier = list[i]
                if let key = r.actions.keys.sorted().first(where: { $0 != "label_ids" && earlier.actions[$0] != nil && earlier.actions[$0] != r.actions[$0] }) {
                    out[r.id] = "Clashes with “\(ruleTitle(earlier))”: both set the \(Self.actionNoun(key)). The rule higher up wins when both match."
                    break
                }
            }
            if out[r.id] == nil, let to = r.actions["team_id"]?.string, to != teamId,
               rules(team: to, kind: .triage).contains(where: { $0.enabled && $0.actions["team_id"]?.string == teamId }) {
                out[r.id] = "Sends issues to \(teams[to]?.name ?? "another team"), whose rules send them back here. Issues stop after one round trip."
            }
        }
        return out
    }

    static func actionNoun(_ key: String) -> String {
        switch key {
        case "team_id": "team"
        case "state_id": "status"
        case "assignee_id": "assignee"
        case "project_id": "project"
        case "priority": "priority"
        default: key
        }
    }

    /// A rule's name, or what it does when it has none.
    public func ruleTitle(_ r: TeamRule) -> String {
        r.name.isEmpty ? ruleActionsText(r) : r.name
    }

    /// "Set priority to Urgent · Assign to Maya · Add Bug · Move to Apps", or the SLA window.
    public func ruleActionsText(_ r: TeamRule) -> String {
        if r.kind == .sla { return r.slaDuration.map { "SLA of \($0.title)" } ?? "Remove the SLA" }
        var parts: [String] = []
        if let t = r.actions["team_id"]?.string { parts.append("Move to \(teams[t]?.name ?? "another team")") }
        if let s = r.actions["state_id"]?.string { parts.append("Set status to \(states[s]?.name ?? "a status")") }
        if let p = r.actions["priority"]?.int { parts.append("Set priority to \((Priority(rawValue: p) ?? .none).title)") }
        if let u = r.actions["assignee_id"]?.string { parts.append("Assign to \(users[u]?.name ?? "someone")") }
        if let ls = r.actions["label_ids"]?.array?.compactMap(\.string), !ls.isEmpty { parts.append("Add " + ls.compactMap { labels[$0]?.name }.joined(separator: ", ")) }
        if let p = r.actions["project_id"]?.string { parts.append("Add to \(projects[p]?.name ?? "a project")") }
        // AUTO-43: hand off to an agent, with the identity of the teammate assigned on arrival.
        if let d = r.actions["delegate_id"]?.string { parts.append("Delegate to \(users[d]?.name ?? "an agent")") }
        return parts.isEmpty ? "No changes" : parts.joined(separator: " · ")
    }

    // MARK: Triage responsibility

    public func setTriageDutyMode(team teamId: String, _ mode: TriageDutyMode) {
        guard teams[teamId]?.triageDutyMode != mode else { return }
        updateTeam(teamId, ["triage_duty_mode": .string(mode.rawValue)])
    }

    /// The team's custom triage schedule (set through the API), in time order.
    public func triageShifts(team teamId: String) -> [TriageShift] {
        indexed("triageShifts", on: [TriageShift.entity]) { rawRows(TriageShift.entity).compactMapValues(TriageShift.init(row:)) }.values
            .filter { $0.teamId == teamId }.sorted { ($0.startsAt, $0.id) < ($1.startsAt, $1.id) }
    }

    /// Whether someone can take the duty now: an active person in the team who is not away.
    func availableForDuty(_ teamId: String, _ userId: String, now: Date) -> Bool {
        guard let u = users[userId], u.active, !u.isSystem, members(of: teamId).contains(where: { $0.id == userId }) else { return false }
        return u.awayUntil.map { $0 <= now } ?? true
    }

    /// Who is on triage duty now, as the server picks them: the people on a shift that covers
    /// now, else the team's list; people who can't take it are skipped.
    public func onTriageDuty(_ teamId: String, now: Date = Date()) -> [User] {
        let shifts = triageShifts(team: teamId).filter { $0.covers(now) }.map(\.userId)
        let listed = shifts.isEmpty ? (teams[teamId]?.triageOwnerIds ?? []) : shifts
        var seen = Set<String>()
        return listed.filter { seen.insert($0).inserted && availableForDuty(teamId, $0, now: now) }.compactMap { users[$0] }
    }

    /// Who gets the next unassigned triage issue: the person after the last one assigned
    /// (round robin), or nobody when the team only notifies.
    public func nextTriageAssignee(_ teamId: String, now: Date = Date()) -> User? {
        guard teams[teamId]?.triageDutyMode != .alert else { return nil }
        let people = onTriageDuty(teamId, now: now)
        guard !people.isEmpty else { return nil }
        let last = teams[teamId]?.triageRotationLast
        let i = last.flatMap { l in people.firstIndex { $0.id == l } }.map { ($0 + 1) % people.count } ?? 0
        return people[i]
    }

    /// The line the composer shows when a new issue will land in a team's triage (TRI-14).
    public func triageDutyNotice(_ teamId: String, now: Date = Date()) -> String? {
        let people = onTriageDuty(teamId, now: now)
        guard let first = people.first else { return nil }
        if teams[teamId]?.triageDutyMode == .alert {
            return people.count == 1 ? "\(first.name) is on triage duty and will be notified." : "On triage duty: \(people.map(\.name).joined(separator: ", ")). They will be notified."
        }
        let next = nextTriageAssignee(teamId, now: now) ?? first
        return "\(next.name) is on triage duty and will be assigned."
    }

    /// Mark myself away until a time (nil: back now). Triage duty skips me meanwhile.
    public func setAway(until: Date?) {
        guard let me = meId, users[me] != nil else { return }
        submit([Mutation(entity: User.entity, id: me, kind: "update", data: ["away_until": .from(until)])])
    }

    // MARK: SLAs

    public func setSLAEnabled(team teamId: String, _ on: Bool) {
        guard teams[teamId]?.slaEnabled != on else { return }
        updateTeam(teamId, ["sla_enabled": .bool(on)])
    }

    public func setSLAWorkWeek(team teamId: String, _ week: SLAWorkWeek) {
        guard teams[teamId]?.slaWorkWeek != week else { return }
        updateTeam(teamId, ["sla_work_week": .string(week.rawValue)])
    }

    public func setSLAStartsAtCreation(team teamId: String, _ on: Bool) {
        guard teams[teamId]?.slaStartAtCreation != on else { return }
        updateTeam(teamId, ["sla_start_at_creation": .bool(on)])
    }

    /// The issue's SLA state at `now`; nil without an SLA.
    public func slaStatus(_ issue: Issue, now: Date = Date()) -> SLAStatus? {
        guard let breach = issue.slaBreachesAt else { return nil }
        if let type = states[issue.stateId]?.type, type.isClosed {
            let done = issue.completedAt ?? issue.canceledAt ?? issue.updatedAt
            return done <= breach ? .achieved : .failed
        }
        if now >= breach { return .breached }
        if let h = issue.slaHighRiskAt, now >= h { return .highRisk }
        if let m = issue.slaMediumRiskAt, now >= m { return .mediumRisk }
        return .lowRisk
    }

    /// How much of the SLA window has passed (0…1), for the ring icon; 1 once breached or finished.
    public func slaElapsed(_ issue: Issue, now: Date = Date()) -> Double {
        guard let breach = issue.slaBreachesAt else { return 0 }
        if let type = states[issue.stateId]?.type, type.isClosed { return 1 }
        let start = issue.slaStartedAt ?? issue.createdAt
        let span = breach.timeIntervalSince(start)
        guard span > 0 else { return 1 }
        return min(1, max(0, now.timeIntervalSince(start) / span))
    }

    /// Short time left for the row's SLA chip: "3d", "5h", "20m"; "Breached" past the deadline,
    /// and "Achieved" or "Failed" once finished.
    public func slaShortText(_ issue: Issue, now: Date = Date()) -> String? {
        guard let status = slaStatus(issue, now: now), let breach = issue.slaBreachesAt else { return nil }
        switch status {
        case .breached, .achieved, .failed: return status.title
        default:
            let left = breach.timeIntervalSince(now)
            if left >= 86_400 { return "\(Int(left / 86_400))d" }
            if left >= 3_600 { return "\(Int(left / 3_600))h" }
            return "\(max(1, Int(left / 60)))m"
        }
    }

    /// "High risk · breaches Dec 10, 10:00 AM" for tooltips and the issue's SLA property.
    public func slaDescription(_ issue: Issue, now: Date = Date()) -> String? {
        guard let status = slaStatus(issue, now: now), let breach = issue.slaBreachesAt else { return nil }
        let when = breach.formatted(date: .abbreviated, time: .shortened)
        let manual = issue.slaRuleId == "manual" ? " (set by hand)" : ""
        switch status {
        case .breached: return "Breached \(when)\(manual)"
        case .achieved: return "Achieved, deadline was \(when)"
        case .failed: return "Failed, deadline was \(when)"
        default: return "\(status.title) · breaches \(when)\(manual)"
        }
    }

    /// Apply a deadline by hand; it replaces the due date (the two exclude each other).
    public func setManualSLA(_ issueId: String, breachesAt: Date) {
        guard issues[issueId] != nil else { return }
        updateIssues([issueId], ["sla_breaches_at": .from(breachesAt)])
    }

    /// Remove an issue's SLA by hand; rules leave it off from then on.
    public func removeSLA(_ issueId: String) {
        guard issues[issueId]?.slaBreachesAt != nil else { return }
        updateIssues([issueId], ["sla_breaches_at": .null])
    }
}
