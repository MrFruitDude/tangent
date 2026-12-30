import Foundation

// Project templates (PROJ-34 to PROJ-37) and page templates (DOC-11). The server
// (`server/src/project_templates.rs`) stores them and, when a project is created with
// `template_id`, makes the template's milestones, initiative links, issues and sub-issues in
// the same batch. The apps prefill the New project dialog from a template, and offer page
// templates on a new, empty page.

/// The project fields a template presets (`project_templates.project`; the server's
/// `PROJECT_PRESETS`). Keys this app doesn't know are kept as they are, so saving or copying a
/// template never drops one.
public struct ProjectPresets: Hashable, Sendable {
    public var name: String?
    public var description: String?
    public var icon: String?
    public var color: String?
    public var status: ProjectStatus?
    public var priority: Int?
    public var leadId: String?
    public var memberIds: [String] = []
    public var teamIds: [String] = []
    public var labelIds: [String] = []
    public var initiativeIds: [String] = []

    public init() {}

    public init(json: JSON?) {
        let o = json?.object ?? [:]
        name = o["name"]?.string
        description = o["description"]?.string
        icon = o["icon"]?.string
        color = o["color"]?.string
        status = o["status"]?.string.flatMap(ProjectStatus.init(rawValue:))
        priority = o["priority"]?.int
        leadId = o["lead_id"]?.string
        memberIds = o["member_ids"]?.array?.compactMap(\.string) ?? []
        teamIds = o["team_ids"]?.array?.compactMap(\.string) ?? []
        labelIds = o["label_ids"]?.array?.compactMap(\.string) ?? []
        initiativeIds = o["initiative_ids"]?.array?.compactMap(\.string) ?? []
        other = o.filter { !Self.known.contains($0.key) }
    }

    static let known: Set<String> = ["name", "description", "icon", "color", "status", "priority", "lead_id", "member_ids", "team_ids", "label_ids", "initiative_ids"]
    /// Preset keys this app doesn't edit, passed through.
    public var other: [String: JSON] = [:]

    public var json: JSON {
        var o: [String: JSON] = other
        if let name, !name.isEmpty { o["name"] = .string(name) }
        if let description, !description.isEmpty { o["description"] = .string(description) }
        if let icon, !icon.isEmpty { o["icon"] = .string(icon) }
        if let color, !color.isEmpty { o["color"] = .string(color) }
        if let status { o["status"] = .string(status.rawValue) }
        if let priority { o["priority"] = .from(priority) }
        if let leadId { o["lead_id"] = .string(leadId) }
        if !memberIds.isEmpty { o["member_ids"] = .from(memberIds) }
        if !teamIds.isEmpty { o["team_ids"] = .from(teamIds) }
        if !labelIds.isEmpty { o["label_ids"] = .from(labelIds) }
        if !initiativeIds.isEmpty { o["initiative_ids"] = .from(initiativeIds) }
        return .object(o)
    }
}

/// A milestone a project template starts with.
public struct TemplateMilestone: Hashable, Sendable {
    public var name: String
    public var description: String

    public init(name: String, description: String = "") {
        self.name = name
        self.description = description
    }

    init?(json: JSON) {
        guard let name = json.object?["name"]?.string else { return nil }
        self.init(name: name, description: json.object?["description"]?.string ?? "")
    }

    public var json: JSON {
        var o: [String: JSON] = ["name": .string(name)]
        if !description.isEmpty { o["description"] = .string(description) }
        return .object(o)
    }
}

/// An issue a project template starts with: its own text and presets, or an issue template
/// (`templateId`) it reuses, plus the milestone it belongs to and its sub-issues.
public struct TemplateIssue: Hashable, Sendable {
    public var title: String
    public var description: String
    /// An issue template (`templates`) whose title, text, presets and sub-issues it brings.
    public var templateId: String?
    public var teamId: String?
    /// The name of one of the template's milestones.
    public var milestone: String?
    public var fields: IssuePresets
    public var children: [TemplateChild]

