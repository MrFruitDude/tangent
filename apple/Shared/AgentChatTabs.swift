import SwiftUI
import TangentKit

/// The agent beyond one chat (server: `server/src/agent/`): chat tabs with unread and busy marks
/// (AI-03), history with chats about the page on screen first (AI-04, in `AgentHistoryList`),
/// personal and team skills with `/command` (AI-08..10), the agent as the new-tab home (AI-14),
/// the project composer (AI-59) and chat search in the command menu (AI-61).
extension AgentChatModel {
    // MARK: Tabs (AI-03)

    func selectTab(_ index: Int, _ app: AppModel) async {
        guard state.tabs.indices.contains(index) else { return }
        state.activeTab = index
        showHistory = false
        await showActiveTab(app)
    }

    func closeTab(_ index: Int, _ app: AppModel) async {
        if state.closeTab(index) { await showActiveTab(app) }
    }

    /// Load what the active tab holds: its chat, or a blank composer, and its project draft.
    private func showActiveTab(_ app: AppModel) async {
        draft = ""
        if let id = state.currentTab?.chatId {
            await openChat(id, app)
        } else {
            chat = nil
            messages = []
            await loadDraftForTab(app)
            focusRequest += 1
        }
    }

    /// The owner has seen `id` (its tab loses the unread mark, here and on their other devices).
    func markRead(_ id: String, _ app: AppModel) async {
        guard open, let c = app.sync.config else { return }
        if (try? await AgentAPI.markRead(c, chat: id)) != nil, let i = chats.firstIndex(where: { $0.id == id }) { chats[i].unread = false }
    }

    // MARK: Default home (AI-14)

    /// A new agent chat over the whole content area: a new tab's home when the person chose it.
    func openHome(_ app: AppModel) {
        open = true
        maximized = true
        newChat()
        Task { await prepare(app) }
    }

    // MARK: Search (AI-61)

    /// Past chats holding every typed word, for the command menu.
    func searchChats(_ query: String, _ app: AppModel) async {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard q.count >= 2, PaletteScope.parse(q) == nil, let c = app.sync.config else {
            state.searchQuery = ""; state.searchHits = []; return
        }
        try? await Task.sleep(for: .milliseconds(180))
        guard !Task.isCancelled, let hits = try? await AgentAPI.searchChats(c, q) else { return }
        state.searchQuery = q
        state.searchHits = hits
    }

    /// Open a past chat in a tab (from search or history).
    func openFromSearch(_ id: String, _ app: AppModel) {
        open = true
        Task {
            await prepare(app)
            await openChat(id, app)
        }
    }

    // MARK: Skills (AI-08..10)

    func loadSkills(_ app: AppModel) async {
        guard let c = app.sync.config, let (skills, teams) = try? await AgentAPI.skills(c), c == app.sync.config else { return }
        state.skills = AgentSkillRules.sorted(skills)
        state.skillTeams = teams
    }

