import Foundation

/// What the template editor (Settings › Templates) holds until it is saved, and the rules for
/// moving it between teams and projects. The view only draws it.
public struct TemplateForm: Equatable, Sendable {
    public var id: String?
    public var name = ""
    public var summary = ""
    /// nil: a workspace template, usable in every team.
    public var teamId: String?
    public var isForm = false
    public var title = ""
    public var body = ""
    public var fields = IssuePresets()
    public var children: [TemplateChild] = []
    public var form: [FormInput] = []

    public init(teamId: String?) { self.teamId = teamId }

    public init(_ t: IssueTemplate) {
        id = t.id; name = t.name; summary = t.summary ?? ""; teamId = t.teamId; isForm = t.isForm
        title = t.title ?? ""; body = t.body; fields = t.fields; children = t.children; form = t.form
    }

    /// Moving to another team (nil: the workspace) drops only the presets the new scope
    /// cannot keep, on the template and on each sub-issue: a status or cycle of another team,
    /// an estimate off the new team's scale, and team labels (each becomes the new team's
    /// label of the same name when there is one). A workspace template takes no status, cycle,
    /// estimate or team label at all; the server refuses them too.
    @MainActor
    public mutating func setTeam(_ t: String?, in ws: Workspace) {
        guard t != teamId else { return }
        teamId = t
        fields = Self.presets(fields, movedTo: t, in: ws)
        for i in children.indices { children[i].fields = Self.presets(children[i].fields, movedTo: t, in: ws) }
        // An answer that fills the estimate needs a team scale to check it against.
        if t == nil { for i in form.indices where form[i].mapsTo == .estimate { form[i].mapsTo = nil } }
    }

    @MainActor
    static func presets(_ p: IssuePresets, movedTo t: String?, in ws: Workspace) -> IssuePresets {
        var p = p
        if let d = p.delegateId, !agentOptions(team: t, in: ws).contains(where: { $0.id == d }) { p.delegateId = nil }
        if let s = p.stateId, t == nil || ws.states[s]?.teamId != t { p.stateId = nil }
        if let c = p.cycleId, t == nil || ws.cycles[c]?.teamId != t { p.cycleId = nil }
        if let e = p.estimate, !(t.map { ws.estimateSettings(team: $0).values.contains(e) } ?? false) { p.estimate = nil }
        if let ids = p.labelIds {
            let kept = t.map { team in ids.compactMap { ws.equivalentLabel($0, team: team) } } ?? ids.filter { ws.labels[$0]?.teamId == nil }
            p.labelIds = kept.reduce(into: []) { if !$0.contains($1) { $0.append($1) } }
        }
        return p
    }

    /// The agents the template may preset (ISS-47): those that work in its team, or for a
    /// workspace template those that work in every team. The server checks the same.
    @MainActor
    public func agentOptions(in ws: Workspace) -> [User] { Self.agentOptions(team: teamId, in: ws) }

    @MainActor
    static func agentOptions(team t: String?, in ws: Workspace) -> [User] {
        if let t { return ws.assignableAgents(teams: [t]) }
        return ws.users.values.filter { $0.isAgent && $0.active && $0.agentAssignable && !$0.agentPaused && $0.agentOnlyFor == nil && $0.agentTeams == nil }.sorted { $0.name < $1.name }
    }

    /// The template's agent when it can no longer be preset here: uninstalled, mention-only, or
    /// out of this scope's reach since the template was saved. The editor shows it as
    /// unavailable with `reason`, and saving drops it (the server drops a stale agent too), so
    /// other preset changes still save.
    public struct UnavailableAgent: Equatable, Sendable {
        public var id: String
        public var name: String
        public var reason: String
    }

    @MainActor
    public func unavailableAgent(in ws: Workspace) -> UnavailableAgent? {
        guard let d = fields.delegateId else { return nil }
        return Self.unavailable(d, team: teamId, in: ws)
    }

