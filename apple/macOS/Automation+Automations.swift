import Foundation
import TangentKit

/// Automation verbs for automations (AutomationViews.swift, Shared/AutomationSettings.swift).
/// They call the same model methods as the buttons, menus and fields.
///
///   automations [KEY]                         open the list: the workspace's, or one team's tab
///   automations-tab active|drafts|deleted     the list's tabs
///   automations-state                         name|place|status|trigger|last line per row of the list on screen
///   automations-settings                      open Settings › Automations
///   automations-switch on|off                 the workspace switch (admins)
///   automations-teams all|KEY,KEY             enabled for every team or only these
///   automation-places                         what the New automation menu offers
///   automation-new <workspace|KEY>|<name>     New automation (the button's code): a draft, opened in the editor
///   automation-open <name>                    open an automation
///   automation-set <field>|<value>            name, description, instructions (\n for new lines), access read|write, teams all|KEY,KEY
///   automation-trigger <json>                 the editor's trigger, in the server's shape; @label:Name, @user:Name, @team:KEY become ids
///   automation-run-cancel                        Cancel run on the selected run (queued, running, paused, needs approval)
///   automation-save [publish] [take|keep|cancel]   Save, or Create automation for a draft; on someone else's
///                                             automation it answers "confirm …" until told take (make it mine),
///                                             keep (admins: keep the owner) or cancel
///   automation-tab editor|history
///   automation-scroll access                  bring the editor's Capabilities & access section into view
///   automation-target <TNG-12>                the item Run now and Dry run use
///   automation-run / automation-dry-run       the buttons
///   automation-wait-run [ms]                  wait until the selected run finishes
///   automation-run-select <n>                 select the n-th run in the history (1 = newest)
///   automation-ask <text>                     Ask about this run (opens the agent chat)
///   automation-toggle <name>|on|off           the list menu's Turn on / Turn off
///   automation-delete <name> / automation-restore <name>
///   automation-webhook [rotate]               Show URL and secret: url|secret
///   automation-editor-state                   the editor's fields
///   automation-runs                           status|trigger|item|summary|dry per run, newest first
///   team-automation-rule KEY|<automation_management|skill_management>|<members|owners>
///   automations-slack                         Settings › Automations › Slack: workspace|agent|automations|linked per row
///   automations-slack-set <ws id>|agent|automations|on|off   flip one switch (admins), then bring the section into view
///   automation-slack-channels                 load the channel picker for the draft's Slack workspace: id|name per channel
///   automation-slack-connector <ws id>|off    the editor's Slack connector picker
extension Automation {
    func automationsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = AutomationsUI.shared
        let f = arg.components(separatedBy: "|")
        func team(_ key: String) -> Team? { ws.teams.values.first { $0.key.lowercased() == key.lowercased() } }
        func named(_ name: String) -> AutomationRecord? { ws.automations.first { $0.name.lowercased() == name.lowercased() } }
        func current() -> AutomationRecord? { ui.editingId.flatMap(ws.automation) }
        func settled() async -> String {
            try? await Task.sleep(for: .milliseconds(600))
            if let e = ws.lastError { return "refused-by-server \(e)" }
            if let e = ui.error { return "error \(e)" }
            return "ok"
        }
        func row(_ a: AutomationRecord) -> String {
            "\(a.name)|\(AutomationRules.placeTitle(ws, a))|\(a.status)|\(a.trigger.summary)|runs \(a.runCount)\(a.nextRunAt.map { "|next \(ISO8601DateFormatter().string(from: $0))" } ?? "")"
        }
        func runLine(_ r: AutomationRun) -> String {
            "\(r.status)|\(r.triggerLabel)|\(r.item ?? "-")|\(r.hasDetails ? r.summaryLine : "details hidden")\(r.dryRun ? "|dry run" : "")\(r.redacted ? "|redacted" : "")"
        }
        switch command {
        case "automations":
            await ui.load(app)
            if arg.isEmpty { app.go(.automations(nil)) } else {
                guard let t = team(arg) else { return "error unknown team" }
                app.go(.automations(t.id))
            }
            try? await Task.sleep(for: .milliseconds(300))
            return "ok \(AutomationRules.list(ws, team: app.destination.teamId, tab: ui.tab).count) automations"
        case "automations-tab":
            guard let t = AutomationsTab(rawValue: arg) else { return "error usage: automations-tab active|drafts|deleted" }
            ui.tab = t
            return "ok"
        case "automations-state":
            let team: String? = if case .automations(let t) = app.destination { t } else { nil }
            let list = AutomationRules.list(ws, team: team, tab: ui.tab)
            return (["\(ui.tab.title)|\(list.count)"] + list.map(row)).joined(separator: "\n")
        case "automations-settings":
            app.go(.settings(.automations))
            await ui.load(app)
            return "ok enabled \(ui.settings.enabled) teams \(ui.settings.teams.map { $0.compactMap { ws.teams[$0]?.key }.joined(separator: ",") } ?? "all")"
        case "automations-switch":
            await ui.setSettings(app, enabled: arg == "on")
            return ui.error.map { "error \($0)" } ?? "ok enabled \(ui.settings.enabled)"
        case "automations-teams":
            let keys = arg == "all" ? nil : arg.split(separator: ",").compactMap { team(String($0))?.id }
            await ui.setSettings(app, teams: .some(keys))
            return ui.error.map { "error \($0)" } ?? "ok teams \(ui.settings.teams?.count.description ?? "all")"
        case "automation-places":
            await ui.load(app)
            return AutomationRules.places(ws, settings: ui.settings, permissions: app.memberAdmin.permissions).map(\.title).joined(separator: "\n")
        case "automation-new":
            guard f.count == 2 else { return "error usage: automation-new <workspace|KEY>|<name>" }
            await ui.load(app)
            let places = AutomationRules.places(ws, settings: ui.settings, permissions: app.memberAdmin.permissions)
            let teamId: String? = f[0] == "workspace" ? nil : team(f[0])?.id
            guard let place = places.first(where: { $0.teamId == teamId }) else { return "error you can't add automations there" }
            ws.lastError = nil
            let id = ui.create(app, place: place, name: f[1])
            ui.draft.name = f[1]
            let s = await settled()
            return s == "ok" ? "ok \(id)" : s
        case "automation-open":
            guard let a = named(arg) else { return "error no automation named \(arg)" }
            app.go(.automation(a.id))
            ui.edit(a.id, ws)
            try? await Task.sleep(for: .milliseconds(200))
            return "ok"
        case "automation-set":
            guard f.count >= 2 else { return "error usage: automation-set <field>|<value>" }
            let value = f.dropFirst().joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n")
            switch f[0] {
            case "name": ui.draft.name = value
            case "description": ui.draft.description = value
            case "instructions": ui.draft.instructions = value
            case "access": ui.draft.write = value != "read"
            case "teams": ui.draft.accessTeams = value == "all" ? nil : value.split(separator: ",").compactMap { team(String($0))?.id }
            default: return "error unknown field"
            }
            return "ok"
        case "automation-trigger":
            var text = arg
            let pattern = try! NSRegularExpression(pattern: "@(label|user|team):([^\"]+)")
            for m in pattern.matches(in: arg, range: NSRange(arg.startIndex..., in: arg)).reversed() {
                guard let r = Range(m.range, in: arg), let kr = Range(m.range(at: 1), in: arg), let nr = Range(m.range(at: 2), in: arg) else { continue }
                let name = String(arg[nr])
                let id: String? = switch arg[kr] {
                case "label": ws.labels.values.first { $0.name.lowercased() == name.lowercased() }?.id
                case "user": ws.users.values.first { $0.name.lowercased() == name.lowercased() }?.id
                default: team(name)?.id
                }
                guard let id else { return "error unknown \(arg[kr]) \(name)" }
                text.replaceSubrange(Range(m.range, in: text) ?? r, with: id)
            }
            guard let data = text.data(using: .utf8), let json = try? JSONDecoder().decode(JSON.self, from: data) else { return "error bad JSON" }
            ui.draft.trigger = AutomationTrigger(json)
            return "ok \(ui.draft.trigger.summary(channelName: { id in ui.slackChannels[ui.draft.trigger.slackWorkspace]?.first { $0.id == id }?.name }))"
        case "automation-save":
            // The Save button: asks first when saving makes someone else's automation mine.
            let words = Set(arg.split(separator: " ").map(String.init))
            ws.lastError = nil
            ui.requestSave(app, publish: words.contains("publish"))
            if let q = ui.ownershipQuestion {
                if words.contains("take") { ui.answerOwnership(app, save: true) }
                else if words.contains("keep") { guard q.keepOwnerLabel != nil else { return "error only admins keep the owner" }; ui.answerOwnership(app, save: true, keepOwner: true) }
                else if words.contains("cancel") { ui.answerOwnership(app, save: false); return "ok cancelled" }
                else { return "confirm \(q.message)\(q.keepOwnerLabel.map { " | \($0)" } ?? "")" }
            }
            let result = await settled()
            guard result == "ok", let a = current() else { return result }
            return "ok \(ui.noticeText(ws, a) ?? "") owner=\(a.ownerId.flatMap { ws.users[$0]?.name } ?? "-")"
        case "automation-tab":
            guard let t = AutomationPageTab(rawValue: arg) else { return "error usage: automation-tab editor|history" }
            ui.pageTab = t
            return "ok"
        case "automation-scroll":
            ui.pageTab = .editor
            ui.scrollTarget = arg
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        case "automation-target":
            ui.target = arg
            return "ok"
        case "automation-run", "automation-dry-run":
            guard let a = current() else { return "error open an automation first" }
            let id = await ui.run(app, a.id, dry: command == "automation-dry-run")
            return id.map { "ok \($0)" } ?? "error \(ui.error ?? "failed")"
        case "automation-wait-run":
            let limit = Int(arg) ?? 20000
            var waited = 0
            while waited < limit {
                if let r = ui.selectedRun.flatMap({ id in ws.automationRuns.first { $0.id == id } }), r.finished { return "ok \(runLine(r))" }
                try? await Task.sleep(for: .milliseconds(100))
                waited += 100
            }
            return "error the run didn't finish in \(limit) ms"
        case "automation-run-select":
            guard let a = current(), let n = Int(arg) else { return "error usage: automation-run-select <n>" }
            let runs = AutomationRules.runs(ws, of: a.id)
            guard runs.indices.contains(n - 1) else { return "error no run \(n)" }
            ui.pageTab = .history
            ui.selectedRun = runs[n - 1].id
            return "ok \(runLine(runs[n - 1]))"
        case "automation-ask":
            guard let a = current(), let run = ui.selectedRun ?? AutomationRules.runs(ws, of: a.id).first?.id else { return "error no run" }
            ui.followUp = arg
            let chat = await ui.ask(app, run: run)
            return chat.map { "ok chat \($0)" } ?? "error \(ui.error ?? "failed")"
        case "automation-toggle":
            guard f.count == 2, let a = named(f[0]) else { return "error usage: automation-toggle <name>|on|off" }
            ws.lastError = nil
            ws.setAutomationEnabled(a.id, f[1] == "on")
            return await settled()
        case "automation-delete", "automation-restore":
            guard let a = named(arg) else { return "error no automation named \(arg)" }
            ws.lastError = nil
            if command == "automation-delete" { ws.deleteAutomation(a.id) } else { ws.restoreAutomation(a.id) }
            return await settled()
        case "automation-webhook":
            guard let a = current() else { return "error open an automation first" }
            await ui.loadWebhook(app, a.id, rotate: arg == "rotate")
            return ui.webhook.map { "ok \($0.url)|\($0.secret)" } ?? "error \(ui.error ?? "failed")"
        case "automation-editor-state":
            guard let a = current() else { return "error open an automation first" }
            let d = ui.draft
            return [
                "id|\(a.id)", "name|\(d.name)", "place|\(AutomationRules.placeTitle(ws, a))", "status|\(a.status)", "trigger|\(d.trigger.summary(channelName: { id in ui.slackChannels[d.trigger.slackWorkspace]?.first { $0.id == id }?.name }))",
                "instructions|\(d.instructions.replacingOccurrences(of: "\n", with: "\\n"))", "access|\(d.write ? "read & write" : "read only")",
                "owner|\(a.ownerId.flatMap { ws.users[$0]?.name } ?? "-")", "moved|\(AutomationOwnership.transferNote(ws, automation: a, relative: { _ in "" }) ?? "-")",
                "slack|\(d.capabilities.slack ?? "-")", "trigger_json|\(String(data: (try? JSONEncoder().encode(d.trigger.json)) ?? Data(), encoding: .utf8) ?? "-")",
                "dirty|\(ui.dirty(ws))", "problem|\(AutomationRules.publishProblem(name: d.name, description: d.description, instructions: d.instructions, trigger: d.trigger) ?? "-")",
            ].joined(separator: "\n")
        case "automation-run-cancel":
            // What the run details' Cancel run button does; refused when the button isn't shown.
            guard let id = ui.selectedRun, let r = ws.automationRuns.first(where: { $0.id == id }) else { return "error no run selected" }
            guard r.cancellable else { return "error \(r.status) runs have no Cancel run" }
            await ui.cancel(app, run: id)
            try? await Task.sleep(for: .milliseconds(600))
            return ws.automationRuns.first(where: { $0.id == id }).map { "ok \(runLine($0))" } ?? "error the run is gone"
        case "automation-runs":
            guard let a = current() else { return "error open an automation first" }
            return AutomationRules.runs(ws, of: a.id).map(runLine).joined(separator: "\n")
        case "automations-slack":
            await ui.load(app)
            return (["can_manage|\(ui.slack.canManage)"] + ui.slack.workspaces.map { "\($0.title)|agent \($0.agent)|automations \($0.automations)|linked \($0.linked)" }).joined(separator: "\n")
        case "automations-slack-set":
            guard f.count == 3, ["agent", "automations"].contains(f[1]), ["on", "off"].contains(f[2]) else { return "error usage: automations-slack-set <ws id>|agent|automations|on|off" }
            let on = f[2] == "on"
            await ui.setSlack(app, workspace: f[0], agent: f[1] == "agent" ? on : nil, automations: f[1] == "automations" ? on : nil)
            app.go(.settings(.automations))
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "slack"
            return ui.error.map { "error \($0)" } ?? "ok " + ui.slack.workspaces.map { "\($0.title) agent=\($0.agent) automations=\($0.automations)" }.joined(separator: "; ")
        case "automation-slack-channels":
            await ui.loadSlackChannels(app, workspace: ui.draft.trigger.slackWorkspace)
            if let e = ui.error { return "error \(e)" }
            return (ui.slackChannels[ui.draft.trigger.slackWorkspace] ?? []).map { "\($0.id)|\($0.name)\($0.private == true ? "|private" : "")" }.joined(separator: "\n")
        case "automation-slack-connector":
            ui.draft.capabilities.slack = arg == "off" || arg.isEmpty ? nil : arg
            return "ok slack=\(ui.draft.capabilities.slack ?? "off")"
        case "team-automation-rule":
            guard f.count == 3, let t = team(f[0]), ["automation_management", "skill_management"].contains(f[1]) else {
                return "error usage: team-automation-rule KEY|<automation_management|skill_management>|<members|owners>"
            }
            ws.lastError = nil
            ws.updateTeam(t.id, [f[1]: .string(f[2])])
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "membership"
            return await settled()
        default:
            return nil
        }
    }
}
