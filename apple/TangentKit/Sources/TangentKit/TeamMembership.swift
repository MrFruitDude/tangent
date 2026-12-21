import Foundation

/// Team membership and team owners (`server/src/teams.rs`): who may join, add, remove and
/// promote people, who edits a team's configuration, and which teams the sidebar, the team
/// directory and Recently deleted list. The server enforces the same rules; the apps use these
/// to offer only actions that can succeed.
@MainActor public enum TeamRules {
    /// Days a deleted team stays restorable (`TEAM_PURGE_DAYS` on the server).
    public static let purgeDays = 30

    /// How many people are in `team`: the memberships in my replica when I have them, else the
    /// count the server keeps on the team (a restricted sub-team I find but am not in).
    public static func memberCount(_ ws: Workspace, team: Team) -> Int {
        let local = ws.teamMembers.values.filter { $0.teamId == team.id }.count
        return local > 0 ? local : (team.memberCount ?? 0)
    }

    /// Workspace admins and the team's owners manage a team.
    public static func manages(_ ws: Workspace, team: String) -> Bool {
        guard let me = ws.me else { return false }
        if me.isAdmin { return true }
        return ws.membership(team: team, user: me.id)?.isOwner == true
    }

    public static func isMember(_ ws: Workspace, team: String) -> Bool {
        guard let meId = ws.meId else { return false }
        return ws.membership(team: team, user: meId) != nil
    }

    /// What a team whose members come from the identity provider says in place of Join and
    /// Leave (SEC-14).
    public static let managedNote = "Managed by your identity provider"

    /// Whether `team`'s members come from the identity provider (a linked directory group while
    /// SCIM is on): nobody joins, leaves or adds people by hand; the server refuses it.
    public static func managedByIdentityProvider(_ team: Team) -> Bool { team.idpGroup != nil }

    /// Whether I may leave `team` myself.
    public static func mayLeave(_ ws: Workspace, team: Team) -> Bool {
        isMember(ws, team: team.id) && !managedByIdentityProvider(team)
    }

    /// Whether I may join `team` on my own. Admins may join private and invite-only teams.
    public static func mayJoin(_ ws: Workspace, team: Team) -> Bool {
        guard let me = ws.me, !me.isGuest, team.isActive, !isMember(ws, team: team.id), !managedByIdentityProvider(team) else { return false }
        if team.isPrivate { return me.isAdmin || (team.joinPolicy != "invite" && SubTeams.isDiscoverable(ws, team: team)) }
        return team.joinPolicy != "invite" || manages(ws, team: team.id)
    }

    /// Joining needs a warning first: an admin adding themselves to a private team (TEAM-15).
    public static func joinNeedsWarning(_ ws: Workspace, team: Team) -> Bool {
        // A restricted sub-team's parent members join it like any open team (SubTeams.swift).
        team.isPrivate && !isMember(ws, team: team.id) && !SubTeams.isDiscoverable(ws, team: team)
    }

    /// Whether I may add other people to `team`.
    public static func mayAddOthers(_ ws: Workspace, team: Team) -> Bool {
        guard let me = ws.me, !me.isGuest, team.isActive, !managedByIdentityProvider(team) else { return false }
        return manages(ws, team: team.id) || (team.membersManage && isMember(ws, team: team.id))
    }

    /// Whether I may remove `member` from the team (leaving is always allowed).
    public static func mayRemove(_ ws: Workspace, team: Team, member: TeamMember) -> Bool {
        guard let me = ws.me, !managedByIdentityProvider(team) else { return false }
        if member.userId == me.id { return true }
        if manages(ws, team: team.id) { return true }
        return !me.isGuest && team.membersManage && isMember(ws, team: team.id) && !member.isOwner
    }

    /// Whether I may change the team's settings and workflow statuses (MEM-11).
    public static func mayConfigure(_ ws: Workspace, team: Team) -> Bool {
        mayEdit(ws, team: team, area: .settings)
    }

    /// Whether I may change one area of the team's configuration (MEM-11): each area is open to
    /// members or kept with owners (workspace admins count as owners).
    public static func mayEdit(_ ws: Workspace, team: Team, area: TeamArea) -> Bool {
        guard team.isActive, !team.sharedOnly else { return false }
        return !area.ownerOnly(team) || manages(ws, team: team.id)
    }

    /// Whether `user` can become an owner: not a guest.
    public static func mayOwn(_ user: User?) -> Bool { user.map { !$0.isGuest } ?? false }

    // MARK: Lists

    /// "Your teams" in the sidebar: teams I belong to that are neither retired nor deleted.
    public static func sidebarTeams(_ ws: Workspace) -> [Team] {
        let mine = ws.myTeamIds
        return ws.sortedTeams.filter { mine.contains($0.id) && $0.isActive }
    }

    /// The team directory: every team I can see that is in use, members' teams first.
    public static func directory(_ ws: Workspace) -> [Team] {
        let mine = ws.myTeamIds
        return ws.sortedTeams.filter(\.isActive).sorted { a, b in
            let (am, bm) = (mine.contains(a.id), mine.contains(b.id))
            return am != bm ? am : a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
        }
    }

