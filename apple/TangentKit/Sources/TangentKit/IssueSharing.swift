import Foundation

/// Sharing single issues with people outside their team (TEAM-17, MEM-15;
/// `server/src/issue_sharing.rs`). A team's owners choose who may share (`Team.issueSharing`:
/// off, owners or members); a share gives one person the issue and its sub-issue tree. People
/// an issue is shared with get it with its project, cycle and milestone left out
/// (`isSharedWithMe`), and their team row only names the team (`Team.sharedOnly`).
public struct IssueShare: Identifiable, Hashable, Sendable {
    public static let entity = "issue_shares"
    public let id: String
    public var issueId: String
    public var userId: String
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let issue = row["issue_id"]?.string, let user = row["user_id"]?.string else { return nil }
        self.id = id
        self.issueId = issue
        self.userId = user
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// Who may share a team's issues.
public enum IssueSharingMode: String, CaseIterable, Sendable {
    case off, owners, members
    public var title: String {
        switch self {
        case .off: "Nobody"
        case .owners: "Only team owners"
        case .members: "All members"
        }
    }
}

@MainActor public enum IssueSharingRules {
    /// Whether I may share `issue` (and remove its shares): someone who sees the team, as the
    /// team's sharing setting allows. Guests and people it is shared with never share.
    public static func mayShare(_ ws: Workspace, issue: Issue) -> Bool {
        guard let me = ws.me, !me.isGuest, let team = ws.teams[issue.teamId], team.isActive, !team.sharedOnly,
              !ws.isSharedWithMe(issue.id) else { return false }
        switch IssueSharingMode(rawValue: team.issueSharing) ?? .off {
        case .off: return false
        case .owners: return TeamRules.manages(ws, team: team.id)
        case .members: return TeamRules.isMember(ws, team: team.id) || TeamRules.manages(ws, team: team.id)
        }
    }

    /// Why sharing is not offered on `issue`, for the sheet's empty state.
    public static func refusal(_ ws: Workspace, issue: Issue) -> String? {
        guard !mayShare(ws, issue: issue) else { return nil }
        guard let team = ws.teams[issue.teamId] else { return "This issue's team is not available." }
        if ws.isSharedWithMe(issue.id) { return "This issue was shared with you, so you can't share it again." }
        switch IssueSharingMode(rawValue: team.issueSharing) ?? .off {
        case .off: return "\(team.name) doesn't allow sharing issues with people outside the team. Team owners can turn it on in the team's settings."
        case .owners: return "Only \(team.name)'s owners can share its issues."
        case .members: return "Join \(team.name) to share its issues."
        }
    }

    /// Whether the app offers actions that change where `ids` sit or what hangs off them: new or
    /// attached sub-issues, relations, a related or duplicate issue, moving to a team, project,
    /// milestone or cycle, a parent, converting, archiving, deleting, making recurring. People an
    /// issue reached only through a share view it, comment and edit its own fields; the server
    /// refuses everything else (`issue_sharing.rs`, `SHARED_WRITABLE`), so none of it is offered
    /// when any of `ids` is shared-only for me.
    public static func mayRestructure(_ ws: Workspace, _ ids: [String]) -> Bool {
        !ids.isEmpty && !ids.contains(where: ws.isSharedWithMe)
    }

    /// The issue fields people an issue is shared with may change (server `SHARED_WRITABLE`).
    public static let recipientFields: Set<String> = ["title", "description", "state_id", "priority", "assignee_id", "estimate",
                                                      "due_date", "label_ids", "sort_order", "priority_sort_order"]

    /// People `issue` can be shared with: active people who cannot see its team (outside a
    /// private team, or guests outside the team), not already shared with, by name.
    public static func candidates(_ ws: Workspace, issue: Issue) -> [User] {
        guard let team = ws.teams[issue.teamId] else { return [] }
        let members = Set(ws.teamMembers.values.filter { $0.teamId == team.id }.map(\.userId))
        let already = Set(ws.issueShares(of: issue.id).map(\.userId))
        return ws.users.values.filter { u in
            u.kind == "person" && u.active && !members.contains(u.id) && !already.contains(u.id) && (team.isPrivate || u.isGuest)
        }
        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }
}

extension Workspace {
    /// Every share this replica holds: all of a team's shares for people who see it, my own for
    /// issues shared with me.
    public var issueShares: [IssueShare] {
        indexed("issueShares", on: [IssueShare.entity]) { rawRows(IssueShare.entity).values.compactMap(IssueShare.init(row:)) }
    }

    /// The direct shares of one issue, oldest first.
    public func issueShares(of issueId: String) -> [IssueShare] {
        let byIssue: [String: [IssueShare]] = indexed("sharesByIssue") {
            Dictionary(grouping: issueShares, by: \.issueId)
        }
        return (byIssue[issueId] ?? []).sorted { $0.createdAt != $1.createdAt ? $0.createdAt < $1.createdAt : $0.id < $1.id }
    }

    /// The people `issueId` is shared with, through its own shares or a parent's, with the
    /// issue each share sits on.
    public func sharedWith(_ issueId: String) -> [(user: String, via: String)] {
        var out: [(String, String)] = []
        var seen = Set<String>()
        var at: String? = issueId
        var depth = 0
        while let id = at, depth < 64 {
            for s in issueShares(of: id) where seen.insert(s.userId).inserted { out.append((s.userId, id)) }
            at = issues[id]?.parentId
            depth += 1
        }
        return out
    }

    /// Whether `issueId` reached me only because it was shared with me (TEAM-17).
    public func isSharedWithMe(_ issueId: String) -> Bool {
        rawRow(Issue.entity, issueId)?["shared_only"]?.bool == true
    }

    /// The issues shared with me (My issues › Shared).
    public var sharedWithMeIds: [String] {
        issues.keys.filter(isSharedWithMe).sorted()
    }

    /// Share `issueId` with people, in one batch. Returns how many shares were added.
    @discardableResult
    public func shareIssue(_ issueId: String, with userIds: [String]) -> Int {
        let already = Set(issueShares(of: issueId).map(\.userId))
        let batch = userIds.filter { !already.contains($0) }.map {
            Mutation(entity: IssueShare.entity, id: UUID().uuidString.lowercased(), kind: "create",
                     data: ["issue_id": .string(issueId), "user_id": .string($0)])
        }
        guard !batch.isEmpty else { return 0 }
        submit(batch)
        for m in batch { patchLocal(entity: IssueShare.entity, id: m.id, ["creator_id": .from(meId), "created_at": .string(Dates.now())]) }
        return batch.count
    }

    /// Stop sharing (by share id).
    public func unshareIssue(_ shareIds: [String]) {
        let batch = shareIds.map { Mutation(entity: IssueShare.entity, id: $0, kind: "delete") }
        if !batch.isEmpty { submit(batch) }
    }
}
