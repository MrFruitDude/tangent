import Foundation

// Initiatives: the overview's three lists, creating and editing one, the projects it tracks, its
// updates (owner-only unless the workspace lets everyone post), and discussion threads on projects
// and initiatives that anyone can resolve. The server checks every rule again
// (server/src/initiatives.rs); these only keep the UI from offering what it would refuse.

extension Workspace {
    // MARK: Lists

    /// Initiatives in one of the overview's lists: by priority (urgent first, none last), then
    /// manual order. Completed: most recently closed first.
    public func initiatives(in section: InitiativeSection) -> [Initiative] {
        let all = initiatives.values.filter { $0.status.section == section }
        if section == .completed {
            return all.sorted { ($0.completedAt ?? $0.canceledAt ?? $0.createdAt) > ($1.completedAt ?? $1.canceledAt ?? $1.createdAt) }
        }
        return all.sorted { ($0.priority.rank, -$0.sortOrder, $0.name) < ($1.priority.rank, -$1.sortOrder, $1.name) }
    }

    /// The overview's lists with what is in each, empty ones included.
    public var initiativeSections: [(section: InitiativeSection, items: [Initiative])] {
        InitiativeSection.allCases.map { ($0, initiatives(in: $0)) }
    }

    /// Initiatives a parent can be picked from when creating or moving `id`: every other one that
    /// is not inside it.
    public func parentCandidates(forInitiative id: String?) -> [Initiative] {
        var blocked = Set<String>()
        if let id {
            blocked.insert(id)
            var queue = [id]
            while let next = queue.popLast() {
                for i in initiatives.values where i.parentId == next && blocked.insert(i.id).inserted { queue.append(i.id) }
            }
        }
        return initiatives.values.filter { !blocked.contains($0.id) }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    // MARK: Create and edit

    /// Creates an initiative; the server numbers it (`I-<n>`) and makes the creator its owner
    /// unless `ownerId` names someone else.
    @discardableResult
    public func createInitiative(name: String, description: String = "", status: InitiativeStatus = .planned, priority: Priority = .none,
                                 ownerId: String?? = .none, leadTeamId: String? = nil, targetDate: String? = nil,
                                 targetResolution: DateResolution = .day, parentId: String? = nil) -> String? {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return nil }
        let id = makeId()
        var data: Row = ["name": .string(name), "description": .string(description), "status": .string(status.rawValue), "priority": .from(priority.rawValue),
                         "owner_id": .from(ownerId ?? meId)]   // left out: me; nil: no owner
        if let leadTeamId { data["lead_team_id"] = .string(leadTeamId) }
        if let targetDate {
            data["target_date"] = .string(targetDate)
            data["target_date_resolution"] = .string(targetResolution.rawValue)
        }
        if let parentId, initiatives[parentId] != nil { data["parent_id"] = .string(parentId) }
        let maxOrder = initiatives.values.map(\.sortOrder).max() ?? 0
        data["sort_order"] = .number(maxOrder + 1)
        submit([Mutation(entity: Initiative.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Initiative.entity, id: id, ["creator_id": .from(meId), "created_at": stamp])
        return id
    }

    public func updateInitiative(_ id: String, _ fields: Row) {
        guard initiatives[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Initiative.entity, id: id, kind: "update", data: fields)])
    }

    public func setInitiativeStatus(_ id: String, _ status: InitiativeStatus) { updateInitiative(id, ["status": .string(status.rawValue)]) }
    public func setInitiativePriority(_ id: String, _ p: Priority) { updateInitiative(id, ["priority": .from(p.rawValue)]) }
    public func setInitiativeOwner(_ id: String, _ userId: String?) { updateInitiative(id, ["owner_id": .from(userId)]) }
    public func setInitiativeLeadTeam(_ id: String, _ teamId: String?) { updateInitiative(id, ["lead_team_id": .from(teamId)]) }
    public func setInitiativeTarget(_ id: String, day: String?, resolution: DateResolution = .day) {
        updateInitiative(id, day.map { ["target_date": .string($0), "target_date_resolution": .string(resolution.rawValue)] } ?? ["target_date": .null])
    }

    public func archiveInitiative(_ id: String) {
        updateInitiative(id, ["archived_at": .string(Dates.now())])
    }