    public static func retired(_ ws: Workspace) -> [Team] { ws.allTeamsSorted.filter { $0.retiredAt != nil && $0.deletedAt == nil } }
    public static func recentlyDeleted(_ ws: Workspace) -> [Team] {
        ws.allTeamsSorted.filter { $0.deletedAt != nil }.sorted { ($0.deletedAt ?? .distantPast) > ($1.deletedAt ?? .distantPast) }
    }

    /// When a deleted team is removed for good.
    public static func purgeDate(_ team: Team) -> Date? {
        team.deletedAt.map { $0.addingTimeInterval(TimeInterval(purgeDays) * 86_400) }
    }

    /// The team a page belongs to that the sidebar does not list (browsing a team I am not in).
    public static func browsing(_ ws: Workspace, teamId: String?) -> Team? {
        guard let teamId, let team = ws.teams[teamId], team.isActive else { return nil }
        return sidebarTeams(ws).contains { $0.id == teamId } ? nil : team
    }

    /// Open issues of a team: retiring needs none.
    public static func openIssues(_ ws: Workspace, team: String) -> [Issue] {
        ws.issues.values.filter { i in
            i.teamId == team && i.archivedAt == nil && !(ws.states[i.stateId]?.type.isClosed ?? false)
        }
    }
}

/// The areas of a team's configuration that owners may keep to themselves (MEM-11).
public enum TeamArea: String, CaseIterable, Sendable {
    case settings, labels, templates, views

    /// The team field that holds the choice.
    public var field: String {
        switch self {
        case .settings: "owner_only_config"
        case .labels: "label_management"
        case .templates: "template_management"
        case .views: "view_management"
        }
    }

    public var title: String {
        switch self {
        case .settings: "Settings"
        case .labels: "Labels"
        case .templates: "Templates"
        case .views: "Pinned views"
        }
    }

    public var detail: String {
        switch self {
        case .settings: "Workflow statuses, cycles, triage, recurring issues and the rest of the team's settings."
        case .labels: "Creating, editing and removing the team's labels."
        case .templates: "Creating, editing and removing the team's issue, project and page templates."
        case .views: "Pinning views to the team's page, and editing, reordering or removing the views shared with the team."
        }
    }

    public func ownerOnly(_ team: Team) -> Bool {
        switch self {
        case .settings: team.ownerOnlyConfig
        case .labels: team.labelManagement == "owners"
        case .templates: team.templateManagement == "owners"
        case .views: team.viewManagement == "owners"
        }
    }

    /// The value to write for "only team owners" or "all members".
    public func value(ownerOnly: Bool) -> JSON {
        self == .settings ? .bool(ownerOnly) : .string(ownerOnly ? "owners" : "members")
    }
}

public extension Team {
    /// Neither retired nor deleted.
    var isActive: Bool { retiredAt == nil && deletedAt == nil }
}

// MARK: - The member list of one team (TEAM-26)

/// What a team member row shows and how the list sorts and filters.
public struct TeamMemberRow: Identifiable, Hashable, Sendable {
    public var id: String           // membership id
    public var userId: String
    public var name: String
    public var email: String?
    /// `owner` or `member` in this team.
    public var teamRole: String
    /// The workspace role: owner, admin, member or guest.
    public var workspaceRole: String
    public var joined: Date
    public var isMe: Bool

    /// The member type the filter uses: team owner, guest or member.
    public var type: TeamMemberType {
        if teamRole == "owner" { return .owner }
        return workspaceRole == "guest" ? .guest : .member
    }
}

public enum TeamMemberType: String, CaseIterable, Sendable {
    case owner, member, guest
    public var title: String {
        switch self {
        case .owner: "Owners"
        case .member: "Members"
        case .guest: "Guests"
        }
    }
}

public enum TeamMemberSort: String, CaseIterable, Sendable {
    case name, role, joined
    public var title: String {
        switch self {
        case .name: "Name"
        case .role: "Role"
        case .joined: "Date joined"
        }
    }
}

/// Columns besides the name the list can show.
public enum TeamMemberColumn: String, CaseIterable, Sendable {
    case email, role, workspaceRole, joined
    public var title: String {
        switch self {
        case .email: "Email"
        case .role: "Team role"
        case .workspaceRole: "Workspace role"
        case .joined: "Joined"
        }
    }
    public static let defaults: [TeamMemberColumn] = [.email, .role, .joined]
}

