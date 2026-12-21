import SwiftUI
import TangentKit

// A project's Updates tab: post a status report with a health, read past reports with what
// changed since the one before, react and discuss under each, and see the project's history
// (dates, people, status, milestones) between them. Also the health icon used in project lists,
// following a project and its reminder schedule. Shared by the Mac and iOS apps.

extension ProjectHealth {
    var color: Color {
        switch self {
        case .onTrack: Color(hexString: "#3A9E6B")
        case .atRisk: Color(hexString: "#D99A1E")
        case .offTrack: Color(hexString: "#D9534F")
        }
    }
}

/// What a project's health icon shows: the latest update's health, flagged when an update is
/// overdue, greyed out once it is missing.
struct ProjectHealthState: Equatable {
    var health: ProjectHealth?
    var staleness: UpdateStaleness?

    init(_ p: Project) { (health, staleness) = (p.health, p.updateStaleness) }

    var title: String {
        switch staleness {
        case .missing: return "Update missing"
        case .overdue: return (health?.title ?? "No updates") + ", update overdue"
        default: return health?.title ?? "No updates"
        }
    }

    var short: String {
        switch staleness {
        case .missing: "Missing"
        case .overdue: "Overdue"
        default: health?.title ?? "—"
        }
    }
}

/// A ring in the health's color with a filled center. Overdue adds a notch of the at-risk color;
/// missing is grey and empty.
struct HealthIcon: View {
    let state: ProjectHealthState
    var size: CGFloat = 13

    var body: some View {
        let missing = state.staleness == .missing
        let color = missing ? Color.cText3 : (state.health?.color ?? Color.cText3)
        ZStack {
            Circle().strokeBorder(color, style: StrokeStyle(lineWidth: 1.4, dash: missing || state.health == nil ? [2, 1.6] : []))
            if !missing, state.health != nil { Circle().fill(color).padding(size * 0.27) }
            if state.staleness == .overdue {
                Circle().fill(ProjectHealth.atRisk.color)
                    .frame(width: size * 0.42, height: size * 0.42)
                    .overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1))
                    .offset(x: size * 0.36, y: -size * 0.36)
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(state.title)
        .help(state.title)
    }
}

// MARK: Updates tab

