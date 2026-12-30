import SwiftUI
import TangentKit

// The right sidebar of a project and an initiative (⌘I): cards that fold (Properties, Milestones,
// Progress, Activity), and who is on it, with people and agents apart.

/// The scrolling column the cards sit in.
struct SideColumn<Content: View>: View {
    var compact = false
    let label: String
    @ViewBuilder var content: Content

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 8) { content }.padding(10)
            }
            .onChange(of: ProjectPageUI.shared.scrollTo, initial: true) { _, target in
                guard let target else { return }
                proxy.scrollTo(target, anchor: .top)
                ProjectPageUI.shared.scrollTo = nil
            }
        }
        .frame(width: compact ? nil : 320)
        .frame(maxWidth: compact ? .infinity : nil, maxHeight: .infinity, alignment: .top)
        .overlay(alignment: .leading) { if !compact { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) } }
        .accessibilityLabel(label)
    }
}

/// One card. Its title folds it, which is remembered on this device.
struct SideCard<Trailing: View, Content: View>: View {
    let id: String
    let title: String
    @ViewBuilder var trailing: Trailing
    @ViewBuilder var content: Content

    var body: some View {
        let ui = ProjectPageUI.shared
        let open = !ui.folded.contains(id)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Button {
                    withAnimation(.easeOut(duration: 0.15)) { ui.folded.formSymmetricDifference([id]) }
                } label: {
                    HStack(spacing: 5) {
                        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Image(systemName: "chevron.down").font(.system(size: 8, weight: .bold)).foregroundStyle(Color.cText3)
                            .rotationEffect(.degrees(open ? 0 : -90))
                    }
                    .frame(height: 24).contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityValue(open ? "Open" : "Folded")
                Spacer(minLength: 4)
                if open { trailing }
            }
            if open { content }
        }
        .padding(.horizontal, 12).padding(.top, 6).padding(.bottom, open ? 12 : 6)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
        .id(id)
    }
}

extension SideCard where Trailing == EmptyView {
    init(id: String, title: String, @ViewBuilder content: () -> Content) {
        self.init(id: id, title: title, trailing: { EmptyView() }, content: content)
    }
}

/// A property: its name in a fixed column, and the control that changes it.
struct SideRow<Control: View>: View {
    let title: String
    @ViewBuilder var control: Control

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 78, alignment: .leading)
            control.environment(\.chipLook, .plain)
            Spacer(minLength: 0)
        }
        .frame(minHeight: 28)
    }
}

/// A small round button in a card's title row.
struct SideCardButton: View {
    let glyph: String
    let help: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Glyph(name: glyph, size: 13).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle()).help(help).accessibilityLabel(help)
    }
}

// MARK: A project's sidebar

struct ProjectDetailsSidebar: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    var compact = false

    var body: some View {
        let ws = app.workspace
        if let p = ws.projects[projectId] {
            SideColumn(compact: compact, label: "Project details") {
                SideCard(id: "properties", title: "Properties") {
                    VStack(alignment: .leading, spacing: 2) {
                        SideRow(title: "Status") { ProjectStatusPicker(project: p) }
                        SideRow(title: "Priority") { ProjectPriorityMenu(priority: p.priority) { ws.setProjectPriority([p.id], $0) } }
                        SideRow(title: "Lead") {
                            PersonMenu(userId: p.leadId, pendingEmail: p.pendingLeadEmail, inviteTarget: .projectLead(p.id)) { ws.updateProject(p.id, ["lead_id": .from($0)]) }
                        }
                        PlaceMemberRows(place: .project(p.id), leadId: p.leadId)
                        SideRow(title: "Start") {
                            FuzzyDateChip(placeholder: "Start date", day: p.startDate, resolution: p.startResolution) { ws.setProjectDate(p.id, target: false, day: $0, resolution: $1) }
                        }
                        SideRow(title: "Target") {
                            FuzzyDateChip(placeholder: "Target date", day: p.targetDate, resolution: p.targetResolution) { ws.setProjectDate(p.id, target: true, day: $0, resolution: $1) }
                        }
                        SideRow(title: "Teams") { ProjectTeamsMenu(project: p) }
                        if InitiativeUI.showsInSidebar(ws) { SideRow(title: "Initiatives") { ProjectInitiativesMenu(projectId: p.id) } }
                        SideRow(title: "Labels") { ProjectLabelPicker(project: p) }
                        SideRow(title: "Blocked by") { ProjectDependencyChips(projectId: p.id, side: .blockedBy) }  // PROJ-29
                        SideRow(title: "Blocking") { ProjectDependencyChips(projectId: p.id, side: .blocking) }
                    }
                    .disabled(!p.isLive)
                }
                ProjectMilestonesCard(project: p)
                SideCard(id: "progress", title: "Progress") { ProjectProgressPanel(projectId: p.id) }
                ProjectActivityCard(projectId: p.id)
            }
        }
    }
}

