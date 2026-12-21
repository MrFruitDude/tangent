import SwiftUI
import TangentKit

// Settings › Agents (AI-39, AI-41, AI-42): the agents installed for the workspace, which teams
// each may work in (admins change it), each agent's page (its delegated issues and sessions),
// and the guidance every agent gets, for the workspace and per team, with its edit history.

@MainActor @Observable
final class AgentAppsUI {
    static let shared = AgentAppsUI()

    var agents: [InstalledAgent] = []
    var canManage = false
    var loaded = false
    var guidance: AgentGuidanceState?
    /// The guidance scope the editor shows: nil for the workspace, else a team id.
    var guidanceTeam: String?
    var guidanceDraft = ""
    var revisions: [AgentGuidanceRevision] = []
    var historyOpen = false
    /// The agent whose page is open (its app user id).
    var openAgent: String?
    var error: String?
    var notice: String?

    func reset() { agents = []; canManage = false; loaded = false; guidance = nil; guidanceTeam = nil; guidanceDraft = ""; revisions = []; historyOpen = false; openAgent = nil; error = nil; notice = nil }

    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let c = app.sync.config else { error = "\(what): not connected"; return false }
        do {
            try await body(c)
            error = nil
            return true
        } catch {
            self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
            return false
        }
    }

    func load(_ app: AppModel) async {
        _ = await run(app, "Couldn't load agents") { c in
            let l = try await AgentAppsAPI.agents(c)
            agents = l.agents
            canManage = l.canManage
            guidance = try await AgentAppsAPI.guidance(c)
            revisions = try await AgentAppsAPI.revisions(c, team: guidanceTeam)
        }
        guidanceDraft = guidance?.body(team: guidanceTeam) ?? ""
        loaded = true
    }

    /// Admins: every team (nil), or only `teams`.
    @discardableResult
    func setTeams(_ app: AppModel, client: String, teams: [String]?) async -> Bool {
        await run(app, "Couldn't change the agent's teams") { c in
            let l = try await AgentAppsAPI.setTeams(c, client: client, teams: teams)
            agents = l.agents
            notice = "Saved"
        }
    }

    @discardableResult
    func uninstall(_ app: AppModel, client: String) async -> Bool {
        await run(app, "Couldn't uninstall the agent") { c in agents = try await AgentAppsAPI.uninstall(c, client: client).agents }
    }

    func pickGuidance(_ app: AppModel, team: String?) async {
        guidanceTeam = team
        guidanceDraft = guidance?.body(team: team) ?? ""
        _ = await run(app, "Couldn't load the history") { c in revisions = try await AgentAppsAPI.revisions(c, team: team) }
    }

    @discardableResult
    func saveGuidance(_ app: AppModel) async -> Bool {
        let team = guidanceTeam
        let body = guidanceDraft
        let ok = await run(app, "Couldn't save the guidance") { c in try await AgentAppsAPI.setGuidance(c, team: team, body: body) }
        if ok { await load(app); notice = "Guidance saved" }
        return ok
    }

    func mayEditGuidance() -> Bool {
        guard let g = guidance else { return false }
        if let t = guidanceTeam { return g.editableTeams.contains(t) }
        return g.workspace.canEdit
    }
}

struct InstalledAgentsSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentAppsUI.shared
        if let id = ui.openAgent {
            AgentUserPage(agentId: id)
        } else {
            list
        }
    }

    private var list: some View {
        let ui = AgentAppsUI.shared
        return VStack(alignment: .leading, spacing: 0) {
            Text("Agents").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Agents are apps that work in Tangent as their own user. Mention one in a comment or description, or delegate an issue to it: the assignee stays responsible while the agent works. Agents don't count as members.")
                .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.bottom, 24)
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.bottom, 16) }

            SettingsSection(title: "Installed agents", detail: ui.canManage ? "Admins install agents from an app's install page and choose the teams it can work in." : "Only admins install agents and change their teams.") {
                if ui.agents.isEmpty {
                    HStack(spacing: 12) {
                        if ui.loaded {
                            Image("ribbon.empty-agents").resizable().scaledToFit()
                                .frame(width: 60, height: 44).accessibilityHidden(true)
                        }
                        Text(ui.loaded ? "No agents are installed yet." : "Loading…")
                            .font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading).padding(14)
                } else {
                    ForEach(Array(ui.agents.enumerated()), id: \.element.id) { i, a in
                        InstalledAgentRow(agent: a, last: i == ui.agents.count - 1)
                    }
                }
            }
            .id("installed-agents")

            AgentGuidanceSection().id("agent-guidance")
        }
        .task { await AgentAppsUI.shared.load(app) }
    }
}

