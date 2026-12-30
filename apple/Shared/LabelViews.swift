import SwiftUI
import TangentKit

/// Label settings and label pages: what is open, selected and being edited.
@MainActor @Observable
final class LabelUIState {
    /// The team tab of a label page (`nil`: every team), per label.
    var teamTab: [String: String] = [:]
    /// The settings list's search text.
    var query = ""
    /// Settings list the labels of every team too, not only the workspace's.
    var allTeams = true
    /// Labels selected in the settings list, for merging, moving, archiving or deleting together.
    var selection: Set<String> = []
    /// The label whose details are open in the settings list.
    var editing: String?
    /// Issue counts and last-applied dates from the server (`GET /api/labels/usage`).
    var usage: [String: LabelUsage] = [:]
    /// Intake addresses, for the labels their presets add.
    var intake: [InboundToken] = []
    /// What the last local check refused, shown above the list.
    var notice: String?
    /// The settings list's "new label" or "new group" row.
    var creating: NewKind?
    /// The scope that row starts in (a team's labels section opens it for that team).
    var creatingTeam: String?
    /// Asking before deleting the selected labels.
    var confirmDelete = false
    /// The "New label…" prompt: the labels menu it is open for (an issue id, or
    /// `LabelCreatePrompt.composer`), what is typed in it, and why the last create was refused.
    var prompt = LabelPrompt()
    var promptFor: String? {
        get { prompt.target }
        set { prompt.target = newValue }
    }
    var promptText: String {
        get { prompt.text }
        set { prompt.text = newValue }
    }
    var promptProblem: String? {
        get { prompt.problem }
        set { prompt.problem = newValue }
    }

    enum NewKind { case label, group }

    /// The conditions a label page adds to the view filter: the label (same-named labels of
    /// other teams match too) or every label of a group, and the team tab.
    func scope(_ id: String, in ws: Workspace) -> [FilterCondition] {
        guard let l = ws.labels[id] else { return [FilterCondition(.label, .in, ["-"])] }
        let ids: [String] = l.isGroup ? ws.labels(inGroup: id).map(\.id) : [id]
        var out = [FilterCondition(.label, .in, ids.isEmpty ? ["-"] : ids)]
        if let t = teamTab[id] { out.append(FilterCondition(.team, .in, [t])) }
        return out
    }

    /// Reloads usage and intake presets from the server.
    func refresh(_ app: AppModel) async {
        if let u = try? await app.sync.labelUsage() { usage = u }
        if MemberRules.seesWorkspaceWide(app.workspace.me), let t = try? await app.sync.inboundTokens() { intake = t }
    }

    /// The labels a bulk action on `id` applies to: the selection when `id` is in it.
    func targets(_ id: String) -> [String] { selection.contains(id) ? Array(selection) : [id] }

    /// Issues carrying the label: the server's count (all teams the viewer sees), else this replica's.
    func issueCount(_ id: String, _ ws: Workspace) -> Int {
        guard let l = ws.labels[id] else { return 0 }
        // A group: issues carrying any of its labels, each once.
        if l.isGroup { return ws.issueIds(withLabel: id, acrossTeams: false).count }
        if let u = usage[id] { return u.issues }
        return ws.labelIssueCounts[id] ?? 0
    }

    func lastUsed(_ id: String, _ ws: Workspace) -> Date? {
        if ws.labels[id]?.isGroup == true { return ws.labels(inGroup: id).compactMap { lastUsed($0.id, ws) }.max() }
        return usage[id]?.lastApplied
    }
}

/// How a page opens an issue list: macOS switches the window's destination; iOS pushes a screen.
struct OpenDestinationKey: EnvironmentKey {
    static let defaultValue: (@MainActor (Destination) -> Void)? = nil
}

extension EnvironmentValues {
    var openDestination: (@MainActor (Destination) -> Void)? {
        get { self[OpenDestinationKey.self] }
        set { self[OpenDestinationKey.self] = newValue }
    }
}

// MARK: - Settings › Labels

