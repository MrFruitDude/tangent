import SwiftUI
import TangentKit

// What the widgets of Home and a team's Overview show. The server counts and ranks
// (server/src/home/page.rs); names, icons and titles come from the replica, so they are always
// current. A row whose record this replica doesn't have is left out.

// MARK: - At a glance

struct HomeGlance: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind
    let summary: HomeSummary?

    var body: some View {
        let g = summary?.glance
        let week = summary?.weekStart ?? Self.monday
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 150), spacing: 16, alignment: .topLeading)], alignment: .leading, spacing: 16) {
            figure("Open", .open, g?.open, week, g.map { "\($0.started.formatted()) started" })
            figure("Started", .started, g?.started, week, nil)
            figure("Completed this week", .completed, g?.completed.now, week, g?.completed.note)
            figure("Created this week", .created, g?.created.now, week, g?.created.note)
            figure("Overdue", .overdue, g?.overdue, week, g.map { $0.dueSoon == 0 ? "None due in the next 7 days" : "\($0.dueSoon.formatted()) more due in 7 days" }, alarm: true)
        }
    }

    private func figure(_ label: String, _ metric: HomeMetric, _ value: Int?, _ week: Date, _ note: String?, alarm: Bool = false) -> some View {
        // Before the first answer the replica counts: slower, and only on this device.
        let n = value ?? app.workspace.homeIssues(metric, team: home.teamId, weekStart: week).count
        return HomeFigure(label: label, value: n, note: metric == .open ? nil : note, alarm: alarm && n > 0) {
            let ids = app.workspace.homeIssues(metric, team: home.teamId, weekStart: week).map(\.id).joined(separator: ",")
            guard !ids.isEmpty else { return }
            DashboardsUI.shared.drillTitles[ids] = home.teamId.flatMap { app.workspace.teams[$0]?.name }.map { "\($0): \(metric.title.lowercased())" } ?? metric.title
            app.go(.issueList(ids))
        }
    }

    private static var monday: Date {
        var c = Calendar.current
        c.firstWeekday = 2
        return c.dateInterval(of: .weekOfYear, for: Date())?.start ?? Date()
    }
}

/// A number, what it counts, and a note. It opens the list it counted.
private struct HomeFigure: View {
    let label: String
    let value: Int
    let note: String?
    let alarm: Bool
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text(value.formatted()).font(.inter(28, .semibold)).foregroundStyle(Color.cText).contentTransition(.numericText())
                    if alarm { Glyph(name: "circle-alert", size: 14).foregroundStyle(ProjectHealth.atRisk.color).accessibilityHidden(true) }
                }
                Text(label).font(.inter(13, .medium)).foregroundStyle(Color.cText).underline(hover && value > 0)
                if let note { Text(note).font(.inter(12)).foregroundStyle(Color.cText2).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true) }
            }
            .frame(maxWidth: .infinity, alignment: .topLeading).contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }
        .accessibilityLabel("\(label): \(value.formatted()). \(note ?? "")").accessibilityHint(value > 0 ? "Shows these issues" : "")
    }
}

// MARK: - Contributions

struct HomeContributions: View {
    @Environment(AppModel.self) private var app
    let contributions: HomeSummary.Contributions
    let home: HomeKind
    let wide: Bool

    var body: some View {
        if contributions.isEmpty {
            HomeEmpty("Nothing was created or completed in the last 30 days.")
        } else if let teams = contributions.teams {
            let most = teams.map(\.completed.total).max() ?? 0
            VStack(alignment: .leading, spacing: 4) {
                ForEach(teams) { t in
                    if let team = app.workspace.teams[t.teamId] {
                        HomeShareRow(name: team.name, share: t.completed, created: t.created.total, most: most) { TeamIcon(team: team, size: 18) } action: { app.go(.teamHome(team.id)) }
                    }
                }
                more((contributions.teamsTotal ?? 0) - teams.count, "team")
                HomeWhoLegend().padding(.top, 8)
            }
        } else {
            let most = ((contributions.people?.rows ?? []) + (contributions.agents?.rows ?? [])).map(\.completed).max() ?? 0
            let columns = wide ? AnyLayout(HStackLayout(alignment: .top, spacing: 40)) : AnyLayout(VStackLayout(alignment: .leading, spacing: 16))
            columns {
                members("People", contributions.people, most)
                members("Agents", contributions.agents, most)
            }
        }
    }

