import SwiftUI
import TangentKit

// MARK: Project icon

/// A project's mark: its icon (an SF Symbol name or one emoji) on its colour, or the default box.
struct ProjectIcon: View {
    let project: Project
    var size: CGFloat = 14

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: size * 0.28)
        if let icon = project.icon, ProjectIconPicker.isEmoji(icon) {
            Text(icon).font(.system(size: size * 0.82)).frame(width: size, height: size)
        } else {
            shape.fill(Color(hexString: project.color)).frame(width: size, height: size)
                .overlay {
                    if let icon = project.icon {
                        Image(systemName: icon).font(.system(size: size * 0.56, weight: .semibold)).foregroundStyle(.white)
                    } else {
                        Glyph(name: "box", size: size * 0.7).foregroundStyle(.white)
                    }
                }
        }
    }
}

/// Picks a project's icon and colour.
struct ProjectIconPicker: View {
    @Environment(AppModel.self) private var app
    let project: Project
    @State private var emoji = ""

    static let symbols = [
        "shippingbox", "arrow.triangle.2.circlepath", "macbook.and.iphone", "puzzlepiece.extension", "bolt", "flag",
        "star", "sparkles", "flame", "leaf", "globe", "map", "paperplane", "tray.full", "doc.text", "book",
        "hammer", "wrench.and.screwdriver", "gearshape", "cpu", "server.rack", "lock", "key", "chart.bar",
        "chart.line.uptrend.xyaxis", "target", "bell", "bubble.left.and.bubble.right", "person.2", "creditcard",
        "cart", "paintbrush", "camera", "music.note", "airplane", "graduationcap",
    ]
    static let colors = ["#6E79D6", "#4EA7FC", "#30A46C", "#26B5CE", "#F2994A", "#EB5757", "#BB87FC", "#F2C94C", "#8A8F98"]

    static func isEmoji(_ s: String) -> Bool {
        s.count == 1 && (s.unicodeScalars.first?.properties.isEmojiPresentation == true || s.unicodeScalars.count > 1)
    }

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            LazyVGrid(columns: Array(repeating: GridItem(.fixed(28), spacing: 4), count: 9), spacing: 4) {
                ForEach(Self.symbols, id: \.self) { name in
                    Button { ws.updateProject(project.id, ["icon": .string(name)]) } label: {
                        Image(systemName: name).font(.system(size: 13, weight: .medium))
                            .foregroundStyle(project.icon == name ? Color.cText : Color.cText2)
                            .frame(width: 28, height: 28)
                            .background(project.icon == name ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help(name).accessibilityLabel(name)
                }
            }
            HStack(spacing: 6) {
                ForEach(Self.colors, id: \.self) { c in
                    Button { ws.updateProject(project.id, ["color": .string(c)]) } label: {
                        Circle().fill(Color(hexString: c)).frame(width: 16, height: 16)
                            .overlay(Circle().strokeBorder(Color.cText, lineWidth: project.color.caseInsensitiveCompare(c) == .orderedSame ? 1.5 : 0).padding(-3))
                    }
                    .buttonStyle(.plain).accessibilityLabel("Colour \(c)")
                }
            }
            .padding(.horizontal, 4)
            HStack(spacing: 8) {
                TextField("Emoji", text: $emoji).textFieldStyle(.roundedBorder).frame(width: 70)
                    .onSubmit(useEmoji)
                Button("Use", action: useEmoji).disabled(!Self.isEmoji(emoji.trimmingCharacters(in: .whitespaces)))
                Spacer()
                if project.icon != nil { Button("Reset") { ws.updateProject(project.id, ["icon": .string("")]) } }
            }
            .font(.inter(12.5))
        }
        .padding(12)
        .frame(width: 300)
    }

    private func useEmoji() {
        let e = emoji.trimmingCharacters(in: .whitespaces)
        guard Self.isEmoji(e) else { return }
        app.workspace.updateProject(project.id, ["icon": .string(e)])
        emoji = ""
    }
}

// MARK: Project labels

