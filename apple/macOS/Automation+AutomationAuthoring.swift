import Foundation
import TangentKit

/// Automation verbs for authoring automations (AutomationAuthoringViews.swift,
/// Shared/AutomationAuthoring.swift). They call the same model methods as the buttons and menus.
///
///   automation-chooser <workspace|KEY>        New automation (the button's code): the chooser for that place
///   automation-prompt <text>                  type into the chooser's prompt box
///   automation-draft                          Draft automation: id|trigger note, then the editor's fields
///   automation-templates                      what the chooser lists: kind|name|detail per card
///   automation-template-pick <name|key>       click a template card (a starter with questions shows them)
///   automation-template-answer <key>|<value>  answer a setup question
///   automation-template-create                Create draft (after the questions)
///   automation-template-edit <name>           a workspace template's "…" › Edit details…
///   automation-template-field <name|icon|description>|<value>   the details form's fields
///   automation-template-save                  Save details (editing) or Save template (Save as template)
///   automation-template-delete <name>         a workspace template's "…" › Delete
///   automation-save-template-open             the automation menu's Save as template… (on the open automation)
///   automation-duplicate                      the menu's Duplicate (on the open automation)
///   automation-move <workspace|KEY>           the menu's Move to › place
///   automation-versions                       the Versions button: number|by|trigger|current per version
///   automation-version-restore <n>            Restore version
///   automation-revoke                         the webhook's Revoke button
///   palette-open                              open the command menu (⌘K's code)
///   automation-selection-commands             the command menu's run-on-selection items for the selection
///   automation-failures                       my failed-run inbox items: sentence per row, newest first
///   automation-failure-open                   open the newest failed-run item in the inbox
///   automation-failure-history                its "Open run history" button
extension Automation {
    func automationAuthoringVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = AutomationsUI.shared
        let au = AutomationAuthoringUI.shared
        let f = arg.components(separatedBy: "|")
        func current() -> AutomationRecord? { ui.editingId.flatMap(ws.automation) }
        func place(_ key: String) -> AutomationPlace? {
            if key.lowercased() == "workspace" { return AutomationPlace(teamId: nil, title: "Workspace") }
            guard let t = ws.teams.values.first(where: { $0.key.lowercased() == key.lowercased() }) else { return nil }
            return AutomationPlace(teamId: t.id, title: t.name)
        }
        func settled() async -> String {
            try? await Task.sleep(for: .milliseconds(700))
            if let e = ws.lastError { return "refused-by-server \(e)" }
            if let e = au.error ?? ui.error { return "error \(e)" }
            return "ok"
        }
        func editorLine() -> String {
            guard let a = current() else { return "no automation open" }
            return "\(a.name)|\(AutomationRules.placeTitle(ws, a))|\(a.status)|\(ui.draft.trigger.summary)|owner \(a.ownerId.flatMap { ws.users[$0]?.name } ?? "-")"
        }
        switch command {
        case "automation-chooser":
            guard let p = place(arg) else { return "error unknown place" }
            await ui.load(app)
            app.go(.automations(p.teamId))
            await au.openChooser(app, place: p)
            return au.error.map { "error \($0)" } ?? "ok \(au.templates.workspace.count) workspace, \(au.templates.builtin.count) built-in templates"
        case "automation-prompt":
            au.prompt = arg.replacingOccurrences(of: "\\n", with: "\n")
            return "ok"
        case "automation-draft":
            guard let id = await au.draftFromPrompt(app) else { return "error \(au.error ?? "failed")" }
            try? await Task.sleep(for: .milliseconds(300))
            return "ok \(id)|note \(au.triggerNote ?? "-")\n\(editorLine())\ninstructions|\(ui.draft.instructions.replacingOccurrences(of: "\n", with: "\\n"))"
        case "automation-templates":
            await au.loadTemplates(app)
            let wsT = au.templates.workspace.map { "workspace|\($0.icon ?? "")|\($0.name)|\($0.subtitle)" }
            let built = au.templates.builtin.map { "built-in|\($0.key)|\($0.name)|\($0.available ? "\($0.questions.count) questions" : "unavailable: \($0.unavailableReason ?? "")")" }
            return (wsT + built + ["can-manage|\(au.templates.canManage)"]).joined(separator: "\n")
        case "automation-template-pick":
            if let s = au.templates.builtin.first(where: { $0.key == arg || $0.name.lowercased() == arg.lowercased() }) {
                await au.pick(app, starter: s)
                if let open = au.setupStarter {
                    return "ok questions\n" + open.questions.map { q in "\(q.key)|\(q.prompt)|\(q.choices.map(\.value).joined(separator: ","))|answer \(au.answers[q.key] ?? "-")" }.joined(separator: "\n")
                }
                return await settled() + "\n" + editorLine()
            }
            guard let t = au.templates.workspace.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template named \(arg)" }
            guard await au.useTemplate(app, key: t.id) != nil else { return "error \(au.error ?? "failed")" }
            try? await Task.sleep(for: .milliseconds(300))
            return "ok\n\(editorLine())"
        case "automation-template-answer":
            guard f.count == 2, au.setupStarter != nil else { return "error usage: automation-template-answer <key>|<value> (pick a template first)" }
            au.answers[f[0]] = f[1]
            return "ok"
        case "automation-template-create":
            guard let s = au.setupStarter else { return "error no template questions open" }
            guard await au.useTemplate(app, key: s.key, answers: au.answers) != nil else { return "error \(au.error ?? "failed")" }
            try? await Task.sleep(for: .milliseconds(300))
            return "ok\n\(editorLine())\ninstructions|\(ui.draft.instructions.replacingOccurrences(of: "\n", with: "\\n"))"
        case "automation-template-edit":
            guard let t = au.templates.workspace.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template named \(arg)" }
            au.beginEdit(t)
            return "ok"
        case "automation-template-field":
            guard f.count >= 2 else { return "error usage: automation-template-field <name|icon|description>|<value>" }
            let v = f.dropFirst().joined(separator: "|")
            switch f[0] {
            case "name": au.templateName = v
            case "icon": au.templateIcon = v
            case "description": au.templateDescription = v
            default: return "error unknown field"
            }
            return "ok"
        case "automation-template-save":
            if au.editingTemplate != nil {
                return await au.saveTemplateDetails(app) ? "ok" : "error \(au.error ?? "failed")"
            }
            guard au.savingTemplateFrom != nil else { return "error no template form open" }
            return await au.saveAsTemplate(app) ? "ok" : "error \(au.error ?? "failed")"
        case "automation-template-delete":
            guard let t = au.templates.workspace.first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error no template named \(arg)" }
            return await au.deleteTemplate(app, t.id) ? "ok" : "error \(au.error ?? "failed")"
        case "automation-save-template-open":
            guard let a = current() else { return "error open an automation first" }
            guard AutomationAuthoringRules.templateEligible(a) else { return "error not offered: webhook and pull request automations can't be templates" }
            guard AutomationAuthoringRules.mayManageTemplates(ws, permissions: app.memberAdmin.permissions) else { return "error not offered: your role can't manage templates" }
            au.beginSaveAsTemplate(a)
            return "ok"
        case "automation-duplicate":
            guard let a = current() else { return "error open an automation first" }
            guard await au.duplicate(app, a.id) != nil else { return "error \(au.error ?? "failed")" }
            try? await Task.sleep(for: .milliseconds(300))
            return "ok\n\(editorLine())"
        case "automation-move":
            guard let a = current() else { return "error open an automation first" }
            guard let p = place(arg) else { return "error unknown place" }
            let places = AutomationRules.places(ws, settings: ui.settings, permissions: app.memberAdmin.permissions)
            guard AutomationAuthoringRules.moveTargets(ws, automation: a, places: places).contains(where: { $0.teamId == p.teamId }) else {
                return "error not offered: \(p.title) isn't a place this automation can move to"
            }
            await au.move(app, a.id, to: p.teamId)
            return "notice=\(ui.notice ?? "-") error=\(ui.error ?? "-")\n" + editorLine()
        case "automation-versions":
            guard let a = current() else { return "error open an automation first" }
            if !au.showsVersions(of: a.id) { await au.toggleVersions(app, a.id) } else { await au.loadVersions(app, a.id) }
            return (["ok \(au.versions.count) versions"] + au.versions.map { v in
                "\(v.number)|\(v.publishedBy.flatMap { ws.users[$0]?.name } ?? "-")|\(v.trigger.summary)|\(v.instructions.prefix(60))\(v.number == AutomationVersion.current(in: au.versions) ? "|current" : "")"
            }).joined(separator: "\n")
        case "automation-version-restore":
            guard let n = Int(arg), let v = au.versions.first(where: { $0.number == n }) else { return "error no version \(arg) (open automation-versions first)" }
            au.restore(v)
            return "ok dirty \(ui.dirty(ws))|instructions \(ui.draft.instructions.prefix(80))"
        case "automation-revoke":
            guard let a = current() else { return "error open an automation first" }
            await au.revokeSecret(app, a.id)
            return au.error.map { "error \($0)" } ?? "ok revoked \(ui.webhook?.revoked ?? false)"
        case "palette-open":
            app.palette = .commands
            return "ok"
        case "automation-selection-commands":
            let items = CommandPalette.automationSelectionCommands(app, app.targetIssueIds)
            return (["\(items.count) items for \(app.targetIssueIds.count) issues"] + items.map(\.title)).joined(separator: "\n")
        case "automation-failures":
            let list = ws.notifications.values.filter { $0.kind == .automationRunFailed && $0.deletedAt == nil }.sorted { $0.createdAt > $1.createdAt }
            return (["\(list.count) failed-run items"] + list.map { "\($0.isUnread ? "*" : " ")|\($0.kind.title)|\($0.sentence(in: ws))" }).joined(separator: "\n")
        case "automation-failure-open":
            guard let n = ws.notifications.values.filter({ $0.kind == .automationRunFailed && $0.deletedAt == nil }).max(by: { $0.createdAt < $1.createdAt }) else { return "error no failed-run notification" }
            app.go(.inbox); app.openNotification(n.id)
            return "ok \(n.sentence(in: ws))"
        case "automation-failure-history":
            guard let id = app.inboxSelection, let n = ws.notifications[id], n.kind == .automationRunFailed, let a = n.data["automation_id"]?.string else { return "error open a failed-run notification first" }
            AutomationFailureDetail.openRun(app, automation: a, run: n.data["run_id"]?.string)
            try? await Task.sleep(for: .milliseconds(300))
            return "ok selected run \(ui.selectedRun ?? "-")"
        default:
            return nil
        }
    }
}