    @MainActor
    static func unavailable(_ d: String, team t: String?, in ws: Workspace) -> UnavailableAgent? {
        guard !agentOptions(team: t, in: ws).contains(where: { $0.id == d }) else { return nil }
        guard let u = ws.users[d] else { return UnavailableAgent(id: d, name: "Unknown agent", reason: "This agent no longer exists. It will be removed when you save.") }
        let why: String
        if !u.isAgent || !u.active { why = "\(u.name) is no longer installed." }
        else if !u.agentAssignable { why = "\(u.name) can only be mentioned, not delegated issues." }
        else if u.agentPaused { why = "\(u.name) is paused." }
        else if u.agentOnlyFor != nil && (t == nil || u.agentOnlyFor != ws.meId) { why = "\(u.name) takes work only from the person who connected it." }
        else if t == nil { why = "\(u.name) works in some teams only, and a workspace template needs an agent that works in every team." }
        else { why = "\(u.name) can't work in this team." }
        return UnavailableAgent(id: d, name: u.name, reason: why + " It will be removed when you save.")
    }

    /// The form as it is saved: agents that can no longer be preset are left out, on the
    /// template and on each sub-issue.
    @MainActor
    public func droppingUnavailableAgents(in ws: Workspace) -> TemplateForm {
        var f = self
        if let d = f.fields.delegateId, Self.unavailable(d, team: f.teamId, in: ws) != nil { f.fields.delegateId = nil }
        for i in f.children.indices {
            if let d = f.children[i].fields.delegateId, Self.unavailable(d, team: f.teamId, in: ws) != nil { f.children[i].fields.delegateId = nil }
        }
        return f
    }

    /// The project preset; a milestone of another project goes with the old one.
    @MainActor
    public mutating func setProject(_ p: String?, in ws: Workspace) {
        fields.projectId = p
        if let m = fields.milestoneId, p == nil || ws.milestones[m]?.projectId != p { fields.milestoneId = nil }
    }

    /// The milestone preset: one of the preset project's milestones, or none.
    @MainActor
    public mutating func setMilestone(_ m: String?, in ws: Workspace) {
        guard let m else { fields.milestoneId = nil; return }
        guard let p = fields.projectId, ws.milestones[m]?.projectId == p else { return }
        fields.milestoneId = m
    }

    /// The milestones the preset project offers (none without a project preset).
    @MainActor
    public func milestoneOptions(in ws: Workspace) -> [Milestone] {
        fields.projectId.map { ws.milestones(of: $0) } ?? []
    }

    /// The estimates the template may preset: its team's scale, or nil for a workspace
    /// template or a team that does not use estimates.
    @MainActor
    public func estimateOptions(in ws: Workspace) -> (scale: EstimateScale, values: [Int])? {
        guard let t = teamId else { return nil }
        let s = ws.estimateSettings(team: t)
        return s.values.isEmpty ? nil : (s.scale, s.values)
    }

    /// The estimate preset; a value off the team's scale is ignored.
    @MainActor
    public mutating func setEstimate(_ v: Int?, in ws: Workspace) {
        guard let v else { fields.estimate = nil; return }
        guard estimateOptions(in: ws)?.values.contains(v) == true else { return }
        fields.estimate = v
    }

    /// The due-date preset, a day (YYYY-MM-DD) as the server stores it.
    public mutating func setDueDate(_ day: Date?) {
        fields.dueDate = day.map { DueBadge.format($0) }
    }
}

extension Workspace {
    /// Create or edit the template the editor holds. Sub-issues without a title and form
    /// inputs without a label are left out.
    @discardableResult
    public func saveTemplate(_ form: TemplateForm) -> String {
        let f = form.droppingUnavailableAgents(in: self)
        let name = f.name.trimmingCharacters(in: .whitespaces)
        let children = f.children.filter { !$0.title.trimmingCharacters(in: .whitespaces).isEmpty }
        return saveTemplate(id: f.id, name: name, summary: f.summary.isEmpty ? nil : f.summary, teamId: f.teamId, isForm: f.isForm,
                            title: f.isForm || f.title.isEmpty ? nil : f.title, body: f.isForm ? "" : f.body, fields: f.fields,
                            children: children, form: f.form.filter { !$0.label.trimmingCharacters(in: .whitespaces).isEmpty })
    }
}
