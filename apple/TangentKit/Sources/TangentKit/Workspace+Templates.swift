import Foundation

/// What the new-issue composer holds, independent of the UI: the issue's fields plus the
/// template it came from and how it came in. Saved as a draft (`drafts.fields`) and as this
/// device's auto-draft (`stashComposer`).
public struct IssueFields: Codable, Hashable, Sendable {
    public var teamId: String
    public var title = ""
    public var description = ""
    public var stateId: String?
    public var priority = 0
    public var assigneeId: String?
    /// An agent the issue is delegated to (a template's preset or the Assignee menu's agents).
    public var delegateId: String?
    public var labelIds: [String] = []
    public var parentId: String?
    public var projectId: String?
    public var cycleId: String?
    public var milestoneId: String?
    public var estimate: Int?
    public var dueDate: String?
    /// URLs attached as links once the issue exists.
    public var links: [String] = []
    public var templateId: String?
    /// `IssueSource` raw value; nil lets the server decide (`app`).
    public var source: String?
    /// A form template's answers, by input id (checkboxes hold every ticked option).
    public var formValues: [String: [String]] = [:]

    public init(teamId: String) { self.teamId = teamId }

    /// Nothing typed or picked beyond where it was opened.
    public var hasContent: Bool {
        !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || formValues.values.contains { $0.contains { !$0.isEmpty } }
    }

    public var json: JSON {
        (try? JSONDecoder().decode(JSON.self, from: JSONCoding.encode(self))) ?? .object([:])
    }

    public init?(json: JSON) {
        guard let data = try? JSONEncoder().encode(json), let f = try? JSONDecoder().decode(IssueFields.self, from: data) else { return nil }
        self = f
    }
}

/// Placeholder text in a template body: `{{what to write here}}`. It reads as a prompt in the
/// editor and is removed from whatever the filer leaves unfilled when the issue is created.
public enum Placeholders {
    public static func ranges(in text: String) -> [Range<String.Index>] {
        var out: [Range<String.Index>] = []
        var from = text.startIndex
        while let open = text.range(of: "{{", range: from..<text.endIndex),
              let close = text.range(of: "}}", range: open.upperBound..<text.endIndex) {
            let inner = text[open.upperBound..<close.lowerBound]
            if !inner.contains("\n"), !inner.contains("{{") {
                out.append(open.lowerBound..<close.upperBound)
                from = close.upperBound
            } else {
                from = open.upperBound
            }
        }
        return out
    }

    /// The prompts still waiting to be replaced.
    public static func prompts(in text: String) -> [String] {
        ranges(in: text).map { String(text[$0].dropFirst(2).dropLast(2)).trimmingCharacters(in: .whitespaces) }
    }