    /// Save a skill written by hand (new or edited).
    @discardableResult
    func saveSkill(_ form: AgentSkillForm, _ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        var body: [String: Any] = ["name": form.name, "description": form.description, "instructions": form.instructions]
        do {
            if let id = form.id {
                _ = try await AgentAPI.updateSkill(c, id: id, body)
            } else {
                if let t = form.teamId { body["team_id"] = t }
                _ = try await AgentAPI.createSkill(c, body)
            }
            skillForm = nil
            error = nil
            await loadSkills(app)
            return true
        } catch {
            skillForm?.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }

    /// Share a personal skill with a team, or (nil) make a team skill personal again.
    @discardableResult
    func moveSkill(_ skill: AgentSkill, toTeam team: String?, _ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        do {
            _ = try await AgentAPI.updateSkill(c, id: skill.id, ["team_id": team ?? NSNull()])
            await loadSkills(app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }

    @discardableResult
    func deleteSkill(_ skill: AgentSkill, _ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        do {
            try await AgentAPI.deleteSkill(c, id: skill.id)
            await loadSkills(app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }

    /// Ask the agent to save the chat on screen as a skill (personal, or for a team).
    func askToSaveAsSkill(teamKey: String?, _ app: AppModel) async {
        await send(app, text: AgentSkillRules.saveRequest(teamKey: teamKey))
    }

    /// Start a message with a skill's command, ready for extra words.
    func runSkill(_ skill: AgentSkill, _ app: AppModel) {
        if !open { open = true; state.ensureTab(); Task { await prepare(app) } }
        showHistory = false
        draft = AgentSkillRules.pick(skill)
        focusRequest += 1
    }

    // MARK: Project composer (AI-59)

    /// Reopen an unpublished draft from history into the composer, with its chat if it has one.
    func openDraft(_ d: AgentProjectDraft, _ app: AppModel) async {
        open = true
        maximized = true
        draft = ""
        let chatId = state.showDraft(d)
        savedDraft = d
        if let chatId {
            await openChat(chatId, app)
        } else {
            chat = nil
            messages = []
            focusRequest += 1
        }
        // The server copy, in case it changed since the list loaded.
        if let c = app.sync.config, let fresh = try? await AgentAPI.projectDraft(c, id: d.id), state.projectDraft?.id == fresh.id {
            state.projectDraft = fresh
            savedDraft = fresh
        }
    }

    /// "Create with agent": a new draft in its own tab, the chat beside it, over the content area.
    @discardableResult
    func composeProject(_ app: AppModel, name: String = "", brief: String = "", teamIds: [String] = []) async -> Bool {
        guard let c = app.sync.config else { error = "Not connected to a server"; return false }
        do {
            let d = try await AgentAPI.createProjectDraft(c, ["name": name, "brief": brief, "team_ids": teamIds])
            open = true
            maximized = true
            state.ensureTab()
            state.newTab(projectDraftId: d.id, title: "New project")
            chat = nil
            messages = []
            draft = ""
            state.projectDraft = d
            savedDraft = d
            showHistory = false
            focusRequest += 1
            await prepare(app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }

    func loadDraftForTab(_ app: AppModel) async {
        guard let id = state.currentTab?.projectDraftId else { state.projectDraft = nil; savedDraft = nil; return }
        maximized = true  // the composer needs the room: the chat beside the draft
        if state.projectDraft?.id == id { return }
        guard let c = app.sync.config, let d = try? await AgentAPI.projectDraft(c, id: id) else { return }
        state.projectDraft = d
        savedDraft = d
    }

    /// The agent wrote into a draft (or it was published): the server copy wins.
    func draftChanged(_ d: AgentProjectDraft) {
        guard state.projectDraft?.id == d.id else { return }
        draftSave?.cancel()
        draftSaving = false
        state.projectDraft = d
        savedDraft = d
    }

    /// An edit in the composer: kept at once on screen, saved shortly after typing stops.
    func editDraft(_ app: AppModel, _ change: (inout AgentProjectDraft) -> Void) {
        guard var d = state.projectDraft, !d.published else { return }
        change(&d)
        state.projectDraft = d
        draftSaving = true
        draftSave?.cancel()
        draftSave = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(500))
            guard !Task.isCancelled else { return }
            await self?.flushDraft(app)
        }
    }

    /// Save what changed in the draft now.
    func flushDraft(_ app: AppModel) async {
        guard let edited = state.projectDraft, let saved = savedDraft, edited.id == saved.id, let c = app.sync.config else { draftSaving = false; return }
        guard let body = AgentComposerRules.autosaveBody(saved: saved, edited: edited) else { draftSaving = false; return }
        do {
            let d = try await AgentAPI.saveProjectDraft(c, id: edited.id, body)
            savedDraft = d
            if state.projectDraft?.id == d.id, AgentComposerRules.autosaveBody(saved: d, edited: state.projectDraft ?? d) == nil { state.projectDraft = d }
            error = nil
        } catch {
            self.error = "Couldn't save the draft: \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
        }
        draftSaving = false
    }

    /// Publish: the project and its milestones are created; the composer closes on its page.
    @discardableResult
    func publishDraft(_ app: AppModel) async -> String? {
        draftSave?.cancel()
        await flushDraft(app)
        guard let d = state.projectDraft, let c = app.sync.config else { return nil }
        do {
            let project = try await AgentAPI.publishProjectDraft(c, id: d.id)
            state.projectDraft?.projectId = project
            savedDraft = state.projectDraft
            close()
            // The new project arrives through sync; wait for it briefly, then open it.
            for _ in 0..<40 where app.workspace.projects[project] == nil { try? await Task.sleep(for: .milliseconds(100)) }
            app.go(.project(project))
            return project
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return nil
        }
    }
}

/// A skill being written in Settings.
struct AgentSkillForm: Equatable {
    var id: String?
    var teamId: String?
    var name = ""
    var description = ""
    var instructions = ""
    var error: String?

    init(teamId: String?) { self.teamId = teamId }
    init(_ s: AgentSkill) {
        id = s.id; teamId = s.team?.id; name = s.name; description = s.description; instructions = s.instructions
    }
}

// MARK: - Panel pieces (macOS)

#if os(macOS)
/// The open chats as tabs in the panel's toolbar (AI-03). Tabs share the width but stay wide
/// enough for about 12 characters (`AgentTabLayout`); when they don't fit, the strip scrolls
/// sideways and keeps the active tab in view. Each tab's tooltip is its full title.
struct AgentTabStrip: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = AgentChatModel.shared
        GeometryReader { geo in
            let width = CGFloat(AgentTabLayout.width(available: geo.size.width, count: model.state.tabs.count))
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: CGFloat(AgentTabLayout.spacing)) {
                        ForEach(Array(model.state.tabs.enumerated()), id: \.element.id) { i, tab in
                            AgentTabButton(tab: tab, index: i, active: i == model.state.activeTab, flags: model.state.flags(i), closable: model.state.tabs.count > 1)
                                .frame(width: width)
                                .id(tab.id)
                        }
                    }
                    .frame(height: geo.size.height)
                }
                .onChange(of: model.state.activeTab, initial: true) { _, i in
                    if model.state.tabs.indices.contains(i) { proxy.scrollTo(model.state.tabs[i].id) }
                }
            }
        }
        .frame(maxWidth: .infinity)
    }
}

