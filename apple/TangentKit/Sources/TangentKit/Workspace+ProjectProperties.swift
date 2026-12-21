import Foundation

// Project properties beyond the basics: soft delete and restore, priority with ordering inside
// a priority, members, the lead team, fuzzy dates, the project picker's ranking, grouping and
// date filters for project lists, and the milestone extras (reorder, links, focus,
// suggestions, turning a milestone into a project). The server's side is `server/src/projects.rs`.

/// How a list of projects is grouped.
public enum ProjectGrouping: String, CaseIterable, Sendable {
    case none, status, priority, lead, member, health, start, target, initiative, team
    /// One group per project label (same-named team labels as one); by one label group's labels.
    case label, labelGroup
    /// One group per customer with a request on the project or its issues (CUST-17).
    case customer

    public var title: String {
        switch self {
        case .none: "No grouping"
        case .priority: "Priority"
        case .status: "Status"
        case .lead: "Lead"
        case .member: "Members"
        case .health: "Health"
        case .start: "Start date"
        case .target: "Target date"
        case .initiative: "Initiative"
        case .team: "Teams"
        case .label: "Labels"
        case .labelGroup: "Label group"
        case .customer: "Customers"
        }
    }
}

/// One group of a project list.
public struct ProjectGroup: Identifiable, Sendable {
    public let id: String
    public let title: String
    /// The priority a drop into this group sets (priority grouping only).
    public let priority: Priority?
    public let projects: [Project]
    /// What the group stands for: a user, health, initiative or team id (`nil`: "No …").
    public var value: String? = nil
}

/// A period at one resolution ("Q1 2027"), for target-date grouping and filters.
public struct ProjectPeriod: Hashable, Sendable {
    public let resolution: DateResolution
    /// First day of the period, `YYYY-MM-DD`.
    public let start: String

    public init(resolution: DateResolution, start: String) {
        self.resolution = resolution
        self.start = FuzzyDate.snap(start, resolution, end: false)
    }

    public var end: String { FuzzyDate.snap(start, resolution, end: true) }
    public var title: String { FuzzyDate.label(start, resolution) ?? start }
    /// Whether `day` falls inside the period.
    public func contains(_ day: String) -> Bool { day.prefix(10) >= start && day.prefix(10) <= end }
}

extension Workspace {
    private func pid() -> String { UUID().uuidString.lowercased() }

    // MARK: Soft delete

    /// Projects in "Recently deleted", newest deletion first (optionally one team's).
    public func deletedProjects(team teamId: String? = nil) -> [Project] {
        projects.values.filter { $0.deletedAt != nil && (teamId == nil || $0.teamIds.contains(teamId!)) }
            .sorted { ($0.deletedAt ?? .distantPast) > ($1.deletedAt ?? .distantPast) }
    }

    /// Whole days left before the server removes a deleted project for good.
    public func daysUntilPurge(_ project: Project, now: Date = Date()) -> Int {
        guard let at = project.deletedAt else { return 30 }
        let left = at.addingTimeInterval(30 * 86_400).timeIntervalSince(now) / 86_400
        return max(0, Int(left.rounded(.up)))
    }