    private func members(_ title: String, _ list: HomeSummary.Members?, _ most: Int) -> some View {
        let agents = title == "Agents", rows = Array((list?.rows ?? []).prefix(5))
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                if agents { RoundedRectangle(cornerRadius: 2).fill(HomeInk.agents).frame(width: 8, height: 8) } else { Circle().fill(HomeInk.people).frame(width: 8, height: 8) }
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                Text("\((list?.completed ?? 0).formatted()) completed").font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
            .padding(.bottom, 2)
            ForEach(rows) { r in
                let author = app.workspace.author(r.userId ?? r.agentId.flatMap { app.workspace.agentIdentities[$0]?.ownerId }, agent: r.agentId)
                HomeShareRow(name: author?.name ?? (agents ? "An agent" : "Someone who left"),
                             share: agents ? .init(people: 0, agents: r.completed) : .init(people: r.completed, agents: 0), created: r.created, most: most) {
                    AuthorAvatar(userId: r.userId, agentId: r.agentId, size: 18)
                } action: {
                    if agents { if let page = app.activityPage(of: author) { app.go(page) } } else if let id = r.userId { app.go(.user(id)) }
                }
            }
            if rows.isEmpty { HomeEmpty(agents ? "No agent finished or created anything." : "Nobody finished or created anything.") }
            else { more((list?.total ?? 0) - rows.count, agents ? "agent" : "person", plural: agents ? "agents" : "people") }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
    }

    @ViewBuilder private func more(_ n: Int, _ one: String, plural: String? = nil) -> some View {
        if n > 0 { HomeQuietText("and \(n.formatted()) more \(n == 1 ? one : plural ?? one + "s")").padding(.top, 4) }
    }
}

/// A name and a bar as long as what it completed.
private struct HomeShareRow<Icon: View>: View {
    let name: String
    let share: HomeSummary.Split
    let created: Int
    let most: Int
    @ViewBuilder let icon: Icon
    let action: () -> Void

    var body: some View {
        HomeRow(height: 28, action: action) {
            icon
            Text(name).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1).frame(width: 116, alignment: .leading)
            GeometryReader { g in
                let unit = g.size.width / CGFloat(max(1, most))
                HStack(spacing: 2) {
                    if share.people > 0 { UnevenRoundedRectangle(bottomTrailingRadius: share.agents == 0 ? 4 : 0, topTrailingRadius: share.agents == 0 ? 4 : 0).fill(HomeInk.people).frame(width: max(2, CGFloat(share.people) * unit - (share.agents > 0 ? 2 : 0))) }
                    if share.agents > 0 { UnevenRoundedRectangle(bottomTrailingRadius: 4, topTrailingRadius: 4).fill(HomeInk.agents).frame(width: max(2, CGFloat(share.agents) * unit)) }
                }
                .frame(height: 10)
            }
            // Its own height: a geometry reader would take what the widget beside this one leaves.
            .frame(height: 10)
            Text(share.total.formatted()).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit().frame(minWidth: 30, alignment: .trailing)
        }
        .help(says).accessibilityElement(children: .ignore).accessibilityLabel(says).accessibilityAddTraits(.isButton)
    }

    private var says: String {
        let parts = [(share.people, "by people"), (share.agents, "by agents")].filter { $0.0 > 0 }.map { "\($0.0.formatted()) \($0.1)" }
        return "\(name): \(share.total.formatted()) completed\(parts.isEmpty ? "" : " (\(parts.joined(separator: ", ")))"), \(created.formatted()) created"
    }
}

// MARK: - Agents now

/// The board of agents in short (AgentWorkPage.swift): its states with their numbers, in its
/// order, and the first cards of those that work and those that wait.
struct HomeAgents: View {
    @Environment(AppModel.self) private var app
    /// Nil for guests.
    let board: AgentBoard?
    let home: HomeKind

    var body: some View {
        if let board {
            let cards = board.few()
            VStack(alignment: .leading, spacing: 8) {
                FlowLayout(spacing: 6) {
                    ForEach(AgentCard.State.allCases, id: \.self) { s in HomeAgentState(state: s, count: board.column(s).count) { Self.openBoard(app, home, s) } }
                }
                VStack(spacing: 0) { ForEach(cards) { HomeAgentRow(card: $0) } }
                if cards.isEmpty { HomeEmpty(board.isEmpty ? "Agents show up here once they say what they work on or get a task." : "No agent is working or waiting right now.") }
            }
        } else {
            HomeEmpty("Guests don't see what agents are doing.")
        }
    }