struct InstalledAgentRow: View {
    @Environment(AppModel.self) private var app
    let agent: InstalledAgent
    let last: Bool

    var body: some View {
        let ws = app.workspace
        let ui = AgentAppsUI.shared
        HStack(alignment: .top, spacing: 12) {
            AgentAvatar(user: ws.users[agent.userId], size: 28)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(agent.name).font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                    if let d = agent.developer { Text("by \(d)").font(.inter(12)).foregroundStyle(Color.cText3) }
                }
                if let d = agent.description, !d.isEmpty { Text(d).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2) }
                Text(capabilities).font(.inter(11.5)).foregroundStyle(Color.cText3)
                HStack(spacing: 6) {
                    Text("Teams:").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    Text(teamsLabel(ws)).font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
                }
                Text(activityLine).font(.inter(11.5)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 6) {
                Button("View activity") { ui.openAgent = agent.userId }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
                if ui.canManage {
                    Menu {
                        Button("Every team") { Task { await ui.setTeams(app, client: agent.clientId, teams: nil) } }
                        Divider()
                        ForEach(ws.allTeamsSorted.filter { $0.deletedAt == nil }) { t in
                            let on = agent.teams?.contains(t.id) ?? false
                            Button(on ? "✓ \(t.name)" : t.name) { Task { await ui.setTeams(app, client: agent.clientId, teams: toggled(t.id)) } }
                        }
                        Divider()
                        Button("Uninstall \(agent.name)", role: .destructive) { Task { await ui.uninstall(app, client: agent.clientId) } }
                    } label: {
                        Text("Manage").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                            .padding(.horizontal, 10).frame(height: 24)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
            }
        }
        .padding(14)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    private var capabilities: String {
        switch (agent.mentionable, agent.assignable) {
        case (true, true): "Can be mentioned and delegated issues"
        case (true, false): "Can be mentioned"
        case (false, true): "Can be delegated issues"
        default: "Installed"
        }
    }

    private var activityLine: String {
        var parts = ["Installed \(agent.installedBy.map { "by \($0) " } ?? "")\(Dates.parse(agent.installedAt).map { DateText.relative($0) } ?? "")"]
        if agent.delegatedIssues > 0 { parts.append("\(agent.delegatedIssues) delegated \(agent.delegatedIssues == 1 ? "issue" : "issues")") }
        if agent.openSessions > 0 { parts.append("\(agent.openSessions) open \(agent.openSessions == 1 ? "session" : "sessions")") }
        return parts.joined(separator: " · ")
    }

    private func teamsLabel(_ ws: Workspace) -> String {
        guard let t = agent.teams else { return "Every team" }
        var names = t.compactMap { ws.teams[$0]?.name }
        if agent.hiddenTeams > 0 { names.append("\(agent.hiddenTeams) more") }
        return names.isEmpty ? "None you can see" : names.joined(separator: ", ")
    }

    /// The reach with `team` switched on or off (starting from every team: just that one).
    private func toggled(_ team: String) -> [String]? {
        var list = agent.teams ?? []
        if let i = list.firstIndex(of: team) { list.remove(at: i) } else { list.append(team) }
        return list.isEmpty ? nil : list
    }
}

/// Guidance every agent gets: the workspace's and each team's (the team's wins), with history.
struct AgentGuidanceSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = AgentAppsUI.shared
        let saved = ui.guidance?.body(team: ui.guidanceTeam) ?? ""
        SettingsSection(title: "Agent guidance", detail: "Markdown instructions sent to every agent with each session. Team guidance is sent after the workspace's and wins where they disagree.") {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Menu {
                        Button("Workspace") { Task { await ui.pickGuidance(app, team: nil) } }
                        Divider()
                        ForEach(guidanceTeams(ws, ui)) { t in
                            Button(t.name) { Task { await ui.pickGuidance(app, team: t.id) } }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            if let t = ui.guidanceTeam.flatMap({ ws.teams[$0] }) { TeamBadge(team: t, size: 14); Text(t.name) } else { Glyph(name: "box", size: 12); Text("Workspace") }
                            Glyph(name: "chevron-down", size: 10)
                        }
                        .font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        .padding(.horizontal, 9).frame(height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    Spacer()
                    Button { ui.historyOpen.toggle() } label: {
                        HStack(spacing: 4) {
                            Glyph(name: "history", size: 12)
                            Text(ui.revisions.isEmpty ? "No history" : "History (\(ui.revisions.count))")
                        }
                        .font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    }
                    .buttonStyle(.plain).disabled(ui.revisions.isEmpty)
                }
                .padding(.horizontal, 14).padding(.top, 12)
                GuidanceEditor(name: "guidance-app", text: Binding(get: { ui.guidanceDraft }, set: { ui.guidanceDraft = $0 }),
                               placeholder: ui.guidanceTeam == nil ? "For example: Write tests first. Keep pull requests small." : "For example: Branch names start with the team key.",
                               editable: ui.mayEditGuidance(), saved: saved) {
                    Task { await ui.saveGuidance(app) }
                }
                if !ui.mayEditGuidance() {
                    Text(ui.guidanceTeam == nil ? "People with the “Modify agent guidance” permission can change this." : "Team owners, admins and members allowed to modify agent guidance can change this.")
                        .font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.horizontal, 14).padding(.bottom, 12)
                }
                if ui.historyOpen && !ui.revisions.isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(ui.revisions) { r in
                            VStack(alignment: .leading, spacing: 3) {
                                Text("\(r.author ?? "Someone") · \(Dates.parse(r.createdAt).map { DateText.relative($0) } ?? r.createdAt)").font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
                                Text(r.body.isEmpty ? "Cleared the guidance" : r.body).font(.inter(12)).foregroundStyle(r.body.isEmpty ? Color.cText3 : Color.cText).lineLimit(3)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 14).padding(.vertical, 8)
                            .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                        }
                    }
                }
            }
        }
    }
}