struct AgentTabButton: View {
    @Environment(AppModel.self) private var app
    let tab: AgentTab
    let index: Int
    let active: Bool
    let flags: AgentTabFlags
    let closable: Bool
    @State private var hover = false

    var body: some View {
        let model = AgentChatModel.shared
        HStack(spacing: 5) {
            if flags.busy {
                ProgressView().controlSize(.mini).frame(width: 10, height: 10)
            } else if tab.projectDraftId != nil {
                Glyph(name: "box", size: 11).foregroundStyle(Color.cText3)
            }
            Text(tab.label).font(.inter(12, active ? .medium : .regular)).foregroundStyle(active ? Color.cText : Color.cText2).lineLimit(1).truncationMode(.tail)
            Spacer(minLength: 0)
            if flags.unread {
                Circle().fill(Color.cAccent).frame(width: 6, height: 6).help("New answer")
            }
            if closable, hover || active {
                Button { Task { await model.closeTab(index, app) } } label: { Glyph(name: "x", size: 10).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).help("Close tab")
            }
        }
        .padding(.horizontal, 8).frame(height: 26)
        .background(RoundedRectangle(cornerRadius: 6).fill(active ? Color.cSelected : hover ? Color.cHover : .clear))
        .contentShape(Rectangle())
        .onTapGesture { Task { await model.selectTab(index, app) } }
        .onHover { hover = $0 }
        .help(tab.title)
    }
}

/// "…" in the panel header: save the chat as a skill, or start a project with the agent.
struct AgentChatMoreMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = AgentChatModel.shared
        let ws = app.workspace
        Menu {
            Button("Save chat as a skill") { Task { await model.askToSaveAsSkill(teamKey: nil, app) } }
                .disabled(model.chat == nil || model.working)
            let teams = ws.sortedTeams.filter { ws.mayManageAgentSkills(team: $0.id) }
            if !teams.isEmpty {
                Menu("Save chat as a team skill") {
                    ForEach(teams) { t in Button(t.name) { Task { await model.askToSaveAsSkill(teamKey: t.key, app) } } }
                }
                .disabled(model.chat == nil || model.working)
            }
            Divider()
            Button("Create project with agent") { Task { await model.composeProject(app) } }
            Button("Manage skills") { model.close(); app.go(.settings(.agentPersonal)); app.settingsScrollTarget = "skills" }
        } label: {
            Glyph(name: "ellipsis", size: 15).foregroundStyle(Color.cText2).frame(width: 28, height: 28).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("More")
    }
}

