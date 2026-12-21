import Foundation

// Cycles, projects, saved views, teams, subscriptions, notifications and attachments.
// Every write is optimistic and queued in the outbox like issue edits.

extension Workspace {
    private func newId() -> String { UUID().uuidString.lowercased() }
    private var nowJSON: JSON { .string(Dates.now()) }

    // MARK: Teams

    /// Create a team. The server gives it the default workflow states.
    @discardableResult
    public func createTeam(key: String, name: String, color: String = "#6E79D6", icon: String? = nil) -> String {
        let id = newId()
        var data: Row = ["key": .string(key.uppercased()), "name": .string(name), "color": .string(color)]
        if let icon { data["icon"] = .string(icon) }
        submit([Mutation(entity: Team.entity, id: id, kind: "create", data: data)])
        return id
    }

    /// Change team settings: `name`, `key`, `color`, `icon`, `timezone`, `cycles_enabled`,
    /// `cycle_duration_weeks`, `cycle_start_day`, `cycle_cooldown_weeks`, `upcoming_cycle_count`.
    public func updateTeam(_ id: String, _ fields: Row) {
        guard teams[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Team.entity, id: id, kind: "update", data: fields)])
    }

    /// Create a team that copies another team's setup: its workflow states (names, types,
    /// colours, order), cycle settings, time zone and pull-request rules. One batch, so the
    /// server skips its default states.
    @discardableResult
    public func createTeam(key: String, name: String, copying sourceId: String) -> String {
        guard let source = teams[sourceId] else { return createTeam(key: key, name: name) }
        let id = newId()
        let data: Row = [
            "key": .string(key.uppercased()), "name": .string(name), "color": .string(source.color),
            "timezone": .string(source.timezone), "cycles_enabled": .bool(source.cyclesEnabled),
            "cycle_duration_weeks": .from(source.cycleDurationWeeks), "cycle_start_day": .from(source.cycleStartDay),
            "cycle_cooldown_weeks": .from(source.cycleCooldownWeeks), "upcoming_cycle_count": .from(source.upcomingCycleCount),
            "verbose_history": .bool(source.verboseHistory),
        ].merging(source.estimates.row) { a, _ in a }
        var batch = [Mutation(entity: Team.entity, id: id, kind: "create", data: data)]
        var newIds: [String: String] = [:]
        for st in teamStates(sourceId) {
            let sid = newId()
            newIds[st.id] = sid
            batch.append(Mutation(entity: WorkflowState.entity, id: sid, kind: "create", data: [
                "team_id": .string(id), "name": .string(st.name), "type": .string(st.type.rawValue),
                "color": .string(st.color), "position": .number(st.position),
            ]))
        }
        // The rules point at the new team's own states, so they go after them.
        var rules: [String: JSON] = [:]
        for (stage, state) in source.githubPRStates { rules[stage] = state.flatMap { newIds[$0] }.map(JSON.string) ?? .null }
        if !source.prBranchRules.isEmpty {
            rules["branches"] = .array(source.prBranchRules.map { r in
                PRBranchRule(pattern: r.pattern, states: r.states.mapValues { $0.flatMap { newIds[$0] } }).json
            })
        }
        var after: Row = [:]
        if !rules.isEmpty { after["github_pr_states"] = .object(rules) }
        if let d = source.defaultStateId.flatMap({ newIds[$0] }) { after["default_state_id"] = .string(d) }
        if !after.isEmpty { batch.append(Mutation(entity: Team.entity, id: id, kind: "update", data: after)) }
        submit(batch)
        return id
    }

    /// Set what a pull-request stage does to linked issues: a state of this team, `nil` for
    /// nothing, or `useDefault` to drop the rule (only `merged` has a default).
    public func setPRRule(team teamId: String, stage: String, stateId: String?, useDefault: Bool = false) {
        guard let team = teams[teamId] else { return }
        var rules = Self.prRulesJSON(team)
        if useDefault { rules[stage] = nil } else { rules[stage] = stateId.map(JSON.string) ?? .null }
        updateTeam(teamId, ["github_pr_states": .object(rules)])
    }

    // MARK: Workflow states

    /// A team's states in workflow order (triage → canceled), as settings show them.
    public func workflowStates(_ teamId: String) -> [WorkflowState] {
        states.values.filter { $0.teamId == teamId }.sorted { ($0.type.order, $0.position) < ($1.type.order, $1.position) }
    }

    @discardableResult
    public func createState(team teamId: String, name: String, type: StateType, color: String? = nil) -> String {
        let id = newId()
        let all = workflowStates(teamId)
        let same = all.filter { $0.type == type }
        // New states go last in their category.
        let after = same.last?.position ?? all.filter { $0.type.order < type.order }.last?.position ?? -1
        let next = all.first { $0.position > after }?.position ?? (after + 2)
        submit([Mutation(entity: WorkflowState.entity, id: id, kind: "create", data: [
            "team_id": .string(teamId), "name": .string(name), "type": .string(type.rawValue),
            "color": .string(color ?? type.defaultColor), "position": .number((after + next) / 2),
        ])])
        return id
    }

    public func updateState(_ id: String, name: String? = nil, color: String? = nil) {
        var data: Row = [:]
        // The reserved Duplicate status keeps its name (the server refuses a rename too).
        if let name, states[id]?.locked != true, !name.trimmingCharacters(in: .whitespaces).isEmpty { data["name"] = .string(name.trimmingCharacters(in: .whitespaces)) }
        if let color { data["color"] = .string(color) }
        guard states[id] != nil, !data.isEmpty else { return }
        submit([Mutation(entity: WorkflowState.entity, id: id, kind: "update", data: data)])
    }

    /// Moves a state one place up or down within its category.
    public func moveState(_ id: String, by delta: Int) {
        guard let st = states[id] else { return }
        let same = teamStates(st.teamId).filter { $0.type == st.type }
        guard let i = same.firstIndex(where: { $0.id == id }), same.indices.contains(i + delta) else { return }
        let other = same[i + delta]
        submit([
            Mutation(entity: WorkflowState.entity, id: id, kind: "update", data: ["position": .number(other.position)]),
            Mutation(entity: WorkflowState.entity, id: other.id, kind: "update", data: ["position": .number(st.position)]),
        ])
    }

    /// Whether a state can go: every category a team uses keeps at least one state.
    public func canDeleteState(_ id: String) -> Bool {
        guard let st = states[id], !st.locked else { return false }
        return teamStates(st.teamId).filter { $0.type == st.type }.count > 1
    }

    public func issueCount(state id: String) -> Int { issues.values.filter { $0.stateId == id }.count }

    /// Deletes a state after moving its issues, and any pull-request rule that used it, to `moveTo`
    /// (another state of the same team).
    public func deleteState(_ id: String, moveTo: String) {
        guard canDeleteState(id), let st = states[id], states[moveTo]?.teamId == st.teamId, moveTo != id else { return }
        var batch = issues.values.filter { $0.stateId == id }
            .map { Mutation(entity: Issue.entity, id: $0.id, kind: "update", data: ["state_id": .string(moveTo)]) }
        if let team = teams[st.teamId], team.githubPRStates.values.contains(id) || team.prBranchRules.contains(where: { $0.states.values.contains(id) }) {
            var rules = Self.prRulesJSON(team, replacing: id, with: moveTo)
            for (k, v) in team.githubPRStates { rules[k] = (v == id ? moveTo : v).map(JSON.string) ?? .null }
            batch.append(Mutation(entity: Team.entity, id: team.id, kind: "update", data: ["github_pr_states": .object(rules)]))
        }
        batch.append(Mutation(entity: WorkflowState.entity, id: id, kind: "delete"))
        submit(batch)
    }

    /// Resolve a team key, including keys the team had before it was renamed.
    public func team(forKey key: String) -> Team? {
        let k = key.uppercased()
        return teams.values.first { $0.key == k } ?? teams.values.first { $0.previousKeys.contains(k) }
    }

    // MARK: Cycles

    /// A team's cycles, oldest first.
    public func cycles(team teamId: String) -> [Cycle] {
        cycles.values.filter { $0.teamId == teamId && $0.archivedAt == nil }.sorted { $0.number < $1.number }
    }

    public func currentCycle(team teamId: String, now: Date = Date()) -> Cycle? {
        cycles(team: teamId).first { $0.isActive(at: now) }
    }

    /// The first cycle that has not started yet.
    public func nextCycle(team teamId: String, now: Date = Date()) -> Cycle? {
        cycles(team: teamId).first { $0.isUpcoming(at: now) }
    }

    public func upcomingCycles(team teamId: String, now: Date = Date()) -> [Cycle] {
        cycles(team: teamId).filter { $0.isUpcoming(at: now) }
    }

    public func issues(inCycle cycleId: String) -> [Issue] {
        issues.values.filter { $0.cycleId == cycleId && $0.archivedAt == nil }
    }

    /// Put issues into a cycle, or take them out with `nil`.
    public func setCycle(_ ids: [String], _ cycleId: String?) {
        if let cycleId, cycles[cycleId]?.archivedAt != nil { return }
        updateIssues(ids, ["cycle_id": .from(cycleId)])
    }

    // MARK: Projects

    /// Projects in display order, leaving out archived ones and the ones in "Recently deleted"
    /// (both stay reachable by link and in search).
    public var sortedProjects: [Project] { projects.values.filter(\.isLive).sorted { ($0.sortOrder, $0.name) > ($1.sortOrder, $1.name) } }

    public func projects(team teamId: String) -> [Project] { sortedProjects.filter { $0.teamIds.contains(teamId) } }

    public func issues(inProject projectId: String) -> [Issue] {
        issues.values.filter { $0.projectId == projectId && $0.archivedAt == nil }
    }

    /// Fraction of a project's issues that are completed (canceled ones don't count).
    public func progress(of projectId: String) -> Double {
        let list = issues(inProject: projectId).filter { states[$0.stateId]?.type != .canceled }
        guard !list.isEmpty else { return 0 }
        return Double(list.filter { states[$0.stateId]?.type == .completed }.count) / Double(list.count)
    }

    @discardableResult
    public func createProject(name: String, status: ProjectStatus = .backlog, description: String = "", leadId: String? = nil,
                              teamIds: [String] = [], icon: String? = nil, color: String? = nil,
                              startDate: String? = nil, targetDate: String? = nil, priority: Priority = .none,
                              memberIds: [String] = [], targetResolution: DateResolution = .day, extra: Row = [:]) -> String {
        let id = newId()
        var data: Row = ["name": .string(name), "status": .string(status.rawValue), "description": .string(description), "team_ids": .from(teamIds)]
        if let leadId { data["lead_id"] = .string(leadId) }
        if let icon { data["icon"] = .string(icon) }
        if let color { data["color"] = .string(color) }
        if let startDate { data["start_date"] = .string(startDate) }
        if let targetDate {
            data["target_date"] = .string(FuzzyDate.snap(targetDate, targetResolution, end: true))
            data["target_date_resolution"] = .string(targetResolution.rawValue)
        }
        if priority != .none { data["priority"] = .from(priority.rawValue) }
        if !memberIds.isEmpty { data["member_ids"] = .array(memberIds.map(JSON.string)) }
        let maxOrder = projects.values.map(\.sortOrder).max() ?? 0
        data["sort_order"] = .number(maxOrder + 1)
        for (k, v) in extra { data[k] = v }  // template_id, label_ids (ProjectTemplates.swift)
        submit([Mutation(entity: Project.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Project.entity, id: id, ["created_at": nowJSON, "updated_at": nowJSON, "creator_id": .from(meId)])
        return id
    }

    /// Change project fields (`name`, `description`, `status`, `lead_id`, `team_ids`, dates, …).
    public func updateProject(_ id: String, _ fields: Row) {
        guard projects[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "update", data: fields)])
    }

    /// Moves a project to "Recently deleted"; the server stamps the time and removes it for
    /// good after 30 days (`restoreProject` brings it back).
    public func deleteProject(_ id: String) {
        guard projects[id]?.deletedAt == nil else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "update", data: ["deleted_at": nowJSON])])
    }

    /// Put issues into a project, or take them out with `nil`.
    /// A milestone of another project is cleared in the same write (the server does the same).
    public func setProject(_ ids: [String], _ projectId: String?) {
        let muts = ids.compactMap { id -> Mutation? in
            guard let issue = issues[id] else { return nil }
            var data: Row = ["project_id": .from(projectId)]
            if let m = issue.milestoneId, milestones[m]?.projectId != projectId { data["milestone_id"] = .null }
            return Mutation(entity: Issue.entity, id: id, kind: "update", data: data)
        }
        if !muts.isEmpty { submit(muts) }
    }

    // MARK: Saved views

    /// Issue views for a team (`nil`: workspace views), by name. A project's tabs and
    /// project-list views live on their own pages (`ProjectViews.swift`).
    public func views(team teamId: String?) -> [SavedView] {
        views.values.filter { $0.teamId == teamId && $0.kind == .issues && $0.projectId == nil }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Save a view. `filters` and `display` are JSON strings (`ViewJSON.encode(...)`). The
    /// filters are stamped with the creator's time zone, where calendar-day values such as
    /// `today` resolve for everyone who opens the view.
    @discardableResult
    public func createView(name: String, teamId: String? = nil, filters: String, display: String, shared: Bool = false,
                           description: String? = nil, icon: String? = nil, color: String? = nil, timeZone: TimeZone = .current,
                           extra: Row = [:]) -> String {
        let id = newId()
        var data: Row = [
            "name": .string(name), "shared": .bool(shared),
            "filters": Self.stampZone(Self.parseObject(filters), timeZone.identifier), "display": Self.parseObject(display),
        ]
        if let teamId { data["team_id"] = .string(teamId) }
        if let description { data["description"] = .string(description) }
        if let icon { data["icon"] = .string(icon) }
        if let color { data["color"] = .string(color) }
        data.merge(extra) { _, new in new }
        submit([Mutation(entity: SavedView.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: SavedView.entity, id: id, ["owner_id": .from(meId), "created_at": nowJSON, "updated_at": nowJSON])
        return id
    }

    /// Change a view. Pass `filters`/`display` as JSON strings; other fields as in `fields`.
    public func updateView(_ id: String, name: String? = nil, filters: String? = nil, display: String? = nil, shared: Bool? = nil, fields: Row = [:]) {
        guard let view = views[id] else { return }
        var data = fields
        if let name { data["name"] = .string(name) }
        if let filters {
            // Editing keeps the zone the view was created in; a view saved before zones existed gets the editor's.
            let zone = views[id]?.filters.object?["timeZone"]?.string ?? TimeZone.current.identifier
            data["filters"] = Self.stampZone(Self.parseObject(filters), zone, overwrite: false)
        }
        if let display { data["display"] = Self.parseObject(display) }
        if let shared { data["shared"] = .bool(shared) }
        if view.isPersonalTeamTab {
            // Saving a new layout must not remove a personal tab. Sharing or
            // moving the view must not carry the owner's placement with it.
            if data["shared"]?.bool == true || data["pinned"]?.bool == true ||
                data["team_id"] != nil || data["project_id"] != nil || data["initiative_id"] != nil {
                var options = data["display"]?.object ?? view.display.object ?? [:]
                options.removeValue(forKey: "personalTeamTab")
                data["display"] = .object(options)
            } else if display != nil {
                var options = data["display"]?.object ?? [:]
                options["personalTeamTab"] = .bool(true)
                data["display"] = .object(options)
            }
        }
        guard !data.isEmpty else { return }
        submit([Mutation(entity: SavedView.entity, id: id, kind: "update", data: data)])
    }

    public func deleteView(_ id: String) { submit([Mutation(entity: SavedView.entity, id: id, kind: "delete")]) }

    static func parseObject(_ json: String) -> JSON {
        guard let parsed = FastJSON.parse(Data(json.utf8)), parsed.object != nil else { return .object([:]) }
        return parsed
    }

    /// Sets `timeZone` on a filters object (or only fills it in when `overwrite` is false).
    static func stampZone(_ filters: JSON, _ zone: String, overwrite: Bool = true) -> JSON {
        guard var o = filters.object else { return filters }
        if overwrite || o["timeZone"]?.string == nil { o["timeZone"] = .string(zone) }
        return .object(o)
    }

    // MARK: Subscriptions

    public func subscribers(of issueId: String) -> [User] {
        subscriptions.values.filter { $0.issueId == issueId }.compactMap { users[$0.userId] }.sorted { $0.name < $1.name }
    }

    public func isSubscribed(_ issueId: String, userId: String? = nil) -> Bool {
        guard let who = userId ?? meId else { return false }
        return subscriptions.values.contains { $0.issueId == issueId && $0.userId == who }
    }

    /// Issues the signed-in user follows.
    public var subscribedIssues: [Issue] {
        guard let meId else { return [] }
        return subscriptions.values.filter { $0.userId == meId }.compactMap { issues[$0.issueId] }
    }

    public func subscribe(_ issueId: String, userId: String? = nil) {
        guard let who = userId ?? meId, !isSubscribed(issueId, userId: who) else { return }
        let id = newId()
        submit([Mutation(entity: IssueSubscription.entity, id: id, kind: "create", data: ["issue_id": .string(issueId), "user_id": .string(who)])])
    }

    public func unsubscribe(_ issueId: String, userId: String? = nil) {
        guard let who = userId ?? meId else { return }
        let ids = subscriptions.values.filter { $0.issueId == issueId && $0.userId == who }.map(\.id)
        guard !ids.isEmpty else { return }
        submit(ids.map { Mutation(entity: IssueSubscription.entity, id: $0, kind: "delete") })
    }

    // MARK: Inbox

    /// The signed-in user's notifications, newest first. Soft-deleted ones are hidden, and
    /// snoozed ones unless `includeSnoozed`.
    public func inbox(includeSnoozed: Bool = false, now: Date = Date()) -> [InboxNotification] {
        notifications.values
            .filter { $0.userId == meId && $0.deletedAt == nil && (includeSnoozed || !$0.isSnoozed(at: now)) }
            .sorted { ($0.listedAt, $0.id) > ($1.listedAt, $1.id) }
    }

    public func unreadCount(now: Date = Date()) -> Int { inbox(now: now).filter(\.isUnread).count }

    private func updateNotifications(_ ids: [String], _ fields: Row) {
        let muts = ids.filter { notifications[$0] != nil }.map { Mutation(entity: InboxNotification.entity, id: $0, kind: "update", data: fields) }
        guard !muts.isEmpty else { return }
        submit(muts)
    }

    public func markRead(_ ids: [String]) { updateNotifications(ids.filter { notifications[$0]?.isUnread == true }, ["read_at": nowJSON]) }
    public func markUnread(_ ids: [String]) { updateNotifications(ids.filter { notifications[$0]?.isUnread == false }, ["read_at": .null]) }
    public func markAllRead() { markRead(inbox(includeSnoozed: true).map(\.id)) }
    /// Snoozes notifications until `date` (nil: unsnooze). Not named `snooze`: with a plain
    /// `Date` that name resolved to the triage overload (`snooze(_:until: Date)`, issues in
    /// triage only), so notification snoozes from the inbox menu silently did nothing.
    public func snoozeNotifications(_ ids: [String], until date: Date?) { updateNotifications(ids, ["snoozed_until": .from(date)]) }

    public func deleteNotifications(_ ids: [String]) {
        let ids = ids.filter { notifications[$0] != nil }
        guard !ids.isEmpty else { return }
        submit(ids.map { Mutation(entity: InboxNotification.entity, id: $0, kind: "delete") })
    }

    /// Delete every notification already read.
    public func deleteAllRead() { deleteNotifications(inbox(includeSnoozed: true).filter { !$0.isUnread }.map(\.id)) }

    // MARK: Attachments

    public func attachments(for issueId: String) -> [Attachment] {
        attachments.values.filter { $0.issueId == issueId }.sorted { $0.createdAt < $1.createdAt }
    }

    @discardableResult
    public func addLink(issueId: String, url: String, title: String? = nil, kind: AttachmentKind = .link, metadata: Row = [:]) -> String {
        let id = newId()
        var data: Row = ["issue_id": .string(issueId), "kind": .string(kind.rawValue), "url": .string(url), "metadata": .object(metadata)]
        if let title { data["title"] = .string(title) }
        submit([Mutation(entity: Attachment.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Attachment.entity, id: id, ["creator_id": .from(meId), "created_at": nowJSON])
        return id
    }

    /// List an uploaded file on the issue (upload it first with `SyncEngine.upload`).
    @discardableResult
    public func addFile(issueId: String, file: UploadedFile) -> String {
        let id = newId()
        let data: Row = ["issue_id": .string(issueId), "kind": "file", "file_id": .string(file.id), "url": .string(file.url), "title": .string(file.filename)]
        submit([Mutation(entity: Attachment.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: Attachment.entity, id: id, ["creator_id": .from(meId), "created_at": nowJSON])
        return id
    }

    public func deleteAttachment(_ id: String) { submit([Mutation(entity: Attachment.entity, id: id, kind: "delete")]) }
}