    public init(title: String = "", description: String = "", templateId: String? = nil, teamId: String? = nil, milestone: String? = nil,
                fields: IssuePresets = IssuePresets(), children: [TemplateChild] = []) {
        self.title = title
        self.description = description
        self.templateId = templateId
        self.teamId = teamId
        self.milestone = milestone
        self.fields = fields
        self.children = children
    }

    init?(json: JSON) {
        guard let o = json.object else { return nil }
        self.init(title: o["title"]?.string ?? "", description: o["description"]?.string ?? "", templateId: o["template_id"]?.string,
                  teamId: o["team_id"]?.string, milestone: o["milestone"]?.string, fields: IssuePresets(json: o["fields"]),
                  children: o["children"]?.array?.compactMap(TemplateChild.init(json:)) ?? [])
    }

    public var json: JSON {
        var o: [String: JSON] = [:]
        if !title.isEmpty { o["title"] = .string(title) }
        if !description.isEmpty { o["description"] = .string(description) }
        if let templateId { o["template_id"] = .string(templateId) }
        if let teamId { o["team_id"] = .string(teamId) }
        if let milestone, !milestone.isEmpty { o["milestone"] = .string(milestone) }
        if !fields.isEmpty { o["fields"] = fields.json }
        if !children.isEmpty { o["children"] = .array(children.map(\.json)) }
        return .object(o)
    }
}

/// A reusable project (`project_templates`): workspace-wide (`teamId` nil) or one team's.
public struct ProjectTemplate: Hashable, Sendable, Identifiable {
    public static let entity = "project_templates"
    public let id: String
    public var name: String
    public var summary: String?
    public var teamId: String?
    public var project: ProjectPresets
    public var milestones: [TemplateMilestone]
    public var issues: [TemplateIssue]
    public var sortOrder: Double
    public var creatorId: String?
    public var updatedAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        summary = row["description"]?.string
        teamId = row["team_id"]?.string
        project = ProjectPresets(json: row["project"])
        milestones = row["milestones"]?.array?.compactMap(TemplateMilestone.init(json:)) ?? []
        issues = row["issues"]?.array?.compactMap(TemplateIssue.init(json:)) ?? []
        sortOrder = row["sort_order"]?.double ?? 0
        creatorId = row["creator_id"]?.string
        updatedAt = Dates.parse(row["updated_at"]?.string) ?? Date()
    }

    /// Issues it makes, sub-issues included (an issue template's own sub-issues are counted by
    /// the caller, who can see the issue templates).
    public var issueCount: Int { issues.reduce(0) { $0 + 1 + $1.children.count } }
}

/// A reusable page (`document_templates`): a title, an icon and a Markdown body.
public struct DocumentTemplate: Hashable, Sendable, Identifiable {
    public static let entity = "document_templates"
    public let id: String
    public var name: String
    public var summary: String?
    public var teamId: String?
    public var title: String?
    public var icon: String?
    public var body: String
    public var sortOrder: Double

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        summary = row["description"]?.string
        teamId = row["team_id"]?.string
        title = row["title"]?.string
        icon = row["icon"]?.string
        body = row["body"]?.string ?? ""
        sortOrder = row["sort_order"]?.double ?? 0
    }
}

/// What the New project dialog holds.
public struct NewProjectDraft: Hashable, Sendable {
    public var name = ""
    public var summary = ""
    public var status: ProjectStatus = .planned
    public var priority: Priority = .none
    public var leadId: String?
    public var memberIds: [String] = []
    public var teamIds: [String] = []
    public var labelIds: [String] = []
    public var initiativeIds: [String] = []
    public var icon: String?
    public var color: String?
    public var targetDate: String?
    public var targetResolution: DateResolution = .day
    public var templateId: String?
    /// Teams picked by hand, or the team whose page opened the dialog: kept when the template changes.
    public var pickedTeamIds: [String] = []

    public init(teamIds: [String] = []) {
        self.teamIds = teamIds
        pickedTeamIds = teamIds
    }

