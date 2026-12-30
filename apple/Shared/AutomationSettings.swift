import SwiftUI
import TangentKit

// The automations state every surface shares (the Mac pages are in macOS/AutomationViews.swift),
// Settings › Automations (the workspace switch, AUTO-33; limits, AUTO-32) and the team rules for
// who manages a team's automations and shared agent skills (MEM-12).

/// The editor's working copy of an automation.
struct AutomationDraft: Equatable {
    var name = ""
    var description = ""
    var trigger = AutomationTrigger()
    var instructions = ""
    var write = true
    var accessTeams: [String]? = nil
    var editors: AutomationEditors = .everyone
    var capabilities = AutomationCapabilities()

    init() {}

    init(_ a: AutomationRecord) {
        name = a.name; description = a.description; trigger = a.trigger; instructions = a.instructions; write = a.write; accessTeams = a.accessTeams
        editors = a.editors; capabilities = a.capabilities
    }

    /// The fields that differ from the saved automation.
    func changes(from a: AutomationRecord) -> Row {
        var out: Row = [:]
        if name != a.name { out["name"] = .string(name.trimmingCharacters(in: .whitespacesAndNewlines)) }
        if description != a.description { out["description"] = .string(description) }
        // What the server fills in on save (Slack channel names, the Slack connector a Slack
        // trigger brings) is not an unsaved change.
        if trigger.absorbing(a.trigger) != a.trigger { out["trigger"] = trigger.json }
        if instructions != a.instructions { out["instructions"] = .string(instructions) }
        if write != a.write || accessTeams != a.accessTeams {
            out["access"] = ["write": .bool(write), "teams": accessTeams.map { JSON.from($0) } ?? .null]
        }
        if editors != a.editors { out["editors"] = .string(editors.rawValue) }
        if capabilities.absorbing(a.capabilities, trigger: trigger) != a.capabilities { out["capabilities"] = capabilities.json }
        return out
    }
}

enum AutomationPageTab: String, CaseIterable {
    case editor, history
    var title: String { self == .editor ? "Editor" : "Run history" }
}

@MainActor @Observable
final class AutomationsUI {
    static let shared = AutomationsUI()

    var settings = AutomationSettings()
    var loaded = false
    var tab: AutomationsTab = .active
    var pageTab: AutomationPageTab = .editor
    /// The automation the editor shows, and its working copy.
    var editingId: String?
    var draft = AutomationDraft()
    var selectedRun: String?
    var webhook: AutomationWebhook?
    var target = ""
    var followUp = ""
    var error: String?
    var notice: String?
    /// A section of the editor to bring into view (`access`).
    var scrollTarget: String?
    /// Slack for automations (AUTO-19 to AUTO-22): each connected Slack workspace's switches, and
    /// the channels the Tangent app is in, per workspace (the Slack trigger's picker).
    var slack = AutomationSlackSettings()
    var slackChannels: [String: [AutomationSlackChannel]] = [:]

    func reset() {
        settings = AutomationSettings(); loaded = false; tab = .active; pageTab = .editor; editingId = nil; draft = AutomationDraft()
        selectedRun = nil; webhook = nil; target = ""; followUp = ""; error = nil; notice = nil; ownerBeforeSave = nil; ownershipQuestion = nil
        slack = AutomationSlackSettings(); slackChannels = [:]
    }

    func load(_ app: AppModel) async {
        guard let c = app.sync.config, app.workspace.meId != nil else { return }
        if let s = try? await AutomationsAPI.settings(c) { settings = s; loaded = true }
        if let s = try? await AutomationsAPI.slack(c) { slack = s }
    }

    /// Admins: a Slack workspace's "Enable the agent in Slack" and "Allow automations" (AUTO-22).
    func setSlack(_ app: AppModel, workspace: String, agent: Bool? = nil, automations: Bool? = nil) async {
        _ = await call(app, "Couldn't change Slack access") { c in slack = try await AutomationsAPI.setSlack(c, workspace: workspace, agent: agent, automations: automations) }
    }