/// Above the composer while a `/command` is typed: the skills it can mean (AI-10).
struct AgentSlashMenu: View {
    var body: some View {
        let model = AgentChatModel.shared
        if let list = model.state.slashMenu, let typed = AgentSkillRules.typedCommand(model.draft) {
            let highlighted = model.state.slashHighlighted
            VStack(alignment: .leading, spacing: 0) {
                Text(list.isEmpty ? "No skills match /\(typed)" : "Skills · ↑↓ to choose, Return to pick, Esc to close").font(.inter(11, .medium)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 4)
                ForEach(Array(list.enumerated()), id: \.element.id) { i, s in
                    Button { model.state.pickSlash(s); model.focusRequest += 1 } label: {
                        HStack(spacing: 8) {
                            if s.isRepository { Image(systemName: "chevron.left.forwardslash.chevron.right").foregroundStyle(Color.cText3) }
                            Text("/\(s.isRepository ? s.name : s.command)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                            Text(s.description.isEmpty ? s.name : s.description).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                            Spacer(minLength: 6)
                            if let t = s.team { Text(t.key).font(.inter(11, .medium)).foregroundStyle(Color.cText3) }
                        }
                        .padding(.horizontal, 10).frame(height: 28)
                        .background(RoundedRectangle(cornerRadius: 6).fill(i == highlighted ? Color.cSelected : .clear).padding(.horizontal, 4))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.bottom, 4)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }
}

/// The draft beside the composer's chat (AI-59): name, teams, target date, brief, plan and
/// milestones, saved as you type; Publish creates the project.
struct AgentProjectComposerPane: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = AgentChatModel.shared
        let ws = app.workspace
        if let d = model.state.projectDraft {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Chip {
                        Glyph(name: "box", size: 12)
                        Text("New project")
                    }
                    Text(AgentComposerRules.savedNote(d, pending: model.draftSaving)).font(.inter(12)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button { Task { await model.publishDraft(app) } } label: {
                        Text("Publish project").font(.inter(12.5, .medium)).foregroundStyle(.white)
                            .padding(.horizontal, 12).frame(height: 28)
                            .background(AgentComposerRules.canPublish(d) ? Color.cAccent : Color.cText3.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
                    }
                    .buttonStyle(.plain).disabled(!AgentComposerRules.canPublish(d)).help("Create the project with this brief, plan and milestones")
                }
                .padding(.horizontal, 22).frame(height: 48)
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        TextField("Project name", text: Binding(get: { d.name }, set: { v in model.editDraft(app) { $0.name = v } }))
                            .textFieldStyle(.plain).font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                        HStack(spacing: 6) {
                            Menu {
                                ForEach(ws.sortedTeams) { t in
                                    Button { model.editDraft(app) { if let i = $0.teamIds.firstIndex(of: t.id) { $0.teamIds.remove(at: i) } else { $0.teamIds.append(t.id) } } } label: {
                                        Text(d.teamIds.contains(t.id) ? "✓ \(t.name)" : t.name)
                                    }
                                }
                            } label: {
                                Chip {
                                    Glyph(name: "users", size: 12)
                                    Text(d.teamIds.isEmpty ? "Teams" : d.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ", "))
                                }
                            }
                            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                            Chip {
                                Glyph(name: "calendar", size: 12)
                                Text(d.targetDate ?? "Target date")
                            }
                        }
                        section("Brief") {
                            MarkdownEditor(text: Binding(get: { d.brief }, set: { v in model.editDraft(app) { $0.brief = v } }),
                                           placeholder: "What problem does this solve, and what does done look like?", size: 14, name: "composer-brief")
                                .frame(minHeight: 60, alignment: .top)
                        }
                        section("Plan") {
                            MarkdownEditor(text: Binding(get: { d.plan }, set: { v in model.editDraft(app) { $0.plan = v } }),
                                           placeholder: "Phases, steps and owners. Ask Tangent to draft it.", size: 14, name: "composer-plan")
                                .frame(minHeight: 80, alignment: .top)
                        }
                        section("Milestones") {
                            if d.milestones.isEmpty {
                                Text("None yet").font(.inter(12.5)).foregroundStyle(Color.cText3)
                            }
                            ForEach(Array(d.milestones.enumerated()), id: \.offset) { _, m in
                                HStack(spacing: 8) {
                                    Glyph(name: "diamond", size: 12).foregroundStyle(Color.cText3)
                                    Text(m.name).font(.inter(13)).foregroundStyle(Color.cText)
                                    if let t = m.targetDate { Text(t).font(.inter(12)).foregroundStyle(Color.cText3) }
                                }
                            }
                        }
                        if let e = model.error { Text(e).font(.inter(12)).foregroundStyle(Color.red) }
                    }
                    .padding(.horizontal, 22).padding(.bottom, 24)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            VStack { Spacer(); ProgressView().controlSize(.small); Spacer() }.frame(maxWidth: .infinity)
        }
    }

    private func section<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            content()
        }
    }
}
#endif