    /// The teams menu: a team picked or unpicked by hand.
    public mutating func toggleTeam(_ id: String) {
        if let i = teamIds.firstIndex(of: id) { teamIds.remove(at: i) } else { teamIds.append(id) }
        if let i = pickedTeamIds.firstIndex(of: id) { pickedTeamIds.remove(at: i) } else if teamIds.contains(id) { pickedTeamIds.append(id) }
    }
}

extension Workspace {
    /// Every project template I can see.
    public var projectTemplates: [String: ProjectTemplate] {
        indexed("projectTemplates", on: [ProjectTemplate.entity]) { rawRows(ProjectTemplate.entity).compactMapValues(ProjectTemplate.init(row:)) }
    }

    /// Every page template I can see.
    public var documentTemplates: [String: DocumentTemplate] {
        indexed("documentTemplates", on: [DocumentTemplate.entity]) { rawRows(DocumentTemplate.entity).compactMapValues(DocumentTemplate.init(row:)) }
    }

    private static func ordered<T>(_ list: [T], team: (T) -> String?, order: (T) -> Double, name: (T) -> String) -> [T] {
        list.sorted { (team($0) == nil ? 0 : 1, team($0) ?? "", order($0), name($0)) < (team($1) == nil ? 0 : 1, team($1) ?? "", order($1), name($1)) }
    }

    /// Workspace templates first, then each team's.
    public var sortedProjectTemplates: [ProjectTemplate] {
        Self.ordered(Array(projectTemplates.values), team: \.teamId, order: \.sortOrder, name: \.name)
    }

    public var sortedDocumentTemplates: [DocumentTemplate] {
        Self.ordered(Array(documentTemplates.values), team: \.teamId, order: \.sortOrder, name: \.name)
    }

    /// Templates offered in the New project dialog for a project in `teamIds`: the workspace's,
    /// and those of the teams it is in. With no team picked yet, every template (a team's adds
    /// its team when chosen).
    public func projectTemplates(forTeams teamIds: [String]) -> [ProjectTemplate] {
        sortedProjectTemplates.filter { t in
            guard let team = t.teamId else { return true }
            return (teamIds.isEmpty || teamIds.contains(team)) && teams[team]?.isActive == true
        }
    }

    /// `teams.default_project_template_id`: the template a team's New project starts from.
    public func defaultProjectTemplate(team teamId: String) -> ProjectTemplate? {
        guard let id = rawRow(Team.entity, teamId)?["default_project_template_id"]?.string, let t = projectTemplates[id] else { return nil }
        return t.teamId == nil || t.teamId == teamId ? t : nil
    }

    public func setDefaultProjectTemplate(team teamId: String, _ templateId: String?) {
        submit([Mutation(entity: Team.entity, id: teamId, kind: "update", data: ["default_project_template_id": .from(templateId)])])
    }

    /// The dialog after picking `template` (nil: none). What I changed by hand
    /// stays: a field still holding what the previous template (or a blank dialog) put there
    /// takes the new template's preset, or goes back to blank; a field I changed keeps my
    /// choice. A team template brings its team; teams picked by hand stay.
    public func apply(_ template: ProjectTemplate?, to draft: NewProjectDraft) -> NewProjectDraft {
        let was = prefill(draft.templateId.flatMap { projectTemplates[$0] })
        let new = prefill(template)
        func pick<V: Equatable>(_ field: KeyPath<NewProjectDraft, V>) -> V { draft[keyPath: field] == was[keyPath: field] ? new[keyPath: field] : draft[keyPath: field] }
        let typedName = draft.name.trimmingCharacters(in: .whitespaces).isEmpty || draft.name == was.name ? nil : draft.name
        let typedSummary = draft.summary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || draft.summary == was.summary ? nil : draft.summary
        // Teams the previous template brought go; teams picked by hand (or the page's) stay.
        var d = NewProjectDraft(teamIds: draft.pickedTeamIds)
        d.targetDate = draft.targetDate
        d.targetResolution = draft.targetResolution
        d.templateId = template?.id
        d.name = typedName ?? new.name
        d.summary = typedSummary ?? new.summary
        d.status = pick(\.status)
        d.priority = pick(\.priority)
        d.leadId = pick(\.leadId)
        d.memberIds = pick(\.memberIds)
        d.labelIds = pick(\.labelIds)
        d.initiativeIds = pick(\.initiativeIds)
        d.icon = pick(\.icon)
        d.color = pick(\.color)
        for team in new.teamIds where !d.teamIds.contains(team) { d.teamIds.append(team) }
        return d
    }