struct ProjectUpdatesPage: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    /// Phone layout: a 16pt gutter instead of the Mac's wide page margins.
    var compact = false
    @State private var activity: [ProjectActivity] = []

    var body: some View {
        let ws = app.workspace
        if let p = ws.projects[projectId] {
            let updates = ws.updates(for: p.id)
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        if p.archivedAt != nil { ArchivedProjectBanner(project: p).padding(.bottom, 18) }
                        header(p).disabled(!p.isLive)
                        if p.isLive { UpdateComposer(projectId: p.id).padding(.top, 18) }
                        // Discussion threads, separate from updates (PROJ-60, DiscussionViews.swift).
                        if p.isLive { DiscussionComposer(target: .project(p.id)).padding(.top, 12) }
                        if updates.isEmpty && activity.isEmpty && ws.threads(on: .project(p.id)).isEmpty {
                            Text(p.isLive ? "No updates yet. Post one to tell followers how the project is going; Tangent adds the progress since the last one." : "No updates yet.")
                                .font(.inter(13)).foregroundStyle(Color.cText3).padding(.top, 26)
                        }
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(feed(updates)) { item in
                                switch item {
                                case .update(let u): UpdateCard(update: u).disabled(!p.isLive).padding(.top, 22).id(item.id)
                                case .change(let a, let text): ActivityLine(entry: a, text: text).id(item.id)
                                case .thread(let c): DiscussionThreadCard(root: c).padding(.top, 22).id(item.id)
                                }
                            }
                        }
                        .padding(.top, 8)
                    }
                    .padding(.horizontal, compact ? 16 : 56).padding(.vertical, compact ? 16 : 32)
                    .frame(maxWidth: 820, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: app.focusedUpdateId, initial: true) { _, id in
                    guard let id else { return }
                    withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo("u:" + id, anchor: .top) }
                }
            }
            // Reload when the project or its updates change.
            .task(id: "\(p.id)|\(p.updatedAt.timeIntervalSince1970)|\(updates.count)|\(ws.milestones.count)") {
                if let a = try? await app.sync.projectActivity(p.id) { activity = a }
            }
        } else {
            PageEmpty(glyph: "box", title: "This project was deleted", detail: "Someone removed it, or it never synced.")
        }
    }

    enum FeedItem: Identifiable {
        case update(ProjectUpdate)
        case change(ProjectActivity, String)
        case thread(Comment)
        var id: String {
            switch self {
            case .update(let u): "u:" + u.id
            case .change(let a, _): "a:" + a.id
            case .thread(let c): CommentThreadCard.anchor(c.id)
            }
        }
        var date: Date {
            switch self {
            case .update(let u): u.createdAt
            case .change(let a, _): a.date
            case .thread(let c): c.createdAt
            }
        }
    }

    /// Updates (from the replica, so a new one shows at once) and the server's history between
    /// them, newest first. History entries for updates are the cards themselves.
    private func feed(_ updates: [ProjectUpdate]) -> [FeedItem] {
        let ws = app.workspace
        let changes = activity.filter { $0.kind != "update" }.compactMap { a in ws.describe(a).map { FeedItem.change(a, $0) } }
        let threads = ws.threads(on: .project(projectId)).map(FeedItem.thread)
        return (updates.map(FeedItem.update) + changes + threads).sorted { $0.date > $1.date }
    }

    private func header(_ p: Project) -> some View {
        let ws = app.workspace
        let state = ProjectHealthState(p)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                HealthIcon(state: state, size: 16)
                Text(state.title).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if !compact {
                    NotificationBellMenu(kind: .project, targetId: p.id)  // following, Slack and Microsoft Teams channels (SlackViews.swift)
                    UpdateScheduleMenu(project: p)
                }
            }
            if compact {
                HStack(spacing: 8) {
                    NotificationBellMenu(kind: .project, targetId: p.id)  // following, Slack and Microsoft Teams channels (SlackViews.swift)
                    UpdateScheduleMenu(project: p)
                }
            }
            Group {
                switch p.updateStaleness {
                case .overdue: Text("An update was due and hasn't been posted yet. The lead gets a reminder, and one more a day later.")
                case .missing: Text("No update for a while past its due date, so the health shows as missing until the next one.")
                default:
                    if let last = p.lastUpdateAt { Text("Last update \(DateText.relative(last)).") }
                    else { Text("Followers: \(ws.followers(of: p.id).map(\.name).joined(separator: ", ").ifEmpty("nobody yet")).") }
                }
            }
            .font(.inter(12.5)).foregroundStyle(Color.cText3)
        }
    }
}

private extension String {
    func ifEmpty(_ s: String) -> String { isEmpty ? s : self }
}

/// One history line between update cards: "Maya Chen changed the target date from … to …".
struct ActivityLine: View {
    @Environment(AppModel.self) private var app
    let entry: ProjectActivity
    let text: String

    var body: some View {
        let ws = app.workspace
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Glyph(name: entry.kind == "milestone" ? "diamond" : "history", size: 12).foregroundStyle(Color.cText3)
                .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
            (Text(entry.actorId.flatMap { ws.users[$0]?.name } ?? "Someone").foregroundStyle(Color.cText2).fontWeight(.medium)
                + Text(" " + text).foregroundStyle(Color.cText3))
                .font(.inter(12.5))
            Spacer(minLength: 8)
            Text(DateText.relative(entry.date)).font(.inter(12)).foregroundStyle(Color.cText3)
        }
        .padding(.leading, 14).padding(.top, 14)
    }
}