struct ProjectLabelsMenu: View {
    @Environment(AppModel.self) private var app
    let project: Project
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let mine = project.labelIds.compactMap { ws.projectLabels[$0] }
        Menu {
            ForEach(ws.sortedProjectLabels) { l in
                Button { ws.toggleProjectLabel(project.id, l.id) } label: {
                    if project.labelIds.contains(l.id) { Label(l.name, systemImage: "checkmark") } else { Text(l.name) }
                }
            }
            if !ws.projectLabels.isEmpty { Divider() }
            Button("New label…") { naming = true }
        } label: {
            Chip {
                if mine.isEmpty {
                    Glyph(name: "tag", size: 13); Text("Labels")
                } else {
                    ForEach(mine) { l in
                        HStack(spacing: 5) {
                            Circle().fill(Color(hexString: l.color)).frame(width: 7, height: 7)
                            Text(l.name)
                        }
                    }
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .alert("New project label", isPresented: $naming) {
            TextField("Name", text: $newName)
            Button("Create") {
                let n = newName.trimmingCharacters(in: .whitespaces)
                if !n.isEmpty {
                    let id = ws.createProjectLabel(name: n, color: ProjectIconPicker.colors[ws.projectLabels.count % ProjectIconPicker.colors.count])
                    ws.toggleProjectLabel(project.id, id)
                }
                newName = ""
            }
            Button("Cancel", role: .cancel) { newName = "" }
        }
    }
}

// MARK: Resources

/// Links on a project page: specs, designs, dashboards.
struct ProjectResources: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let projectId: String
    /// An initiative's resources instead of a project's (INIT-11).
    var initiativeId: String? = nil
    /// The details sidebar: the address and label fields stack.
    var compact = false
    @State private var adding = false
    @State private var url = ""
    @State private var label = ""
    @State private var relabeling: String?
    @State private var newLabel = ""

    var body: some View {
        let ws = app.workspace
        let editable = initiativeId != nil || ws.projects[projectId]?.isLive == true
        let links = initiativeId.map(ws.links(ofInitiative:)) ?? ws.links(ofProject: projectId)
        VStack(alignment: .leading, spacing: 6) {
            SectionTitle(title: "Resources", action: !editable || links.isEmpty || adding ? nil : { adding = true })
            ForEach(links) { l in
                Button { if let u = URL(string: l.url) { openURL(u) } } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "link").font(.system(size: 12)).foregroundStyle(Color.cText2).frame(width: 18)
                        Text(l.label).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        Text(URL(string: l.url)?.host() ?? l.url).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 10).frame(height: 34)
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .contextMenu {
                    Button("Edit label…") { newLabel = l.label == l.url ? "" : l.label; relabeling = l.id }.disabled(!editable)
                    Button("Copy link") { app.copy(l.url) }
                    Divider()
                    Button("Remove", role: .destructive) { ws.deleteProjectLink(l.id) }.disabled(!editable)
                }
            }
            if editable && adding && compact {
                VStack(alignment: .leading, spacing: 8) {
                    TextField("https://…", text: $url).textFieldStyle(.plain).font(.inter(13)).onSubmit(add)
                    TextField("Label (optional)", text: $label).textFieldStyle(.plain).font(.inter(13)).onSubmit(add)
                    HStack {
                        Spacer()
                        Button("Cancel") { adding = false; url = ""; label = "" }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                        BarButton(title: "Add", prominent: true, action: add).disabled(!valid)
                    }
                }
                .padding(10)
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
            } else if editable && adding {
                HStack(spacing: 8) {
                    TextField("https://…", text: $url).textFieldStyle(.plain).font(.inter(13))
                        .onSubmit(add)
                    TextField("Label (optional)", text: $label).textFieldStyle(.plain).font(.inter(13)).frame(width: 150)
                        .onSubmit(add)
                    BarButton(title: "Add", prominent: true, action: add).disabled(!valid)
                    Button { adding = false; url = ""; label = "" } label: { Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain)
                }
                .padding(.horizontal, 10).frame(height: 36)
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
            } else if editable && links.isEmpty {
                AddRow(title: compact ? "Add a link" : "Add a link to a spec, design or dashboard") { adding = true }
            }
        }
        .alert("Edit label", isPresented: Binding(get: { relabeling != nil }, set: { if !$0 { relabeling = nil } })) {
            TextField("Label (empty shows the address)", text: $newLabel)
            Button("Save") {
                let n = newLabel.trimmingCharacters(in: .whitespaces)
                if let id = relabeling { ws.updateProjectLink(id, ["label": n.isEmpty ? .null : .string(n)]) }
                relabeling = nil
            }
            Button("Cancel", role: .cancel) { relabeling = nil }
        }
    }

    private var valid: Bool {
        let u = url.trimmingCharacters(in: .whitespaces)
        return !u.contains(" ") && (u.range(of: "^[a-zA-Z][a-zA-Z0-9+.-]*:", options: .regularExpression) != nil)
    }

    private func add() {
        guard valid else { return }
        if let initiativeId {
            app.workspace.addInitiativeLink(initiativeId: initiativeId, url: url.trimmingCharacters(in: .whitespaces), label: label.trimmingCharacters(in: .whitespaces))
        } else {
            app.workspace.addProjectLink(projectId: projectId, url: url.trimmingCharacters(in: .whitespaces),
                                         label: label.trimmingCharacters(in: .whitespaces))
        }
        url = ""; label = ""; adding = false
    }
}