/// The toolbar button that shows or hides the sidebar.
struct ProjectSidebarToggle: View {
    var body: some View {
        let ui = ProjectPageUI.shared
        Button { ui.sidebar.toggle() } label: { RoundFace(glyph: "panel-right", on: ui.sidebar) }
            .buttonStyle(.plain).help("Details (⌘I)").accessibilityLabel("Details")
            .accessibilityValue(ui.sidebar ? "Shown" : "Hidden")
    }
}

/// The initiatives a project moves forward: open one, add it to another, or take it off.
struct ProjectInitiativesMenu: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let mine = ws.initiatives(forProject: projectId)
        let ids = Set(mine.map(\.id))
        let others = ws.initiatives.values.filter { !ids.contains($0.id) }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        Menu {
            ForEach(mine) { i in Button("Open \(i.name)") { app.go(.initiative(i.id)) } }
            if !mine.isEmpty { Divider() }
            Menu("Add to") {
                if others.isEmpty { Text("No other initiative") }
                ForEach(others) { i in Button(i.name) { ws.addProject(projectId, toInitiative: i.id) } }
            }
            if !mine.isEmpty { Menu("Remove from") { ForEach(mine) { i in Button(i.name) { ws.removeProject(projectId, fromInitiative: i.id) } } } }
            Divider()
            Button("New initiative…") { app.go(.initiatives); InitiativeUI.shared.createParentId = nil; InitiativeUI.shared.creating = true }
        } label: {
            Chip {
                Glyph(name: "target", size: 13)
                Text(mine.isEmpty ? "Add to initiative" : mine.count == 1 ? mine[0].name : "\(mine.count) initiatives").placeholderInk(mine.isEmpty).lineLimit(1)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
        .help(mine.map(\.name).joined(separator: ", "))
    }
}

/// The project's milestones with their progress; a row shows that milestone's issues.
struct ProjectMilestonesCard: View {
    @Environment(AppModel.self) private var app
    let project: Project
    @State private var all = false

    var body: some View {
        let ws = app.workspace
        let list = ws.milestones(of: project.id)
        let shown = ShortList.shown(list.count, limit: 6, all: all)
        SideCard(id: "milestones", title: "Milestones") {
            if project.isLive {
                SideCardButton(glyph: "plus", help: "Add a milestone") { app.projectTab = .overview; ProjectPageUI.shared.addingMilestone = true }
            }
        } content: {
            if list.isEmpty {
                Text("Milestones split the project into stages.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(list.prefix(shown)) { m in
                        let (done, total) = ws.milestoneProgress(m.id)
                        let fraction = total == 0 ? 0 : Double(done) / Double(total)
                        Button { app.showMilestone(m.id) } label: {
                            HStack(spacing: 8) {
                                MilestoneGlyph(fraction: fraction, size: 13, focus: ws.focusMilestone(of: project.id)?.id == m.id)
                                Text(m.name).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                                Text("\(Int((fraction * 100).rounded()))% of \(total)").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit().fixedSize()
                                Spacer(minLength: 4)
                                if let t = m.targetDate.flatMap({ RelativeDate.dayFormatter.date(from: $0) }) {
                                    Text(DateText.short(t)).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize()
                                }
                            }
                            .padding(.horizontal, 4).frame(height: 28).contentShape(Rectangle())
                        }
                        .buttonStyle(HoverRowStyle()).help("Show the issues of \(m.name)")
                    }
                    ShowAllButton(total: list.count, shown: shown, all: $all)
                }
            }
        }
    }
}