    /// A blank dialog with `template`'s presets (what it puts in the fields).
    private func prefill(_ template: ProjectTemplate?) -> NewProjectDraft {
        var d = NewProjectDraft()
        guard let t = template else { return d }
        let p = t.project
        d.templateId = t.id
        d.name = p.name ?? ""
        d.summary = p.description ?? ""
        if let s = p.status { d.status = s }
        if let v = p.priority, let pr = Priority(rawValue: v) { d.priority = pr }
        if let lead = p.leadId, users[lead] != nil { d.leadId = lead }
        d.memberIds = p.memberIds.filter { users[$0] != nil }
        d.labelIds = p.labelIds.filter { projectLabels[$0] != nil }
        d.initiativeIds = p.initiativeIds.filter { initiatives[$0] != nil }
        d.icon = p.icon
        d.color = p.color
        d.teamIds = ([t.teamId].compactMap { $0 } + p.teamIds).filter { self.teams[$0]?.isActive == true }
        return d
    }

    /// Create the project in the dialog. With a template the server adds its milestones,
    /// initiative links, issues and sub-issues in the same batch.
    @discardableResult
    public func createProject(from d: NewProjectDraft) -> String {
        createProject(name: d.name.trimmingCharacters(in: .whitespaces), status: d.status, description: d.summary, leadId: d.leadId,
                      teamIds: d.teamIds, icon: d.icon, color: d.color, targetDate: d.targetDate, priority: d.priority, memberIds: d.memberIds,
                      targetResolution: d.targetResolution, extra: projectExtras(d))
    }

    private func projectExtras(_ d: NewProjectDraft) -> Row {
        var r: Row = [:]
        if let t = d.templateId { r["template_id"] = .string(t) }
        if !d.labelIds.isEmpty { r["label_ids"] = .from(d.labelIds) }
        return r
    }

    /// The template that made a project.
    public func template(ofProject projectId: String) -> ProjectTemplate? {
        rawRow(Project.entity, projectId)?["template_id"]?.string.flatMap { projectTemplates[$0] }
    }

    /// Create or edit a project template (team nil: the workspace's).
    @discardableResult
    public func saveProjectTemplate(id: String? = nil, name: String, summary: String? = nil, teamId: String?, project: ProjectPresets = ProjectPresets(),
                                    milestones: [TemplateMilestone] = [], issues: [TemplateIssue] = []) -> String {
        let tid = id ?? makeId()
        let data: Row = ["name": .string(name), "description": .from(summary), "team_id": .from(teamId), "project": project.json,
                         "milestones": .array(milestones.map(\.json)), "issues": .array(issues.map(\.json))]
        submit([Mutation(entity: ProjectTemplate.entity, id: tid, kind: id == nil ? "create" : "update", data: data)])
        if id == nil { patchLocal(entity: ProjectTemplate.entity, id: tid, ["creator_id": .from(meId), "updated_at": .string(Dates.now())]) }
        return tid
    }

    public func renameProjectTemplate(_ id: String, _ name: String) {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty, projectTemplates[id]?.name != n else { return }
        submit([Mutation(entity: ProjectTemplate.entity, id: id, kind: "update", data: ["name": .string(n)])])
    }

    /// A copy named "<name> (copy)", right after the original.
    @discardableResult
    public func duplicateProjectTemplate(_ id: String) -> String? {
        guard let t = projectTemplates[id] else { return nil }
        let copy = saveProjectTemplate(name: Self.copyName(t.name), summary: t.summary, teamId: t.teamId, project: t.project, milestones: t.milestones, issues: t.issues)
        return copy
    }

