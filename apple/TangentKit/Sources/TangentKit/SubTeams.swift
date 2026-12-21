import Foundation

/// Sub-teams (`server/src/subteams.rs`, TEAM-18 to TEAM-23): a team nests under a parent, at
/// most five levels deep and never in a loop. The parent's members include every sub-team member,
/// sub-teams follow the parent's cycle schedule (and, when chosen, its workflow and estimates),
/// use the labels and issue templates of every team above them, and a parent's views roll up its
/// sub-teams' issues. Under a private parent a sub-team is restricted (parent members find it
/// and may join) or private (hidden, invite-only).
///
/// The server enforces every rule; the apps use these to offer what can succeed and to preview
/// what nesting will do.
@MainActor public enum SubTeams {
    /// Teams in one chain, the top-level team included.
    public static let maxLevels = 5

    /// Who finds a sub-team of a private parent.
    public enum Access: String, CaseIterable, Sendable {
        case restricted, `private`
        public var title: String { self == .restricted ? "Restricted" : "Private" }
        public var detail: String {
            self == .restricted
                ? "Members of the parent team can find this team and join it."
                : "Only people added to this team can see it."
        }
    }

    /// This policy also applies to the people already on the sub-team.
    public static func isRestricted(_ ws: Workspace, team: Team) -> Bool {
        guard team.isPrivate, team.subteamAccess == Access.restricted.rawValue,
              let parent = team.parentTeamId else { return false }
        return ws.teams[parent]?.isPrivate == true
    }

    /// Whether `team` is a restricted sub-team of a private parent I'm in but not in it myself:
    /// I see the team and may join it, not its issues (until I join).
    public static func isDiscoverable(_ ws: Workspace, team: Team) -> Bool {
        guard let me = ws.me, !me.isGuest, isRestricted(ws, team: team),
              let p = team.parentTeamId else { return false }
        return TeamRules.isMember(ws, team: p) && !TeamRules.isMember(ws, team: team.id)
    }

    /// The sidebar's "Your teams", nested: each team I'm in, followed by its sub-teams I'm in,
    /// indented one level per step down (a sub-team whose parent I'm not in starts at the top).
    public static func sidebarRows(_ ws: Workspace) -> [(team: Team, depth: Int)] {
        tree(TeamRules.sidebarTeams(ws), in: ws)
    }

    /// `teams` ordered as a tree (parents before their sub-teams, siblings by name) with depths.
    public static func tree(_ teams: [Team], in ws: Workspace) -> [(team: Team, depth: Int)] {
        let ids = Set(teams.map(\.id))
        let byParent = Dictionary(grouping: teams) { t in t.parentTeamId.flatMap { ids.contains($0) ? $0 : nil } ?? "" }
        var out: [(team: Team, depth: Int)] = []
        var seen = Set<String>()
        func walk(_ parent: String, _ depth: Int) {
            for t in (byParent[parent] ?? []).sorted(by: { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }) where seen.insert(t.id).inserted {
                out.append((t, depth))
                walk(t.id, depth + 1)
            }
        }
        walk("", 0)
        return out
    }

    /// Why `team` cannot nest under `parent`, or nil when it can (the server's rules).
    public static func refusal(_ ws: Workspace, team: String, parent: String?) -> String? {
        guard let parent else { return nil }
        guard let p = ws.teams[parent], p.isActive else { return "The parent team isn't in use." }
        if parent == team { return "A team can't be its own parent." }
        let above = ws.teamAncestors(parent)
        if above.contains(team) { return "That team is one of this team's sub-teams." }
        if above.count + 1 + ws.teamHeight(team) > maxLevels { return "Teams nest at most \(maxLevels) levels deep." }
        if !TeamRules.manages(ws, team: parent) { return "Only admins and owners of \(p.name) can nest teams under it." }
        return nil
    }