    /// The text with every unfilled placeholder removed; a line left holding only a list marker
    /// or nothing keeps its line break, trailing spaces go.
    public static func strip(_ text: String) -> String {
        var out = text
        for r in ranges(in: text).reversed() { out.removeSubrange(r) }
        let lines = out.components(separatedBy: "\n").map { line -> String in
            var l = line
            while l.last == " " { l.removeLast() }
            return l
        }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// A form template filled in: the issue to create, or the inputs still missing.
public struct FormResult: Sendable {
    public var fields: IssueFields
    /// Required inputs left empty (labels, in form order).
    public var missing: [String]
}

extension Workspace {
    private func newTemplateId() -> String { UUID().uuidString.lowercased() }

    // MARK: Templates

    /// Templates usable in a team (workspace ones and that team's), in order.
    public func templates(for teamId: String?) -> [IssueTemplate] {
        // Sub-teams use the templates of every team above them (TEAM-21).
        let lending = teamId.map { teamsLending(to: $0) } ?? []
        return templates.values.filter { $0.teamId == nil || $0.teamId == teamId || $0.teamId.map(lending.contains) == true }
            .sorted { ($0.teamId == nil ? 1 : 0, $0.sortOrder, $0.name) < ($1.teamId == nil ? 1 : 0, $1.sortOrder, $1.name) }
    }

    /// Every template I can see, team ones grouped after the workspace's.
    public var sortedTemplates: [IssueTemplate] {
        templates.values.sorted { ($0.teamId ?? "", $0.sortOrder, $0.name) < ($1.teamId ?? "", $1.sortOrder, $1.name) }
    }

    /// The template a new issue in `teamId` starts from: the team's default for its members,
    /// or its default for everyone else.
    public func defaultTemplate(team teamId: String) -> IssueTemplate? {
        guard let team = teams[teamId] else { return nil }
        let member = meId.map { isMember($0, of: teamId) } ?? false
        let id = member ? team.defaultTemplateId : team.nonmemberTemplateId
        return id.flatMap { templates[$0] }.keep { $0.teamId == nil || $0.teamId.map(teamsLending(to: teamId).contains) == true }
    }

    /// An agent that issues of `team` can be delegated to (installed, assignable, reaching it).
    public func canDelegate(to agent: String, team: String) -> Bool {
        assignableAgents(teams: [team]).contains { $0.id == agent }
    }

    /// A template's status preset as a status of `team`: itself, or (a parent team's template in
    /// a sub-team that uses the parent's workflow) the sub-team's mirror of it.
    func presetState(_ id: String, team: String?) -> String? {
        guard let team else { return nil }
        if states[id]?.teamId == team { return id }
        var cur = id
        // Down the chain: the mirror of the mirror… in `team`.
        for _ in 0..<SubTeams.maxLevels {
            guard let next = states.values.first(where: { $0.inheritedFrom == cur && ($0.teamId == team || teamAncestors(team).contains($0.teamId)) }) else { return nil }
            if next.teamId == team { return next.id }
            cur = next.id
        }
        return nil
    }

    /// A template by id, or by name (case-insensitive) among those usable in the team.
    public func template(named key: String, team teamId: String?) -> IssueTemplate? {
        if let t = templates(for: teamId).first(where: { $0.id == key }) { return t }
        let k = key.trimmingCharacters(in: .whitespaces).lowercased()
        return templates(for: teamId).first { $0.name.lowercased() == k }
    }

    /// The composer moved to another team: that team's default status, no cycle, its own
    /// copies of the labels, the estimate only when its scale has that value, and the agent
    /// only when it works there.
    public func move(_ fields: IssueFields, toTeam t: String) -> IssueFields {
        var f = fields
        guard t != f.teamId else { return f }
        f.teamId = t
        if let id = f.assigneeId, !canAssign(id, team: t) { f.assigneeId = nil }
        f.stateId = defaultState(team: t)?.id
        f.cycleId = nil
        f.labelIds = f.labelIds.compactMap { equivalentLabel($0, team: t) }
        if let e = f.estimate, !estimateSettings(team: t).values.contains(e) { f.estimate = nil }
        if let d = f.delegateId, !canDelegate(to: d, team: t) { f.delegateId = nil }
        return f
    }

    /// The composer after picking `template`: it moves to the template's team when it has one
    /// (unless that team is above the composer's team),
    /// fills an empty title and description, and sets every field the template presets. Labels
    /// are added to what is already picked; the rest replace.
    public func apply(_ template: IssueTemplate, to fields: IssueFields) -> IssueFields {
        var f = fields
        // A template of a team above the composer's team stays in the sub-team (TEAM-21).
        if let t = template.teamId, teams[t]?.isActive == true, !teamsLending(to: f.teamId).contains(t) { f = move(f, toTeam: t) }
        f.templateId = template.id
        if f.title.trimmingCharacters(in: .whitespaces).isEmpty, let title = template.title { f.title = title }
        if f.description.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { f.description = template.body }
        let p = template.fields
        if let s = p.stateId.flatMap({ presetState($0, team: f.teamId) }) { f.stateId = s }
        if let v = p.priority { f.priority = v }
        if let v = p.assigneeId, canAssign(v, team: f.teamId) { f.assigneeId = v }
        if let v = p.delegateId, canDelegate(to: v, team: f.teamId) { f.delegateId = v }
        for l in p.labelIds ?? [] {
            guard let own = equivalentLabel(l, team: f.teamId), !f.labelIds.contains(own) else { continue }
            f.labelIds = labelsAfterToggle(f.labelIds, own)
        }
        if let v = p.projectId, projects[v] != nil {
            f.projectId = v
            if let m = f.milestoneId, milestones[m]?.projectId != v { f.milestoneId = nil }
        }
        if let v = p.milestoneId, let m = milestones[v], m.projectId == f.projectId { f.milestoneId = v }
        if let v = p.cycleId, cycles[v]?.teamId == f.teamId, cycles[v]?.completedAt == nil { f.cycleId = v }
        if let v = p.estimate, estimateSettings(team: f.teamId).values.contains(v) { f.estimate = v }
        if let v = p.dueDate { f.dueDate = v }
        if template.isForm { f.formValues = [:] }
        return f
    }

    /// The composer after leaving `template` (picking "No template" or another template). Each
    /// value the template set that nobody changed since goes back to the composer's default: its
    /// title and text, status (the team's default), priority, assignee, agent, its labels,
    /// project, milestone, cycle, estimate, due date and a form's answers. What the filer picked
    /// or typed themselves stays. The team stays where it is.
    public func unapply(_ template: IssueTemplate, from fields: IssueFields) -> IssueFields {
        var f = fields
        f.templateId = nil
        if f.title == (template.title ?? "") { f.title = "" }
        if f.description == template.body { f.description = "" }
        f.formValues = [:]
        let p = template.fields
        if let s = p.stateId.flatMap({ presetState($0, team: f.teamId) }), f.stateId == s { f.stateId = defaultState(team: f.teamId)?.id }
        if let v = p.priority, f.priority == v { f.priority = 0 }
        if let v = p.assigneeId, f.assigneeId == v { f.assigneeId = nil }
        if let v = p.delegateId, f.delegateId == v { f.delegateId = nil }
        let own = Set((p.labelIds ?? []).compactMap { equivalentLabel($0, team: f.teamId) })
        f.labelIds.removeAll { own.contains($0) }
        if let v = p.projectId, f.projectId == v { f.projectId = nil; f.milestoneId = nil }
        if let v = p.milestoneId, f.milestoneId == v { f.milestoneId = nil }
        if let v = p.cycleId, f.cycleId == v { f.cycleId = nil }
        if let v = p.estimate, f.estimate == v { f.estimate = nil }
        if let v = p.dueDate, f.dueDate == v { f.dueDate = nil }
        return f
    }

    /// Fill a form template: map answers onto issue fields, and turn every other answer into a
    /// section of the description, in form order. Required inputs left empty are listed in
    /// `missing`, and the issue should not be created until they are filled.
    public func composeForm(_ template: IssueTemplate, _ fields: IssueFields) -> FormResult {
        var f = fields
        var missing: [String] = []
        var sections: [String] = []
        var mappedDescription: String?
        // A file upload is answered through the request's channel (Asks) or by attaching files
        // after the issue is made; the composer neither asks for it nor waits on it.
        for input in template.form where input.takesAnswer && input.kind != .upload {
            let answers = (f.formValues[input.id] ?? []).map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
            if answers.isEmpty {
                if input.required { missing.append(input.label) }
                continue
            }
            let one = answers[0]
            switch input.mapsTo {
            case .title?: f.title = one
            case .description?: mappedDescription = one
            case .priority?:
                if let p = Priority.allCases.first(where: { $0.title.lowercased() == one.lowercased() || ($0 == .none && one.lowercased() == "none") }) { f.priority = p.rawValue }
            case .labels?:
                for name in answers {
                    // The workspace's, the team's, or (a sub-team) a team's above it (ISS-45).
                    let usable = Set([f.teamId] + teamsLending(to: f.teamId))
                    if let l = labels.values.first(where: { !$0.isGroup && $0.name.lowercased() == name.lowercased() && ($0.teamId == nil || $0.teamId.map(usable.contains) == true) }),
                       !f.labelIds.contains(l.id) {
                        f.labelIds = labelsAfterToggle(f.labelIds, l.id)
                    }
                }
            case .dueDate?: f.dueDate = one
            case .estimate?: if let n = Int(one), estimateSettings(team: f.teamId).values.contains(n) { f.estimate = n }
            // The composer adds customer requests from the issue itself; here the answer reads as a section.
            case nil, .customer?:
                let value = input.kind == .checkboxes ? answers.map { "- \($0)" }.joined(separator: "\n") : one
                sections.append("**\(input.label)**\n\(value)")
            }
        }
        if f.title.trimmingCharacters(in: .whitespaces).isEmpty { f.title = template.title.flatMap { $0.isEmpty ? nil : $0 } ?? template.name }
        f.description = ([mappedDescription].compactMap { $0 } + sections).joined(separator: "\n\n")
        f.templateId = template.id
        f.source = f.source ?? IssueSource.form.rawValue
        return FormResult(fields: f, missing: missing)
    }

    /// Create the composed issue, its template's sub-issues and its links, in one batch.
    /// Placeholder text left unfilled is removed first. Returns the new issue's id.
    @discardableResult
    public func createIssue(from fields: IssueFields, children: [TemplateChild] = []) -> String {
        let id = newTemplateId()
        let now = JSON.string(Dates.now())
        let maxOrder = issues.values.map(\.sortOrder).max() ?? 0
        func row(_ f: IssueFields, title: String, description: String, order: Double) -> Row {
            var data: Row = ["team_id": .string(f.teamId), "title": .string(title), "description": .string(description),
                             "priority": .from(f.priority), "label_ids": .from(f.labelIds), "sort_order": .number(order)]
            if let s = f.stateId ?? defaultState(team: f.teamId)?.id { data["state_id"] = .string(s) }
            if let v = f.assigneeId { data["assignee_id"] = .string(v) }
            // Only an agent that works in the team: the server would refuse the whole create.
            if let v = f.delegateId, canDelegate(to: v, team: f.teamId) { data["delegate_id"] = .string(v) }
            if let v = f.parentId { data["parent_id"] = .string(v) }
            if let v = f.cycleId { data["cycle_id"] = .string(v) }
            if let v = f.projectId { data["project_id"] = .string(v) }
            if let v = f.milestoneId, milestones[v]?.projectId == f.projectId { data["milestone_id"] = .string(v) }
            if let v = f.estimate { data["estimate"] = .from(v) }
            if let v = f.dueDate { data["due_date"] = .string(v) }
            if let v = f.templateId { data["template_id"] = .string(v) }
            if let v = f.source { data["source"] = .string(v) }
            return data
        }
        let title = Placeholders.strip(fields.title)
        var muts = [Mutation(entity: Issue.entity, id: id, kind: "create",
                             data: row(fields, title: title.isEmpty ? fields.title : title, description: Placeholders.strip(fields.description), order: maxOrder + 1))]
        var created = [id]
        for (i, child) in children.enumerated() {
            var c = IssueFields(teamId: fields.teamId)
            c.parentId = id
            c.templateId = fields.templateId
            c.source = fields.source
            // Sub-issues share the parent's project and cycle, then take their own presets.
            c.projectId = fields.projectId
            c.cycleId = fields.cycleId
            let p = child.fields
            if let s = p.stateId.flatMap({ presetState($0, team: c.teamId) }) { c.stateId = s }
            if let v = p.priority { c.priority = v }
            c.assigneeId = p.assigneeId.flatMap { canAssign($0, team: c.teamId) ? $0 : nil }
            c.delegateId = p.delegateId.flatMap { canDelegate(to: $0, team: c.teamId) ? $0 : nil }
            c.labelIds = (p.labelIds ?? []).compactMap { equivalentLabel($0, team: c.teamId) }
            if let v = p.projectId { c.projectId = v }
            if let v = p.milestoneId { c.milestoneId = v }
            if let v = p.cycleId, cycles[v]?.teamId == c.teamId { c.cycleId = v }
            if let v = p.estimate, estimateSettings(team: c.teamId).values.contains(v) { c.estimate = v }
            c.dueDate = p.dueDate
            let cid = newTemplateId()
            muts.append(Mutation(entity: Issue.entity, id: cid, kind: "create", data: row(c, title: child.title, description: child.description, order: maxOrder - Double(i) * 0.001)))
            created.append(cid)
        }
        submit(muts)
        for cid in created { patchLocal(entity: Issue.entity, id: cid, ["created_at": now, "updated_at": now, "creator_id": .from(meId)]) }
        for url in fields.links where URL(string: url)?.scheme?.hasPrefix("http") == true {
            addLink(issueId: id, url: url)
        }
        return id
    }

    /// Create or edit a template (team nil: the workspace's).
    @discardableResult
    public func saveTemplate(id: String? = nil, name: String, summary: String? = nil, teamId: String?, isForm: Bool = false, title: String? = nil,
                             body: String = "", fields: IssuePresets = IssuePresets(), children: [TemplateChild] = [], form: [FormInput] = []) -> String {
        let tid = id ?? newTemplateId()
        let data: Row = ["name": .string(name), "description": .from(summary), "team_id": .from(teamId), "kind": .string(isForm ? "form" : "standard"),
                         "title": .from(title), "body": .string(body), "fields": fields.json, "children": .array(children.map(\.json)),
                         "form": .array(isForm ? form.map(\.json) : [])]
        submit([Mutation(entity: IssueTemplate.entity, id: tid, kind: id == nil ? "create" : "update", data: data)])
        if id == nil { patchLocal(entity: IssueTemplate.entity, id: tid, ["creator_id": .from(meId), "updated_at": .string(Dates.now())]) }
        return tid
    }

    public func deleteTemplate(_ id: String) {
        submit([Mutation(entity: IssueTemplate.entity, id: id, kind: "delete")])
    }

    /// Set a team's default template for members (`nonmembers: false`) or for everyone else.
    public func setDefaultTemplate(team teamId: String, _ templateId: String?, nonmembers: Bool = false) {
        submit([Mutation(entity: Team.entity, id: teamId, kind: "update", data: [nonmembers ? "nonmember_template_id" : "default_template_id": .from(templateId)])])
    }

    /// Issues made from a template, newest first.
    public func issues(fromTemplate templateId: String) -> [Issue] {
        issues.values.filter { $0.templateId == templateId }.sorted { $0.createdAt > $1.createdAt }
    }

    /// How many issues each template and each source made (for the Templates page).
    public var templateUsage: [String: Int] {
        indexed("templateUsage") { Dictionary(issues.values.compactMap(\.templateId).map { ($0, 1) }, uniquingKeysWith: +) }
    }

    // MARK: Drafts

    /// My drafts, most recently edited first.
    public var myDrafts: [Draft] {
        drafts.values.filter { $0.userId == nil || $0.userId == meId }.sorted { $0.updatedAt > $1.updatedAt }
    }

    /// Save the composer as a draft that follows me to every device. Pass `id` to update one.
    @discardableResult
    public func saveIssueDraft(_ fields: IssueFields, id: String? = nil) -> String {
        let did = id ?? newTemplateId()
        var stored = fields
        stored.title = ""; stored.description = ""
        let data: Row = ["kind": "issue", "team_id": .string(fields.teamId), "title": .string(fields.title), "body": .string(fields.description), "fields": stored.json]
        var m = Mutation(entity: Draft.entity, id: did, kind: drafts[did] == nil ? "create" : "update", data: data)
        if m.kind == "update" { m.data["kind"] = nil }
        submit([m])
        let now = JSON.string(Dates.now())
        patchLocal(entity: Draft.entity, id: did, ["user_id": .from(meId), "created_at": now])
        patchUpdated(did, now)
        return did
    }

    /// The composer a saved issue draft reopens.
    public func fields(of draft: Draft) -> IssueFields? {
        guard draft.kind == .issue, let team = composerTeam(preferring: [draft.teamId]) else { return nil }
        var f = IssueFields(json: draft.fields) ?? IssueFields(teamId: team)
        f = move(f, toTeam: team)
        f.title = draft.title
        f.description = draft.body
        return f
    }

    public func deleteDraft(_ id: String) {
        guard drafts[id] != nil else { return }
        submit([Mutation(entity: Draft.entity, id: id, kind: "delete")])
    }

    /// My unsent comment on an issue (in a thread when `parentId` is set).
    public func commentDraft(issueId: String, parentId: String? = nil) -> Draft? {
        myDrafts.first { $0.kind == .comment && $0.issueId == issueId && $0.parentId == parentId }
    }

    /// Keep an unsent comment, so every device shows it; an empty body removes it.
    public func saveCommentDraft(issueId: String, parentId: String? = nil, body: String) {
        let existing = commentDraft(issueId: issueId, parentId: parentId)
        if body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            if let existing { deleteDraft(existing.id) }
            return
        }
        if let existing {
            guard existing.body != body else { return }
            submit([Mutation(entity: Draft.entity, id: existing.id, kind: "update", data: ["body": .string(body)])])
            patchUpdated(existing.id, .string(Dates.now()))
        } else {
            let id = newTemplateId()
            var data: Row = ["kind": "comment", "issue_id": .string(issueId), "body": .string(body)]
            if let parentId { data["parent_id"] = .string(parentId) }
            submit([Mutation(entity: Draft.entity, id: id, kind: "create", data: data)])
            let now = JSON.string(Dates.now())
            patchLocal(entity: Draft.entity, id: id, ["user_id": .from(meId), "team_id": .from(issues[issueId]?.teamId), "created_at": now, "updated_at": now])
        }
    }

    /// A local edit moves the draft's time forward before the server's op arrives.
    private func patchUpdated(_ id: String, _ now: JSON) {
        overwriteLocal(entity: Draft.entity, id: id, ["updated_at": now])
    }

    // MARK: Auto-draft (this device only)

    private static let stashKey = "composer_autodraft"

    /// Keep what the composer holds on this device, or forget it (`nil`, or nothing typed).
    public func stashComposer(_ fields: IssueFields?) {
        guard let fields, fields.hasContent else { store.setMeta(Self.stashKey, nil); return }
        store.setMeta(Self.stashKey, JSONCoding.encodeString(fields))
    }

    /// The composer left mid-way on this device, if its team still exists. A team retired or
    /// deleted since hands it to a team in use, so the text is not lost.
    public func stashedComposer() -> IssueFields? {
        guard let text = store.meta(Self.stashKey), let f = try? JSONDecoder().decode(IssueFields.self, from: Data(text.utf8)),
              teams[f.teamId] != nil, f.hasContent, let team = composerTeam(preferring: [f.teamId]) else { return nil }
        return move(f, toTeam: team)
    }
}