// MARK: Activity

struct ProjectActivityCard: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let place = ProjectPlace.project(projectId)
        ActivityCard(place: place) { app.projectTab = .updates }
            .task(id: "\(projectId)|\(ws.projects[projectId]?.updatedAt.timeIntervalSince1970 ?? 0)|\(ws.milestones(of: projectId).count)") {
                if let a = try? await app.sync.projectActivity(projectId) { ProjectPageUI.shared.recent[place] = app.workspace.recent(a) }
            }
    }
}

/// The latest changes in one line each, by a person or an agent.
struct ActivityCard: View {
    let place: ProjectPlace
    let seeAll: () -> Void

    var body: some View {
        let list = ProjectPageUI.shared.recent[place] ?? []
        SideCard(id: "activity", title: "Activity") {
            Button(action: seeAll) { Text("See all").font(.inter(12)).foregroundStyle(Color.cText2).frame(height: 24).contentShape(Rectangle()) }.buttonStyle(.plain)
        } content: {
            VStack(alignment: .leading, spacing: 10) {
                ForEach(list) { a in
                    HStack(alignment: .top, spacing: 8) {
                        AuthorAvatar(userId: a.actorId, agentId: a.agentId, size: 16)
                        ActivityText(entry: a)
                    }
                }
                if list.isEmpty { Text("Changes to this \(place.noun) show here.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
            }
        }
    }
}

private struct ActivityText: View {
    @Environment(AppModel.self) private var app
    let entry: PlaceActivity

    var body: some View {
        let who = app.workspace.author(entry.actorId, agent: entry.agentId)?.signature ?? "Someone"
        (Text(who).foregroundStyle(Color.cText).fontWeight(.medium) + Text(" \(entry.text)").foregroundStyle(Color.cText2) + Text("  \(DateText.relative(entry.date))").foregroundStyle(Color.cText3))
            .font(.inter(12)).lineSpacing(2).fixedSize(horizontal: false, vertical: true)
    }
}

// MARK: Members

/// People in one row and agents in the next. Both open the same picker.
struct PlaceMemberRows: View {
    @Environment(AppModel.self) private var app
    let place: ProjectPlace
    /// The lead or owner, marked in the picker.
    var leadId: String?

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = ProjectPageUI.shared
        let m = ws.members(of: place)
        let apart = ws.hasAgentMembers(place)
        Group {
            // An older server keeps no people on an initiative at all.
            if apart || place.noun == "project" {
                SideRow(title: apart ? "People" : "Members") {
                    Button { ui.pickingMembers = true } label: {
                        Chip {
                            if m.people.isEmpty { Glyph(name: "users", size: 13); Text("Add people").placeholderInk(true) }
                            else {
                                stack(m.people.prefix(5).map { u in AnyView(Avatar(user: u, size: 16).background(Circle().fill(Color.cPanelRaised).padding(-1))) })
                                Text(m.people.count == 1 ? m.people[0].name : "\(m.people.count)").lineLimit(1)
                            }
                        }
                    }
                    .buttonStyle(.plain).help(m.people.isEmpty ? "Add people" : m.people.map(\.name).joined(separator: ", "))
                    .accessibilityLabel("People").accessibilityValue(m.people.map(\.name).joined(separator: ", "))
                    .panelPopover(isPresented: $ui.pickingMembers, edge: .leading) { MemberPicker(place: place, leadId: leadId).environment(app) }
                }
            }
            if apart {
                SideRow(title: "Agents") {
                    Button { ui.pickingMembers = true } label: {
                        Chip {
                            if m.agents.isEmpty { Glyph(name: "ribbon.agents", size: 13); Text("Add agents").placeholderInk(true) }
                            else {
                                stack(m.agents.prefix(5).map { a in AnyView(AgentBlob(color: a.color, look: a.avatar, size: 16)) })
                                Text(m.agents.count == 1 ? m.agents[0].name : "\(m.agents.count)").lineLimit(1)
                            }
                        }
                    }
                    .buttonStyle(.plain).help(m.agents.isEmpty ? "Add agents" : m.agents.prefix(20).map(\.name).joined(separator: ", "))
                    .accessibilityLabel("Agents").accessibilityValue(m.agents.prefix(20).map(\.name).joined(separator: ", "))
                }
            } else if !ws.rowsAreCurrent {
                SideRow(title: "Agents") { QuietLines(width: 90) }
            }
        }
    }

    private func stack(_ faces: [AnyView]) -> some View {
        HStack(spacing: -4) { ForEach(faces.indices, id: \.self) { faces[$0] } }
    }
}

/// Who is on a project or initiative: people first, then agents, each under its own title. Typing
/// narrows both.
struct MemberPicker: View {
    @Environment(AppModel.self) private var app
    let place: ProjectPlace
    var leadId: String?
    @State private var query = ""
    @FocusState private var focused: Bool