    /// Agent work, showing what the number or the page stands for.
    static func openBoard(_ app: AppModel, _ home: HomeKind, _ state: AgentCard.State? = nil) {
        let filters = AgentFilterUI.work
        filters.recall(app)  // else the page would bring back the filter from last time
        (filters.filter, filters.typed) = (AgentFilter(home: home, state: state), "")
        app.go(.agentWork)
    }
}

private struct HomeAgentState: View {
    let state: AgentCard.State
    let count: Int
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                AgentStateDot(state: state)
                Text(state.title).foregroundStyle(Color.cText2)
                Text(count.formatted()).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
            }
            .font(.inter(12.5)).padding(.horizontal, 8).frame(height: 26)
            .background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hover = $0 }
        .accessibilityLabel("\(count.formatted()) \(state.title.lowercased())").accessibilityHint("Shows them on the board of agents")
    }
}

private struct HomeAgentRow: View {
    @Environment(AppModel.self) private var app
    let card: AgentCard

    var body: some View {
        let ws = app.workspace
        let mine = card.needs(ws.meId)
        HomeRow(height: 44, action: open) {
            AuthorAvatar(userId: card.actorId, agentId: card.agentId, size: 24)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    AgentStateDot(state: card.state, size: 7)
                    Text(ws.author(card.actorId, agent: card.agentId)?.name ?? "An agent").font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if let waits = ws.waitsFor(card) {
                        Text(waits).font(.inter(12, .medium)).foregroundStyle(mine ? Color.white : Color.cText2).lineLimit(1)
                            .padding(.horizontal, mine ? 6 : 0).padding(.vertical, mine ? 1.5 : 0)
                            .background(mine ? Color.cAccentFill : .clear, in: RoundedRectangle(cornerRadius: 4))
                    }
                }
                HStack(spacing: 6) {
                    if let issue = card.issue { Text(issue.identifier).foregroundStyle(Color.cText3).monospacedDigit().fixedSize() }
                    Text(ws.headline(card)).foregroundStyle(Color.cText2).lineLimit(1)
                }
                .font(.inter(12.5))
            }
            Spacer(minLength: 4)
            TimelineView(.periodic(from: .now, by: 30)) { t in
                if let time = card.time(t.date) { Text(time).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit().fixedSize().help(card.timeSentence(t.date) ?? "") }
            }
        }
    }

    /// Where the board's own card leads.
    private func open() {
        if let task = card.task { AgentWorkUI.shared.opening = task; app.go(.agentWork) }
        else if card.session != nil, let issue = card.issue { app.open(issue.id) }
        else { app.go(.agentActivity(card.who)) }
    }
}

// MARK: - Projects and initiatives

struct HomeProjects: View {
    @Environment(AppModel.self) private var app
    let projects: HomeSummary.Projects
    let initiatives: [HomeSummary.InitiativeRow]

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 4) {
            let shown = initiatives.filter { ws.initiatives[$0.id] != nil }
            ForEach(shown) { i in
                if let initiative = ws.initiatives[i.id] {
                    HomeRow { app.go(.initiative(i.id)) } content: {
                        InitiativeStatusIcon(status: initiative.status, size: 16)
                        Text(initiative.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        if let health = initiative.health, health != .onTrack { trouble(health.title, health.color) }
                        Spacer(minLength: 4)
                        Text("\(i.completed) of \(i.projects) projects done").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit().fixedSize()
                    }
                }
            }
            if !shown.isEmpty, !projects.rows.isEmpty { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 4) }
            ForEach(projects.rows.prefix(6)) { p in
                if let project = ws.projects[p.id] {
                    HomeRow { app.go(.project(p.id)) } content: {
                        ProjectIcon(project: project, size: 16)
                        Text(project.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        if let t = p.trouble { trouble(t.title, color(t)) }
                        Spacer(minLength: 4)
                        ProgressRing(fraction: p.fraction, color: .cText2, size: 13)
                        Text(p.total == 0 ? "No issues" : p.fraction.formatted(.percent.precision(.fractionLength(0)))).font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit().fixedSize()
                    }
                    .help(p.total == 0 ? "" : "\(p.completed) of \(p.total) issues completed, \(p.started) started")
                }
            }
            if projects.total > 6 { HomeQuietText("and \((projects.total - 6).formatted()) more running").padding(.top, 4) }
            if projects.rows.isEmpty, shown.isEmpty { HomeEmpty("No project is running.") }
        }
    }

    private func trouble(_ title: String, _ color: Color) -> some View {
        HStack(spacing: 5) {
            Circle().fill(color).frame(width: 7, height: 7)
            Text(title).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
        }
        .fixedSize()
    }

    private func color(_ t: HomeSummary.ProjectRow.Trouble) -> Color {
        switch t {
        case .offTrack: ProjectHealth.offTrack.color
        case .atRisk, .late: ProjectHealth.atRisk.color
        case .noUpdate: .cText3
        }
    }
}