    /// Teams `team` may nest under, by name: in use, not itself or below it, within five levels.
    public static func parentCandidates(_ ws: Workspace, for team: String?) -> [Team] {
        ws.sortedTeams.filter { t in
            guard let team else { return ws.teamAncestors(t.id).count + 1 < maxLevels }
            return refusal(ws, team: team, parent: t.id) == nil || t.id == ws.teams[team]?.parentTeamId
        }
    }

    /// Whether I may re-parent `team`: its owners and admins (MEM-09).
    public static func mayReparent(_ ws: Workspace, team: Team) -> Bool {
        team.isActive && !team.sharedOnly && TeamRules.manages(ws, team: team.id)
    }
}

/// What nesting a team under a parent would do (TEAM-19), as the nest sheet shows it, and the
/// fix-ups chosen there.
public struct NestPreview: Sendable, Equatable {
    public struct StatusRow: Sendable, Equatable, Identifiable {
        public let id: String          // the team's own status
        public let name: String
        public let type: StateType
        public let issues: Int
        /// The parent status it goes to by default, and whether that is not an exact match
        /// (same name and category): a clash the person should look at.
        public let defaultTarget: String
        public let clash: Bool
    }
    public struct LabelClash: Sendable, Equatable, Identifiable {
        public let id: String          // the label being nested
        public let name: String
        public let isGroup: Bool
        public let parentLabel: String // the parent's label of the same name
    }
    public let refusal: String?
    public let statuses: [StatusRow]
    public let labels: [LabelClash]
    /// People who join the parent because they are in the team.
    public let joining: [String]
    public var clashCount: Int { statuses.filter(\.clash).count + labels.count }
}

/// How a label clash is resolved: merged into the parent's label, or renamed.
public enum LabelFix: Sendable, Equatable {
    case merge
    case rename(String)
}

/// The fix-ups chosen in the nest sheet (`nest_plan` on the server).
public struct NestPlan: Sendable, Equatable {
    public var statuses: [String: String] = [:]
    public var labels: [String: LabelFix] = [:]
    public init(statuses: [String: String] = [:], labels: [String: LabelFix] = [:]) {
        self.statuses = statuses
        self.labels = labels
    }
    public var json: JSON {
        var labelRows: [String: JSON] = [:]
        for (id, fix) in labels {
            switch fix {
            case .merge: labelRows[id] = .object(["merge": .bool(true)])
            case .rename(let n): labelRows[id] = .object(["rename": .string(n)])
            }
        }
        return .object(["statuses": .object(statuses.mapValues(JSON.string)), "labels": .object(labelRows)])
    }
}

extension Workspace {
    // MARK: The hierarchy

    /// The teams above `team`, nearest first.
    public func teamAncestors(_ team: String) -> [String] {
        var out: [String] = []
        var cur = teams[team]?.parentTeamId
        while let p = cur, p != team, !out.contains(p), out.count < 32 {
            out.append(p)
            cur = teams[p]?.parentTeamId
        }
        return out
    }

    /// The direct sub-teams of `team` in use, by name.
    public func subTeams(of team: String) -> [Team] {
        allTeamsSorted.filter { $0.parentTeamId == team && $0.isActive }
    }

    /// Every team below `team` (any depth).
    public func teamDescendants(_ team: String) -> Set<String> {
        var found = Set<String>(), queue = [team]
        while let next = queue.popLast() {
            for t in teams.values where t.parentTeamId == next && t.id != team && found.insert(t.id).inserted { queue.append(t.id) }
        }
        return found
    }

    /// `team` and every team below it: what a parent's views roll up (TEAM-21).
    public func teamAndSubTeams(_ team: String) -> Set<String> { teamDescendants(team).union([team]) }

    /// Levels from `team` down to its deepest sub-team (1 without sub-teams).
    public func teamHeight(_ team: String) -> Int {
        1 + (teams.values.filter { $0.parentTeamId == team && $0.id != team }.map { teamHeight($0.id) }.max() ?? 0)
    }

    /// "Engineering › Web": the team's path from the top, for pickers and settings.
    public func teamPath(_ team: String) -> String {
        (teamAncestors(team).reversed() + [team]).compactMap { teams[$0]?.name }.joined(separator: " › ")
    }

