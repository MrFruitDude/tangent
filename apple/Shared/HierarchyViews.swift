import SwiftUI
import TangentKit

/// The identifier column of an issue's Sub-issues and Relations rows: one width for both
/// sections, the widest identifier among them, so the status icons and titles of every row line
/// up ("TNG-2" and "TNG-12" pushed their icons 8 pt apart, round 3).
@MainActor
enum IssueIdentifierColumn {
    static let font = Typeface.tabular(Typeface.platform(12.5))

    static func width(issue issueId: String, in ws: Workspace) -> CGFloat {
        let links = ws.links(of: issueId)
        let related = (links.blockedBy + links.blocking + links.related + links.duplicateOf + links.duplicates).compactMap { ws.other($0, from: issueId) }
        let ids = (ws.subIssues(of: issueId) + related).map { ws.identifier($0) }
        return ids.map { ProjectTimeline.textWidth($0, font) }.max() ?? 0
    }
}

/// Colours of the relation flags on rows and in the sidebar.
enum RelationFlagColor {
    static let blocked = "#EB5757"
    static let blocking = "#F2994A"
}

// MARK: Issue page pieces

/// Shown at the top of an issue marked as a duplicate: which issue it duplicates, one click away.
struct DuplicateBanner: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        if let original = ws.canonical(of: issueId) {
            Button { app.open(original.id) } label: {
                HStack(spacing: 8) {
                    Glyph(name: "copy", size: 13).foregroundStyle(Color.cText2)
                    Text("Duplicate of").foregroundStyle(Color.cText2)
                    StatusIcon(state: ws.states[original.stateId], size: 12)
                    Text(ws.identifier(original)).foregroundStyle(Color.cText2).monospacedDigit()
                    Text(original.title).foregroundStyle(Color.cText).lineLimit(1)
                    Spacer(minLength: 8)
                    Text("Open").foregroundStyle(Color.cAccent)
                }
                .font(.inter(12.5, .medium))
                .padding(.horizontal, 12).frame(height: 34)
                .background(Color.cHover, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Duplicate of \(ws.identifier(original)), open it")
            .padding(.bottom, 14)
        }
    }
}

/// Sidebar flag: "Blocked by TNG-1" / "Blocking TNG-4", only while those issues are open.
struct RelationFlagRow: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        let links = ws.links(of: issueId)
        let open = { (i: Issue?) in i.map { ws.states[$0.stateId]?.type.isClosed == false } ?? false }
        let blockers = links.blockedBy.compactMap { ws.issues[$0.issueId] }.filter { open($0) }
        let blocked = open(ws.issues[issueId]) ? links.blocking.compactMap { ws.issues[$0.relatedIssueId] }.filter { open($0) } : []
        if !blockers.isEmpty || !blocked.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                if !blockers.isEmpty { flag("Blocked by", RelationFlagColor.blocked, blockers) }
                if !blocked.isEmpty { flag("Blocking", RelationFlagColor.blocking, blocked) }
            }
        }
    }

    private func flag(_ title: String, _ color: String, _ issues: [Issue]) -> some View {
        let ws = app.workspace
        return HStack(alignment: .firstTextBaseline, spacing: 6) {
            Glyph(name: "flag", size: 12).foregroundStyle(Color(hexString: color)).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color(hexString: color))
            ForEach(issues.prefix(3)) { i in
                Button(ws.identifier(i)) { app.open(i.id) }.buttonStyle(.plain)
                    .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).monospacedDigit()
                    .help(i.title)
            }
            if issues.count > 3 { Text("+\(issues.count - 3)").font(.inter(12.5)).foregroundStyle(Color.cText3) }
        }
    }
}