/// Health choice and Markdown body for a new update.
struct UpdateComposer: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var health: ProjectHealth?
    @State private var body_ = ""

    var body: some View {
        let current = health ?? app.workspace.projects[projectId]?.health ?? .onTrack
        VStack(alignment: .leading, spacing: 10) {
            HStack { HealthPicker(selection: current) { health = $0 }; Spacer(); WriteWithAgentButton(projectId: projectId) }  // PROJ-59 (AIWritingViews.swift)
            MarkdownEditor(text: $body_, placeholder: "What happened since the last update, what's next, and what's in the way…",
                           size: 14, onSubmit: post, name: "project-update")
                // Grows with the text (an agent's draft is longer than a line); the page scrolls.
                .frame(minHeight: 60)
                .fixedSize(horizontal: false, vertical: true)
            AgentDraftBar(projectId: projectId, current: body_)
            HStack {
                Text("Progress, date, lead and milestone changes are added for you.").font(.inter(12)).foregroundStyle(Color.cText3)
                Spacer()
                Button(action: post) { Text("Post update").font(.inter(13, .medium)) }
                .buttonStyle(BarButtonStyle(prominent: true))
                .disabled(body_.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(14)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        // The agent's draft comes into the editor for the lead to change (PROJ-59).
        .onChange(of: AIWritingUI.shared.drafts[projectId]?.token) {
            if let d = AIWritingUI.shared.drafts[projectId] { body_ = d.body; if let h = d.health { health = h } }
        }
    }

    private func post() {
        let text = body_.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        let h = health ?? app.workspace.projects[projectId]?.health ?? .onTrack
        app.workspace.postUpdate(projectId: projectId, health: h, body: text)
        body_ = ""
        health = nil
        AIWritingUI.shared.discardDraft(projectId)
    }
}

/// Three segments, each with its color.
struct HealthPicker: View {
    let selection: ProjectHealth
    let onPick: (ProjectHealth) -> Void

    var body: some View {
        HStack(spacing: 6) {
            ForEach(ProjectHealth.allCases, id: \.self) { h in
                let on = h == selection
                Button { onPick(h) } label: {
                    HStack(spacing: 6) {
                        Circle().fill(h.color).frame(width: 8, height: 8)
                        Text(h.title).font(.inter(12.5, on ? .semibold : .medium))
                    }
                    .foregroundStyle(on ? Color.cText : Color.cText2)
                    .padding(.horizontal, 10).frame(height: 26)
                    .background(on ? h.color.opacity(0.14) : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(on ? h.color.opacity(0.6) : Color.cBorder, lineWidth: 1))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
    }
}

/// One update: a rail in its health's color, author and time, body, the progress summary,
/// reactions, and the discussion under it.
struct UpdateCard: View {
    @Environment(AppModel.self) private var app
    let update: ProjectUpdate
    @State private var editing = false
    @State private var draft = ""
    @State private var draftHealth: ProjectHealth = .onTrack
    @State private var commenting = false
    @State private var comment = ""

    var body: some View {
        let ws = app.workspace
        let u = update
        let focused = app.focusedUpdateId == u.id
        HStack(alignment: .top, spacing: 0) {
            Rectangle().fill(u.health.color).frame(width: 3)
            VStack(alignment: .leading, spacing: 12) {
                header(u)
                if editing { editor(u) } else if !u.body.isEmpty {
                    MarkdownEditor(text: .constant(u.body), placeholder: "", size: 14, editable: false)
                }
                summary(u)
                ReactionsRow(target: .projectUpdate(u.id))
                discussion(u)
            }
            .padding(.horizontal, 16).padding(.vertical, 14)
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(focused ? Color.cAccent.opacity(0.7) : Color.cBorder, lineWidth: 1))
        .contextMenu { menuItems(u) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Update by \(u.userId.flatMap { ws.users[$0]?.name } ?? "someone"), \(u.health.title)")
    }

    private func header(_ u: ProjectUpdate) -> some View {
        let ws = app.workspace
        return HStack(spacing: 8) {
            Avatar(user: u.userId.flatMap { ws.users[$0] }, size: 20)
            Text(u.userId.flatMap { ws.users[$0]?.name } ?? "Someone").font(.inter(13.5, .semibold)).foregroundStyle(Color.cText)
            Text(DateText.relative(u.createdAt)).font(.inter(12)).foregroundStyle(Color.cText3)
            if u.editedAt != nil { Text("(edited)").font(.inter(12)).foregroundStyle(Color.cText3) }
            Spacer()
            Text(u.health.title).font(.inter(12.5, .semibold)).foregroundStyle(u.health.color)
            Menu { menuItems(u) } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("Update options").accessibilityLabel("Update options")
        }
    }

    /// Edit (author), copy link, copy as Markdown, delete (author or admin).
    @ViewBuilder private func menuItems(_ u: ProjectUpdate) -> some View {
        let ws = app.workspace
        if ws.canEdit(u) {
            Button("Edit update") { draft = u.body; draftHealth = u.health; editing = true }
        }
        UpdateShareItems(ref: .project(u.id))
        if ws.canDelete(u) {
            Divider()
            Button("Delete update", role: .destructive) { ws.deleteUpdate(u.id) }
        }
    }

    @ViewBuilder private func editor(_ u: ProjectUpdate) -> some View {
        HealthPicker(selection: draftHealth) { draftHealth = $0 }
        MarkdownEditor(text: $draft, placeholder: "Update…", size: 14, onSubmit: { save(u) }, name: "project-update-edit")
            .frame(maxHeight: 280)
            .padding(8)
            .background(Color.cWindow, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        HStack(spacing: 8) {
            Spacer()
            Button("Cancel") { editing = false }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            Button { save(u) } label: {
                Text("Save").font(.inter(12.5, .medium)).foregroundStyle(.white).padding(.horizontal, 12).frame(height: 26)
                    .background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
            }
            .buttonStyle(.plain)
        }
    }

    private func save(_ u: ProjectUpdate) {
        app.workspace.editUpdate(u.id, health: draftHealth, body: draft.trimmingCharacters(in: .whitespacesAndNewlines))
        editing = false
    }

    @ViewBuilder private func summary(_ u: ProjectUpdate) -> some View {
        let ws = app.workspace
        let lines = u.summary.lines { ws.users[$0]?.name ?? "a former member" }
        if !lines.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                Text(u.summary.since.map { "Since the update of \(DateText.short($0))" } ?? "Where the project stands")
                    .font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                ForEach(lines, id: \.self) { line in
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Circle().fill(Color.cText3).frame(width: 3, height: 3).alignmentGuide(.firstTextBaseline) { $0[.bottom] + 4 }
                        Text(line).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
            }
            .padding(.leading, 10)
            .overlay(alignment: .leading) { Rectangle().fill(Color.cBorder).frame(width: 2) }
            .accessibilityElement(children: .combine)
        }
    }

    @ViewBuilder private func discussion(_ u: ProjectUpdate) -> some View {
        let ws = app.workspace
        let roots = ws.updateComments(u.id)
        VStack(alignment: .leading, spacing: 10) {
            ForEach(roots) { CommentThreadCard(root: $0) }
            if commenting || roots.isEmpty == false {
                HStack(alignment: .bottom, spacing: 8) {
                    MarkdownEditor(text: $comment, placeholder: roots.isEmpty ? "Comment on this update…" : "Start another thread…",
                                   size: 13.5, onSubmit: { send(u) }, name: "update-comment")
                        .frame(maxHeight: 180)
                    Button { send(u) } label: {
                        Image(systemName: "arrow.up").font(.system(size: 11, weight: .bold)).foregroundStyle(.white)
                            .frame(width: 22, height: 22).background(Color.cAccent.opacity(comment.isEmpty ? 0.4 : 1), in: Circle())
                    }
                    .buttonStyle(.plain).accessibilityLabel("Send comment")
                }
            } else {
                Button { commenting = true } label: {
                    HStack(spacing: 8) {
                        Glyph(name: "message-square", size: 13)
                        Text("Comment").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cText3).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func send(_ u: ProjectUpdate) {
        guard app.workspace.commentOnUpdate(u.id, body: comment.trimmingCharacters(in: .whitespacesAndNewlines)) != nil else { return }
        comment = ""
        commenting = false
    }
}

/// Emoji reactions on an update or a comment: one capsule per emoji (filled when it's mine),
/// and a button to add one.
struct ReactionsRow: View {
    @Environment(AppModel.self) private var app
    let target: ReactionTarget

    var body: some View {
        let ws = app.workspace
        let groups = ws.reactionGroups(on: target)
        HStack(spacing: 6) {
            ForEach(groups) { g in
                Button { ws.toggleReaction(g.emoji, on: target) } label: {
                    HStack(spacing: 4) {
                        EmojiGlyph(value: g.emoji, size: 13)
                        Text("\(g.count)").font(.inter(12, .medium)).monospacedDigit()
                    }
                    .foregroundStyle(g.mine ? Color.cAccent : Color.cText2)
                    .padding(.horizontal, 8).frame(height: 24)
                    .background(g.mine ? Color.cAccent.opacity(0.1) : Color.cPanel, in: Capsule())
                    .overlay(Capsule().strokeBorder(g.mine ? Color.cAccent.opacity(0.5) : Color.cBorder, lineWidth: 1))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .help(g.userIds.compactMap { ws.users[$0]?.name }.joined(separator: ", "))
                .accessibilityLabel("\(g.emoji) \(g.count)\(g.mine ? ", including you" : "")")
            }
            // Any emoji, or one of the workspace's own (CommentsViews.swift).
            AddReactionButton(target: target)
        }
    }
}

/// The project's update reminders: the workspace's cadence, its own, or never. Admins also set
/// the workspace cadence here.
struct UpdateScheduleMenu: View {
    @Environment(AppModel.self) private var app
    let project: Project
    @State private var workspace: UpdateSchedule?
    @State private var editingWorkspace = false

    var body: some View {
        let ws = app.workspace
        let own = project.updateSchedule
        Menu {
            Button { ws.setUpdateSchedule(project.id, nil) } label: {
                let t = "Workspace default (\(workspace?.title ?? "…"))"
                if own == nil { Label(t, systemImage: "checkmark") } else { Text(t) }
            }
            ForEach([1, 2, 4], id: \.self) { weeks in
                let s = UpdateSchedule(weeks: weeks, day: own?.day ?? workspace?.day ?? 5, hour: own?.hour ?? workspace?.hour ?? 9)
                Button { ws.setUpdateSchedule(project.id, s) } label: {
                    if own?.weeks == weeks { Label(s.title, systemImage: "checkmark") } else { Text(s.title) }
                }
            }
            Button { ws.setUpdateSchedule(project.id, .never) } label: {
                if own == .never || own?.weeks == 0 { Label("Never remind", systemImage: "checkmark") } else { Text("Never remind") }
            }
            if ws.me?.isAdmin == true {
                Divider()
                Button("Workspace reminders…") { editingWorkspace = true }
            }
        } label: {
            Chip {
                Glyph(name: "calendar-clock", size: 13)
                Text(own.map { $0.weeks == 0 ? "No reminders" : ($0.weeks == 1 ? "Weekly" : "Every \($0.weeks) weeks") } ?? "Reminders: default")
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("When the lead is reminded to post an update: \((own ?? workspace)?.title ?? "workspace default")")
        .task { workspace = try? await app.sync.updateReminders() }
        .sheet(isPresented: $editingWorkspace) {
            WorkspaceRemindersSheet(initial: workspace ?? .never) { saved in
                if let saved { workspace = saved }
                editingWorkspace = false
            }
        }
    }
}

/// Admins: the workspace's update reminder cadence, day and hour.
struct WorkspaceRemindersSheet: View {
    @Environment(AppModel.self) private var app
    let initial: UpdateSchedule
    let done: (UpdateSchedule?) -> Void
    @State private var weeks = 0
    @State private var day = 5
    @State private var hour = 9
    @State private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Project update reminders").font(.inter(15, .semibold))
            Text("Leads of started projects are reminded on this schedule, and once more a day later if no update arrives. Projects can keep their own schedule or opt out.")
                .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            Picker("Cadence", selection: $weeks) {
                Text("Never").tag(0)
                Text("Every week").tag(1)
                Text("Every 2 weeks").tag(2)
                Text("Every 4 weeks").tag(4)
            }
            Picker("Day", selection: $day) {
                ForEach(0..<7, id: \.self) { Text(UpdateSchedule.dayNames[$0]).tag($0) }
            }
            .disabled(weeks == 0)
            Picker("Time (UTC)", selection: $hour) {
                ForEach(0..<24, id: \.self) { Text(String(format: "%02d:00", $0)).tag($0) }
            }
            .disabled(weeks == 0)
            if let error { Text(error).font(.inter(12)).foregroundStyle(ProjectHealth.offTrack.color) }
            HStack {
                Spacer()
                Button("Cancel") { done(nil) }
                Button("Save") { save() }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(minWidth: 360)
        .onAppear { (weeks, day, hour) = (initial.weeks, initial.day, initial.hour) }
    }

    private func save() {
        Task {
            do { done(try await app.sync.setUpdateReminders(UpdateSchedule(weeks: weeks, day: day, hour: hour))) }
            catch { self.error = error.localizedDescription }
        }
    }
}

extension ProjectUIState {
    /// The projects a list shows after its target-date and latest-update filters. The project
    /// list and automation both use this, so what automation reports is what the page shows.
    func filtered(_ all: [Project], in ws: Workspace, now: Date = Date(), tabs: Bool = false) -> [Project] {
        // The workspace page's view tab, then its own filter menu (`ProjectPageViews.swift`).
        var all = all
        if tabs, let v = viewTab { all = ws.projects(all, matching: v) }
        if !filter.isEmpty { all = ws.projects(all, matching: filter) }
        let dated = period.map { ws.projects(all, targetIn: $0) } ?? all
        return latestUpdate.map { ws.projects(dated, latestUpdate: $0, now: now) } ?? dated
    }
}

extension AppModel {
    /// Opens a project's Updates tab, scrolled to `updateId` when given.
    func openUpdate(_ projectId: String, _ updateId: String?) {
        go(.project(projectId))
        projectTab = .updates
        focusedUpdateId = updateId
    }
}

/// The active latest-update filter on the project list as an editable chip: the operator
/// (in the last, not in the last, on or after, before, none yet), then a span or any calendar
/// day, and a button that clears it.
struct LatestUpdateChip: View {
    @Environment(AppModel.self) private var app
    let filter: LatestUpdateFilter

    var body: some View {
        let ui = app.projectUI
        HStack(spacing: 0) {
            HStack(spacing: 5) {
                Glyph(name: "calendar-clock", size: 12)
                Text("Latest update")
            }
            .foregroundStyle(Color.cText3).padding(.horizontal, 8)
            divider
            Menu {
                ForEach(LatestUpdateFilter.Mode.allCases, id: \.self) { m in
                    Button { ui.setLatestUpdate(mode: m) } label: { if filter.mode == m { Label(m.title, systemImage: "checkmark") } else { Text(m.title) } }
                }
            } label: {
                Text(filter.mode.title).foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(maxHeight: .infinity).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("How the latest update is compared")
            if filter.mode.isRelative {
                divider
                Menu {
                    ForEach(LatestUpdateFilter.spans, id: \.self) { d in
                        let t = LatestUpdateFilter.within(days: d).valueTitle
                        Button { ui.setLatestUpdate(days: d) } label: { if filter.days == d { Label(t, systemImage: "checkmark") } else { Text(t) } }
                    }
                } label: {
                    Text(filter.valueTitle).foregroundStyle(Color.cText).padding(.horizontal, 8).frame(maxHeight: .infinity).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("How many days back")
            } else if filter.mode.isAbsolute, let day = filter.day {
                divider
                // Any calendar day, read and written in UTC like the filter itself.
                DatePicker("", selection: Binding(
                    get: { LatestUpdateFilter.date(of: day) ?? Date() },
                    set: { ui.setLatestUpdate(date: $0) }
                ), displayedComponents: .date)
                .labelsHidden().datePickerStyle(.compact).fixedSize()
                .environment(\.timeZone, TimeZone(identifier: "UTC")!)
                .padding(.horizontal, 4)
                .help("Pick a calendar day")
            }
            divider
            Button { ui.latestUpdate = nil } label: {
                Image(systemName: "xmark").font(.system(size: 9, weight: .semibold)).foregroundStyle(Color.cText3)
                    .frame(width: 24, height: 26).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("Clear the latest-update filter").accessibilityLabel("Clear filter")
        }
        .font(.inter(12.5, .medium))
        .frame(height: 26)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        .fixedSize()
    }

    private var divider: some View { Rectangle().fill(Color.cBorder).frame(width: 1, height: 26) }
}

extension ProjectUIState {
    /// The chip's operator menu: the same filter in another mode (`LatestUpdateFilter.with(mode:)`).
    func setLatestUpdate(mode: LatestUpdateFilter.Mode, now: Date = Date()) {
        latestUpdate = (latestUpdate ?? .notWithin(days: 14)).with(mode: mode, now: now)
    }

    /// The chip's span menu.
    func setLatestUpdate(days: Int) { latestUpdate = latestUpdate?.with(days: days) }

    /// The chip's date picker (a UTC calendar day).
    func setLatestUpdate(date: Date) { latestUpdate = latestUpdate?.with(day: LatestUpdateFilter.day(of: date)) }
}

/// Absolute choices for the latest-update filter: since, or not since, the start of this or last
/// month; then a custom period or date, which the chip edits.
struct LatestUpdateDateButtons: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = app.projectUI
        ForEach(Self.days(), id: \.self) { day in
            ForEach([LatestUpdateFilter.since(day), .before(day)], id: \.self) { f in
                Button { ui.latestUpdate = f } label: { if ui.latestUpdate == f { Label(f.title, systemImage: "checkmark") } else { Text(f.title) } }
            }
        }
        Divider()
        // The chip then edits the span or the day (any calendar day).
        Button("Custom period…") { ui.setLatestUpdate(mode: ui.latestUpdate?.mode.isRelative == true ? ui.latestUpdate!.mode : .notWithin) }
        Button("Custom date…") { ui.setLatestUpdate(mode: ui.latestUpdate?.mode.isAbsolute == true ? ui.latestUpdate!.mode : .before) }
    }

    /// The first of this month and of last month (UTC), as `YYYY-MM-DD`.
    static func days(now: Date = Date()) -> [String] {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(identifier: "UTC")!
        let start = cal.date(from: cal.dateComponents([.year, .month], from: now)) ?? now
        let prev = cal.date(byAdding: .month, value: -1, to: start) ?? start
        let f = DateFormatter()
        f.calendar = cal; f.timeZone = cal.timeZone; f.dateFormat = "yyyy-MM-dd"; f.locale = Locale(identifier: "en_US_POSIX")
        return [f.string(from: start), f.string(from: prev)]
    }
}

// MARK: Sharing an update (PROJ-54)

/// "Copy link" and "Copy as Markdown" on a project or initiative update. Both go through
/// `AppModel.copy`, so they land on `app.pasteboard`: the system pasteboard, or in automated
/// runs a `RecordingPasteboard` that never touches the clipboard.
struct UpdateShareItems: View {
    @Environment(AppModel.self) private var app
    let ref: UpdateRef

    var body: some View {
        Button("Copy link") { app.copyUpdate(ref, markdown: false) }
        Button("Copy as Markdown") { app.copyUpdate(ref, markdown: true) }
    }
}

/// Hands kit copies to `AppModel.copy` (which records `lastCopied` and writes `app.pasteboard`).
@MainActor
private final class AppCopy: TextPasteboard {
    let app: AppModel
    init(_ app: AppModel) { self.app = app }
    func setString(_ text: String) { app.copy(text) }
}

extension AppModel {
    /// What an update's "Copy link" / "Copy as Markdown" runs; returns the copied text.
    @discardableResult
    func copyUpdate(_ ref: UpdateRef, markdown: Bool) -> String? {
        let pb = AppCopy(self)
        return markdown ? workspace.copyUpdateMarkdown(ref, to: pb) : workspace.copyUpdateLink(ref, to: pb)
    }

    /// Opens a copied update link on its Updates tab, scrolled to the update and outlined.
    func openUpdate(_ ref: UpdateRef) {
        switch ref {
        case .project(let id):
            if let u = workspace.projectUpdates[id] { openUpdate(u.projectId, u.id) }
        case .initiative(let id):
            guard let u = workspace.initiativeUpdates[id] else { return }
            InitiativeUI.shared.healthPeekId = nil
            InitiativeUI.shared.focusedUpdateId = u.id
            InitiativeUI.shared.tab = .updates
            go(.initiative(u.initiativeId))
        }
    }
}
