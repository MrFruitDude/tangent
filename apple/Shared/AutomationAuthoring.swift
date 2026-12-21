import SwiftUI
import TangentKit

// Authoring state every surface shares (the Mac views are in macOS/AutomationAuthoringViews.swift):
// the New automation chooser (draft from a prompt, AUTO-04; templates, AUTO-05 and AUTO-08..10),
// duplicate and move (AUTO-07), published versions (AUTO-28), runs on a selection (AUTO-50) and
// revoking a webhook secret (AUTO-18).

@MainActor @Observable
final class AutomationAuthoringUI {
    static let shared = AutomationAuthoringUI()

    /// The New automation chooser, open for this place.
    var chooserPlace: AutomationPlace?
    var prompt = ""
    var drafting = false
    var templates = AutomationTemplates()
    /// The starter whose setup questions are showing, and the answers so far.
    var setupStarter: AutomationStarter?
    var answers: [String: String] = [:]
    /// The workspace template whose details are being edited (AUTO-09), and the fields.
    var editingTemplate: AutomationWorkspaceTemplate?
    var templateName = ""
    var templateIcon = ""
    var templateDescription = ""
    /// Save as template (AUTO-08): the automation, and the form's fields above.
    var savingTemplateFrom: String?
    /// Why a draft's proposed trigger was left out, shown in its editor once.
    var triggerNote: String?
    /// Published versions of the automation in the editor (AUTO-28).
    var versionsOpen = false
    var versions: [AutomationVersion] = []
    /// The automation `versions` belong to: the panel shows only beside that one.
    var versionsFor: String?
    var error: String?
    var notice: String?