// MARK: - Settings: skills (AI-08, AI-09)

/// The skills list with New, Edit, Share and Delete: personal skills (`teamId` nil, Settings ›
/// Agent personalization) or one team's (team settings › Agent skills).
struct AgentSkillsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        let model = AgentChatModel.shared
        let ws = app.workspace
        let mine = model.state.skills.filter { teamId == nil ? $0.scope == "personal" : $0.team?.id == teamId }
        let mayAdd = teamId.map { ws.mayManageAgentSkills(team: $0) } ?? true
        SettingsSection(title: teamId == nil ? "Skills" : "Agent skills",
                        detail: teamId == nil
                            ? "Reusable prompt workflows only you can run. Type / in the agent chat to use one, or ask the agent to save a chat as a skill. Tangent may also pick one itself when it fits."
                            : "Skills every member of this team can run from the agent chat with /command.") {
            let newHere = model.skillForm.map { $0.id == nil && $0.teamId == teamId } ?? false
            if mine.isEmpty, !newHere {
                Text(teamId == nil ? "No skills yet." : "No team skills yet.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 14).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
            }
            ForEach(mine) { s in
                if let f = model.skillForm, f.id == s.id { AgentSkillEditor(form: f) } else { AgentSkillRow(skill: s) }
            }
            if let f = model.skillForm, f.id == nil, f.teamId == teamId {
                AgentSkillEditor(form: f)
            } else if mayAdd {
                Button { model.skillForm = AgentSkillForm(teamId: teamId) } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "plus").font(.system(size: 11, weight: .medium))
                        Text("New skill").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cText2).padding(.horizontal, 14).frame(height: 36).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .task { await model.loadSkills(app) }
    }
}

struct AgentSkillRow: View {
    @Environment(AppModel.self) private var app
    let skill: AgentSkill

    var body: some View {
        let model = AgentChatModel.shared
        let ws = app.workspace
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(skill.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text("/\(skill.command)").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                if !skill.description.isEmpty { Text(skill.description).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2) }
                if skill.isTeam, let who = skill.ownerName { Text("Added by \(who)").font(.inter(11.5)).foregroundStyle(Color.cText3) }
            }
            Spacer(minLength: 8)
            if skill.canEdit {
                Menu {
                    Button("Edit") { model.skillForm = AgentSkillForm(skill) }
                    if !skill.isTeam {
                        let teams = ws.sortedTeams.filter { ws.mayManageAgentSkills(team: $0.id) }
                        if !teams.isEmpty {
                            Menu("Share with team") {
                                ForEach(teams) { t in Button(t.name) { Task { await model.moveSkill(skill, toTeam: t.id, app) } } }
                            }
                        }
                    } else {
                        Button("Make it my own skill") { Task { await model.moveSkill(skill, toTeam: nil, app) } }
                    }
                    Divider()
                    Button("Delete", role: .destructive) { Task { await model.deleteSkill(skill, app) } }
                } label: {
                    Image(systemName: "ellipsis").font(.system(size: 12)).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
    }
}

struct AgentSkillEditor: View {
    @Environment(AppModel.self) private var app
    @State var form: AgentSkillForm