// MARK: Milestones

struct ProjectMilestones: View {
    /// Another milestone dropped on a row goes before that row. Shared by the row's drop and automation.
    static func reorderDrop(_ ws: Workspace, items: [String], onto target: String, projectId: String) -> Bool {
        let ids = items.filter { $0.hasPrefix("tangent-milestone:") }.map { String($0.dropFirst("tangent-milestone:".count)) }
        let list = ws.milestones(of: projectId)
        guard let id = ids.first, id != target, let to = list.firstIndex(where: { $0.id == target }) else { return false }
        let from = list.firstIndex { $0.id == id } ?? 0
        ws.moveMilestone(id, to: from < to ? to - 1 : to)
        return true
    }

    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var adding = false
    @State private var name = ""
    @State private var date: String?
    @State private var renaming: String?
    @State private var newName = ""
    @State private var dropBefore: String?

    var body: some View {
        let ws = app.workspace
        let list = ws.milestones(of: projectId)
        VStack(alignment: .leading, spacing: 6) {
            SectionTitle(title: "Milestones", action: list.isEmpty || adding ? nil : { adding = true })
            ForEach(list) { m in row(m) }
            if adding {
                HStack(spacing: 8) {
                    MilestoneGlyph(fraction: 0, size: 13)
                    TextField("Milestone name", text: $name).textFieldStyle(.plain).font(.inter(13))
                        .onSubmit(add)
                    DayChip(placeholder: "Target date", day: date) { date = $0 }
                    BarButton(title: "Add", prominent: true, action: add).disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    Button { adding = false; name = ""; date = nil } label: { Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain)
                }
                .padding(.horizontal, 10).frame(height: 38)
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
            } else if list.isEmpty {
                AddRow(title: "Break the project into milestones") { adding = true }
            }
        }
        .alert("Rename milestone", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $newName)
            Button("Rename") {
                let n = newName.trimmingCharacters(in: .whitespaces)
                if let id = renaming, !n.isEmpty { ws.updateMilestone(id, ["name": .string(n)]) }
                renaming = nil
            }
            Button("Cancel", role: .cancel) { renaming = nil }
        }
    }

    private func row(_ m: Milestone) -> some View {
        let ws = app.workspace
        let (done, total) = ws.milestoneProgress(m.id)
        let fraction = total == 0 ? 0 : Double(done) / Double(total)
        let focus = ws.focusMilestone(of: projectId)?.id == m.id
        // The milestone the issue list is filtered to (a click on a row) is marked too.
        let picked = app.viewFilter.conditions.contains { $0.field == .milestone && $0.op == .in && $0.values == [m.id] }
        let ui = app.projectUI
        return Button {
            app.showMilestone(m.id)
        } label: {
            HStack(spacing: 10) {
                MilestoneGlyph(fraction: fraction, size: 13, focus: focus)
                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 6) {
                        Text(m.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        if focus { Text("In focus").font(.inter(11, .medium)).foregroundStyle(Color.cAccent) }
                    }
                    if let d = m.description { Text(d).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
                }
                Spacer(minLength: 8)
                if let t = m.targetDate.flatMap({ RelativeDate.dayFormatter.date(from: $0) }) {
                    Text(DateText.short(t)).font(.inter(12)).foregroundStyle(Color.cText2)
                }
                Text(total == 0 ? "No issues" : "\(Int((fraction * 100).rounded()))% · \(done)/\(total)").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                    .frame(minWidth: 84, alignment: .trailing)
            }
            .padding(.horizontal, 10).frame(height: m.description == nil ? 36 : 46)
            .background(focus || picked ? Color.cAccent.opacity(picked ? 0.10 : 0.05) : Color.clear, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focus ? Color.cAccent.opacity(0.55) : Color.cBorder, lineWidth: 1))
            .overlay(alignment: .top) { if dropBefore == m.id { Rectangle().fill(Color.cAccent).frame(height: 2).offset(y: -4) } }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .draggable("tangent-milestone:" + m.id)
        .dropDestination(for: String.self) { items, _ in
            Self.reorderDrop(ws, items: items, onto: m.id, projectId: projectId)
        } isTargeted: { on in dropBefore = on ? m.id : (dropBefore == m.id ? nil : dropBefore) }
        .popover(isPresented: Binding(get: { ui.editingMilestoneDate == m.id }, set: { if !$0 { ui.editingMilestoneDate = nil } })) {
            VStack(alignment: .leading, spacing: 8) {
                DatePicker("", selection: Binding(
                    get: { m.targetDate.flatMap { RelativeDate.dayFormatter.date(from: $0) } ?? Date() },
                    set: { ws.updateMilestone(m.id, ["target_date": .string(RelativeDate.dayFormatter.string(from: $0))]) }
                ), displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden()
                if m.targetDate != nil {
                    Button("Clear target date") { ws.updateMilestone(m.id, ["target_date": .null]); ui.editingMilestoneDate = nil }.font(.inter(12.5))
                }
            }
            .padding(12)
        }
        .contextMenu {
            Button("Rename…") { newName = m.name; renaming = m.id }
            Button("Change target date…") { ui.editingMilestoneDate = m.id }
            Button("Copy link") { app.copy(ws.milestoneLink(m.id)) }
            Menu("Move") {
                Button("Move up") { if let i = ws.milestones(of: projectId).firstIndex(where: { $0.id == m.id }) { ws.moveMilestone(m.id, to: i - 1) } }
                Button("Move down") { if let i = ws.milestones(of: projectId).firstIndex(where: { $0.id == m.id }) { ws.moveMilestone(m.id, to: i + 1) } }
            }
            Divider()
            Button("Convert to project") { if let id = ws.convertMilestoneToProject(m.id) { app.go(.project(id)) } }
            Button("Delete milestone", role: .destructive) { ws.deleteMilestone(m.id) }
        }
        .accessibilityLabel("\(m.name), \(done) of \(total) done\(focus ? ", in focus" : "")")
    }

    private func add() {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty else { return }
        app.workspace.createMilestone(projectId: projectId, name: n, targetDate: date)
        name = ""; date = nil
    }
}

