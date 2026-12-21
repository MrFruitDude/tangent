import Foundation

/// Relations, milestones, project resources and labels, favorites, reply threads and team
/// membership. Rules the server enforces are in `docs/sync-protocol.md`.
extension Workspace {
    func makeId() -> String { UUID().uuidString.lowercased() }
    var stamp: JSON { .string(Dates.now()) }

    // MARK: Relations

    /// How one issue relates to others, read from both ends of each relation.
    public struct IssueLinks: Equatable, Sendable {
        public var blocking: [IssueRelation] = []
        public var blockedBy: [IssueRelation] = []
        public var related: [IssueRelation] = []
        /// This issue is a duplicate of these.
        public var duplicateOf: [IssueRelation] = []
        /// These are duplicates of this issue.
        public var duplicates: [IssueRelation] = []

        public var isEmpty: Bool { blocking.isEmpty && blockedBy.isEmpty && related.isEmpty && duplicateOf.isEmpty && duplicates.isEmpty }
    }

    public func links(of issueId: String) -> IssueLinks {
        var out = IssueLinks()
        for r in relations.values.sorted(by: { $0.createdAt < $1.createdAt }) {
            let mine = r.issueId == issueId, theirs = r.relatedIssueId == issueId
            guard mine || theirs else { continue }
            switch r.type {
            case .blocks: if mine { out.blocking.append(r) } else { out.blockedBy.append(r) }
            case .related: out.related.append(r)
            case .duplicate: if mine { out.duplicateOf.append(r) } else { out.duplicates.append(r) }
            }
        }
        return out
    }

    /// The issue at the other end of a relation.
    public func other(_ r: IssueRelation, from issueId: String) -> Issue? {
        issues[r.issueId == issueId ? r.relatedIssueId : r.issueId]
    }

    /// Blocked: another issue that is still open blocks it.
    public func isBlocked(_ issueId: String) -> Bool {
        relations.values.contains { r in
            r.type == .blocks && r.relatedIssueId == issueId
                && issues[r.issueId].map { states[$0.stateId]?.type.isClosed == false } == true
        }
    }

    /// Blocking: still open itself, and it blocks another issue that is still open.
    public func isBlocking(_ issueId: String) -> Bool {
        guard let me = issues[issueId], states[me.stateId]?.type.isClosed == false else { return false }
        return relations.values.contains { r in
            r.type == .blocks && r.issueId == issueId
                && issues[r.relatedIssueId].map { states[$0.stateId]?.type.isClosed == false } == true
        }
    }

    /// `from` blocks / relates to / duplicates `to`. Nil when it already exists or would link an issue to itself.
    @discardableResult
    public func addRelation(_ type: RelationType, from: String, to: String) -> String? {
        guard from != to, issues[from] != nil, issues[to] != nil else { return nil }
        let exists = relations.values.contains { r in
            r.type == type && ((r.issueId == from && r.relatedIssueId == to) || (type == .related && r.issueId == to && r.relatedIssueId == from))
        }
        guard !exists else { return nil }
        let id = makeId()
        submit([Mutation(entity: IssueRelation.entity, id: id, kind: "create",
                         data: ["issue_id": .string(from), "related_issue_id": .string(to), "type": .string(type.rawValue)])])
        patchLocal(entity: IssueRelation.entity, id: id, ["created_at": stamp, "creator_id": .from(meId)])
        return id
    }

    public func removeRelation(_ id: String) {
        guard relations[id] != nil else { return }
        submit([Mutation(entity: IssueRelation.entity, id: id, kind: "delete")])
    }

    // MARK: Milestones

