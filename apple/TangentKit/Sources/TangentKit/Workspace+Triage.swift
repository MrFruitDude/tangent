import Foundation

/// The triage queue (`server/src/triage.rs`): a team opt-in, where new issues from integrations
/// and from people outside the team start, and the actions that take an issue out of it:
/// accept (to the team's default status), decline (a canceled status), mark as duplicate and
/// merge, and snooze.
extension Workspace {
    /// The team's triage status, when triage is on.
    public func triageState(team teamId: String) -> WorkflowState? {
        teamStates(teamId).first { $0.type == .triage }
    }

    /// Triage is on for the team (it has its triage status).
    public func triageEnabled(_ teamId: String) -> Bool {
        guard let team = teams[teamId] else { return false }
        return team.triageEnabled && triageState(team: teamId) != nil
    }

    /// Turn the team's triage queue on or off. Off moves what is still in triage to the default
    /// status (the server does it, in the same write).
    public func setTriageEnabled(team teamId: String, _ on: Bool) {
        guard let team = teams[teamId], team.triageEnabled != on else { return }
        updateTeam(teamId, ["triage_enabled": .bool(on)])
    }

    public func setTriageRequiresPriority(team teamId: String, _ on: Bool) {
        guard let team = teams[teamId], team.triageRequirePriority != on else { return }
        updateTeam(teamId, ["triage_require_priority": .bool(on)])
    }

    public func isInTriage(_ issue: Issue) -> Bool { states[issue.stateId]?.type == .triage }

    /// Snoozed now: hidden from the triage list until its time (or new activity, which the
    /// server turns into a cleared snooze).
    public func isSnoozed(_ issue: Issue, now: Date = Date()) -> Bool {
        guard let until = issue.snoozedUntil else { return false }
        return until > now && isInTriage(issue)
    }

    /// Where a new issue starts: triage when it is made in the triage view, or when I am not a
    /// member of a team that has triage on (the server routes the same way); else the default.
    public func newIssueStartState(team teamId: String, inTriageView: Bool) -> WorkflowState? {
        if let triage = triageState(team: teamId), triageEnabled(teamId) {
            if inTriageView { return triage }
            if let me = meId, !isMember(me, of: teamId) { return triage }
        }
        return defaultState(team: teamId)
    }

    /// Whether `userId` belongs to the team. A replica with no membership rows at all (an older
    /// server) counts everyone as a member, as `defaultTemplate` does.
    func isMember(_ userId: String, of teamId: String) -> Bool {
        teamMembers.isEmpty || teamMembers.values.contains { $0.teamId == teamId && $0.userId == userId }
    }

    /// The status Accept moves an issue to: the team's default for new issues.
    public func acceptState(team teamId: String) -> WorkflowState? { defaultState(team: teamId) }

    /// The status Decline moves an issue to: the team's first canceled status (not Duplicate).
    public func declineState(team teamId: String) -> WorkflowState? {
        let canceled = teamStates(teamId).filter { $0.type == .canceled }
        return canceled.first { !$0.locked } ?? canceled.first
    }

    /// Why these issues cannot be accepted yet, if they cannot: the team wants a priority first.
    public func acceptBlocker(_ ids: [String]) -> String? {
        let missing = ids.compactMap { issues[$0] }.filter { teams[$0.teamId]?.triageRequirePriority == true && $0.priority == .none }
        guard !missing.isEmpty else { return nil }
        return missing.count == 1 ? "Set a priority before accepting \(identifier(missing[0]))." : "Set a priority before accepting these \(missing.count) issues."
    }

    /// Accept: each issue moves to its team's default status, with an optional comment.
    @discardableResult
    public func acceptTriage(_ ids: [String], comment: String = "") -> Bool {
        guard acceptBlocker(ids) == nil else { return false }
        var muts: [Mutation] = []
        for id in ids {
            guard let issue = issues[id], let target = acceptState(team: issue.teamId) else { continue }
            muts.append(Mutation(entity: Issue.entity, id: id, kind: "update", data: ["state_id": .string(target.id)]))
            muts += commentMutation(id, comment)
        }
        guard !muts.isEmpty else { return false }
        submit(muts)
        return true
    }