    /// Takes a project out of "Recently deleted".
    public func restoreProject(_ id: String) {
        guard projects[id]?.deletedAt != nil else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "update", data: ["deleted_at": .null])])
    }

    /// Removes a deleted project now instead of after 30 days.
    public func deleteProjectForever(_ id: String) {
        guard projects[id]?.deletedAt != nil else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "delete")])
    }

    // MARK: Priority and order

    /// Sets the priority of several projects in one write.
    public func setProjectPriority(_ ids: [String], _ priority: Priority) {
        let muts = ids.filter { projects[$0] != nil && projects[$0]?.priority != priority }
            .map { Mutation(entity: Project.entity, id: $0, kind: "update", data: ["priority": .from(priority.rawValue)]) }
        if !muts.isEmpty { submit(muts) }
    }

    /// Moves a project into `priority`'s group, before `before` (or last in the group). A drop
    /// into another group changes the project's priority.
    public func moveProject(_ id: String, priority: Priority, before: String? = nil) {
        guard let p = projects[id] else { return }
        let group = sortedProjects.filter { $0.priority == priority && $0.id != id }
        let i = before.flatMap { b in group.firstIndex { $0.id == b } } ?? group.count
        // `sortedProjects` runs from the highest sort order down.
        let above = i > 0 ? group[i - 1].sortOrder : nil
        let below = i < group.count ? group[i].sortOrder : nil
        let order: Double = switch (above, below) {
        case let (a?, b?): (a + b) / 2
        case let (a?, nil): a - 1
        case let (nil, b?): b + 1
        case (nil, nil): p.sortOrder
        }
        var data: Row = [:]
        if p.priority != priority { data["priority"] = .from(priority.rawValue) }
        if order != p.sortOrder { data["sort_order"] = .number(order) }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "update", data: data)])
    }

    // MARK: Groups and filters

    /// `list` (already in display order) in groups. Priority groups run urgent → low, then
    /// "No priority", and always all five so a project can be dropped into an empty one.
    public func projectGroups(_ list: [Project], by grouping: ProjectGrouping, labelGroupId: String? = nil) -> [ProjectGroup] {
        switch grouping {
        case .label:
            // Same-named ungrouped labels are one group; grouped ones read "Group / Name".
            func key(_ id: String) -> String? {
                guard let l = projectLabels[id], !l.isGroup else { return nil }
                return l.parentId.map { "\($0)/\(l.name.lowercased())" } ?? l.name.lowercased()
            }
            return keyed(list, prefix: "label", none: "No labels", keys: { p in Array(Set(p.labelIds.compactMap(key))) }, title: { k in
                let parts = k.split(separator: "/", maxSplits: 1).map(String.init)
                // Merged labels take the name of the earliest one (workspace before team, then id), so the title is stable.
                let label = self.projectLabels.values.filter { key($0.id) == k }
                    .min { ($0.createdAt, $0.teamId != nil ? 1 : 0, $0.id) < ($1.createdAt, $1.teamId != nil ? 1 : 0, $1.id) }
                guard parts.count == 2, let g = self.projectLabels[parts[0]] else { return label?.name ?? k }
                return "\(g.name) / \(label?.name ?? parts[1])"
            })
        case .labelGroup:
            guard let g = labelGroupId, let group = projectLabels[g] else { return projectGroups(list, by: .none) }
            return keyed(list, prefix: "labelGroup", none: "No \(group.name)", keys: { p in p.labelIds.filter { self.projectLabels[$0]?.parentId == g } },
                         title: { self.projectLabels[$0]?.name ?? "Unknown" })
        case .none:
            return [ProjectGroup(id: "all", title: "All projects", priority: nil, projects: list)]
        case .priority:
            return Priority.allCases.sorted { $0.rank < $1.rank }.map { pr in
                ProjectGroup(id: "priority:\(pr.rawValue)", title: pr.title, priority: pr, projects: list.filter { $0.priority == pr })
            }
        case .status:
            // One group per status in lifecycle order; same-named statuses of different sets
            // (the workspace's and teams' own) are one group. Without a set: the type.
            var order: [String] = [], titles: [String: String] = [:], by: [String: [Project]] = [:]
            let defs = list.map { statusDef(of: $0) }
            let keyed = zip(list, defs).sorted { a, b in
                (a.0.status.order, a.1?.position ?? 0) < (b.0.status.order, b.1?.position ?? 0)
            }
            for (p, d) in keyed {
                let name = d?.name ?? p.status.title
                let key = "\(p.status.rawValue):\(name.lowercased())"
                if by[key] == nil { order.append(key); titles[key] = name }
                by[key, default: []].append(p)
            }
            return order.map { k in
                ProjectGroup(id: "status:\(k)", title: titles[k] ?? k, priority: nil, projects: list.filter { p in by[k]!.contains { $0.id == p.id } })
            }
        case .target:
            var by: [ProjectPeriod: [Project]] = [:]
            var none: [Project] = []
            for p in list {
                if let period = targetPeriod(p) { by[period, default: []].append(p) } else { none.append(p) }
            }
            // Earliest first; a coarser period goes before the finer ones it starts with.
            var out = by.keys.sorted { ($0.start, $0.resolution.coarseness) < ($1.start, $1.resolution.coarseness) }.map { period in
                ProjectGroup(id: "target:\(period.resolution.rawValue):\(period.start)", title: period.title, priority: nil, projects: by[period] ?? [])
            }
            if !none.isEmpty { out.append(ProjectGroup(id: "target:none", title: "No target date", priority: nil, projects: none)) }
            return out
        case .start:
            var by: [ProjectPeriod: [Project]] = [:]
            var none: [Project] = []
            for p in list {
                if let period = startPeriod(p) { by[period, default: []].append(p) } else { none.append(p) }
            }
            var out = by.keys.sorted { ($0.start, $0.resolution.coarseness) < ($1.start, $1.resolution.coarseness) }.map { period in
                ProjectGroup(id: "start:\(period.resolution.rawValue):\(period.start)", title: period.title, priority: nil, projects: by[period] ?? [])
            }
            if !none.isEmpty { out.append(ProjectGroup(id: "start:none", title: "No start date", priority: nil, projects: none)) }
            return out
        case .lead:
            return keyed(list, prefix: "lead", none: "No lead", keys: { $0.leadId.map { [$0] } ?? [] }, title: { self.users[$0]?.name ?? "Unknown" })
        case .member:
            return keyed(list, prefix: "member", none: "No members", keys: { $0.memberIds }, title: { self.users[$0]?.name ?? "Unknown" })
        case .team:
            return keyed(list, prefix: "team", none: "No team", keys: { $0.teamIds }, title: { self.teams[$0]?.name ?? "Unknown" })
        case .customer:
            return keyed(list, prefix: "customer", none: "No customer", keys: { self.projectCustomerIds($0.id) }, title: { self.customers[$0]?.name ?? "Unknown" })
        case .initiative:
            return keyed(list, prefix: "initiative", none: "No initiative", keys: { p in self.initiatives(forProject: p.id).map(\.id) },
                         title: { self.initiatives[$0]?.name ?? "Unknown" })
        case .health:
            // On track, at risk, off track, then projects without an update; empty ones left out.
            let order: [ProjectHealth?] = ProjectHealth.allCases.map { $0 } + [nil]
            return order.compactMap { h in
                let items = list.filter { $0.health == h }
                return items.isEmpty ? nil : ProjectGroup(id: "health:\(h?.rawValue ?? "none")", title: h?.title ?? "No update", priority: nil, projects: items, value: h?.rawValue)
            }
        }
    }

    /// Groups by a property that can hold several values (a project sits in each of its
    /// members' groups), by title, with the "No …" group last.
    private func keyed(_ list: [Project], prefix: String, none: String, keys: (Project) -> [String], title: @escaping (String) -> String) -> [ProjectGroup] {
        var by: [String: [Project]] = [:]
        var rest: [Project] = []
        for p in list {
            let k = keys(p)
            if k.isEmpty { rest.append(p) }
            for key in k { by[key, default: []].append(p) }
        }
        var out = by.keys.sorted { title($0).localizedCaseInsensitiveCompare(title($1)) == .orderedAscending }.map { key in
            ProjectGroup(id: "\(prefix):\(key)", title: title(key), priority: nil, projects: by[key] ?? [], value: key)
        }
        if !rest.isEmpty { out.append(ProjectGroup(id: "\(prefix):none", title: none, priority: nil, projects: rest)) }
        return out
    }

    /// The period a project's start date names: its own resolution, or the month of an exact day.
    public func startPeriod(_ p: Project) -> ProjectPeriod? {
        guard let s = p.startDate, FuzzyDate.parts(s) != nil else { return nil }
        return ProjectPeriod(resolution: p.startResolution == .day ? .month : p.startResolution, start: s)
    }

    /// The period a project's target date names: its own resolution, or the month of an exact day.
    public func targetPeriod(_ p: Project) -> ProjectPeriod? {
        guard let t = p.targetDate, FuzzyDate.parts(t) != nil else { return nil }
        return ProjectPeriod(resolution: p.targetResolution == .day ? .month : p.targetResolution, start: t)
    }

    /// Periods a project-list date filter offers: every quarter and month holding a target date.
    public func targetPeriods(_ list: [Project]) -> [ProjectPeriod] {
        var set = Set<ProjectPeriod>()
        for p in list {
            guard let t = p.targetDate, FuzzyDate.parts(t) != nil else { continue }
            set.insert(ProjectPeriod(resolution: .quarter, start: t))
            if p.targetResolution == .day || p.targetResolution == .month { set.insert(ProjectPeriod(resolution: .month, start: t)) }
        }
        return set.sorted { ($0.start, $0.resolution.coarseness) < ($1.start, $1.resolution.coarseness) }
    }

    /// Projects whose target date falls in `period` (a "Q1 2027" target is inside Q1 2027 and
    /// inside 2027, but not inside January).
    public func projects(_ list: [Project], targetIn period: ProjectPeriod) -> [Project] {
        list.filter { p in
            guard let t = p.targetDate else { return false }
            let own = ProjectPeriod(resolution: p.targetResolution, start: t)
            return period.contains(own.start) && period.contains(own.end)
        }
    }

    // MARK: People and teams

    public func toggleProjectMember(_ projectId: String, _ userId: String) {
        guard var ids = projects[projectId]?.memberIds else { return }
        if let i = ids.firstIndex(of: userId) { ids.remove(at: i) } else { ids.append(userId) }
        updateProject(projectId, ["member_ids": .array(ids.map(JSON.string))])
    }

    /// The project's teams, lead team first.
    public func projectTeams(_ projectId: String) -> [Team] {
        guard let p = projects[projectId] else { return [] }
        let ids = p.teamIds.sorted { ($0 == p.leadTeamId ? 0 : 1) < ($1 == p.leadTeamId ? 0 : 1) }
        return ids.compactMap { teams[$0] }
    }

    /// Sets the lead team; the server adds it to the project's teams when it isn't one yet.
    public func setLeadTeam(_ projectId: String, _ teamId: String) {
        guard var p = projects[projectId], p.leadTeamId != teamId else { return }
        var data: Row = ["lead_team_id": .string(teamId)]
        if !p.teamIds.contains(teamId) { p.teamIds.append(teamId); data["team_ids"] = .from(p.teamIds) }
        updateProject(projectId, data)
    }

    // MARK: Fuzzy dates

    /// Sets a start (`target == false`) or target date at a resolution. The date is snapped to
    /// the period's first (start) or last (target) day, as the server would.
    public func setProjectDate(_ projectId: String, target: Bool, day: String?, resolution: DateResolution = .day) {
        let field = target ? "target_date" : "start_date"
        guard let day else {
            updateProject(projectId, [field: .null, field + "_resolution": .null])
            return
        }
        updateProject(projectId, [field: .string(FuzzyDate.snap(day, resolution, end: target)), field + "_resolution": .string(resolution.rawValue)])
    }

    /// "Q1 2027" for a fuzzy date; nil for an exact day.
    public func fuzzyLabel(_ day: String?, _ resolution: DateResolution) -> String? {
        day.flatMap { FuzzyDate.label($0, resolution) }
    }

    // MARK: Picker ranking

    /// Projects for an issue's project picker: ones I lead, then ones I'm a member of, then
    /// ones I created in the last two weeks, then the rest; the issue's team's projects before
    /// other teams'; completed and canceled ones last. Deleted ones are left out.
    public func rankedProjects(team teamId: String? = nil, now: Date = Date()) -> [Project] {
        let order = Dictionary(uniqueKeysWithValues: sortedProjects.enumerated().map { ($1.id, $0) })
        func tier(_ p: Project) -> Int {
            guard let me = meId else { return 3 }
            if p.leadId == me { return 0 }
            if p.memberIds.contains(me) { return 1 }
            if p.creatorId == me, now.timeIntervalSince(p.createdAt) < 14 * 86_400 { return 2 }
            return 3
        }
        return sortedProjects.sorted { a, b in
            let ka = (a.status.isClosed ? 1 : 0, tier(a), teamId.map { a.teamIds.contains($0) ? 0 : 1 } ?? 0, order[a.id] ?? 0)
            let kb = (b.status.isClosed ? 1 : 0, tier(b), teamId.map { b.teamIds.contains($0) ? 0 : 1 } ?? 0, order[b.id] ?? 0)
            return ka < kb
        }
    }

    // MARK: Milestones

    /// Moves a milestone to `index` in its project's order.
    public func moveMilestone(_ id: String, to index: Int) {
        guard let m = milestones[id] else { return }
        var list = milestones(of: m.projectId)
        guard let from = list.firstIndex(where: { $0.id == id }) else { return }
        list.remove(at: from)
        let i = max(0, min(index, list.count))
        guard i != from else { return }
        let before = i > 0 ? list[i - 1].sortOrder : (list.first?.sortOrder ?? 1) - 1
        let after = i < list.count ? list[i].sortOrder : before + 2
        updateMilestone(id, ["sort_order": .number((before + after) / 2)])
    }

    /// A link that opens the milestone's issues in the app.
    public func milestoneLink(_ id: String) -> String { "tangent://milestone/\(id)" }

    /// Done / all and the whole percent of a milestone (canceled issues don't count).
    public func milestonePercent(_ id: String) -> Int {
        let (done, total) = milestoneProgress(id)
        return total == 0 ? 0 : Int((Double(done) / Double(total) * 100).rounded())
    }

    /// The milestone a project is working toward: the first one, in order, that isn't finished.
    public func focusMilestone(of projectId: String) -> Milestone? {
        milestones(of: projectId).first { m in
            let (done, total) = milestoneProgress(m.id)
            return total == 0 || done < total
        }
    }

    /// Milestones to propose for a new issue in a project: unfinished ones, those whose name
    /// shares a word with the title first, then the one in focus, then by target date.
    public func suggestedMilestones(projectId: String, title: String = "") -> [Milestone] {
        let words = Set(title.lowercased().split { !$0.isLetter && !$0.isNumber }.filter { $0.count > 2 }.map(String.init))
        let focus = focusMilestone(of: projectId)?.id
        let open = milestones(of: projectId).filter { m in
            let (done, total) = milestoneProgress(m.id)
            return total == 0 || done < total
        }
        let order = Dictionary(uniqueKeysWithValues: open.enumerated().map { ($1.id, $0) })
        return open.sorted { a, b in
            func key(_ m: Milestone) -> (Int, Int, String, Int) {
                let named = m.name.lowercased().split { !$0.isLetter && !$0.isNumber }.contains { words.contains(String($0)) }
                return (named ? 0 : 1, m.id == focus ? 0 : 1, m.targetDate ?? "9999", order[m.id] ?? 0)
            }
            return key(a) < key(b)
        }
    }

    /// Turns a milestone into a project of its own: the milestone's name, description and
    /// target date, the parent's lead, teams, lead team, priority and labels. Its issues move
    /// over and the milestone goes, in one batch. Returns the new project's id.
    @discardableResult
    public func convertMilestoneToProject(_ milestoneId: String) -> String? {
        guard let m = milestones[milestoneId], let parent = projects[m.projectId] else { return nil }
        let id = pid()
        var data: Row = [
            "name": .string(m.name), "description": .string(m.description ?? ""), "status": .string(ProjectStatus.planned.rawValue),
            "team_ids": .from(parent.teamIds), "priority": .from(parent.priority.rawValue),
            "label_ids": .array(parent.labelIds.map(JSON.string)), "color": .string(parent.color),
            "sort_order": .number((projects.values.map(\.sortOrder).max() ?? 0) + 1),
        ]
        if let lead = parent.leadId { data["lead_id"] = .string(lead) }
        if let lt = parent.leadTeamId { data["lead_team_id"] = .string(lt) }
        if let t = m.targetDate { data["target_date"] = .string(t) }
        var batch = [Mutation(entity: Project.entity, id: id, kind: "create", data: data)]
        for issue in issues.values where issue.milestoneId == milestoneId {
            batch.append(Mutation(entity: Issue.entity, id: issue.id, kind: "update", data: ["project_id": .string(id), "milestone_id": .null]))
        }
        batch.append(Mutation(entity: Milestone.entity, id: milestoneId, kind: "delete"))
        submit(batch)
        patchLocal(entity: Project.entity, id: id, ["created_at": .string(Dates.now()), "updated_at": .string(Dates.now()), "creator_id": .from(meId)])
        return id
    }
}

extension DateResolution {
    /// Year 0 … day 4: coarser periods sort before finer ones starting the same day.
    var coarseness: Int { DateResolution.allCases.firstIndex(of: self) ?? 4 }
}