    func loadSlackChannels(_ app: AppModel, workspace: String) async {
        guard !workspace.isEmpty else { return }
        // A team's automation lists the channels with the team's automation right.
        let team = editingId.flatMap { app.workspace.automation($0)?.teamId }
        _ = await call(app, "Couldn't list Slack channels") { c in slackChannels[workspace] = try await AutomationsAPI.slackChannels(c, workspace: workspace, team: team) }
    }

    private func call(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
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

    /// Admins: switch automations on or off, or keep them to selected teams.
    func setSettings(_ app: AppModel, enabled: Bool? = nil, teams: [String]?? = nil) async {
        _ = await call(app, "Couldn't change automations") { c in settings = try await AutomationsAPI.setSettings(c, enabled: enabled, teams: teams) }
    }

    /// The repository list (AUTO-39) and trusted trigger sources (AUTO-41): AutomationAccessSettings.swift.
    func setAccessSettings(_ app: AppModel, codeRepos: [String]? = nil, trustedSources: [String]? = nil) async {
        _ = await call(app, "Couldn't change automation access") { c in settings = try await AutomationsAPI.setAccessSettings(c, codeRepos: codeRepos, trustedSources: trustedSources) }
    }

    // MARK: Editing

    /// Open `id` in the editor (keeps unsaved edits of the same automation).
    func edit(_ id: String, _ ws: Workspace) {
        guard editingId != id, let a = ws.automation(id) else { return }
        editingId = id
        draft = AutomationDraft(a)
        selectedRun = nil
        webhook = nil
        target = ""
        notice = nil
        ownerBeforeSave = nil
        ownershipQuestion = nil
        error = nil
    }

    /// A new draft in `place`, opened in the editor (AUTO-02, AUTO-06).
    @discardableResult
    func create(_ app: AppModel, place: AutomationPlace, name: String = "New automation") -> String {
        let id = app.workspace.createAutomation(name: name, teamId: place.teamId)
        editingId = nil
        pageTab = .editor
        app.go(.automation(id))
        edit(id, app.workspace)
        return id
    }

    /// The "Saving makes this automation yours" question waiting for an answer, and the save it holds.
    struct OwnershipQuestion: Equatable {
        var message: String
        var keepOwnerLabel: String?
        var publish: Bool
    }
    var ownershipQuestion: OwnershipQuestion?
    /// The owner before the last save, to say who owns it once the server answers.
    var ownerBeforeSave: String??

    /// Save (the button): asks first when saving moves the automation to me (instructions,
    /// trigger or access of someone else's automation).
    func requestSave(_ app: AppModel, publish: Bool = false) {
        let ws = app.workspace
        guard let id = editingId, let a = ws.automation(id) else { return }
        if publish || !a.draft, let problem = AutomationRules.publishProblem(name: draft.name, description: draft.description, instructions: draft.instructions, trigger: draft.trigger) {
            error = problem
            return
        }
        switch AutomationOwnership.decision(ws, automation: a, changes: draft.changes(from: a)) {
        case .save: save(app, publish: publish)
        case .confirm(let message, let keep): ownershipQuestion = OwnershipQuestion(message: message, keepOwnerLabel: keep, publish: publish)
        }
    }

    /// Answer the question: save (making it mine), or, for admins, save and keep the owner.
    func answerOwnership(_ app: AppModel, save: Bool, keepOwner: Bool = false) {
        guard let q = ownershipQuestion else { return }
        ownershipQuestion = nil
        if save { self.save(app, publish: q.publish, keepOwner: keepOwner) }
    }

    /// Save the working copy; `publish` creates (publishes and switches on) a draft.
    func save(_ app: AppModel, publish: Bool = false, keepOwner: Bool = false) {
        let ws = app.workspace
        guard let id = editingId, let a = ws.automation(id) else { return }
        if publish || !a.draft, let problem = AutomationRules.publishProblem(name: draft.name, description: draft.description, instructions: draft.instructions, trigger: draft.trigger) {
            error = problem
            return
        }
        var fields = draft.changes(from: a)
        if publish { fields["draft"] = .bool(false); fields["enabled"] = .bool(true) }
        fields = AutomationOwnership.saveFields(fields, keepOwner: keepOwner)
        ws.lastError = nil
        ownerBeforeSave = .some(a.ownerId)
        ws.updateAutomation(id, fields)
        error = nil
        notice = publish ? "Automation created." : "Saved."
    }

    /// The note under the bar: after a save, who owns the automation now (as the server says).
    func noticeText(_ ws: Workspace, _ a: AutomationRecord) -> String? {
        guard let n = notice else { return nil }
        if n == "Saved.", let before = ownerBeforeSave { return AutomationOwnership.savedNotice(ws, automation: a, previousOwner: before) }
        return n
    }

    func dirty(_ ws: Workspace) -> Bool {
        guard let id = editingId, let a = ws.automation(id) else { return false }
        return !draft.changes(from: a).isEmpty
    }

    // MARK: Runs

    /// Run now (AUTO-29) or a dry run with the editor's unsaved instructions (AUTO-45).
    func run(_ app: AppModel, _ id: String, dry: Bool) async -> String? {
        let t = target.trimmingCharacters(in: .whitespaces)
        var runId: String?
        let instructions = dry && editingId == id ? draft.instructions : nil
        let kind = AppModelTargets.kind(app.workspace.automation(id))
        let ok = await call(app, dry ? "Couldn't start the dry run" : "Couldn't run the automation") { c in
            runId = try await AutomationsAPI.run(c, id: id, dry: dry, target: t.isEmpty ? nil : t, targetKind: kind, instructions: instructions)
        }
        if ok {
            ownerBeforeSave = nil
            notice = dry ? AutomationOwnership.dryRunNotice : "Run started."
            pageTab = .history
            selectedRun = runId
        }
        return runId
    }

    func cancel(_ app: AppModel, run: String) async {
        _ = await call(app, "Couldn't cancel the run") { c in try await AutomationsAPI.cancel(c, run: run) }
    }

    /// Ask the agent about a run: opens the chat panel on the new chat (AUTO-26).
    func ask(_ app: AppModel, run: String) async -> String? {
        let message = followUp.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !message.isEmpty else { return nil }
        var chat: String?
        let ok = await call(app, "Couldn't ask the agent") { c in chat = try await AutomationsAPI.askAboutRun(c, run: run, message: message) }
        guard ok, let chat else { return nil }
        followUp = ""
        let agent = AgentChatModel.shared
        agent.open = true
        await agent.prepare(app)
        await agent.openChat(chat, app)
        return chat
    }

    func loadWebhook(_ app: AppModel, _ id: String, rotate: Bool = false) async {
        _ = await call(app, "Couldn't load the webhook") { c in webhook = try await AutomationsAPI.webhook(c, id: id, rotate: rotate) }
    }
}

/// The kind of item Run now and Dry run take for an automation's trigger (issue by default).
@MainActor enum AppModelTargets {
    static func kind(_ a: AutomationRecord?) -> String { a?.trigger.targetKind ?? "issue" }
}

// MARK: Settings › Automations

struct AutomationSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AutomationsUI.shared
        let s = ui.settings
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            Text("Automations").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Automations run the agent in the background: on a schedule, when work items change, when issues land in triage, on a webhook, on pull request activity or on Slack messages and reactions. Each run acts as the automation's owner and spends the workspace's AI budget.")
                .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.bottom, 24)
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.bottom, 16) }
            SettingsSection(title: "Access", detail: s.canManageSettings ? nil : "Only admins change these.") {
                SettingsRow(label: "Enable automations", detail: "When off, nobody can create automations and none of them run.") {
                    Toggle("Enable automations", isOn: Binding(get: { s.enabled }, set: { on in Task { await ui.setSettings(app, enabled: on) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManageSettings)
                }
                SettingsRow(label: "Enabled for", detail: s.teams == nil ? "Every team, and the workspace itself." : "Only the selected teams. Workspace-level automations are off.",
                            last: s.teams == nil) {
                    Picker("", selection: Binding(get: { s.teams == nil ? "all" : "selected" },
                                                  set: { v in Task { await ui.setSettings(app, teams: v == "all" ? .some(nil) : .some(s.teams ?? [])) } })) {
                        Text("All teams").tag("all")
                        Text("Selected teams…").tag("selected")
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!s.canManageSettings || !s.enabled)
                }
                if let chosen = s.teams {
                    let teams = ws.allTeamsSorted.filter { $0.deletedAt == nil }
                    ForEach(Array(teams.enumerated()), id: \.element.id) { i, t in
                        SettingsRow(label: t.name, last: i == teams.count - 1) {
                            Toggle(t.name, isOn: Binding(get: { chosen.contains(t.id) }, set: { on in
                                let next = on ? chosen + [t.id] : chosen.filter { $0 != t.id }
                                Task { await ui.setSettings(app, teams: .some(next)) }
                            }))
                            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManageSettings)
                        }
                    }
                }
            }
            .id("access")
            SettingsSection(title: "Limits", detail: "Deleted automations don't count.") {
                SettingsRow(label: "Automations per team") { Text("\(s.limits.perTeam)").font(.inter(13)).foregroundStyle(Color.cText2) }
                SettingsRow(label: "Workspace-level automations") { Text("\(s.limits.workspace)").font(.inter(13)).foregroundStyle(Color.cText2) }
                SettingsRow(label: "Unpublished drafts per person") { Text("\(s.limits.draftsPerPerson)").font(.inter(13)).foregroundStyle(Color.cText2) }
                SettingsRow(label: "Name and description") { Text("\(s.limits.name) and \(s.limits.description) characters").font(.inter(13)).foregroundStyle(Color.cText2) }
                SettingsRow(label: "Conditions per automation", last: true) { Text("\(s.limits.conditions)").font(.inter(13)).foregroundStyle(Color.cText2) }
            }
            AutomationAccessSettings()  // repositories and trusted trigger sources (AutomationAccessSettings.swift)
            AutomationSlackSettingsSection()
        }
        .task { await ui.load(app) }
    }
}