struct LabelsSettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        @Bindable var bind = ui
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Labels").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                BarButton(title: "New group", glyph: "layers") { ui.creatingTeam = nil; ui.creating = .group; ui.notice = nil }
                BarButton(title: "New label", glyph: "plus") { ui.creatingTeam = nil; ui.creating = .label; ui.notice = nil }
            }
            .padding(.bottom, 6)
            Text("Labels apply across the workspace, or to one team's issues. Groups hold up to \(Workspace.labelGroupLimit) labels; a single-pick group allows one of them per issue.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 18)

            HStack(spacing: 10) {
                HStack(spacing: 6) {
                    Glyph(name: "search", size: 13).foregroundStyle(Color.cText3)
                    TextField("Search labels", text: $bind.query).textFieldStyle(.plain).font(.inter(13))
                }
                .padding(.horizontal, 9).frame(maxWidth: 260).frame(height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                Spacer()
                Text("All teams' labels").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    .accessibilityHidden(true)  // the switch beside it reads it (round 7)
                Toggle("All teams' labels", isOn: $bind.allTeams).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            .padding(.bottom, 12)

            if let notice = ui.notice ?? ws.lastError {
                HStack(spacing: 8) {
                    Glyph(name: "octagon-x", size: 13)
                    Text(notice).font(.inter(12.5)).fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    Button { ui.notice = nil; ws.lastError = nil } label: { Image(systemName: "xmark").font(.system(size: 10, weight: .medium)) }.buttonStyle(.plain)
                }
                .foregroundStyle(Color.cText2)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.bottom, 12)
            }

            if !ui.selection.isEmpty { bulkBar(ws, ui) }

            let promote = ws.promotableLabels
            if !promote.isEmpty { promoteSection(ws, promote) }

            LabelTable()

            if let id = ui.editing, ws.labels[id] != nil {
                LabelEditor(labelId: id).id(id).padding(.top, 20).id("label-editor")
            }
        }
        .task(id: ws.revision) {
            // Reload usage once changes settle (a new revision cancels the wait).
            try? await Task.sleep(for: .milliseconds(300))
            if !Task.isCancelled { await ui.refresh(app) }
        }
        // Which labels are Jira components (they follow Jira; see `JiraRules.labelActions`).
        .task { await JiraUI.shared.load(app) }
        .confirmationDialog(deleteTitle(ws, ui), isPresented: $bind.confirmDelete) {
            Button("Delete", role: .destructive) {
                ws.deleteLabels(Array(ui.selection))
                ui.selection = []
                ui.editing = nil
            }
        } message: {
            Text("Deleted labels are removed from every issue that carries them. This cannot be undone.")
        }
    }

    private func deleteTitle(_ ws: Workspace, _ ui: LabelUIState) -> String {
        let n = ui.selection.count
        if n == 1, let l = ui.selection.first.flatMap({ ws.labels[$0] }) { return "Delete “\(ws.labelPath(l))”?" }
        return "Delete \(n) labels?"
    }

    // MARK: Bulk

    private func bulkBar(_ ws: Workspace, _ ui: LabelUIState) -> some View {
        let ids = Array(ui.selection)
        let picked = ids.compactMap { ws.labels[$0] }
        let plain = picked.filter { !$0.isGroup }
        let anyArchived = picked.contains(where: \.isArchived)
        let actions = JiraRules.labelActions(ids, components: JiraUI.shared.overview?.componentLabelIds ?? [])
        return HStack(spacing: 8) {
            Text("\(ids.count) selected").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            if !actions.group { Text("Jira components follow Jira").font(.inter(12)).foregroundStyle(Color.cText3) }
            Spacer()
            if !plain.isEmpty, actions.group {
                Menu {
                    let targets = ws.sortedLabelsGrouped.filter { !ui.selection.contains($0.id) && !$0.isArchived }
                    ForEach(targets) { t in
                        Button("\(ws.labelPath(t))\(t.teamId.flatMap { ws.teams[$0]?.key }.map { " · \($0)" } ?? "")") {
                            let blocked = t.teamId.flatMap { ws.moveProblem(plain.map(\.id), toTeam: $0) }
                            if let blocked { ui.notice = "Cannot merge into a team label: \(blocked)." ; return }
                            ws.mergeLabels(plain.map(\.id), into: t.id)
                            ui.selection = []
                            ui.editing = nil
                        }
                    }
                } label: { bulkLabel("Merge into…") }
                .menuStyle(.borderlessButton).fixedSize()
                Menu {
                    Button("No group") { setParent(ws, plain.map(\.id), nil) }
                    ForEach(ws.labelGroups) { g in
                        Button("\(g.name)\(g.teamId.flatMap { ws.teams[$0]?.key }.map { " · \($0)" } ?? "")") { setParent(ws, plain.map(\.id), g.id) }
                    }
                } label: { bulkLabel("Group…") }
                .menuStyle(.borderlessButton).fixedSize()
            }
            if actions.move {
                Menu {
                    Button("Workspace") { move(ws, ids, to: nil) }
                    ForEach(ws.sortedTeams) { t in Button(t.name) { move(ws, ids, to: t.id) } }
                } label: { bulkLabel("Move to…") }
                .menuStyle(.borderlessButton).fixedSize()
                Button(anyArchived ? "Unarchive" : "Archive") { ws.setLabelsArchived(ids, !anyArchived); ui.selection = [] }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            if actions.delete {
                Button("Delete") { ui.confirmDelete = true }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
            }
            Button { ui.selection = [] } label: { Image(systemName: "xmark").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Clear selection")
        }
        .padding(.horizontal, 12).frame(height: 38)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorderStrong, lineWidth: 1))
        .padding(.bottom, 12)
    }

    private func bulkLabel(_ title: String) -> some View {
        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
    }

    private func move(_ ws: Workspace, _ ids: [String], to team: String?) {
        if let p = ws.moveProblem(ids, toTeam: team) { app.labelUI.notice = "Cannot move: \(p)."; return }
        ws.moveLabels(ids, toTeam: team)
        app.labelUI.selection = []
    }

    private func setParent(_ ws: Workspace, _ ids: [String], _ group: String?) {
        // One batch: a refused label moves none. Scope and the group limit are checked first.
        if let problem = ws.setLabelsParent(ids, group) { app.labelUI.notice = problem; return }
        app.labelUI.selection = []
    }

    // MARK: Promote

    private func promoteSection(_ ws: Workspace, _ sets: [[String]]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Same name in several teams").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text("These team labels already filter and search as one. Make each a single workspace label: issues keep it, the copies merge in.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 2)
            VStack(spacing: 0) {
                ForEach(Array(sets.enumerated()), id: \.offset) { i, ids in
                    let first = ws.labels[ids[0]]
                    HStack(spacing: 8) {
                        LabelDot(color: first?.color ?? "#888888")
                        Text(first?.name ?? "").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        Text(ids.compactMap { ws.labels[$0]?.teamId.flatMap { ws.teams[$0]?.key } }.sorted().joined(separator: ", "))
                            .font(.inter(12)).foregroundStyle(Color.cText3)
                        Spacer()
                        Button("Make workspace label") { ws.promoteLabels(ids) }
                            .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                    }
                    .padding(.horizontal, 12).frame(height: 38)
                    .overlay(alignment: .bottom) { if i < sets.count - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.top, 10)
        }
        .padding(.bottom, 20)
    }
}