    public func deleteInitiative(_ id: String) {
        updateInitiative(id, ["deleted_at": .string(Dates.now())])
    }

    public func daysUntilPurge(_ i: Initiative, now: Date = Date()) -> Int {
        guard let at = i.deletedAt else { return Self.trashDays }
        return max(0, Int((Double(Self.trashDays) + at.timeIntervalSince(now) / 86_400).rounded(.up)))
    }

    public func restoreInitiative(_ id: String) {
        guard let i = inactiveInitiatives[id], daysUntilPurge(i) > 0 else { return }
        submit([Mutation(entity: Initiative.entity, id: id, kind: "update", data: ["archived_at": .null, "deleted_at": .null])])
    }

    /// Lead team first, otherwise the visible linked projects' teams. Workspace-wide
    /// initiatives without a team can be recovered from any accessible archive.
    public func inactiveInitiatives(team: String, deleted: Bool) -> [Initiative] {
        let teams: [String: Set<String>] = indexed("initiativeProjectTeams") {
            var result: [String: Set<String>] = [:]
            for link in initiativeProjects.values {
                if let project = projects[link.projectId] {
                    result[link.initiativeId, default: []].formUnion(project.teamIds)
                }
            }
            return result
        }
        return inactiveInitiatives.values.filter { i in
            guard (i.deletedAt != nil) == deleted else { return false }
            if let lead = i.leadTeamId { return team == lead }
            guard let set = teams[i.id], !set.isEmpty else { return true }
            return set.contains(team)
        }.sorted { ($0.deletedAt ?? $0.archivedAt ?? .distantPast) > ($1.deletedAt ?? $1.archivedAt ?? .distantPast) }
    }

    /// People who may own an initiative: members, not guests or integration actors.
    public var initiativeOwnerCandidates: [User] { sortedUsers.filter { !$0.isGuest && $0.active } }

    // MARK: Projects

    /// The projects an initiative tracks, in its order (deleted ones left out).
    public func projects(inInitiative id: String) -> [Project] {
        initiativeProjects.values.filter { $0.initiativeId == id }.sorted { $0.sortOrder < $1.sortOrder }
            .compactMap { projects[$0.projectId] }.filter { $0.deletedAt == nil }
    }

    /// The initiatives a project belongs to.
    public func initiatives(forProject projectId: String) -> [Initiative] {
        initiativeProjects.values.filter { $0.projectId == projectId }.compactMap { initiatives[$0.initiativeId] }.sorted { $0.name < $1.name }
    }