    func reset() {
        chooserPlace = nil; prompt = ""; drafting = false; templates = AutomationTemplates(); setupStarter = nil; answers = [:]
        editingTemplate = nil; savingTemplateFrom = nil; triggerNote = nil; versionsOpen = false; versions = []; versionsFor = nil; error = nil; notice = nil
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

    // MARK: New automation

    /// New automation: the chooser for `place` (a prompt, templates, or start from scratch).
    func openChooser(_ app: AppModel, place: AutomationPlace) async {
        chooserPlace = place
        prompt = ""; setupStarter = nil; answers = [:]; editingTemplate = nil; error = nil
        await loadTemplates(app)
    }

    func loadTemplates(_ app: AppModel) async {
        _ = await call(app, "Couldn't load templates") { c in templates = try await AutomationAuthoringAPI.templates(c) }
    }

    /// Open a draft the server just made, in the editor.
    private func openDraft(_ app: AppModel, _ id: String) async {
        chooserPlace = nil
        setupStarter = nil
        for _ in 0..<40 where app.workspace.automation(id) == nil { try? await Task.sleep(for: .milliseconds(50)) }
        let ui = AutomationsUI.shared
        ui.editingId = nil
        ui.pageTab = .editor
        app.go(.automation(id))
        ui.edit(id, app.workspace)
    }

    /// Draft from the prompt (AUTO-04): instructions and a proposed trigger, for review.
    @discardableResult
    func draftFromPrompt(_ app: AppModel) async -> String? {
        guard let place = chooserPlace else { return nil }
        let text = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { error = "Describe what the automation should do."; return nil }
        drafting = true
        defer { drafting = false }
        var made: (id: String, triggerNote: String?)?
        guard await call(app, "Couldn't draft the automation", { c in made = try await AutomationAuthoringAPI.draft(c, prompt: text, teamId: place.teamId) }), let made else { return nil }
        await openDraft(app, made.id)
        triggerNote = made.triggerNote
        AutomationsUI.shared.notice = "Drafted from your description. Review the trigger and instructions, then create the automation."
        return made.id
    }

    /// Pick a template: a starter with questions shows them first; anything else makes the draft.
    func pick(_ app: AppModel, starter: AutomationStarter) async {
        if starter.questions.isEmpty { await useTemplate(app, key: starter.key); return }
        setupStarter = starter
        answers = starter.defaultAnswers
        if starter.key == "fix_bugs" {
            let labels = bugLabels(app.workspace)
            if let bug = labels.first(where: { $0.name.lowercased() == "bug" }) { answers["label"] = bug.id }
            await AutomationsUI.shared.load(app)
        }
    }

    func bugLabels(_ ws: Workspace) -> [TangentKit.Label] {
        let team = chooserPlace?.teamId
        return ws.labels.values.filter {
            !$0.isGroup && $0.archivedAt == nil && ($0.teamId == nil || $0.teamId == team)
        }.sorted { ($0.teamId == nil ? 1 : 0, $0.name, $0.id) < ($1.teamId == nil ? 1 : 0, $1.name, $1.id) }
    }

    @discardableResult
    func useTemplate(_ app: AppModel, key: String, answers: [String: String] = [:]) async -> String? {
        guard let place = chooserPlace else { return nil }
        var id: String?
        guard await call(app, "Couldn't use the template", { c in id = try await AutomationAuthoringAPI.fromTemplate(c, template: key, teamId: place.teamId, answers: answers) }), let id else { return nil }
        await openDraft(app, id)
        triggerNote = nil
        AutomationsUI.shared.notice = "Draft made from the template. Review it, then create the automation."
        return id
    }

    /// "Start from scratch": a blank draft (the editor, AUTO-06).
    func startFromScratch(_ app: AppModel) {
        guard let place = chooserPlace else { return }
        chooserPlace = nil
        AutomationsUI.shared.create(app, place: place)
    }

    // MARK: Workspace templates (AUTO-08, AUTO-09)

    func beginSaveAsTemplate(_ a: AutomationRecord) {
        savingTemplateFrom = a.id
        templateName = a.name; templateIcon = ""; templateDescription = a.description
        error = nil
    }

    @discardableResult
    func saveAsTemplate(_ app: AppModel) async -> Bool {
        guard let id = savingTemplateFrom else { return false }
        let ok = await call(app, "Couldn't save the template") { c in
            _ = try await AutomationAuthoringAPI.saveAsTemplate(c, automation: id, name: templateName, icon: templateIcon, description: templateDescription)
        }
        if ok { savingTemplateFrom = nil; AutomationsUI.shared.notice = "Saved as a workspace template. Find it under New automation." }
        return ok
    }

    func beginEdit(_ t: AutomationWorkspaceTemplate) {
        editingTemplate = t
        templateName = t.name; templateIcon = t.icon ?? ""; templateDescription = t.description
        setupStarter = nil
    }

    @discardableResult
    func saveTemplateDetails(_ app: AppModel) async -> Bool {
        guard let t = editingTemplate else { return false }
        let ok = await call(app, "Couldn't save the template") { c in
            _ = try await AutomationAuthoringAPI.editTemplate(c, id: t.id, name: templateName, icon: templateIcon, description: templateDescription)
        }
        if ok { editingTemplate = nil; await loadTemplates(app) }
        return ok
    }

    @discardableResult
    func deleteTemplate(_ app: AppModel, _ id: String) async -> Bool {
        let ok = await call(app, "Couldn't delete the template") { c in try await AutomationAuthoringAPI.deleteTemplate(c, id: id) }
        if ok { editingTemplate = nil; await loadTemplates(app) }
        return ok
    }

    // MARK: Duplicate and move (AUTO-07)

    @discardableResult
    func duplicate(_ app: AppModel, _ id: String) async -> String? {
        var copy: String?
        guard await call(app, "Couldn't duplicate the automation", { c in copy = try await AutomationAuthoringAPI.duplicate(c, automation: id) }), let copy else { return nil }
        await openDraft(app, copy)
        AutomationsUI.shared.notice = "Duplicated as a draft. It's yours; create it when it looks right."
        return copy
    }

    /// Move to the workspace (nil) or a team: a `team_id` update the server checks. "Moved to …"
    /// shows only once the server has taken it; a refusal shows instead (and the sync puts the
    /// automation back).
    func move(_ app: AppModel, _ id: String, to team: String?) async {
        let ws = app.workspace
        let ui = AutomationsUI.shared
        ws.lastError = nil
        ui.notice = nil; ui.error = nil
        let place = team.flatMap { ws.teams[$0]?.name } ?? "the workspace"
        ws.updateAutomation(id, ["team_id": .from(team)])
        // The change leaves the outbox when the server accepts or refuses it (up to 10 s here).
        for _ in 0..<100 where ws.isPending(AutomationRecord.entity, id) { try? await Task.sleep(for: .milliseconds(100)) }
        switch AutomationAuthoringRules.moveOutcome(pending: ws.isPending(AutomationRecord.entity, id), error: ws.lastError, place: place) {
        case .moved(let text), .waiting(let text): ui.notice = text
        case .refused(let text): ui.error = text
        }
    }

    // MARK: Versions (AUTO-28)

    func toggleVersions(_ app: AppModel, _ id: String) async {
        if showsVersions(of: id) { versionsOpen = false; return }
        versionsOpen = true
        await loadVersions(app, id)
    }

    func loadVersions(_ app: AppModel, _ id: String) async {
        if versionsFor != id { versions = [] }
        versionsFor = id
        _ = await call(app, "Couldn't load versions") { c in versions = try await AutomationAuthoringAPI.versions(c, automation: id) }
    }

    /// Whether the versions panel shows beside `id`.
    func showsVersions(of id: String) -> Bool { versionsOpen && versionsFor == id }

    /// Restore a version into the editor: it replaces unsaved changes; Save applies it.
    func restore(_ v: AutomationVersion) {
        let ui = AutomationsUI.shared
        ui.draft.name = v.name
        ui.draft.description = v.description
        ui.draft.trigger = v.trigger
        ui.draft.instructions = v.instructions
        ui.draft.write = v.write
        ui.draft.accessTeams = v.accessTeams
        ui.pageTab = .editor
        ui.notice = "Version \(v.number) is in the editor. Review it, then Save to make it the current version."
        versionsOpen = false
    }

    // MARK: Selection (AUTO-50)

    /// Run `id` once per issue in the selection, then show its run history.
    @discardableResult
    func runOnSelection(_ app: AppModel, _ id: String, issues: [String]) async -> [String] {
        var runs: [String] = []
        guard await call(app, "Couldn't run the automation", { c in runs = try await AutomationAuthoringAPI.runOnSelection(c, automation: id, issues: issues) }) else {
            AutomationsUI.shared.error = error
            return []
        }
        let ui = AutomationsUI.shared
        ui.editingId = nil
        app.go(.automation(id))
        ui.edit(id, app.workspace)
        ui.pageTab = .history
        ui.selectedRun = runs.first
        ui.notice = "Started \(runs.count == 1 ? "1 run" : "\(runs.count) runs"), one per selected issue."
        return runs
    }

    // MARK: Webhook secret (AUTO-18)

    func revokeSecret(_ app: AppModel, _ id: String) async {
        _ = await call(app, "Couldn't revoke the secret") { c in AutomationsUI.shared.webhook = try await AutomationAuthoringAPI.revokeSecret(c, automation: id) }
    }
}

extension CommandPalette {
    /// "Run automation “X” on 3 issues", for the selection (AUTO-50).
    static func automationSelectionCommands(_ app: AppModel, _ targets: [String]) -> [Item] {
        guard targets.count > 1 || !app.selection.isEmpty else { return [] }
        // Past the server's limit nothing is offered; one line says why (it runs nothing).
        let limit = AutomationAuthoringRules.maxSelection
        if targets.count > limit {
            guard !AutomationAuthoringRules.runnableOnSelection(app.workspace, issueIds: Array(targets.prefix(limit)), permissions: app.memberAdmin.permissions).isEmpty else { return [] }
            return [Item(id: "run-automation-limit", title: "Run automation: select \(limit) issues or fewer (\(targets.count) selected)",
                         icon: AnyView(Glyph(name: "zap", size: 13).foregroundStyle(Color.cText3).frame(width: 16))) { false }]
        }
        return AutomationAuthoringRules.runnableOnSelection(app.workspace, issueIds: targets, permissions: app.memberAdmin.permissions).map { a in
            Item(id: "run-automation-\(a.id)", title: AutomationAuthoringRules.selectionTitle(a, count: targets.count),
                 icon: AnyView(Glyph(name: "zap", size: 13).foregroundStyle(Color.cText2).frame(width: 16))) {
                Task { await AutomationAuthoringUI.shared.runOnSelection(app, a.id, issues: targets) }
                return true
            }
        }
    }
}

/// The inbox's detail for a failed run (AUTO-27): what failed and why, the run in its history, and
/// asking the agent about it.
struct AutomationFailureDetail: View {
    @Environment(AppModel.self) private var app
    let notification: InboxNotification