/// The labels list: groups with their labels beneath, one dense row each.
struct LabelTable: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        let rows = rows(ws, ui)
        VStack(spacing: 0) {
            header
            if let kind = ui.creating { NewLabelRow(kind: kind) }
            if rows.isEmpty, ui.creating == nil {
                Text(ui.query.isEmpty ? "No labels yet." : "No labels match “\(ui.query)”.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12).frame(height: 44)
            }
            ForEach(rows, id: \.0.id) { l, indent in
                // A team that keeps its labels with owners (MEM-11): read-only for everyone else.
                LabelSettingsRow(label: l, indent: indent)
                    .disabled(l.teamId.flatMap { ws.teams[$0] }.map { !TeamRules.mayEdit(ws, team: $0, area: .labels) } ?? false)
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private var header: some View {
        HStack(spacing: 8) {
            Color.clear.frame(width: 16)
            Text("Name").frame(maxWidth: .infinity, alignment: .leading)
            Text("Scope").frame(width: 84, alignment: .leading)
            Text("Issues").frame(width: 52, alignment: .trailing)
            Text("Last used").frame(width: 84, alignment: .trailing)
            Text("Rules").frame(width: 44, alignment: .trailing)
        }
        .font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
        .padding(.horizontal, 12).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    /// Workspace labels first, then each team's; groups followed by their labels. Search keeps a
    /// group when any of its labels match.
    private func rows(_ ws: Workspace, _ ui: LabelUIState) -> [(TangentKit.Label, Bool)] {
        let q = ui.query.trimmingCharacters(in: .whitespaces).lowercased()
        let visible = ws.labels.values.filter { ui.allTeams || $0.teamId == nil }
        func hit(_ l: TangentKit.Label) -> Bool {
            q.isEmpty || l.name.lowercased().contains(q) || (l.description?.lowercased().contains(q) ?? false)
        }
        let order = { (l: TangentKit.Label) -> (Int, String, String) in
            (l.teamId == nil ? 0 : 1, l.teamId.flatMap { ws.teams[$0]?.name } ?? "", l.name.lowercased())
        }
        let tops = visible.filter { $0.parentId == nil || ws.labels[$0.parentId!] == nil }.sorted { order($0) < order($1) }
        var out: [(TangentKit.Label, Bool)] = []
        for l in tops {
            if l.isGroup {
                let kids = ws.labels(inGroup: l.id)
                let shown = hit(l) ? kids : kids.filter(hit)
                guard hit(l) || !shown.isEmpty else { continue }
                out.append((l, false))
                out += shown.map { ($0, true) }
            } else if hit(l) {
                out.append((l, false))
            }
        }
        return out
    }
}

struct LabelSettingsRow: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openDestination) private var openDestination

    private func openList(_ d: Destination) { if let openDestination { openDestination(d) } else { app.go(d) } }
    let label: TangentKit.Label
    let indent: Bool
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        let selected = ui.selection.contains(label.id)
        let open = ui.editing == label.id
        let refs = ws.labelReferences(label.id, intake: ui.intake)
        let last = ui.lastUsed(label.id, ws)
        HStack(spacing: 8) {
            Button {
                if selected { ui.selection.remove(label.id) } else { ui.selection.insert(label.id) }
            } label: {
                RoundedRectangle(cornerRadius: 3.5)
                    .strokeBorder(selected ? Color.cAccent : Color.cBorderStrong, lineWidth: 1)
                    .background(selected ? Color.cAccent : Color.clear, in: RoundedRectangle(cornerRadius: 3.5))
                    .overlay { if selected { Image(systemName: "checkmark").font(.system(size: 8, weight: .bold)).foregroundStyle(.white) } }
                    .frame(width: 14, height: 14)
                    .opacity(selected || hover ? 1 : 0.55)
            }
            .buttonStyle(.plain).frame(width: 16)
            Button { ui.editing = open ? nil : label.id } label: {
                HStack(spacing: 8) {
                    if indent { Color.clear.frame(width: 14) }
                    if label.isGroup {
                        Glyph(name: "layers", size: 13).foregroundStyle(Color(hexString: label.color))
                    } else {
                        LabelDot(color: label.color)
                    }
                    Text(label.name).font(.inter(13, .medium)).foregroundStyle(label.isArchived ? Color.cText3 : Color.cText).lineLimit(1)
                    if label.isGroup {
                        Text("\(ws.labels(inGroup: label.id).count)\(label.exclusive ? " · single pick" : "")")
                            .font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    if label.isArchived { Text("Archived").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3) }
                    if let d = label.description {
                        Text(d).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    }
                    Spacer(minLength: 4)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(ws.labelTooltip(label.id) ?? label.name)
            Text(label.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace").font(.inter(12)).foregroundStyle(Color.cText3)
                .lineLimit(1).frame(width: 84, alignment: .leading)
            Text("\(ui.issueCount(label.id, ws))").font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
                .frame(width: 52, alignment: .trailing)
            Text(last.map(DateText.relative) ?? "—").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                .frame(width: 84, alignment: .trailing)
            Text(refs.isEmpty ? "—" : "\(refs.count)").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                .frame(width: 44, alignment: .trailing)
                .help(refs.joined(separator: "\n"))
        }
        .padding(.horizontal, 12).frame(height: 36)
        .background(open || selected ? Color.cSelected : (hover ? Color.cHover : Color.clear))
        .onHover { hover = $0 }
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 12) }
        .contextMenu { LabelRowMenu(label: label) { openList(.label(label.id)) } }
    }
}

/// The settings list's first row while creating: a name (Group/Name also makes the group) and a scope.
struct NewLabelRow: View {
    @Environment(AppModel.self) private var app
    let kind: LabelUIState.NewKind
    @State private var name = ""
    @State private var team: String?
    @FocusState private var focused: Bool

    var body: some View {
        let ws = app.workspace
        let problem = problem(ws)
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Color.clear.frame(width: 16)
                if kind == .group { Glyph(name: "layers", size: 13).foregroundStyle(Color.cText3) } else { LabelDot(color: "#8A8F98") }
                TextField(kind == .group ? "Group name" : "Label name, or Group/Label", text: $name)
                    .textFieldStyle(.plain).font(.inter(13, .medium)).focused($focused).onSubmit(create)
                Menu {
                    Button("Workspace") { team = nil }
                    ForEach(ws.sortedTeams) { t in Button(t.name) { team = t.id } }
                } label: {
                    Text(team.flatMap { ws.teams[$0]?.name } ?? "Workspace").font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
                .menuStyle(.borderlessButton).fixedSize()
                Button("Cancel") { app.labelUI.creating = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                Button("Create", action: create).buttonStyle(.plain).font(.inter(12.5, .medium))
                    .foregroundStyle(problem == nil && !name.isEmpty ? Color.cAccent : Color.cText3)
                    .disabled(problem != nil || name.isEmpty)
            }
            if let problem, !name.isEmpty {
                Text(problem).font(.inter(11.5)).foregroundStyle(Color.red).padding(.leading, 40)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, 8)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .onAppear { focused = true; team = app.labelUI.creatingTeam }
    }

    private func problem(_ ws: Workspace) -> String? {
        guard !name.trimmingCharacters(in: .whitespaces).isEmpty else { return nil }
        if kind == .group {
            if let p = Workspace.labelNameProblem(name) { return p }
            let taken = ws.labels.values.contains { $0.isGroup && $0.teamId == team && $0.name.caseInsensitiveCompare(name.trimmingCharacters(in: .whitespaces)) == .orderedSame }
            return taken ? "A group with this name already exists here" : nil
        }
        switch ws.labelPick(name, teamId: team) {
        case .invalid(let p): return p
        case .existing(let id): return "“\(ws.labels[id].map(ws.labelPath) ?? name)” already exists"
        case nil: return "Type a name"
        default: return nil
        }
    }

    private func create() {
        let ws = app.workspace
        guard !name.isEmpty, problem(ws) == nil else { return }
        let id: String?
        if kind == .group {
            // A new group starts single-pick; its details page can switch it.
            id = ws.createLabel(name: name.trimmingCharacters(in: .whitespaces), teamId: team, isGroup: true, exclusive: true)
        } else {
            id = ws.createLabelFromPicker(name, teamId: team, applyTo: [])
        }
        app.labelUI.creating = nil
        app.labelUI.editing = id
    }
}

/// A label's details under the list: name, colour, description, group, single pick, rules.
struct LabelEditor: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openDestination) private var openDestination

    private func openList(_ d: Destination) { if let openDestination { openDestination(d) } else { app.go(d) } }
    let labelId: String

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        if let l = ws.labels[labelId] {
            let refs = ws.labelReferences(l.id, intake: ui.intake)
            let actions = JiraRules.labelActions([l.id], components: JiraUI.shared.overview?.componentLabelIds ?? [])
            let detail = l.isGroup ? "A group of labels. Issues carry its labels, never the group itself." : (actions.group ? nil : "A Jira component. It follows the component in Jira: rename or delete it there. Removing it from an issue clears the component in Jira.")
            SettingsSection(title: ws.labelPath(l), detail: detail) {
                SettingsRow(label: "Name") {
                    if actions.rename {
                        CommitField(placeholder: "Name", value: l.name) { n in
                            if let p = Workspace.labelNameProblem(n) { ui.notice = p } else { ws.updateLabel(l.id, ["name": .string(n)]) }
                        }
                    } else {
                        Text(l.name).font(.inter(13)).foregroundStyle(Color.cText2)
                    }
                }
                SettingsRow(label: "Colour") {
                    HStack(spacing: 6) {
                        ForEach(Workspace.labelColors, id: \.self) { c in
                            Button { ws.updateLabel(l.id, ["color": .string(c)]) } label: {
                                Circle().fill(Color(hexString: c)).frame(width: 14, height: 14)
                                    .overlay(Circle().strokeBorder(Color.cText, lineWidth: l.color.caseInsensitiveCompare(c) == .orderedSame ? 1.5 : 0).padding(-3))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                SettingsRow(label: "Description", detail: "Shown when hovering the label anywhere it appears.") {
                    HStack(spacing: 6) {
                        CommitField(placeholder: "Add a description", value: l.description ?? "", width: 260) { d in
                            ws.updateLabel(l.id, ["description": .string(d)])
                        }
                        if l.description != nil {
                            Button("Clear") { ws.updateLabel(l.id, ["description": .null]) }
                                .buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                    }
                }
                if l.isGroup {
                    SettingsRow(label: "Single pick", detail: "Issues may carry only one label of this group.") {
                        Toggle("Single pick", isOn: Binding(get: { l.exclusive }, set: { ws.updateLabel(l.id, ["exclusive": .bool($0)]) }))
                            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    }
                    SettingsRow(label: "Labels", detail: "\(ws.labels(inGroup: l.id).count) of \(Workspace.labelGroupLimit)") {
                        Text(ws.labels(inGroup: l.id).map(\.name).joined(separator: ", ")).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(2)
                    }
                } else if actions.group {
                    SettingsRow(label: "Group") {
                        Menu {
                            Button("No group") { ws.updateLabel(l.id, ["parent_id": .null]) }
                            ForEach(ws.labelGroups.filter { $0.teamId == l.teamId }) { g in Button(g.name) { ws.updateLabel(l.id, ["parent_id": .string(g.id)]) } }
                        } label: {
                            Text(l.parentId.flatMap { ws.labels[$0]?.name } ?? "No group").font(.inter(13)).foregroundStyle(Color.cText2)
                        }
                        .menuStyle(.borderlessButton).fixedSize()
                    }
                    if l.parentId == nil {
                        SettingsRow(label: "Make into a group", detail: "Issues carrying it keep a label of the same name inside the new group.") {
                            Button("Convert") { ws.updateLabel(l.id, ["is_group": .bool(true)]) }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                        }
                    }
                }
                let heirs = ws.labelUsers(l.id).compactMap { ws.teams[$0]?.name }
                if !heirs.isEmpty {
                    SettingsRow(label: "Sub-teams", detail: "\(heirs.joined(separator: ", ")) \(heirs.count == 1 ? "uses" : "use") this label too. They cannot edit it; changes are made here.") { EmptyView() }
                }
                SettingsRow(label: "Used by", detail: refs.isEmpty ? "No saved views, rules or intake addresses rely on this label." : refs.joined(separator: " · "), last: !actions.move && !actions.delete) {
                    Button("Open issues") { openList(.label(l.id)) }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                }
                if actions.move || actions.delete {
                SettingsRow(label: l.isArchived ? "Archived" : "Archive",
                            detail: l.isArchived ? "Stays on past issues and in views; cannot be newly applied." : "Keeps it on past issues and in views, but stops it being applied.",
                            last: true) {
                    HStack(spacing: 12) {
                        if actions.move {
                            Button(l.isArchived ? "Unarchive" : "Archive") { ws.setLabelsArchived([l.id], !l.isArchived) }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        }
                        if actions.delete {
                            Button("Delete…") { ui.selection = [l.id]; ui.notice = nil; ui.confirmDelete = true }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                        }
                    }
                }
                }
            }
        }
    }
}

// MARK: - Label page

/// Above a label page's issues: its description and scope, and a tab per team using it.
struct LabelPageHeader: View {
    @Environment(AppModel.self) private var app
    let labelId: String
    /// Inside the macOS view bar, beside the filter controls, instead of a row of its own.
    var inline = false

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        if let l = ws.labels[labelId] {
            let issueIds = ws.issueIds(withLabel: labelId)
            let teams = Set(issueIds.compactMap { ws.issues[$0]?.teamId }).union(l.teamId.map { [$0] } ?? [])
            let sorted = ws.allTeamsSorted.filter { teams.contains($0.id) }
            HStack(spacing: 6) {
                if l.isGroup { Glyph(name: "layers", size: 13).foregroundStyle(Color(hexString: l.color)) } else { LabelDot(color: l.color) }
                Text(l.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace").font(.inter(12.5)).foregroundStyle(Color.cText3)
                if let d = l.description { Text(d).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1) }
                if l.isArchived { Text("Archived").font(.inter(12, .medium)).foregroundStyle(Color.cText3) }
                if !inline { Spacer(minLength: 12) }
                if sorted.count > 1 || ui.teamTab[labelId] != nil {
                    if inline { Color.clear.frame(width: 10) }
                    tab("All teams", count: issueIds.count, on: ui.teamTab[labelId] == nil) { ui.teamTab[labelId] = nil }
                    ForEach(sorted) { t in
                        tab(t.name, count: issueIds.filter { ws.issues[$0]?.teamId == t.id }.count, on: ui.teamTab[labelId] == t.id) { ui.teamTab[labelId] = t.id }
                    }
                }
            }
            .padding(.horizontal, inline ? 0 : 16).frame(height: inline ? nil : 38)
            .help(ws.labelTooltip(labelId) ?? "")
            .overlay(alignment: .bottom) { if !inline { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
        }
    }

    private func tab(_ title: String, count: Int, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
                Text("\(count)").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
            }
            .padding(.horizontal, 10).frame(height: 26)
            .background(on ? Color.cSidebarSelected : Color.clear, in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - Menus

/// A label menu's items: labels without a group, then a submenu per group. Archived labels show
/// only while carried (to take them off); a single-pick group says so.
struct LabelMenuItems: View {
    @Environment(AppModel.self) private var app
    let labelIds: [String]
    let teamId: String?
    let onToggle: (String) -> Void

    var body: some View {
        let ws = app.workspace
        let usable = ws.applicableLabels(teams: teamId.map { [$0] } ?? [])
        let carried = labelIds.compactMap { ws.labels[$0] }.filter { l in !usable.contains { $0.id == l.id } }
        let all = usable + carried
        let loose = all.filter { $0.parentId == nil }
        let grouped = Dictionary(grouping: all.filter { $0.parentId != nil }, by: { $0.parentId! })
        ForEach(loose) { item($0, ws) }
        ForEach(ws.labelGroups.filter { grouped[$0.id] != nil }) { g in
            Menu(g.exclusive ? "\(g.name) (pick one)" : g.name) {
                ForEach(grouped[g.id] ?? []) { item($0, ws) }
            }
        }
    }

    private func item(_ l: TangentKit.Label, _ ws: Workspace) -> some View {
        Button { onToggle(l.id) } label: {
            let title = l.isArchived ? "\(l.name) (archived)" : l.name
            if labelIds.contains(l.id) { SwiftUI.Label(title, systemImage: "checkmark") } else { Text(title) }
        }
        .help(ws.labelTooltip(l.id) ?? l.name)
    }
}

// MARK: - Row menu

/// A settings row's context menu: open its issues, convert it to a group, move, merge,
/// archive or delete. With rows ticked, it acts on all of them.
struct LabelRowMenu: View {
    @Environment(AppModel.self) private var app
    let label: TangentKit.Label
    let open: () -> Void

    /// What the menu offers for a row (and the rows ticked with it).
    struct Offers: Equatable {
        var ids: [String]
        var plain: [String]
        var convert = false, move = false, merge = false, archive = false, delete = false
    }

    @MainActor static func offers(_ app: AppModel, _ label: TangentKit.Label) -> Offers {
        let ws = app.workspace
        let ids = app.labelUI.targets(label.id)
        let plain = ids.compactMap { ws.labels[$0] }.filter { !$0.isGroup }.map(\.id)
        let actions = JiraRules.labelActions(ids, components: JiraUI.shared.overview?.componentLabelIds ?? [])
        // A team that keeps its labels with owners: read-only for everyone else.
        let editable = ids.allSatisfy { ws.mayEditLabel($0, from: nil) }
        var o = Offers(ids: ids, plain: plain)
        o.convert = editable && ids.count == 1 && !label.isGroup && label.parentId == nil && actions.group
        o.move = editable && actions.move
        o.merge = editable && !plain.isEmpty && actions.group
        o.archive = editable && actions.move
        o.delete = editable && actions.delete
        return o
    }

    @MainActor static func merge(_ app: AppModel, _ plain: [String], into t: TangentKit.Label) {
        let ws = app.workspace
        if let team = t.teamId, let p = ws.moveProblem(plain, toTeam: team) { app.labelUI.notice = "Cannot merge into a team label: \(p)."; return }
        ws.mergeLabels(plain, into: t.id)
        app.labelUI.selection = []
        app.labelUI.editing = nil
    }

    var body: some View {
        let ws = app.workspace
        let ui = app.labelUI
        let o = Self.offers(app, label)
        Button("Open issues", action: open)
        if o.convert {
            Button("Convert to group") { ws.updateLabel(label.id, ["is_group": .bool(true)]) }
        }
        if o.move {
            Menu("Move to") {
                Button("Workspace") { LabelRowMenu.move(app, o.ids, to: nil) }.disabled(o.ids.allSatisfy { ws.labels[$0]?.teamId == nil })
                ForEach(ws.sortedTeams) { t in Button(t.name) { LabelRowMenu.move(app, o.ids, to: t.id) } }
            }
        }
        if o.merge {
            Menu("Merge into") {
                ForEach(ws.sortedLabelsGrouped.filter { !o.ids.contains($0.id) && !$0.isArchived }) { t in
                    Button("\(ws.labelPath(t))\(t.teamId.flatMap { ws.teams[$0]?.key }.map { " · \($0)" } ?? "")") { LabelRowMenu.merge(app, o.plain, into: t) }
                }
            }
        }
        if o.archive {
            Button(label.isArchived ? "Unarchive" : "Archive") { ws.setLabelsArchived(o.ids, !label.isArchived); ui.selection = [] }
        }
        if o.delete {
            Divider()
            Button("Delete…", role: .destructive) { ui.selection = Set(o.ids); ui.notice = nil; ui.confirmDelete = true }
        }
    }

    static func move(_ app: AppModel, _ ids: [String], to team: String?) {
        let ws = app.workspace
        if let p = ws.moveProblem(ids, toTeam: team) { app.labelUI.notice = "Cannot move: \(p)."; return }
        ws.moveLabels(ids, toTeam: team)
        app.labelUI.selection = []
    }
}

// MARK: - Team settings › Labels (PROP-08)

/// A team's labels in its settings: its own, and read-only those it inherits from the teams
/// above it. An inherited label is changed only in the team that owns it.
struct TeamLabelsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let list = ws.teamLabelList(teamId)
        let mayEdit = ws.teams[teamId].map { TeamRules.mayEdit(ws, team: $0, area: .labels) } ?? false
        let subs = ws.teams.values.contains { ws.teamAncestors($0.id).contains(teamId) }
        SettingsSection(title: "Labels", detail: "Labels for this team's issues\(subs ? ", which its sub-teams use too" : ""). Workspace labels apply everywhere and are managed under Settings › Advanced › Shared labels.") {
            HStack(spacing: 8) {
                Text(list.own.isEmpty ? "No team labels yet" : { let n = list.own.filter { !$0.isGroup }.count; return n == 1 ? "1 label" : "\(n) labels" }())
                    .font(.inter(12.5)).foregroundStyle(Color.cText3)
                Spacer()
                if mayEdit {
                    BarButton(title: "New label", glyph: "plus") {
                        app.labelUI.creatingTeam = teamId; app.labelUI.creating = .label; app.labelUI.notice = nil
                        app.go(.settings(.labels))
                    }.fixedSize()
                } else {
                    Text("Only team owners edit these labels").font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
            // A settings row: 48 pt like every single-line row, its divider inset like theirs and
            // only when rows follow (it drew a full-width line over the card's bottom edge).
            .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).frame(minHeight: SettingsMetrics.rowMinHeight)
            .overlay(alignment: .bottom) { if !list.own.isEmpty || !list.inherited.isEmpty { SettingsDivider() } }
            ForEach(list.own) { l in TeamLabelRow(label: l, from: nil) }
            ForEach(list.inherited, id: \.teamId) { block in
                let name = ws.teams[block.teamId]?.name ?? "parent team"
                HStack(spacing: 8) {
                    Text("Inherited from \(name)").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button("Edit in \(name)") {
                        app.go(.settings(.team(block.teamId)))
                        app.settingsScrollTarget = "labels"
                    }
                    .buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
                }
                .padding(.horizontal, 14).frame(height: 30)
                .background(Color.cGroupHeader)
                ForEach(block.labels) { l in TeamLabelRow(label: l, from: name) }
            }
        }
    }
}

/// One label in a team's labels section. Own labels open their details under Settings › Labels;
/// inherited ones (`from` names their team) are read-only here.
struct TeamLabelRow: View {
    @Environment(AppModel.self) private var app
    let label: TangentKit.Label
    let from: String?
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        let editable = from == nil && ws.mayEditLabel(label.id, from: label.teamId)
        HStack(spacing: 8) {
            if label.parentId != nil, ws.labels[label.parentId!]?.teamId == label.teamId { Color.clear.frame(width: 14) }
            if label.isGroup { Glyph(name: "layers", size: 13).foregroundStyle(Color(hexString: label.color)) } else { LabelDot(color: label.color) }
            Text(label.name).font(.inter(13, .medium)).foregroundStyle(label.isArchived ? Color.cText3 : Color.cText).lineLimit(1)
            if label.isGroup, label.exclusive { Text("single pick").font(.inter(12)).foregroundStyle(Color.cText3) }
            if let d = label.description { Text(d).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
            Spacer(minLength: 8)
            if !label.isGroup {
                Text("\(ws.labelIssueCounts[label.id] ?? 0)").font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
                    .frame(width: 40, alignment: .trailing)
            }
            if from != nil {
                Image(systemName: "lock").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3).frame(width: 16)
            } else {
                Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3.opacity(editable ? 1 : 0)).frame(width: 16)
            }
        }
        .padding(.horizontal, 14).frame(height: 36)
        .background(hover && editable ? Color.cHover : Color.clear)
        .contentShape(Rectangle())
        .onHover { hover = $0 }
        .onTapGesture {
            guard editable else { return }
            app.labelUI.query = ""
            app.labelUI.editing = label.id
            app.go(.settings(.labels))
        }
        .help(from.map { "Inherited from \($0). Edit it in \($0)'s settings." } ?? (ws.labelTooltip(label.id) ?? label.name))
        .overlay(alignment: .bottom) { SettingsDivider() }
    }
}