    public func milestones(of projectId: String) -> [Milestone] {
        milestones.values.filter { $0.projectId == projectId }.sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    /// Done / all issues in a milestone (canceled ones don't count).
    public func milestoneProgress(_ id: String) -> (done: Int, total: Int) {
        let list = issues.values.filter { $0.milestoneId == id && states[$0.stateId]?.type != .canceled }
        return (list.filter { states[$0.stateId]?.type == .completed }.count, list.count)
    }

    @discardableResult
    public func createMilestone(projectId: String, name: String, targetDate: String? = nil, description: String? = nil) -> String {
        let id = makeId()
        var data: Row = ["project_id": .string(projectId), "name": .string(name),
                         "sort_order": .number((milestones(of: projectId).map(\.sortOrder).max() ?? 0) + 1)]
        if let targetDate { data["target_date"] = .string(targetDate) }
        if let description { data["description"] = .string(description) }
        submit([Mutation(entity: Milestone.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Milestone.entity, id: id, ["created_at": stamp])
        return id
    }

    /// `name`, `description`, `target_date` or `sort_order`.
    public func updateMilestone(_ id: String, _ fields: Row) {
        guard milestones[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Milestone.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteMilestone(_ id: String) {
        guard milestones[id] != nil else { return }
        submit([Mutation(entity: Milestone.entity, id: id, kind: "delete")])
    }

    /// Put issues into a milestone (or none). An issue outside the milestone's project joins
    /// the project in the same write, as the server requires.
    public func setMilestone(_ ids: [String], _ milestoneId: String?) {
        guard let milestoneId else { updateIssues(ids, ["milestone_id": .null]); return }
        guard let m = milestones[milestoneId] else { return }
        let muts = ids.compactMap { id -> Mutation? in
            guard let issue = issues[id] else { return nil }
            var data: Row = ["milestone_id": .string(milestoneId)]
            if issue.projectId != m.projectId { data["project_id"] = .string(m.projectId) }
            return Mutation(entity: Issue.entity, id: id, kind: "update", data: data)
        }
        if !muts.isEmpty { submit(muts) }
    }

    // MARK: Project resources and labels

    public func links(ofProject projectId: String) -> [ProjectLink] {
        projectLinks.values.filter { $0.projectId == projectId }.sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    /// An initiative's resource links (INIT-11).
    public func links(ofInitiative initiativeId: String) -> [ProjectLink] {
        projectLinks.values.filter { $0.initiativeId == initiativeId }.sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    @discardableResult
    public func addInitiativeLink(initiativeId: String, url: String, label: String? = nil) -> String {
        let id = makeId()
        var data: Row = ["initiative_id": .string(initiativeId), "url": .string(url),
                         "sort_order": .number((links(ofInitiative: initiativeId).map(\.sortOrder).max() ?? 0) + 1)]
        if let label, !label.isEmpty { data["label"] = .string(label) }
        submit([Mutation(entity: ProjectLink.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ProjectLink.entity, id: id, ["created_at": stamp])
        return id
    }

    @discardableResult
    public func addProjectLink(projectId: String, url: String, label: String? = nil) -> String {
        let id = makeId()
        var data: Row = ["project_id": .string(projectId), "url": .string(url),
                         "sort_order": .number((links(ofProject: projectId).map(\.sortOrder).max() ?? 0) + 1)]
        if let label, !label.isEmpty { data["label"] = .string(label) }
        submit([Mutation(entity: ProjectLink.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ProjectLink.entity, id: id, ["created_at": stamp])
        return id
    }

    public func updateProjectLink(_ id: String, _ fields: Row) {
        guard projectLinks[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: ProjectLink.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteProjectLink(_ id: String) {
        guard projectLinks[id] != nil else { return }
        submit([Mutation(entity: ProjectLink.entity, id: id, kind: "delete")])
    }

    public var sortedProjectLabels: [ProjectLabel] {
        projectLabels.values.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }


    public func toggleProjectLabel(_ projectId: String, _ labelId: String) {
        guard let ids = projects[projectId]?.labelIds else { return }
        updateProject(projectId, ["label_ids": .array(projectLabelIds(afterToggling: labelId, in: ids).map(JSON.string))])
    }

    // MARK: Favorites

    /// My favorites in sidebar order, leaving out ones whose target this device doesn't have.
    public var myFavorites: [Favorite] {
        favorites.values
            .filter { $0.userId == meId && favoriteTargetExists($0) }
            .sorted { ($0.sortOrder, $0.createdAt) < ($1.sortOrder, $1.createdAt) }
    }

    func favoriteTargetExists(_ f: Favorite) -> Bool {
        switch f.kind {
        case .issue: issues[f.targetId] != nil
        case .project: projects[f.targetId].map { $0.deletedAt == nil } ?? false
        case .view: views[f.targetId] != nil
        case .cycle: cycles[f.targetId] != nil
        case .team: teams[f.targetId] != nil
        case .label: labels[f.targetId] != nil || projectLabels[f.targetId] != nil
        case .customer: rawRow(Customer.entity, f.targetId) != nil
        case .page:
            switch FavoritePage(targetId: f.targetId) {
            case .team(let id, _)?: teams[id] != nil
            case .workspace?: true
            case nil: false
            }
        case .folder: true
        case .document: documents[f.targetId] != nil
        case .initiative: initiatives[f.targetId] != nil
        case .dashboard: rawRow(Dashboard.entity, f.targetId) != nil
        case .release: rawRow(Release.entity, f.targetId) != nil
        case .pullRequest: rawRow(PullRequest.entity, f.targetId) != nil
        }
    }

    public func favorite(_ kind: FavoriteKind, _ targetId: String) -> Favorite? {
        favorites.values.first { $0.userId == meId && $0.kind == kind && $0.targetId == targetId }
    }

    public func toggleFavorite(_ kind: FavoriteKind, _ targetId: String) {
        if let f = favorite(kind, targetId) {
            submit([Mutation(entity: Favorite.entity, id: f.id, kind: "delete")])
        } else {
            let id = makeId()
            let order = (myFavorites.map(\.sortOrder).max() ?? 0) + 1
            submit([Mutation(entity: Favorite.entity, id: id, kind: "create",
                             data: ["kind": .string(kind.rawValue), "target_id": .string(targetId), "sort_order": .number(order)])])
            patchLocal(entity: Favorite.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        }
    }

    /// Moves a favorite to `index` among its siblings (the top level, or its folder).
    public func moveFavorite(_ id: String, to index: Int) {
        guard let moving = favorites[id] else { return }
        var list = myFavorites.filter { $0.folderId == moving.folderId }
        guard let from = list.firstIndex(where: { $0.id == id }) else { return }
        let f = list.remove(at: from)
        let i = max(0, min(index, list.count))
        let before = i > 0 ? list[i - 1].sortOrder : (list.first?.sortOrder ?? 1) - 1
        let after = i < list.count ? list[i].sortOrder : before + 2
        submit([Mutation(entity: Favorite.entity, id: f.id, kind: "update", data: ["sort_order": .number((before + after) / 2)])])
    }

    // MARK: Reply threads

    /// Top-level comments of an issue, oldest first.
    public func topLevelComments(_ issueId: String) -> [Comment] {
        comments.values.filter { $0.issueId == issueId && $0.parentId == nil }.sorted { $0.createdAt < $1.createdAt }
    }

    public func replies(to commentId: String) -> [Comment] {
        comments.values.filter { $0.parentId == commentId }.sorted { $0.createdAt < $1.createdAt }
    }

    /// Replies to a thread (`commentId` may be a reply: it answers the reply's thread).
    @discardableResult
    public func reply(to commentId: String, body: String) -> String? {
        guard let c = comments[commentId] else { return nil }
        let root = c.parentId ?? c.id
        let id = makeId()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create",
                         data: c.targetField.merging(["body": .string(body), "parent_id": .string(root)]) { $1 })])
        patchLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    public func followsThread(_ commentId: String) -> Bool {
        let root = comments[commentId]?.parentId ?? commentId
        return threadSubscriptions.values.contains { $0.commentId == root && $0.userId == meId }
    }

    public func toggleThreadFollow(_ commentId: String) {
        let root = comments[commentId]?.parentId ?? commentId
        if let s = threadSubscriptions.values.first(where: { $0.commentId == root && $0.userId == meId }) {
            submit([Mutation(entity: ThreadSubscription.entity, id: s.id, kind: "delete")])
        } else {
            let id = makeId()
            submit([Mutation(entity: ThreadSubscription.entity, id: id, kind: "create", data: ["comment_id": .string(root)])])
            patchLocal(entity: ThreadSubscription.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        }
    }

    // MARK: Teams and people

    public func members(of teamId: String) -> [User] {
        teamMembers.values.filter { $0.teamId == teamId }.compactMap { users[$0.userId] }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Teams I'm a member of. Before the server sent memberships (older servers), all teams.
    public var myTeamIds: Set<String> {
        guard let meId, !teamMembers.isEmpty else { return Set(teams.keys) }
        return Set(teamMembers.values.filter { $0.userId == meId }.map(\.teamId))
    }
}