    /// Projects that can still be added to an initiative.
    public func projectCandidates(forInitiative id: String) -> [Project] {
        let inIt = Set(initiativeProjects.values.filter { $0.initiativeId == id }.map(\.projectId))
        return projects.values.filter { $0.isLive && !inIt.contains($0.id) }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    @discardableResult
    public func addProject(_ projectId: String, toInitiative id: String) -> String? {
        guard initiatives[id] != nil, projects[projectId]?.isLive == true,
              !initiativeProjects.values.contains(where: { $0.initiativeId == id && $0.projectId == projectId }) else { return nil }
        let linkId = makeId()
        let order = (initiativeProjects.values.filter { $0.initiativeId == id }.map(\.sortOrder).max() ?? 0) + 1
        submit([Mutation(entity: InitiativeProject.entity, id: linkId, kind: "create",
                         data: ["initiative_id": .string(id), "project_id": .string(projectId), "sort_order": .number(order)])])
        return linkId
    }

    public func removeProject(_ projectId: String, fromInitiative id: String) {
        guard let link = initiativeProjects.values.first(where: { $0.initiativeId == id && $0.projectId == projectId }) else { return }
        submit([Mutation(entity: InitiativeProject.entity, id: link.id, kind: "delete")])
    }

    /// Counts of an initiative's projects by their latest health (no update yet counts as none).
    public func projectHealthCounts(inInitiative id: String) -> [ProjectHealth?: Int] {
        var out: [ProjectHealth?: Int] = [:]
        for p in projects(inInitiative: id) where p.status == .started { out[p.health, default: 0] += 1 }
        return out
    }

    // MARK: Updates

    /// An initiative's updates, newest first.
    public func initiativeUpdates(for id: String) -> [InitiativeUpdate] {
        initiativeUpdates.values.filter { $0.initiativeId == id }.sorted { $0.createdAt > $1.createdAt }
    }

    public func latestInitiativeUpdate(_ id: String) -> InitiativeUpdate? { initiativeUpdates(for: id).first }

    /// The owner posts updates; anyone may once the workspace allows it. Guests never.
    public func canPostUpdate(on id: String, settings: InitiativeSettings) -> Bool {
        guard let i = initiatives[id], let me, !me.isGuest else { return false }
        return settings.updatesByAnyone || i.ownerId == me.id
    }

    @discardableResult
    public func postInitiativeUpdate(_ id: String, health: ProjectHealth, body: String) -> String? {
        guard initiatives[id] != nil else { return nil }
        let uid = makeId()
        submit([Mutation(entity: InitiativeUpdate.entity, id: uid, kind: "create",
                         data: ["initiative_id": .string(id), "health": .string(health.rawValue), "body": .string(body)])])
        patchLocal(entity: InitiativeUpdate.entity, id: uid, ["user_id": .from(meId), "created_at": stamp])
        // The list's health column follows at once; the server's row confirms it.
        overwriteLocal(entity: Initiative.entity, id: id, ["health": .string(health.rawValue), "last_update_at": stamp])
        return uid
    }

    public func canEdit(_ u: InitiativeUpdate) -> Bool { u.userId != nil && u.userId == meId }
    public func canDelete(_ u: InitiativeUpdate) -> Bool { canEdit(u) || me?.isAdmin == true }

    public func editInitiativeUpdate(_ id: String, health: ProjectHealth? = nil, body: String? = nil) {
        guard let u = initiativeUpdates[id], canEdit(u) else { return }
        var data: Row = [:]
        if let health, health != u.health { data["health"] = .string(health.rawValue) }
        if let body, body != u.body { data["body"] = .string(body) }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: InitiativeUpdate.entity, id: id, kind: "update", data: data)])
        patchLocal(entity: InitiativeUpdate.entity, id: id, ["edited_at": stamp])
    }

    public func deleteInitiativeUpdate(_ id: String) {
        guard let u = initiativeUpdates[id], canDelete(u) else { return }
        submit([Mutation(entity: InitiativeUpdate.entity, id: id, kind: "delete")])
    }

    /// Top-level comments on an initiative update, oldest first.
    public func initiativeUpdateComments(_ updateId: String) -> [Comment] {
        comments.values.filter { $0.initiativeUpdateId == updateId && $0.parentId == nil }.sorted { $0.createdAt < $1.createdAt }
    }

    @discardableResult
    public func commentOnInitiativeUpdate(_ updateId: String, body: String) -> String? {
        guard initiativeUpdates[updateId] != nil, !body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        let id = makeId()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create", data: ["initiative_update_id": .string(updateId), "body": .string(body)])])
        patchLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    // MARK: Discussions (project and initiative activity)

    /// Where a discussion thread lives.
    public enum DiscussionTarget: Hashable, Sendable {
        case project(String)
        case initiative(String)

        var field: Row {
            switch self {
            case .project(let id): ["project_id": .string(id)]
            case .initiative(let id): ["initiative_id": .string(id)]
            }
        }
    }

    /// Threads (top-level comments) on a project or initiative, oldest first.
    public func threads(on target: DiscussionTarget) -> [Comment] {
        comments.values.filter { c in
            guard c.parentId == nil else { return false }
            switch target {
            case .project(let id): return c.projectId == id
            case .initiative(let id): return c.initiativeId == id
            }
        }.sorted { $0.createdAt < $1.createdAt }
    }

    /// Starts a thread in the activity feed, separate from updates.
    @discardableResult
    public func startThread(on target: DiscussionTarget, body: String) -> String? {
        let text = body.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        let id = makeId()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create", data: target.field.merging(["body": .string(text)]) { $1 })])
        patchLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    /// Only a discussion thread (a top-level comment on a project or initiative) is resolved.
    public func canResolve(_ c: Comment) -> Bool {
        c.parentId == nil && (c.projectId != nil || c.initiativeId != nil)
    }

    /// Marks a thread settled, or opens it again. Anyone who can see it may.
    public func setResolved(_ commentId: String, _ resolved: Bool) {
        guard let c = comments[commentId], canResolve(c), (c.resolvedAt != nil) != resolved else { return }
        submit([Mutation(entity: Comment.entity, id: commentId, kind: "update", data: ["resolved_at": resolved ? stamp : .null])])
        overwriteLocal(entity: Comment.entity, id: commentId, resolved ? ["resolved_by": .from(meId)] : ["resolved_by": .null, "resolved_by_agent_id": .null])
    }

    // MARK: Activity sentences

    /// One activity line after the actor's name: "changed the status from Planned to Active".
    public func describe(_ a: InitiativeActivity) -> String? {
        func text(_ v: JSON?) -> String? {
            switch v {
            case .string(let s): s
            case .number(let n): String(Int(n))
            default: nil
            }
        }
        switch a.kind {
        case "created": return "created the initiative"
        case "project":
            let name = a.projectId.flatMap { projects[$0]?.name } ?? "a project"
            return a.action == "removed" ? "removed \(name)" : "added \(name)"
        case "changed":
            let (from, to) = (text(a.from), text(a.to))
            switch a.field {
            case "status":
                let f = from.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "none"
                let t = to.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "none"
                return "changed the status from \(f) to \(t)"
            case "owner_id":
                return to.flatMap { users[$0]?.name }.map { "made \($0) the owner" } ?? "removed the owner"
            case "target_date":
                return to.map { "set the target date to \($0)" } ?? "removed the target date"
            case "priority":
                let p = to.flatMap(Int.init).flatMap(Priority.init(rawValue:)) ?? .none
                return "set the priority to \(p.title)"
            case "lead_team_id":
                return to.flatMap { teams[$0]?.name }.map { "made \($0) the lead team" } ?? "removed the lead team"
            case "name": return to.map { "renamed the initiative to \($0)" }
            case "member_ids", "agent_ids": return membershipChange(field: a.field, from: a.from, to: a.to, agent: a.agentId)
            case "parent_id":
                return to.flatMap { initiatives[$0]?.name }.map { "moved it under \($0)" } ?? "removed the parent"
            default: return nil
            }
        default: return nil
        }
    }

    /// What an initiative or discussion alert says after the actor's name.
    public func initiativeSentence(_ n: InboxNotification) -> String? {
        let initiative = n.initiativeId.flatMap { initiatives[$0]?.name }
        let place = initiative ?? n.projectId.flatMap { projects[$0]?.name } ?? "a discussion"
        let reply = n.data["thread_id"]?.string != nil
        switch n.kind {
        case .initiativeUpdate:
            let h = n.data["health"]?.string.flatMap(ProjectHealth.init(rawValue:))?.title
            return "posted an update on \(place)" + (h.map { ": \($0)" } ?? "")
        case .initiativeUpdateComment: return reply ? "replied on an update of \(place)" : "commented on an update of \(place)"
        case .initiativeUpdateMention: return "mentioned you in an update of \(place)"
        case .initiativeUpdateReminder: return "Time to post an update on \(place)"
        case .initiativeOwner: return "made you the owner of \(place)"
        case .discussionComment: return reply ? "replied in a discussion on \(place)" : "started a discussion on \(place)"
        case .discussionMention: return "mentioned you in a discussion on \(place)"
        default: return nil
        }
    }
}

extension SyncEngine {
    /// Whether initiatives are on, and who may post updates (anyone signed in may read it).
    public func initiativeSettings() async throws -> InitiativeSettings {
        guard let req = request("/api/workspace/initiatives") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(InitiativeSettings.self, from: try await send(req))
    }

    /// Turns initiatives on or off, or lets everyone post updates (admins only).
    public func setInitiativeSettings(_ s: InitiativeSettings) async throws -> InitiativeSettings {
        guard let req = request("/api/workspace/initiatives", method: "PUT", body: JSONCoding.encode(s)) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(InitiativeSettings.self, from: try await send(req))
    }

    /// An initiative's activity: changes, projects added and removed, updates; oldest first.
    public func initiativeActivity(_ id: String) async throws -> [InitiativeActivity] {
        guard let req = request("/api/initiatives/\(id)/activity") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var entries: [InitiativeActivity] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).entries
    }
}