/// The parent's sub-issue list, with its personal settings: hide finished sub-issues (on by
/// default), ordering and the fields shown. Also adds sub-issues: one, several at once, or
/// existing issues.
struct SubIssueListSection: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        // Settings an older build kept on this device move into the synced row (PROP-37).
        content.task(id: app.sync.status == .live) { app.adoptDeviceSubIssueOptions() }
    }

    @ViewBuilder private var content: some View {
        let ws = app.workspace
        let options = app.subIssueOptions
        let all = ws.subIssues(of: issueId)
        let list = ws.subIssueList(issueId, options)
        // Someone the issue reached only through a share can't add sub-issues (TEAM-17).
        let adds = IssueSharingRules.mayRestructure(ws, [issueId]) && ws.issues[issueId]?.archivedAt == nil
        if all.isEmpty {
            if adds {
            HStack(spacing: 14) {
                Button { app.startSubIssue(of: issueId) } label: {
                    Label("Add sub-issue", systemImage: "plus").font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
                }
                .buttonStyle(.plain)
                // The issue picker is the command palette (a sheet on iOS).
                Button { app.palette = .attachChildren(issueId) } label: {
                    Text("Add existing…").font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
                }
                .buttonStyle(.plain)
            }
            .padding(.top, 20)
            }
        } else {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    // The count in ink 3 beside the head, as "Customer requests 2" shows its own.
                    Text("Sub-issues").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Text("\(all.filter { ws.states[$0.stateId]?.type.isClosed == true }.count)/\(all.count)")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                    Spacer()
                    settingsMenu(options)
                    if adds { addMenu }
                }
                .padding(.bottom, 6)
                ForEach(list.shown) { sub in row(sub, options) }
                if list.hiddenFinished > 0 {
                    Button { app.updateSubIssueOptions { $0.hideFinished = false } } label: {
                        Text(list.hiddenFinished == 1 ? "1 finished sub-issue hidden · Show" : "\(list.hiddenFinished) finished sub-issues hidden · Show")
                            .font(.inter(12)).foregroundStyle(Color.cText3)
                            .frame(height: 28).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.top, 24)
        }
    }

    private var addMenu: some View {
        Menu {
            Button("New sub-issue") { app.startSubIssue(of: issueId) }
            Button("Add existing issues…") { app.palette = .attachChildren(issueId) }
        } label: {
            Image(systemName: "plus").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3)
                .frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Add sub-issues").accessibilityLabel("Add sub-issues")
    }

    private func settingsMenu(_ o: Workspace.SubIssueListOptions) -> some View {
        Menu {
            Toggle("Hide finished sub-issues", isOn: Binding(get: { o.hideFinished }, set: { v in app.updateSubIssueOptions { $0.hideFinished = v } }))
            Picker("Ordering", selection: Binding(get: { o.order }, set: { v in app.updateSubIssueOptions { $0.order = v } })) {
                ForEach(Workspace.SubIssueListOptions.Order.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Section("Show") {
                ForEach(Workspace.SubIssueListOptions.Field.allCases, id: \.self) { f in
                    Toggle(f.title, isOn: Binding(get: { o.fields.contains(f) }, set: { on in
                        app.updateSubIssueOptions { if on { $0.fields.insert(f) } else { $0.fields.remove(f) } }
                    }))
                }
            }
        } label: {
            Glyph(name: "sliders-horizontal", size: 13).foregroundStyle(Color.cText3)
                .frame(width: 22, height: 22).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Sub-issue list settings").accessibilityLabel("Sub-issue list settings")
    }

    private func row(_ sub: Issue, _ o: Workspace.SubIssueListOptions) -> some View {
        let ws = app.workspace
        let flags = ws.relationFlags
        return Button { app.open(sub.id) } label: {
            HStack(spacing: 10) {
                if o.fields.contains(.priority) { PriorityIcon(priority: sub.priority, size: 14) }
                if o.fields.contains(.identifier) {
                    Text(ws.identifier(sub)).font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                        .lineLimit(1).frame(width: IssueIdentifierColumn.width(issue: issueId, in: ws), alignment: .leading)
                }
                if o.fields.contains(.status) { StatusIcon(state: ws.states[sub.stateId]) }
                Text(sub.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if flags.blocked.contains(sub.id) {
                    Glyph(name: "flag", size: 12).foregroundStyle(Color(hexString: RelationFlagColor.blocked)).help("Blocked")
                }
                Spacer()
                if o.fields.contains(.estimate), let e = ws.estimateLabel(sub) {
                    Text(e).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                if o.fields.contains(.dueDate), let d = sub.dueDate {
                    // "Dec 21" as the list and the sidebar write it, not "2026-12-21".
                    Text(RelativeDate.dayFormatter.date(from: String(d.prefix(10))).map(DateText.short) ?? String(d.prefix(10)))
                        .font(.inter(12)).foregroundStyle(Color.cText3)
                }
                if o.fields.contains(.assignee) { Avatar(user: sub.assigneeId.flatMap { ws.users[$0] }) }
            }
            .frame(height: 34).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .contextMenu {
            Button("Remove from parent") { ws.detachFromParent([sub.id]) }
        }
    }
}

extension Workspace.SubIssueListOptions.Field {
    var title: String {
        switch self {
        case .identifier: "ID"
        case .priority: "Priority"
        case .status: "Status"
        case .assignee: "Assignee"
        case .estimate: "Estimate"
        case .dueDate: "Due date"
        }
    }
}

// MARK: Team settings

/// Team settings › Sub-issues: the two status sync switches (`auto_close_parent`, `auto_close_children`).
struct SubIssueSyncSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        SettingsSection(title: "Sub-issues", detail: "Keep parents and their sub-issues in step when work finishes.") {
            SettingsRow(label: "Close parent when sub-issues are done", detail: "When every sub-issue is completed or canceled, the parent is closed too.") {
                Toggle("Close parent when sub-issues are done", isOn: Binding(get: { team?.autoCloseParent ?? false }, set: { ws.setSubIssueSync(team: teamId, closeParent: $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            SettingsRow(label: "Close sub-issues with their parent", detail: "When a parent is completed or canceled, its open sub-issues follow.", last: true) {
                Toggle("Close sub-issues with their parent", isOn: Binding(get: { team?.autoCloseChildren ?? false }, set: { ws.setSubIssueSync(team: teamId, closeChildren: $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
        }
    }
}

// MARK: App actions

extension AppModel {
    /// The signed-in person's sub-issue list settings. They live in their synced settings
    /// (`user_preferences`), so they follow them to every device.
    var subIssueOptions: Workspace.SubIssueListOptions { workspace.subIssueListOptions }

    /// Moves sub-issue list settings an older build saved in this device's UserDefaults into
    /// the person's synced row once the replica is live, then forgets the device copy.
    func adoptDeviceSubIssueOptions() {
        guard let key = workspace.deviceSubIssueListKey(), let data = UserDefaults.standard.data(forKey: key) else { return }
        if workspace.adoptDeviceSubIssueListOptions(data, synced: sync.status == .live) { UserDefaults.standard.removeObject(forKey: key) }
    }

    func updateSubIssueOptions(_ change: (inout Workspace.SubIssueListOptions) -> Void) {
        var o = subIssueOptions
        change(&o)
        if o != subIssueOptions { workspace.setSubIssueListOptions(o) }
    }

    /// The composer's title. A change that only inserts a line break is a Return (iOS inserts
    /// one into a multi-line field; macOS may too): it submits instead of adding a line.
    var composerTitleBinding: Binding<String> {
        Binding(get: { self.newIssue?.title ?? "" }, set: { new in
            switch Workspace.composerTitleChange(from: self.newIssue?.title ?? "", to: new) {
            case .edit(let text): self.newIssue?.title = text
            case .submit(let text):
                self.newIssue?.title = text
                self.submitNewIssue()
            }
        })
    }

    /// A new issue that will be linked as related to `issueId` once created.
    func startRelatedIssue(of issueId: String) {
        guard let other = workspace.issues[issueId] else { return }
        var d = NewIssueDraft(teamId: other.teamId)
        d.stateId = workspace.defaultState(team: other.teamId)?.id
        d.relatedTo = issueId
        newIssue = d
    }

    /// Creates what the composer holds: one issue, or one per line when several titles were
    /// pasted; links it as related when the draft came from "New related issue"; then either
    /// closes the composer or, with "Create more", keeps it open for the next one.
    @discardableResult
    func createFromDraft() -> [String] {
        guard let d = newIssue else { return [] }
        let titles = Workspace.batchTitles(d.title)
        guard !titles.isEmpty else { return [] }
        var ids: [String] = []
        for (i, title) in titles.enumerated() {
            // Template, links and source ride along (Composer+Templates.swift); a template's sub-issues come with each.
            let id = workspace.createIssue(from: composerFields(d, title: title, first: i == 0), children: composerChildren(d))
            if let other = d.relatedTo { workspace.addRelation(.related, from: id, to: other) }
            if let r = d.repeats, titles.count == 1 { workspace.makeRecurring(id, every: r.every, unit: r.unit) }
            // The agent picked (or preset by the template) rides in the create (`IssueFields.delegateId`).
            ids.append(id)
        }
        if let s = d.fromSelection, let first = ids.first { finishIssueFromSelection(s, issueId: first) }
        // Each new issue goes on top, so a pasted list would read bottom-up: give the first line the top place.
        if ids.count > 1 {
            let orders = ids.compactMap { workspace.issues[$0]?.sortOrder }
            if orders.count == ids.count {
                for (id, order) in zip(ids, orders.reversed()) { workspace.updateIssues([id], ["sort_order": .number(order)]) }
            }
        }
        if d.createMore {
            var next = d.reuseValues ? d : NewIssueDraft(teamId: d.teamId)
            if !d.reuseValues {
                next.stateId = workspace.defaultState(team: d.teamId)?.id
                next.parentId = d.parentId
                next.relatedTo = d.relatedTo
                // A fresh sub-issue starts from the parent's values again, as the first one did.
                if let parent = d.parentId, let inherit = workspace.subIssueDefaults(parent: parent) {
                    next.priority = inherit.priority
                    next.projectId = inherit.projectId
                    next.cycleId = inherit.cycleId
                    next.assigneeId = inherit.assigneeId
                }
            }
            next.title = ""
            next.description = ""
            next.createMore = true
            next.reuseValues = d.reuseValues
            next.created = d.created + ids.count
            composerForNext(&next, after: d)
            newIssue = next
        } else {
            newIssue = nil
        }
        composerFinished(d)
        focusedIssueId = ids.last
        return ids
    }
}

// MARK: Command palette

extension CommandPalette {
    /// Relation and hierarchy commands for one issue.
    static func hierarchyCommands(_ app: AppModel, _ id: String) -> [Item] {
        let ws = app.workspace
        // Each of these creates an issue in the team or moves this one: not for share recipients.
        guard IssueSharingRules.mayRestructure(ws, [id]) else { return [] }
        func sym(_ s: String) -> AnyView { AnyView(Image(systemName: s).font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16)) }
        var items: [Item] = [
            Item(id: "new-related", title: "New related issue", icon: AnyView(Glyph(name: "git-compare-arrows", size: 13).foregroundStyle(Color.cText2).frame(width: 16))) {
                app.startRelatedIssue(of: id); return true
            },
            Item(id: "duplicate-issue", title: "Duplicate issue", icon: sym("plus.square.on.square")) {
                app.withFullText(id) { if let copy = ws.duplicateIssue(id, includeChildren: false) { app.open(copy) } }
                return true
            },
            Item(id: "add-existing-sub-issues", title: "Add existing issues as sub-issues…", icon: sym("arrow.turn.down.right")) {
                app.palette = .attachChildren(id); return false
            },
        ]
        if !ws.subIssues(of: id).isEmpty {
            items.append(Item(id: "duplicate-with-children", title: "Duplicate issue with sub-issues", icon: sym("plus.square.on.square.fill")) {
                app.withFullText(id, children: true) { if let copy = ws.duplicateIssue(id, includeChildren: true) { app.open(copy) } }
                return true
            })
            items.append(Item(id: "promote-project", title: "Convert to project", icon: sym("shippingbox")) {
                app.withFullText(id) { if let p = ws.promoteToProject(id) { app.openIssueId = nil; app.go(.project(p)) } }
                return true
            })
        }
        return items
    }

    /// Existing issues to put under `parentId`; picking one attaches it and keeps the list open.
    static func attachItems(_ app: AppModel, _ parentId: String) -> [Item] {
        let ws = app.workspace
        let children = ws.subIssues(of: parentId)
        let current = children.map { c in
            Item(id: "child-" + c.id, title: c.title, subtitle: ws.identifier(c), checked: true,
                 icon: AnyView(StatusIcon(state: ws.states[c.stateId], size: 13).frame(width: 16))) {
                ws.detachFromParent([c.id]); return false
            }
        }
        let candidates = ws.attachCandidates(for: parentId).map { i in
            Item(id: i.id, title: i.title, subtitle: ws.identifier(i),
                 icon: AnyView(StatusIcon(state: ws.states[i.stateId], size: 13).frame(width: 16))) {
                ws.attach([i.id], to: parentId); return false
            }
        }
        return current + candidates
    }
}

// MARK: Composer

/// The composer's footer switches: "Create more" keeps it open after creating, and "Keep
/// values" carries the properties over to the next issue.
struct ComposerCreateMore: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    static func buttonTitle(_ d: NewIssueDraft) -> String {
        let n = Workspace.batchTitles(d.title).count
        guard n > 1 else { return d.parentId != nil ? "Create sub-issue" : "Create issue" }
        return d.parentId != nil ? "Create \(n) sub-issues" : "Create \(n) issues"
    }

    var body: some View {
        HStack(spacing: 14) {
            Toggle("Create more", isOn: Binding(get: { app.newIssue?.createMore ?? false }, set: { app.newIssue?.createMore = $0 }))
            if draft.createMore {
                Toggle("Keep values", isOn: Binding(get: { app.newIssue?.reuseValues ?? true }, set: { app.newIssue?.reuseValues = $0 }))
            }
            if draft.created > 0 {
                Text("\(draft.created) created").foregroundStyle(Color.cText3)
            }
        }
        .toggleStyle(.tangentSwitch).controlSize(.mini)
        .font(.inter(12, .medium)).foregroundStyle(Color.cText2)
    }
}