    var body: some View {
        let d = notification.data
        let id = d["automation_id"]?.string
        let run = d["run_id"]?.string
        let automation = id.flatMap { app.workspace.automation($0) }
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "zap", size: 16).foregroundStyle(Color.red)
                Text("Automation run failed").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
            }
            .padding(.bottom, 10)
            Text(automation?.name ?? d["automation_name"]?.string ?? "Automation").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
            Text([d["trigger"]?.string, d["item"]?.string.flatMap { $0.isEmpty ? nil : $0 }, DateText.relative(notification.createdAt)].compactMap { $0 }.joined(separator: " · "))
                .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4).padding(.bottom, 18)
            VStack(alignment: .leading, spacing: 6) {
                Text("Error").font(.inter(12, .semibold)).foregroundStyle(Color.cText2)
                Text(d["error"]?.string ?? "No details.").font(.system(size: 12.5, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(14).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            Text("Common causes: the owner lost access to something the automation uses, the AI provider refused or was unreachable, or a spend limit was reached. The run history shows each step; you can ask the agent about the run there.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 14).padding(.bottom, 16)
            if let id, automation != nil {
                HStack(spacing: 8) {
                    BarButton(title: "Open run history", glyph: "history", prominent: true) { AutomationFailureDetail.openRun(app, automation: id, run: run) }
                }
            } else {
                Text("You can no longer see this automation.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
            Spacer()
        }
        .padding(.horizontal, 32).padding(.vertical, 28)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    /// The automation's run history with the failed run selected.
    static func openRun(_ app: AppModel, automation id: String, run: String?) {
        let ui = AutomationsUI.shared
        ui.editingId = nil
        app.go(.automation(id))
        ui.edit(id, app.workspace)
        ui.pageTab = .history
        ui.selectedRun = run
    }
}