    /// Teams whose labels and issue templates `team`'s issues may use: itself and every team above.
    public func teamsLending(to team: String) -> Set<String> { Set(teamAncestors(team)).union([team]) }

    // MARK: The nest flow

    /// What nesting `team` under `parent` would do (the server's `subteams::preview`).
    public func nestPreview(team: String, parent: String, inheritWorkflow: Bool) -> NestPreview {
        let refusal = SubTeams.refusal(self, team: team, parent: parent)
        var rows: [NestPreview.StatusRow] = []
        if inheritWorkflow {
            let mine = teamStates(team).sorted { ($0.position, $0.name) < ($1.position, $1.name) }
            let theirs = teamStates(parent).sorted { ($0.position, $0.name) < ($1.position, $1.name) }
            for s in mine {
                guard let t = defaultStatusTarget(s, in: theirs) else { continue }
                let exact = t.name.lowercased() == s.name.lowercased() && t.type == s.type
                rows.append(.init(id: s.id, name: s.name, type: s.type, issues: issues.values.filter { $0.stateId == s.id }.count, defaultTarget: t.id, clash: !exact))
            }
        }
        let below = teamAndSubTeams(team)
        let above = teamsLending(to: parent)
        let theirLabels = labels.values.filter { $0.teamId.map(above.contains) ?? false }
        let clashes: [NestPreview.LabelClash] = labels.values
            .filter { $0.teamId.map(below.contains) ?? false }
            .sorted { $0.name < $1.name }
            .compactMap { l in
                theirLabels.first { $0.isGroup == l.isGroup && $0.name.lowercased() == l.name.lowercased() }
                    .map { .init(id: l.id, name: l.name, isGroup: l.isGroup, parentLabel: $0.id) }
            }
        let parentMembers = Set(teamMembers.values.filter { $0.teamId == parent }.map(\.userId))
        let joining = teamMembers.values.filter { $0.teamId == team && !parentMembers.contains($0.userId) }.map(\.userId).sorted()
        return NestPreview(refusal: refusal, statuses: rows, labels: clashes, joining: joining)
    }

    /// The server's default: the same name and category, else the same name, else the first of
    /// the category; the Duplicate status goes to the parent's.
    func defaultStatusTarget(_ s: WorkflowState, in theirs: [WorkflowState]) -> WorkflowState? {
        if s.locked { return theirs.first(where: \.locked) }
        let n = s.name.lowercased()
        return theirs.first { !$0.locked && $0.name.lowercased() == n && $0.type == s.type }
            ?? theirs.first { !$0.locked && $0.name.lowercased() == n }
            ?? theirs.first { !$0.locked && $0.type == s.type }
            ?? theirs.first { $0.type == .backlog || $0.type == .unstarted }
            ?? theirs.first
    }

    /// Nest `team` under `parent` (nil un-nests it), applying the chosen fix-ups.
    public func nestTeam(_ team: String, under parent: String?, inheritWorkflow: Bool? = nil, plan: NestPlan = NestPlan()) {
        var fields: Row = ["parent_team_id": .from(parent)]
        if let inheritWorkflow { fields["inherit_workflow"] = .bool(inheritWorkflow) }
        if parent != nil, !(plan.statuses.isEmpty && plan.labels.isEmpty) { fields["nest_plan"] = plan.json }
        updateTeam(team, fields)
    }

    /// Create a sub-team of `parent`: it takes the parent's cycle schedule (and workflow, when
    /// `inheritWorkflow`); the server adds me to the parent if I'm not in it.
    @discardableResult
    public func createSubTeam(key: String, name: String, parent: String, inheritWorkflow: Bool = true, color: String = "#6E79D6") -> String {
        let id = UUID().uuidString.lowercased()
        submit([Mutation(entity: Team.entity, id: id, kind: "create", data: [
            "key": .string(key.uppercased()), "name": .string(name), "color": .string(color),
            "parent_team_id": .string(parent), "inherit_workflow": .bool(inheritWorkflow),
        ])])
        return id
    }
}