    var body: some View {
        let model = AgentChatModel.shared
        VStack(alignment: .leading, spacing: 8) {
            TextField("Skill name", text: $form.name).textFieldStyle(.plain).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                .padding(.horizontal, 8).frame(height: 30).background(Color.cHover.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
            if !form.name.isEmpty {
                Text("Run it with /\(AgentSkillRules.command(for: form.name))").font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            TextField("When to use it (optional)", text: $form.description).textFieldStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                .padding(.horizontal, 8).frame(height: 28).background(Color.cHover.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
            ZStack(alignment: .topLeading) {
                TextEditor(text: $form.instructions).font(.inter(13)).foregroundStyle(Color.cText).scrollContentBackground(.hidden).frame(minHeight: 110)
                if form.instructions.isEmpty {
                    Text("The steps the agent follows, e.g. 1. Find this week's bugs. 2. Group them by project.").font(.inter(13)).foregroundStyle(Color.cText3)
                        .padding(.top, 1).padding(.leading, 5).allowsHitTesting(false)
                }
            }
            .padding(6).background(Color.cHover.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
            if let e = form.error ?? model.skillForm?.error { Text(e).font(.inter(12)).foregroundStyle(Color.red) }
            HStack {
                Spacer()
                Button("Cancel") { model.skillForm = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                Button {
                    model.skillForm = form
                    Task { await model.saveSkill(form, app) }
                } label: {
                    Text("Save skill").font(.inter(13, .medium))
                }
                .buttonStyle(BarButtonStyle(prominent: true)).disabled(form.name.trimmingCharacters(in: .whitespaces).isEmpty || form.instructions.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(14)
        .onChange(of: model.skillForm) { _, f in if let f, f.id == form.id, f.teamId == form.teamId, f.name == form.name { form.error = f.error } }
    }
}

/// Team settings › Agent skills: the team's skills and who manages them (AI-09).
struct AgentTeamSkillsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let _ = ws.revision  // the team row is read raw: redraw when it syncs
        // Who manages them is the team's "Agent skills management" (`skill_management`), under
        // Members & access with automation management (TeamAutomationRules).
        VStack(alignment: .leading, spacing: 0) {
            AgentSkillsSection(teamId: teamId)
            Text(ws.agentSkillsOwnerOnly(team: teamId)
                 ? "Team owners and admins manage these skills; members run them. Change it under Agent skills management in the team's access settings."
                 : "Every member manages these skills. Change it under Agent skills management in the team's access settings.")
                .font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, -20).padding(.bottom, 32)
        }
    }
}

// MARK: - Command menu (AI-61, and agent commands)

extension CommandPalette {
    /// Agent commands, skills to run, and past chats matching what is typed.
    static func agentCommands(_ app: AppModel, query: String) -> [Item] {
        let model = AgentChatModel.shared
        func icon(_ system: String) -> AnyView { CommandPalette.icon(system) }
        var items: [Item] = [
            Item(id: "agent-ask", title: "Ask Tangent", shortcut: "⌘J", icon: icon("sparkle")) {
                model.open = true; model.state.ensureTab(); Task { await model.prepare(app) }; return true
            },
            Item(id: "agent-new-chat", title: "New agent chat", icon: icon("square.and.pencil")) {
                model.open = true; model.newChat(); Task { await model.prepare(app) }; return true
            },
            Item(id: "agent-history", title: "Agent chat history", icon: icon("clock.arrow.circlepath")) {
                model.open = true; model.state.ensureTab(); model.showHistory = true; Task { await model.prepare(app) }; return true
            },
            Item(id: "agent-compose-project", title: "Create project with agent", icon: icon("shippingbox")) {
                Task { await model.composeProject(app) }; return true
            },
        ]
        for s in model.state.skills {
            items.append(Item(id: "agent-skill-\(s.id)", title: "Run skill: \(s.name)", subtitle: "/\(s.command)\(s.team.map { " · \($0.key)" } ?? "")", icon: icon("wand.and.stars")) {
                model.runSkill(s, app); return true
            })
        }
        let q = query.trimmingCharacters(in: .whitespaces)
        if !q.isEmpty, model.state.searchQuery == q {
            for c in model.state.searchHits.prefix(8) {
                items.append(Item(id: "agent-chat-\(c.id)", title: c.title.isEmpty ? "Untitled chat" : c.title, subtitle: "Agent chat · \(c.snippet ?? c.preview ?? "")", icon: icon("bubble.left.and.text.bubble.right")) {
                    model.openFromSearch(c.id, app); return true
                })
            }
        }
        return items
    }
}

extension ProjectTemplateUI {
    /// The New project dialog's "Create with agent": what was typed so far seeds the draft.
    func handToAgent(_ app: AppModel) async {
        let d = draft
        draft = NewProjectDraft()
        team = nil
        creating = false
        await AgentChatModel.shared.composeProject(app, name: d.name.trimmingCharacters(in: .whitespaces), brief: d.summary, teamIds: d.teamIds)
    }
}