// MARK: - Hot topics, documents, updates

struct HomeTopics: View {
    @Environment(AppModel.self) private var app
    let topics: [HomeSummary.Topic]

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 4) {
            ForEach(topics.prefix(6)) { t in
                if t.isIssue, let issue = ws.issues[t.id] {
                    row(t, title: issue.title, key: ws.identifier(issue)) { StatusIcon(state: ws.states[issue.stateId], size: 14) } action: { app.open(t.id) }
                } else if !t.isIssue, let page = ws.documents[t.id] {
                    row(t, title: page.title, key: nil) { DocumentGlyph(document: page, size: 14) } action: { app.go(.document(t.id)) }
                }
            }
            if topics.isEmpty { HomeEmpty("Issues and documents show up here once people or agents discuss them.") }
        }
    }

    private func row(_ t: HomeSummary.Topic, title: String, key: String?, @ViewBuilder icon: () -> some View, action: @escaping () -> Void) -> some View {
        let who = [t.people > 0 ? "\(t.people) \(t.people == 1 ? "person" : "people")" : nil, t.agents > 0 ? "\(t.agents) \(t.agents == 1 ? "agent" : "agents")" : nil].compactMap { $0 }.joined(separator: " and ")
        let icon = icon()
        return HomeRow(height: 44, action: action) {
            icon.frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    if let key { Text(key).font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit().fixedSize() }
                    Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                }
                Text(who.isEmpty ? t.reason : "\(t.reason) by \(who)").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            Spacer(minLength: 0)
        }
    }
}

struct HomeDocuments: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind
    /// Nil before the first answer.
    let ids: [String]?

    var body: some View {
        let ws = app.workspace
        let pages = (ids ?? ws.homeRecentDocuments(home)).compactMap { ws.documents[$0] }.prefix(6)
        VStack(alignment: .leading, spacing: 2) {
            ForEach(pages) { d in
                HomeRow { app.go(.document(d.id)) } content: {
                    DocumentGlyph(document: d, size: 14).frame(width: 18)
                    Text(d.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Spacer(minLength: 4)
                    Text(DateText.relative(d.updatedAt)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                }
                .contextMenu { DocumentMenuItems(documentId: d.id) }
            }
            if pages.isEmpty {
                AddRow(title: home.teamId == nil ? "Write the first document" : "Write the team's first document") {
                    if let id = ws.createDocument(title: "Untitled", place: home.teamId.map(DocumentPlace.team) ?? .workspace) { app.go(.document(id)) }
                }
            }
        }
    }
}

struct HomeUpdates: View {
    @Environment(AppModel.self) private var app
    let updates: [HomeSummary.Update]

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 4) {
            ForEach(updates.prefix(4)) { u in
                if u.kind == "project", let x = ws.projectUpdates[u.id], let p = ws.projects[x.projectId] {
                    row(p.name, x.health, x.userId, x.agentId, x.body, x.createdAt) { app.openUpdate(.project(u.id)) }
                } else if u.kind == "initiative", let x = ws.initiativeUpdates[u.id], let i = ws.initiatives[x.initiativeId] {
                    row(i.name, x.health, x.userId, x.agentId, x.body, x.createdAt) { app.openUpdate(.initiative(u.id)) }
                }
            }
            if updates.isEmpty { HomeEmpty("Updates that people and agents post on projects show up here.") }
        }
    }

    private func row(_ name: String, _ health: ProjectHealth, _ user: String?, _ agent: String?, _ body: String, _ at: Date, open: @escaping () -> Void) -> some View {
        HomeRow(height: 58, action: open) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Circle().fill(health.color).frame(width: 7, height: 7)
                    Text(name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Text(health.title).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize()
                    Spacer(minLength: 4)
                    AuthorAvatar(userId: user, agentId: agent, size: 16)
                    Text(DateText.relative(at)).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
                }
                let text = Workspace.plainText(body).trimmingCharacters(in: .whitespacesAndNewlines)
                if !text.isEmpty { Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(2).multilineTextAlignment(.leading) }
            }
        }
    }
}