/// Teams the guidance menu offers: mine, and any that already have guidance.
@MainActor private func guidanceTeams(_ ws: Workspace, _ ui: AgentAppsUI) -> [Team] {
    let withGuidance = Set(ui.guidance?.teams.map(\.teamId) ?? [])
    return ws.allTeamsSorted.filter { t in t.deletedAt == nil && (ws.members(of: t.id).contains { $0.id == ws.meId } || withGuidance.contains(t.id)) }
}

/// An agent's page (AI-42): the issues delegated to it and its sessions.
struct AgentUserPage: View {
    @Environment(AppModel.self) private var app
    let agentId: String

    private func dismiss() { AgentAppsUI.shared.openAgent = nil }

    var body: some View {
        let ws = app.workspace
        let agent = ws.users[agentId]
        let delegated = ws.delegatedIssues(agentId)
        let sessions = ws.agentSessions(agent: agentId)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                AgentAvatar(user: agent, size: 32)
                VStack(alignment: .leading, spacing: 2) {
                    Text(agent?.name ?? "Agent").font(.inter(18, .semibold)).foregroundStyle(Color.cText)
                    Text("Agent · \(delegated.count) delegated · \(sessions.filter { !$0.isEnded }.count) working").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Button { dismiss() } label: {
                    HStack(spacing: 4) { Glyph(name: "chevron-left", size: 12); Text("All agents") }.font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                }
                .buttonStyle(.plain).keyboardShortcut(.cancelAction)
            }
            .padding(.bottom, 16)
            Rectangle().fill(Color.cBorder).frame(height: 1)
            VStack(alignment: .leading, spacing: 0) {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Delegated issues").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                        if delegated.isEmpty { Text("Nothing is delegated to this agent.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                        ForEach(delegated) { i in
                            Button { dismiss(); app.open(i.id) } label: {
                                HStack(spacing: 8) {
                                    StatusIcon(state: ws.states[i.stateId], size: 13)
                                    Text(ws.identifier(i)).font(.inter(12, .medium)).foregroundStyle(Color.cText3).frame(width: 64, alignment: .leading)
                                    Text(i.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                                    Spacer()
                                    Avatar(user: i.assigneeId.flatMap { ws.users[$0] }, size: 16)
                                }
                                .padding(.vertical, 5).contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Sessions").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                        if sessions.isEmpty { Text("No sessions yet.").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                        ForEach(sessions) { s in
                            Button { dismiss(); AgentSessionsUI.shared.show(app, s) } label: {
                            HStack(spacing: 8) {
                                AgentStatusPill(status: s.status, text: AgentSessionRules.statusText(s, ws.agentActivities(session: s.id)))
                                Text(AgentSessionRules.title(s, agent: agent?.name ?? "Agent")).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer()
                                if let i = s.issueId.flatMap({ ws.issues[$0] }) { Text(ws.identifier(i)).font(.inter(12)).foregroundStyle(Color.cText3) }
                                Text(DateText.relative(s.createdAt)).font(.inter(11.5)).foregroundStyle(Color.cText3)
                            }
                            .padding(.vertical, 3).contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .padding(.top, 18)
            }
        }
    }
}
