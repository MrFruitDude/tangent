import Foundation

// Project updates, comments and reactions on them, following a project, reminder schedules,
// the "latest update" filter and sharing an update. The server checks every rule again
// (server/src/project_updates.rs); these only keep the UI from offering what it would refuse.

extension Workspace {
    // MARK: Updates

    /// A project's updates, newest first.
    public func updates(for projectId: String) -> [ProjectUpdate] {
        projectUpdates.values.filter { $0.projectId == projectId }.sorted { $0.createdAt > $1.createdAt }
    }

    public func latestUpdate(_ projectId: String) -> ProjectUpdate? { updates(for: projectId).first }

    /// Posts a status report. The server adds the progress summary and notifies followers.
    @discardableResult
    public func postUpdate(projectId: String, health: ProjectHealth, body: String) -> String? {
        guard let p = projects[projectId], p.deletedAt == nil else { return nil }
        let id = makeId()
        submit([Mutation(entity: ProjectUpdate.entity, id: id, kind: "create",
                         data: ["project_id": .string(projectId), "health": .string(health.rawValue), "body": .string(body)])])
        patchLocal(entity: ProjectUpdate.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    /// Only the author edits an update.
    public func canEdit(_ u: ProjectUpdate) -> Bool { u.userId != nil && u.userId == meId }
    /// The author or a workspace admin deletes one.
    public func canDelete(_ u: ProjectUpdate) -> Bool { canEdit(u) || me?.isAdmin == true }

    public func editUpdate(_ id: String, health: ProjectHealth? = nil, body: String? = nil) {
        guard let u = projectUpdates[id], canEdit(u) else { return }
        var data: Row = [:]
        if let health, health != u.health { data["health"] = .string(health.rawValue) }
        if let body, body != u.body { data["body"] = .string(body) }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: ProjectUpdate.entity, id: id, kind: "update", data: data)])
        patchLocal(entity: ProjectUpdate.entity, id: id, ["edited_at": stamp])
    }

    /// Deletes an update with its comments and reactions.
    public func deleteUpdate(_ id: String) {
        guard let u = projectUpdates[id], canDelete(u) else { return }
        submit([Mutation(entity: ProjectUpdate.entity, id: id, kind: "delete")])
    }

    // MARK: Comments on an update

    /// Top-level comments on an update, oldest first (`replies(to:)` gives each thread).
    public func updateComments(_ updateId: String) -> [Comment] {
        comments.values.filter { $0.projectUpdateId == updateId && $0.parentId == nil }.sorted { $0.createdAt < $1.createdAt }
    }

    /// All comments on an update, replies included.
    public func updateCommentCount(_ updateId: String) -> Int {
        comments.values.filter { $0.projectUpdateId == updateId }.count
    }

    @discardableResult
    public func commentOnUpdate(_ updateId: String, body: String) -> String? {
        guard projectUpdates[updateId] != nil, !body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        let id = makeId()
        submit([Mutation(entity: Comment.entity, id: id, kind: "create", data: ["project_update_id": .string(updateId), "body": .string(body)])])
        patchLocal(entity: Comment.entity, id: id, ["user_id": .from(meId), "created_at": stamp])
        return id
    }

    // MARK: Reactions

    /// Reactions on a target, one group per emoji, in the order each emoji first appeared.
    public func reactionGroups(on target: ReactionTarget) -> [ReactionGroup] {
        let mine = reactions.values.filter { $0.target == target }.sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
        var order: [String] = []
        var by: [String: [String]] = [:]
        for r in mine {
            if by[r.emoji] == nil { order.append(r.emoji) }
            by[r.emoji, default: []].append(r.userId ?? "")
        }
        return order.map { e in ReactionGroup(emoji: e, userIds: by[e] ?? [], mine: meId.map { (by[e] ?? []).contains($0) } ?? false) }
    }

    /// Adds my reaction, or takes it back when I already reacted with that emoji.
    public func toggleReaction(_ emoji: String, on target: ReactionTarget) {
        guard let meId else { return }
        if let r = reactions.values.first(where: { $0.target == target && $0.emoji == emoji && $0.userId == meId }) {
            submit([Mutation(entity: Reaction.entity, id: r.id, kind: "delete")])
        } else {
            let id = makeId()
            submit([Mutation(entity: Reaction.entity, id: id, kind: "create", data: [target.column: .string(target.id), "emoji": .string(emoji)])])
            patchLocal(entity: Reaction.entity, id: id, ["user_id": .string(meId), "created_at": stamp])
        }
    }

    /// The quick picks a reactions row offers.
    public static let quickReactions = ["👍", "🎉", "❤️", "👀", "🚀", "😕"]

    // MARK: Following

    public func follows(project projectId: String) -> Bool {
        projectSubscriptions.values.contains { $0.projectId == projectId && $0.userId == meId }
    }

    public func followers(of projectId: String) -> [User] {
        projectSubscriptions.values.filter { $0.projectId == projectId }.compactMap { users[$0.userId] }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Follow or stop following a project (alerts on new issues, description edits, closure and updates).
    public func toggleFollow(project projectId: String) {
        guard let meId else { return }
        if let s = projectSubscriptions.values.first(where: { $0.projectId == projectId && $0.userId == meId }) {
            submit([Mutation(entity: ProjectSubscription.entity, id: s.id, kind: "delete")])
        } else {
            let id = makeId()
            submit([Mutation(entity: ProjectSubscription.entity, id: id, kind: "create", data: ["project_id": .string(projectId)])])
            patchLocal(entity: ProjectSubscription.entity, id: id, ["user_id": .string(meId), "created_at": stamp])
        }
    }

    // MARK: Reminder schedule

    /// The project's own reminder schedule; `nil` follows the workspace's, `.never` opts out.
    public func setUpdateSchedule(_ projectId: String, _ schedule: UpdateSchedule?) {
        updateProject(projectId, ["update_schedule": schedule?.json ?? .null])
    }

    // MARK: Latest update filter

    /// Projects whose latest update matches `filter` at `now`.
    public func projects(_ list: [Project], latestUpdate filter: LatestUpdateFilter, now: Date = Date()) -> [Project] {
        list.filter { filter.matches($0.lastUpdateAt, now: now) }
    }

    // MARK: Sharing

    public static let updateLinkPrefix = "tangent://project-update/"

    /// A link that opens the update on its project's Updates tab.
    public func updateLink(_ id: String) -> String { Self.updateLinkPrefix + id }

    /// The update as Markdown to paste elsewhere: project, health, author and date, the body,
    /// and what changed since the update before.
    public func updateMarkdown(_ id: String) -> String? {
        guard let u = projectUpdates[id] else { return nil }
        let project = projects[u.projectId]?.name ?? "Project"
        let who = u.userId.flatMap { users[$0]?.name } ?? "Someone"
        let day = String(Dates.fractional.string(from: u.createdAt).prefix(10))
        var out = "## \(project): \(u.health.title)\n\n_\(who), \(day)_\n"
        let body = u.body.trimmingCharacters(in: .whitespacesAndNewlines)
        if !body.isEmpty { out += "\n" + body + "\n" }
        let lines = u.summary.lines { self.users[$0]?.name ?? "a former member" }
        if !lines.isEmpty {
            out += "\n**" + (u.summary.since == nil ? "Progress" : "Since the last update") + "**\n\n"
            out += lines.map { "- " + $0 }.joined(separator: "\n") + "\n"
        }
        out += "\n[Open in Tangent](\(updateLink(id)))\n"
        return out
    }

    // MARK: History tab

    /// What an activity entry did, after the actor's name: "changed the target date from … to …".
    public func describe(_ a: ProjectActivity) -> String? {
        let from = a.from.flatMap { $0.isNull ? nil : $0 }, to = a.to.flatMap { $0.isNull ? nil : $0 }
        func change(_ what: String, _ x: String?, _ y: String?) -> String {
            switch (x, y) {
            case (nil, let y?): "set the \(what) to \(y)"
            case (let x?, nil): "removed the \(what) \(x)"
            case (let x?, let y?): "changed the \(what) from \(x) to \(y)"
            default: "changed the \(what)"
            }
        }
        let person = { (v: JSON?) in v?.string.map { self.users[$0]?.name ?? "a former member" } }
        switch a.kind {
        case "created": return "created the project"
        case "update": return "posted an update" + (a.health.flatMap(ProjectHealth.init(rawValue:)).map { " (\($0.title))" } ?? "")
        case "milestone":
            let n = a.name ?? "a milestone"
            switch a.action {
            case "added": return "added milestone \(n)"
            case "removed": return "removed milestone \(n)"
            case "renamed": return "renamed milestone \(from?.string ?? "?") to \(n)"
            case "target_date": return change("target date of \(n)", from?.string, to?.string)
            default: return nil
            }
        case "changed":
            switch a.field {
            case "target_date": return change("target date", from?.string, to?.string)
            case "start_date": return change("start date", from?.string, to?.string)
            case "lead_id": return change("lead", person(from), person(to))
            case "status":
                let s = { (v: JSON?) in v?.string.flatMap(ProjectStatus.init(rawValue:))?.title }
                return change("status", s(from), s(to))
            case "priority":
                let p = { (v: JSON?) in v?.int.flatMap(Priority.init(rawValue:)).flatMap { $0 == .none ? nil : $0.title } }
                return change("priority", p(from), p(to))
            case "name": return change("name", from?.string, to?.string)
            case "member_ids", "team_ids":
                let a0 = Set((from?.array ?? []).compactMap(\.string)), b0 = Set((to?.array ?? []).compactMap(\.string))
                let name: (String) -> String = a.field == "member_ids"
                    ? { self.users[$0]?.name ?? "a former member" } : { self.teams[$0]?.name ?? "a deleted team" }
                let noun = a.field == "member_ids" ? "member" : "team"
                var parts: [String] = []
                let added = b0.subtracting(a0).map(name).sorted(), removed = a0.subtracting(b0).map(name).sorted()
                if !added.isEmpty { parts.append("added \(noun)\(added.count == 1 ? "" : "s") \(added.joined(separator: ", "))") }
                if !removed.isEmpty { parts.append("removed \(noun)\(removed.count == 1 ? "" : "s") \(removed.joined(separator: ", "))") }
                return parts.isEmpty ? nil : parts.joined(separator: " and ")
            case "update_schedule":
                let s = { (v: JSON?) in v.flatMap { UpdateSchedule(json: $0)?.title } }
                return change("update reminders", s(from) ?? "workspace default", s(to) ?? "workspace default")
            default: return nil
            }
        default: return nil
        }
    }
}

extension SyncEngine {
    /// A project's history tab: updates and changes to dates, people, status and milestones, oldest first.
    public func projectActivity(_ projectId: String) async throws -> [ProjectActivity] {
        guard let req = request("/api/projects/\(projectId)/activity") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var entries: [ProjectActivity] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).entries
    }

    /// The workspace's update reminder cadence (anyone signed in may read it).
    public func updateReminders() async throws -> UpdateSchedule {
        guard let req = request("/api/workspace/update-reminders") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(UpdateSchedule.self, from: try await send(req))
    }

    /// Sets the workspace cadence (admins only); `.never` turns reminders off.
    public func setUpdateReminders(_ s: UpdateSchedule) async throws -> UpdateSchedule {
        guard let req = request("/api/workspace/update-reminders", method: "PUT", body: JSONCoding.encode(s)) else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(UpdateSchedule.self, from: try await send(req))
    }
}