    /// Decline: each issue moves to a canceled status, with an optional explanation.
    @discardableResult
    public func declineTriage(_ ids: [String], comment: String = "") -> Bool {
        var muts: [Mutation] = []
        for id in ids {
            guard let issue = issues[id], let target = declineState(team: issue.teamId) else { continue }
            muts.append(Mutation(entity: Issue.entity, id: id, kind: "update", data: ["state_id": .string(target.id)]))
            muts += commentMutation(id, comment)
        }
        guard !muts.isEmpty else { return false }
        submit(muts)
        return true
    }

    private func commentMutation(_ issueId: String, _ text: String) -> [Mutation] {
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return [] }
        return [Mutation(entity: Comment.entity, id: UUID().uuidString.lowercased(), kind: "create", data: ["issue_id": .string(issueId), "body": .string(body)])]
    }

    /// Mark as duplicate and merge: the issue becomes a duplicate of `canonicalId` (its team's
    /// Duplicate status, a canceled one) and its attachments move there (the server does both).
    @discardableResult
    public func mergeDuplicate(_ id: String, into canonicalId: String) -> Bool {
        guard id != canonicalId, let issue = issues[id], issues[canonicalId] != nil else { return false }
        submit([Mutation(entity: Issue.entity, id: id, kind: "update", data: ["merge_into": .string(canonicalId)])])
        // Show the outcome before the server's ops arrive; never sent.
        if let dup = teamStates(issue.teamId).first(where: { $0.locked }) {
            overwriteLocal(entity: Issue.entity, id: id, ["state_id": .string(dup.id), "merge_into": .null])
        }
        for a in attachments.values where a.issueId == id {
            overwriteLocal(entity: Attachment.entity, id: a.id, ["issue_id": .string(canonicalId)])
        }
        return true
    }

    /// Issues a merge could go into: open issues other than these, most recently updated first.
    public func mergeCandidates(excluding ids: [String], limit: Int = 50) -> [Issue] {
        let skip = Set(ids)
        return issues.values.filter { !skip.contains($0.id) && $0.archivedAt == nil && states[$0.stateId]?.type.isClosed == false }
            .sorted { $0.updatedAt > $1.updatedAt }.prefix(limit).map { $0 }
    }

    /// Snooze issues in triage until `until`, for everyone.
    public func snooze(_ ids: [String], until: Date) {
        let inTriage = ids.filter { issues[$0].map(isInTriage) == true }
        updateIssues(inTriage, ["snoozed_until": .string(Dates.fractional.string(from: until))])
        // The server stamps who snoozed; show it before its op arrives (never sent).
        for id in inTriage { overwriteLocal(entity: Issue.entity, id: id, ["snoozed_by": .from(meId)]) }
    }

    public func unsnooze(_ ids: [String]) {
        updateIssues(ids.filter { issues[$0]?.snoozedUntil != nil }, ["snoozed_until": .null])
    }

    /// Snooze choices: (title, time).
    public static func snoozeOptions(now: Date = Date(), calendar: Calendar = .current) -> [(String, Date)] {
        let morning = { (d: Date) in calendar.date(bySettingHour: 9, minute: 0, second: 0, of: d) ?? d }
        let tomorrow = morning(calendar.date(byAdding: .day, value: 1, to: now) ?? now)
        var monday = calendar.nextDate(after: now, matching: DateComponents(hour: 9, minute: 0, weekday: 2), matchingPolicy: .nextTime) ?? tomorrow
        if calendar.isDate(monday, inSameDayAs: tomorrow) { monday = calendar.date(byAdding: .day, value: 7, to: monday) ?? monday }
        return [
            ("In one hour", now.addingTimeInterval(3600)),
            ("In four hours", now.addingTimeInterval(4 * 3600)),
            ("Tomorrow morning", tomorrow),
            ("Next Monday", monday),
            ("In a month", morning(calendar.date(byAdding: .month, value: 1, to: now) ?? now)),
        ]
    }
}

extension ViewFilter {
    /// A status condition names a triage status (by id, name or type): then the view shows
    /// triage issues (TRI-16).
    @MainActor
    public func namesTriage(in ws: Workspace) -> Bool {
        for c in conditions where c.op == .in || c.op == .includesAll {
            switch c.field {
            case .statusType where c.values.contains("triage"): return true
            case .status:
                for v in c.values.compactMap({ $0 }) {
                    if ws.states[v]?.type == .triage { return true }
                    if ws.states.values.contains(where: { $0.type == .triage && $0.name == v }) { return true }
                }
            default: break
            }
        }
        return groups.contains { $0.namesTriage(in: ws) }
    }
}