/// A diamond that fills as the milestone's issues get done.
struct MilestoneGlyph: View {
    let fraction: Double
    var size: CGFloat = 13
    /// The milestone the project is working toward: drawn in the accent colour.
    var focus = false

    var body: some View {
        let ink = focus ? Color.cAccent : Color.cText2
        ZStack {
            Rectangle().strokeBorder(ink, lineWidth: 1.4)
            Rectangle().fill(ink)
                .mask(alignment: .bottom) { Rectangle().frame(height: size * 0.72 * max(0, min(1, fraction))) }
        }
        .frame(width: size * 0.72, height: size * 0.72)
        .rotationEffect(.degrees(45))
        .frame(width: size, height: size)
    }
}

/// Picks an issue's milestone among its project's. Disabled without a project.
struct MilestoneMenu: View {
    @Environment(AppModel.self) private var app
    let projectId: String?
    let milestoneId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        let list = projectId.map { ws.milestones(of: $0) } ?? []
        let current = milestoneId.flatMap { ws.milestones[$0] }
        IssuePropertyMenu(.milestone) {
            Button("No milestone") { onPick(nil) }
            if !list.isEmpty { Divider() }
            ForEach(list) { m in
                Button { onPick(m.id) } label: {
                    if m.id == milestoneId { Label(m.name, systemImage: "checkmark") } else { Text(m.name) }
                }
            }
        } label: {
            Chip {
                MilestoneGlyph(fraction: current.map { let p = ws.milestoneProgress($0.id); return p.total == 0 ? 0 : Double(p.done) / Double(p.total) } ?? 0, size: 13)
                Text(current?.name ?? "Milestone").lineLimit(1).placeholderInk(current == nil)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .disabled(projectId == nil || list.isEmpty)
        .opacity(projectId == nil || list.isEmpty ? 0.5 : 1)
        .help(projectId == nil ? "Add the issue to a project first" : list.isEmpty ? "This project has no milestones" : "Milestone")
    }
}

// MARK: Small pieces

/// A section title on a page, with an optional "+" on the right.
struct SectionTitle: View {
    let title: String
    var action: (() -> Void)?

    var body: some View {
        HStack {
            Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText2)
            Spacer()
            if let action {
                Button(action: action) { Image(systemName: "plus").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle()) }
                    .buttonStyle(.plain).accessibilityLabel("Add to \(title.lowercased())")
            }
        }
        .padding(.bottom, 2)
    }
}

/// A quiet dashed row that starts adding the first item of a section.
struct AddRow: View {
    let title: String
    let action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: "plus").font(.system(size: 11, weight: .medium))
                Text(title).font(.inter(12.5))
                Spacer()
            }
            .foregroundStyle(hovering ? Color.cText2 : Color.cText3)
            .padding(.horizontal, 10).frame(height: 34)
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
    }
}
