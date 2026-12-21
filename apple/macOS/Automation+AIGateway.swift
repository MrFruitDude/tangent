import Foundation
import TangentKit

/// Automation verbs for Settings › AI (`AISettings.swift`) and Settings › Usage
/// (`UsageSettings.swift`). They call the same model methods the menus, fields and buttons do.
///
///   ai                                         open Settings › AI and load it
///   ai-env new|edit|save|refresh|archive|reload     coding environment actions on the first active repository
///   ai-state                                   model|route, then name|kind|on/off|key|test status per connection
///   ai-connect <kind>|<name>|<address>|<key>[|<region>]   open the Connect form filled in (not saved)
///   ai-form-set <name|address|key|region|model>|<value>    change a form field
///   ai-form-test                               the form's Test connection
///   ai-form-save                               the form's Connect / Save
///   ai-form-close                              close the form
///   ai-edit <name>                             Edit… on a connection
///   ai-test <name>                             Test on a connection
///   ai-switch <name>|<on|off>                  Switch on / Switch off
///   ai-remove <name>                           Remove
///   ai-model <auto|model id>                   the Coding model menu
///   ai-open-weight <model id>|<on|off>         an Open-weight models switch
///   usage                                      open Settings › Usage and load it
///   usage-filter <range|group|bucket|metric>|<value>       a filter menu
///   usage-state                                totals, then group|spend|sessions|avg lines, then sessions
///   usage-export <grouped|sessions>|<absolute path>        the Export menu, written to the path
///   usage-session <n|blocked>                  open the n-th session (1-based), or the newest waiting one
///   usage-session-run [reply]                  Run again (or Reply) on the open session
///   usage-limit <workspace|person|automation>|<dollars or empty>   a Spend limits field
///   usage-reset <period|weekday|month_day|time|time_zone>|<value>  a Reset schedule control
///   usage-select <person|automation>|<name,name…>          tick rows for a bulk change
///   usage-bulk <dollars or empty>              Set limit on the ticked rows
///   usage-bulk-default                         Use default on the ticked rows
///   usage-limits                               name|limit|spent per person and automation
///   ai-scroll / usage-scroll <section id>      bring a section into view
extension Automation {
    func aiGatewayVerb(_ command: String, _ arg: String) async -> String? {
        let model = AIGatewayModel.shared
        let f = arg.components(separatedBy: "|")
        func outcome(_ ok: Bool) -> String { ok ? "ok" : "error \(model.error ?? "failed")" }
        func provider(_ name: String) -> AIProvider? { model.settings.providers.first { $0.name == name } }
        switch command {
        case "ai":
            app.go(.settings(.ai))
            if app.workspace.me?.isAdmin != true { return "ok environments" }
            await model.load(app)
            return model.error.map { "error \($0)" } ?? "ok \(model.settings.providers.count) connections, model \(AIRules.choiceLabel(model.settings))"
        case "ai-coding":
            let ui = CodingAccessModel.shared
            switch f[0] {
            case "reload": await ui.load(app)
            case "save": await ui.load(app, save: true)
            case "cancel": ui.draft = nil; ui.error = nil
            case "open" where f.count == 3, "delegate" where f.count == 4:
                guard let issue = app.workspace.issues.values.first(where: { app.workspace.identifier($0) == f[1] }) else { return "error issue" }
                let check = IssueCodingAccess.shared
                check.open(issue.id, app, coding: f[0] == "delegate")
                if check.coding { check.instructions = f[3] }
                check.repository = f[2]
                return "ok"
            case "task" where f.count == 2:
                guard let mode = CodingAccess.TaskMode(rawValue: f[1]) else { return "error unknown task" }
                IssueCodingAccess.shared.mode = mode
                return "ok"
            case "result":
                let check = IssueCodingAccess.shared
                return check.allowed ? "allowed \(check.repository)" : "denied \(check.message ?? "-")"
            case "close": IssueCodingAccess.shared.close()
            case "state": break
            default:
                guard let org = ui.access?.organizations.first, let mode = CodingAccess.Mode(rawValue: f[0]) else { return "error invalid coding access option" }
                ui.select(org, mode)
            }
            let org = ui.draft ?? ui.access?.organizations.first
            return "mode=\(org?.mode.rawValue ?? "-") selected=\(org?.teams.count ?? 0) revision=\(ui.access?.revision ?? -1) problem=\(ui.error ?? "-")"
        case "ai-env":
            let ui = CodingEnvironmentModel.shared
            let row = ui.settings.environments.first { !$0.archived }
            switch f[0] {
            case "new": ui.open()
            case "edit": ui.open(row)
            case "tab" where f.count == 2: ui.tab = f[1]
            case "repository" where f.count == 2 && ui.draft.id.isEmpty && ui.settings.available.contains(f[1]):
                ui.draft.repo = f[1]
            case "detection":
                let runtime = ui.draft.config.runtime
                let plan = ui.detection?.plan(for: runtime)
                return "automatic=\(ui.automatic) runtime=\(runtime) manifest=\(plan?.manifest ?? "-") command=\(plan?.command ?? "-") problem=\(ui.detectionProblem ?? "-") source=\(plan?.source ?? "-") version=\(plan?.version ?? "-")"
            case "runtime" where f.count == 2 && ui.draft.config.availableRuntimes(ui.settings.runtimes, replacing: ui.draft.config.runtime).contains(f[1]):
                ui.draft.config.runtime = f[1]
            case "extra" where f.count == 3:
                guard let index = ui.draft.config.extraRuntimes?.firstIndex(of: f[1]),
                      ui.draft.config.availableRuntimes(ui.settings.runtimes, replacing: f[1]).contains(f[2])
                else { return "error invalid additional runtime" }
                ui.draft.config.extraRuntimes?[index] = f[2]
            case "defaults" where f.count == 4:
                guard ui.settings.agents().contains(f[1]), ui.settings.sizes.contains(f[3]),
                      f[2].isEmpty || AIGatewayModel.shared.settings.models.contains(where: { $0.id == f[2] && $0.enabled })
                else { return "error invalid agent, model or size" }
                ui.draft.config.agent = f[1]
                ui.draft.config.model = f[2]
                ui.draft.config.size = f[3]
            case "paste" where f.count == 2:
                ui.tab = "Variables"
                ui.importing = true
                ui.paste = f[1].replacingOccurrences(of: "\\n", with: "\n")
            case "review":
                ui.review()
                if let index = ui.draft.config.variables.firstIndex(where: { $0.name == f.last }) {
                    ui.draft.config.variables[index].secret = true
                }
            case "file" where f.count == 3:
                ui.tab = "Files"
                var file = CodingFile()
                file.path = f[1]
                file.contents = f[2]
                ui.draft.config.files.append(file)
            case "setup" where f.count == 4:
                ui.tab = "Preparation"
                let services = f[1].split(separator: ",").map(String.init)
                guard services.allSatisfy(ui.settings.services.contains) else { return "error invalid service" }
                ui.draft.config.services = services
                ui.draft.config.prepare = f[2]
                ui.draft.config.guidance = f[3]
            case "save": await ui.perform(.save(ui.draft), app)
            case "refresh", "archive":
                guard let row else { return "error missing environment" }
                await ui.perform(f[0] == "refresh" ? .refresh(row) : .archive(row), app)
            case "reload": await ui.perform(.load, app)
            case "close": ui.close()
            default: return "error unknown environment action"
            }
            if let error = ui.error { return "error \(error)" }
            return "ok " + ui.settings.environments.map { "\($0.repo) \($0.revision) \($0.state)" }.joined(separator: ", ")
        case "ai-state":
            let s = model.settings
            var lines = ["model|\(AIRules.choiceLabel(s))|\(AIRules.routeSummary(s))"]
            lines += s.providers.map { "\($0.name)|\($0.kind)|\($0.enabled ? "on" : "off")|\($0.hasKey ? "key saved" : "no key")|\(model.tests[$0.id].map(testLine) ?? AIRules.testStatus($0))" }
            lines += s.models.filter(\.openWeight).map { "open-weight \($0.id)|\($0.enabled ? "on" : "off")" }
            return lines.joined(separator: "\n")
        case "ai-connect":
            guard f.count >= 4 else { return "error usage: ai-connect <kind>|<name>|<address>|<key>[|<region>]" }
            model.startConnecting(kind: f[0])
            model.draft?.name = f[1]
            model.draft?.baseURL = f[2]
            model.draft?.key = f[3]
            if f.count > 4 { model.draft?.region = f[4] }
            app.settingsScrollTarget = "providers"
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        case "ai-form-set":
            guard f.count == 2, model.draft != nil else { return "error no form open" }
            switch f[0] {
            case "name": model.draft?.name = f[1]
            case "address": model.draft?.baseURL = f[1]
            case "key": model.draft?.key = f[1]
            case "region": model.draft?.region = f[1]
            case "model": model.draft?.defaultModel = f[1].isEmpty ? nil : f[1]
            default: return "error unknown field \(f[0])"
            }
            return "ok"
        case "ai-form-test":
            guard model.draft != nil else { return "error no form open" }
            _ = await model.testDraft(app)
            return model.tests["draft"].map(testLine) ?? outcome(false)
        case "ai-form-save":
            guard model.draft != nil else { return "error no form open" }
            return outcome(await model.saveDraft(app))
        case "ai-form-close":
            model.draft = nil
            return "ok"
        case "ai-edit":
            guard let p = provider(arg) else { return "error no connection \(arg)" }
            model.startEditing(p)
            return "ok"
        case "ai-test":
            guard let p = provider(arg) else { return "error no connection \(arg)" }
            _ = await model.test(p.id, app)
            return model.tests[p.id].map(testLine) ?? outcome(false)
        case "ai-switch":
            guard f.count == 2, let p = provider(f[0]) else { return "error usage: ai-switch <name>|<on|off>" }
            return outcome(await model.setEnabled(p, f[1] == "on", app))
        case "ai-remove":
            guard let p = provider(arg) else { return "error no connection \(arg)" }
            return outcome(await model.remove(p, app))
        case "ai-model":
            let ok = await model.setCodingModel(arg, app)
            return ok ? "ok \(AIRules.choiceLabel(model.settings)) · \(AIRules.routeSummary(model.settings))" : outcome(false)
        case "ai-open-weight":
            guard f.count == 2 else { return "error usage: ai-open-weight <id>|<on|off>" }
            return outcome(await model.setModelEnabled(f[0], f[1] == "on", app))
        case "ai-scroll", "usage-scroll":
            app.settingsScrollTarget = arg
            try? await Task.sleep(for: .milliseconds(400))
            return "ok"
        case "usage":
            app.go(.settings(.usage))
            await model.loadUsage(app)
            guard let r = model.report else { return "error \(model.error ?? "no report")" }
            return "ok \(AIRules.money(r.total.spendMicros)) over \(r.total.sessions) sessions, \(r.groups.count) groups"
        case "usage-filter":
            guard f.count == 2 else { return "error usage: usage-filter <range|group|bucket|metric>|<value>" }
            switch f[0] {
            case "range": model.range = f[1]
            case "group": model.group = f[1]
            case "bucket": model.bucket = f[1]
            case "metric": model.metric = f[1]; return "ok"
            default: return "error unknown filter \(f[0])"
            }
            await model.loadUsage(app)
            return outcome(model.error == nil)
        case "usage-state":
            guard let r = model.report else { return "error not loaded" }
            var lines = ["total|\(AIRules.money(r.total.spendMicros))|\(r.total.sessions) sessions|avg \(AIRules.money(r.total.avgSessionMicros))|\(r.from)..\(r.to) by \(r.bucket)"]
            lines += r.groups.map { "\($0.label)|\(AIRules.money($0.spendMicros))|\($0.sessions)|\(AIRules.money($0.avgSessionMicros))" }
            lines += model.sessions.map { "session \($0.automationName.map { "Automation · \($0)" } ?? $0.userName)|\($0.featureLabel)|\($0.status ?? "")|\($0.runs)|\(AIRules.money($0.spendMicros))" }
            return lines.joined(separator: "\n")
        case "usage-export":
            guard f.count == 2, ["grouped", "sessions"].contains(f[0]), f[1].hasPrefix("/") else { return "error usage: usage-export <grouped|sessions>|<absolute path>" }
            guard let data = await model.export(f[0], app) else { return outcome(false) }
            do { try data.write(to: URL(fileURLWithPath: f[1])) } catch { return "error \(error.localizedDescription)" }
            return "ok \(data.count) bytes, \(String(decoding: data, as: UTF8.self).split(separator: "\n").count) lines"
        case "usage-session":
            let pick: UsageSession? = arg == "blocked" ? model.sessions.first { $0.status == "blocked" }
                : Int(arg).flatMap { n in (1...max(1, model.sessions.count)).contains(n) && n <= model.sessions.count ? model.sessions[n - 1] : nil }
            guard let s = pick else { return "error no session \(arg)" }
            await model.openSessionDetail(s.id, app)
            app.settingsScrollTarget = "sessions"
            try? await Task.sleep(for: .milliseconds(300))
            return model.openSession.map { d in
                ["ok \(d.status) · \(d.calls.count) calls · \(AIRules.money(d.spendMicros))",
                 AIRules.blockedBanner(d, meId: app.workspace.meId)?.title, d.calls.first.map { "first call \(AIRules.localTime($0.at))" }].compactMap { $0 }.joined(separator: " · ")
            } ?? outcome(false)
        case "usage-session-run":
            guard let d = model.openSession else { return "error no session open" }
            let ok = await model.runSession(d.id, prompt: arg.isEmpty ? nil : arg, app)
            return ok ? "ok \(model.openSession?.status ?? "") · \(model.openSession?.calls.count ?? 0) calls" : "refused \(model.sessionError ?? "")"
        case "usage-limit":
            guard f.count == 2 else { return "error usage: usage-limit <workspace|person|automation>|<dollars>" }
            let key = ["workspace": "workspace_micros", "person": "person_default_micros", "automation": "automation_default_micros"][f[0]]
            guard let key else { return "error unknown limit \(f[0])" }
            return outcome(await model.setLimit(key, text: f[1], app))
        case "usage-reset":
            guard f.count == 2 else { return "error usage: usage-reset <field>|<value>" }
            let value: Any = ["weekday", "month_day"].contains(f[0]) ? (Int(f[1]) ?? 1) : f[1]
            let ok = await model.setReset([f[0]: value], app)
            return ok ? "ok \(model.limits.map { AIRules.resetSummary($0.reset) } ?? "")" : outcome(false)
        case "usage-select":
            guard f.count == 2, let l = model.limits else { return "error usage: usage-select <person|automation>|<names>" }
            let names = Set(f[1].split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) })
            let rows = f[0] == "person" ? l.people : l.automations
            let ids = Set(rows.filter { names.contains($0.name) }.map(\.id))
            if f[0] == "person" { model.selectedPeople = ids } else { model.selectedAutomations = ids }
            return "ok \(ids.count) selected"
        case "usage-bulk", "usage-bulk-default":
            let scope = model.selectedPeople.isEmpty ? "automation" : "person"
            if command == "usage-bulk" { model.bulkText = arg }
            return outcome(await model.applyBulk(scope: scope, clear: command == "usage-bulk-default", app))
        case "usage-limits":
            guard let l = model.limits else { return "error not loaded" }
            var lines = ["workspace|\(AIRules.limitLabel(l.workspaceMicros))|\(AIRules.money(l.workspaceSpentMicros))|\(AIRules.resetSummary(l.reset))|\(l.period.start)..\(l.period.end)"]
            lines += l.people.map { "\($0.name)|\(AIRules.limitLabel($0.effectiveMicros))\($0.override ? "" : " (default)")|\(AIRules.money($0.spentMicros))" }
            lines += l.automations.map { "automation \($0.name)|\(AIRules.limitLabel($0.effectiveMicros))\($0.override ? "" : " (default)")|\(AIRules.money($0.spentMicros))" }
            return lines.joined(separator: "\n")
        default:
            return nil
        }
    }
}