@MainActor public extension TeamRules {
    /// The members of `team`, filtered by type and search, sorted. Ties sort by name.
    static func memberRows(_ ws: Workspace, team: String, sort: TeamMemberSort = .name, types: Set<TeamMemberType> = [],
                           search: String = "") -> [TeamMemberRow] {
        let q = search.trimmingCharacters(in: .whitespaces).lowercased()
        let rows = ws.teamMembers.values.filter { $0.teamId == team }.compactMap { m -> TeamMemberRow? in
            guard let u = ws.users[m.userId] else { return nil }
            return TeamMemberRow(id: m.id, userId: u.id, name: u.name, email: u.email, teamRole: m.role,
                                 workspaceRole: u.role, joined: m.createdAt, isMe: u.id == ws.meId)
        }
        .filter { types.isEmpty || types.contains($0.type) }
        .filter { q.isEmpty || $0.name.lowercased().contains(q) || ($0.email?.lowercased().contains(q) ?? false) }
        let byName: (TeamMemberRow, TeamMemberRow) -> Bool = { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        switch sort {
        case .name: return rows.sorted(by: byName)
        case .role:
            let rank: (TeamMemberRow) -> Int = { [.owner: 0, .member: 1, .guest: 2][$0.type] ?? 3 }
            return rows.sorted { rank($0) != rank($1) ? rank($0) < rank($1) : byName($0, $1) }
        case .joined: return rows.sorted { $0.joined != $1.joined ? $0.joined < $1.joined : byName($0, $1) }
        }
    }

    /// Of `ids` (membership ids), the ones a bulk owner change or removal applies to.
    static func bulkTargets(_ ws: Workspace, team: Team, ids: Set<String>, action: TeamBulkAction) -> [TeamMember] {
        ids.compactMap { ws.teamMembers[$0] }.filter { m in
            switch action {
            case .promote: !m.isOwner && mayOwn(ws.users[m.userId])
            case .demote: m.isOwner
            case .remove: mayRemove(ws, team: team, member: m)
            }
        }
        .sorted { $0.id < $1.id }
    }
}

public enum TeamBulkAction: String, Sendable { case promote, demote, remove }

// MARK: - Writes

extension Workspace {
    public func membership(team: String, user: String) -> TeamMember? {
        teamMembers.values.first { $0.teamId == team && $0.userId == user }
    }

    /// Join a team myself.
    public func joinTeam(_ teamId: String) {
        guard let meId, membership(team: teamId, user: meId) == nil, teams[teamId]?.idpGroup == nil else { return }
        addMembers([meId], to: [teamId])
    }

    /// Leave a team.
    public func leaveTeam(_ teamId: String) {
        guard let meId, let m = membership(team: teamId, user: meId), teams[teamId]?.idpGroup == nil else { return }
        submit([Mutation(entity: TeamMember.entity, id: m.id, kind: "delete")])
    }

    /// Add people to one or several teams in one batch (MEM-23). People already in a team are
    /// skipped. Returns how many memberships were added.
    @discardableResult
    public func addMembers(_ userIds: [String], to teamIds: [String], role: String = "member") -> Int {
        var batch: [Mutation] = []
        for team in teamIds where teams[team] != nil && teams[team]?.idpGroup == nil {
            for user in userIds where membership(team: team, user: user) == nil {
                batch.append(Mutation(entity: TeamMember.entity, id: UUID().uuidString.lowercased(), kind: "create",
                                      data: ["team_id": .string(team), "user_id": .string(user), "role": .string(role)]))
            }
        }
        guard !batch.isEmpty else { return 0 }
        submit(batch)
        // The server stamps `created_at`; show "joined now" until its row arrives.
        for m in batch { patchLocal(entity: TeamMember.entity, id: m.id, ["created_at": .string(Dates.now())]) }
        return batch.count
    }

    /// Remove memberships (by id) in one batch.
    public func removeMemberships(_ ids: [String]) {
        let batch = ids.filter { teamMembers[$0] != nil }.map { Mutation(entity: TeamMember.entity, id: $0, kind: "delete") }
        if !batch.isEmpty { submit(batch) }
    }

    /// Make memberships owners or ordinary members, in one batch.
    public func setTeamRole(_ ids: [String], owner: Bool) {
        let role = owner ? "owner" : "member"
        let batch = ids.filter { teamMembers[$0].map { $0.role != role } ?? false }
            .map { Mutation(entity: TeamMember.entity, id: $0, kind: "update", data: ["role": .string(role)]) }
        if !batch.isEmpty { submit(batch) }
    }

    /// Retire a team (read-only, out of the sidebar) or bring it back.
    public func setTeamRetired(_ teamId: String, _ retired: Bool) {
        updateTeam(teamId, ["retired_at": retired ? .string(Dates.now()) : .null])
    }

    /// Move a team to Recently deleted, or restore it.
    public func setTeamDeleted(_ teamId: String, _ deleted: Bool) {
        updateTeam(teamId, ["deleted_at": deleted ? .string(Dates.now()) : .null])
    }

    /// Cancel a team's open issues (the first canceled status), so it can be retired.
    public func cancelOpenIssues(team teamId: String) {
        guard let canceled = teamStates(teamId).first(where: { $0.type == .canceled }) else { return }
        let batch = TeamRules.openIssues(self, team: teamId).map {
            Mutation(entity: Issue.entity, id: $0.id, kind: "update", data: ["state_id": .string(canceled.id)])
        }
        if !batch.isEmpty { submit(batch) }
    }
}