// MARK: Team settings rows (MEM-12)

/// "Automation management" and "Agent skills management": all members or only team owners.
struct TeamAutomationRules: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let manages: Bool
    /// The second row closes the section.
    var last = false

    var body: some View {
        let ws = app.workspace
        ForEach([("automation_management", "Automation management", "Who can create, change and delete this team's automations."),
                 ("skill_management", "Agent skills management", "Who can create, change and delete this team's shared agent skills.")], id: \.0) { key, label, detail in
            SettingsRow(label: label, detail: detail, last: last && key == "skill_management") {
                Picker("", selection: Binding(get: { AutomationRules.teamRule(ws, team: team.id, key: key) },
                                              set: { ws.updateTeam(team.id, [key: .string($0)]) })) {
                    Text("All members").tag("members")
                    Text("Only team owners").tag("owners")
                }
                .labelsHidden().pickerStyle(.menu).fixedSize().disabled(!manages)
            }
        }
    }
}

// MARK: Settings › Automations › Slack (AUTO-22)

/// Per connected Slack workspace, the two switches that let the agent and automations work
/// through the Slack app. Slack triggers and the Slack connector need both.
struct AutomationSlackSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AutomationsUI.shared
        let s = ui.slack
        SettingsSection(title: "Slack", detail: s.workspaces.isEmpty ? "Connect Slack in Settings › Advanced › Other services first." : (s.canManage ? "Automations can be started by Slack messages and reactions, and post, react and send direct messages through the Slack app." : "Only admins change these.")) {
            if s.workspaces.isEmpty {
                SettingsRow(label: "No Slack workspace connected", last: true) { EmptyView() }
            }
            ForEach(Array(s.workspaces.enumerated()), id: \.element.id) { i, w in
                SettingsRow(label: "Enable the agent in Slack", detail: "\(w.title): the agent may read and post through the Slack app.") {
                    Toggle("Enable the agent in Slack", isOn: Binding(get: { w.agent }, set: { on in Task { await ui.setSlack(app, workspace: w.workspaceId, agent: on) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManage)
                }
                SettingsRow(label: "Allow automations", detail: "\(w.title): Slack triggers and the Slack connector. \(w.linked ? "Your Slack account is connected here." : "Connect your Slack account here to set up Slack automations.")", last: i == s.workspaces.count - 1) {
                    Toggle("Allow automations", isOn: Binding(get: { w.automations }, set: { on in Task { await ui.setSlack(app, workspace: w.workspaceId, automations: on) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canManage)
                }
            }
        }
        .id("slack")
    }
}