    public func deleteProjectTemplate(_ id: String) {
        submit([Mutation(entity: ProjectTemplate.entity, id: id, kind: "delete")])
    }

    static func copyName(_ name: String) -> String { String("\(name) (copy)".prefix(80)) }

    // MARK: Page templates

    /// Page templates offered on a page: the workspace's, and those of the teams the page
    /// belongs to (a team page, a project's teams, an issue's team), or of my teams for a
    /// private or workspace page.
    public func documentTemplates(forDocument id: String) -> [DocumentTemplate] {
        let teamsHere: [String]
        switch place(ofDocument: id) {
        case .team(let t): teamsHere = [t]
        case .project(let p): teamsHere = projects[p]?.teamIds ?? []
        case .issue(let i): teamsHere = issues[i].map { [$0.teamId] } ?? []
        case .personal, .workspace, .initiative: teamsHere = sortedTeams.filter { t in meId.map { isMember($0, of: t.id) } ?? false }.map(\.id)
        }
        return sortedDocumentTemplates.filter { $0.teamId == nil || teamsHere.contains($0.teamId!) }
    }

    /// Whether a page is new and empty, so templates are offered on it.
    public func offersTemplates(_ id: String) -> Bool {
        guard let d = documents[id], !d.isTextMissing, canEditDocument(id) else { return false }
        let blankTitle = d.title.isEmpty || d.title == "Untitled"
        return blankTitle && d.body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !documentTemplates(forDocument: id).isEmpty
    }

    /// Fill a page from a template: its title (when the page is untitled), icon and body.
    public func apply(documentTemplate tid: String, to docId: String) {
        guard let t = documentTemplates[tid], let d = documents[docId] else { return }
        var fields: Row = ["body": .string(t.body)]
        if let title = t.title?.trimmingCharacters(in: .whitespaces), !title.isEmpty, d.title.isEmpty || d.title == "Untitled" { fields["title"] = .string(t.title!) }
        if let icon = t.icon, !icon.isEmpty { fields["icon"] = .string(icon) }
        updateDocument(docId, fields)
    }

    @discardableResult
    public func saveDocumentTemplate(id: String? = nil, name: String, summary: String? = nil, teamId: String?, title: String? = nil, icon: String? = nil, body: String = "") -> String {
        let tid = id ?? makeId()
        let data: Row = ["name": .string(name), "description": .from(summary), "team_id": .from(teamId), "title": .from(title), "icon": .from(icon), "body": .string(body)]
        submit([Mutation(entity: DocumentTemplate.entity, id: tid, kind: id == nil ? "create" : "update", data: data)])
        return tid
    }

    public func renameDocumentTemplate(_ id: String, _ name: String) {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty, documentTemplates[id]?.name != n else { return }
        submit([Mutation(entity: DocumentTemplate.entity, id: id, kind: "update", data: ["name": .string(n)])])
    }

    @discardableResult
    public func duplicateDocumentTemplate(_ id: String) -> String? {
        guard let t = documentTemplates[id] else { return nil }
        return saveDocumentTemplate(name: Self.copyName(t.name), summary: t.summary, teamId: t.teamId, title: t.title, icon: t.icon, body: t.body)
    }

    public func deleteDocumentTemplate(_ id: String) {
        submit([Mutation(entity: DocumentTemplate.entity, id: id, kind: "delete")])
    }
}

/// The question Delete asks on a project or page template in Settings › Templates.
public struct TemplateDeletePrompt: Equatable, Sendable {
    public enum Kind: Sendable { case project, page }
    public var kind: Kind
    public var name: String

    public init(kind: Kind, name: String) {
        self.kind = kind
        self.name = name
    }

    public var title: String { "Delete \(kind == .project ? "project" : "page") template “\(name)”?" }
    public var message: String {
        "\(kind == .project ? "Projects" : "Pages") already made from it keep what it gave them. This can't be undone."
    }
    public var confirm: String { "Delete" }
}