    /// Agents listed before anything is typed: a workspace may have hundreds.
    private static let agentLimit = 30

    var body: some View {
        let ws = app.workspace
        let on = ws.members(of: place)
        let onPeople = Set(on.people.map(\.id))
        let people = ws.sortedUsers.filter { !$0.isAgent && ($0.active || onPeople.contains($0.id)) }
        let agents = ws.hasAgentMembers(place) ? ws.agentCandidates(for: place) : []
        let foundPeople = PickerSearch.matches(query, people.map { ($0.name, $0.email) })
        let foundAgents = PickerSearch.matches(query, agents.map { ($0.name, $0.kindTitle) })
        let shownAgents = foundAgents.prefix(max(Self.agentLimit, query.isEmpty ? on.agents.count : 0))
        VStack(spacing: 0) {
            TextField("Find a person or agent", text: $query)
                .textFieldStyle(.plain).font(.inter(13)).focused($focused)
                .padding(.horizontal, 14).frame(height: 38)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    if !foundPeople.isEmpty { heading("People", on.people.count) }
                    ForEach(foundPeople, id: \.self) { i in
                        let u = people[i]
                        row(u.name, u.id == leadId ? (place.noun == "project" ? "Lead" : "Owner") : nil, on: onPeople.contains(u.id)) {
                            Avatar(user: u, size: 18)
                        } action: { ws.toggleMember(place, person: u.id) }
                    }
                    if !foundAgents.isEmpty { heading("Agents", on.agents.count) }
                    ForEach(shownAgents, id: \.self) { i in
                        let a = agents[i]
                        row(a.name, a.kindTitle, on: on.agents.contains { $0.who == a.who }) {
                            AgentBlob(color: a.color, look: a.avatar, size: 18)
                        } action: { if let id = a.who { ws.toggleMember(place, agent: id) } }
                    }
                    if shownAgents.count < foundAgents.count {
                        Text("\(foundAgents.count - shownAgents.count) more. Type a name to find one.")
                            .font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 14).frame(height: 30)
                    }
                    if foundPeople.isEmpty && foundAgents.isEmpty {
                        Text("Nobody is called “\(query)”.").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(14)
                    }
                }
                .padding(.vertical, 6)
            }
            .frame(height: 340)
        }
        .frame(width: 300)
        .background(Color.cPanelRaised)
        .onAppear { focused = true }
    }

    private func heading(_ title: String, _ count: Int) -> some View {
        HStack(spacing: 6) {
            Text(title).foregroundStyle(Color.cText2)
            if count > 0 { Text("\(count) here").foregroundStyle(Color.cText3) }
        }
        .font(.inter(12, .medium)).padding(.horizontal, 14).padding(.top, 8).frame(height: 32)
        .accessibilityAddTraits(.isHeader)
    }

    private func row<Face: View>(_ name: String, _ detail: String?, on: Bool, @ViewBuilder face: () -> Face, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 9) {
                Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 13)).foregroundStyle(on ? Color.cAccent : Color.cText3)
                face()
                Text(name).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                Spacer(minLength: 6)
                if let detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
            }
            .padding(.horizontal, 8).frame(height: 32).contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle()).padding(.horizontal, 6)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}
