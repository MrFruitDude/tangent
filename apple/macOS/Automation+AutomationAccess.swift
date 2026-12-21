import Foundation
import TangentKit

/// Automation verbs for the automation access panel (AutomationAccessViews.swift) and Settings ›
/// Automations' code access and trusted trigger sources (Shared/AutomationAccessSettings.swift).
/// They set the same draft fields the panel's controls bind to, and call the same model methods.
///
///   automation-access-set <field>|<value>   editors everyone|admins|owner, write read|write,
///                                           teams default|KEY,KEY, reasoning auto|low|medium|high,
///                                           web on|off, code none|read|write, synced on|off,
///                                           sources email,slack (or none), outside on|off, admin on|off
///   automation-access-state                 the open automation as saved: editors|teams|capabilities|may edit
///   automation-access-scroll <access|capabilities>   bring the panel into view
///   automations-access-settings <code_repos=a/b,c/d|trusted=email,slack>   Settings › Automations' controls
///   automations-access-settings-state       repos|trusted|sources|can manage
extension Automation {
    func automationAccessVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = AutomationsUI.shared
        let f = arg.components(separatedBy: "|")
        func on(_ v: String) -> Bool { ["on", "true", "yes", "1"].contains(v.lowercased()) }
        switch command {
        case "automation-access-set":
            guard f.count == 2 else { return "error usage: automation-access-set <field>|<value>" }
            let v = f[1]
            switch f[0] {
            case "editors":
                guard let e = AutomationEditors(rawValue: v) else { return "error editors is everyone, admins or owner" }
                ui.draft.editors = e
            case "write": ui.draft.write = v != "read"
            case "teams":
                ui.draft.accessTeams = v == "default" ? nil : v.split(separator: ",").compactMap { k in ws.teams.values.first { $0.key.lowercased() == k.lowercased() }?.id }
            case "reasoning":
                guard let r = AutomationReasoning(rawValue: v) else { return "error reasoning is auto, low, medium or high" }
                ui.draft.capabilities.reasoning = r
            case "web": ui.draft.capabilities.web = on(v)
            case "code":
                guard let c = AutomationCodeAccess(rawValue: v) else { return "error code is none, read or write" }
                ui.draft.capabilities.code = c
            case "synced": ui.draft.capabilities.syncedThreads = on(v)
            case "sources": ui.draft.capabilities.sources = v == "none" ? [] : v.split(separator: ",").map(String.init)
            case "outside": ui.draft.capabilities.outsideTrigger = on(v)
            case "admin": ui.draft.capabilities.admin = on(v)
            default: return "error unknown field \(f[0])"
            }
            return "ok"
        case "automation-access-state":
            guard let id = ui.editingId, let a = ws.automation(id) else { return "error no automation open" }
            let teams = a.accessTeams.map { $0.compactMap { ws.teams[$0]?.key }.sorted().joined(separator: ",") } ?? "default (\(AutomationAccessRules.defaultTitle(ws, teamId: a.teamId)))"
            let may = AutomationAccessRules.mayEdit(ws, automation: a, permissions: app.memberAdmin.permissions)
            return (["editors \(a.editors.rawValue)", "access \(a.write ? "read & write" : "read only")", "teams \(teams)"]
                    + AutomationAccessRules.summary(a.capabilities)
                    + ["may edit \(may)\(AutomationAccessRules.editRefusal(ws, automation: a).map { " (\($0))" } ?? "")", "dirty \(ui.dirty(ws))"]).joined(separator: "\n")
        case "automation-access-scroll":
            ui.scrollTarget = nil
            try? await Task.sleep(for: .milliseconds(50))
            ui.scrollTarget = arg.isEmpty ? "access" : arg
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        case "automations-access-settings":
            await ui.load(app)
            var repos: [String]?
            var trusted: [String]?
            for part in f {
                let kv = part.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error usage: automations-access-settings code_repos=a/b,c/d|trusted=email" }
                let list = kv[1] == "none" ? [] : kv[1].split(separator: ",").map(String.init)
                switch kv[0] {
                case "code_repos": repos = list
                case "trusted": trusted = list
                default: return "error unknown setting \(kv[0])"
                }
            }
            await ui.setAccessSettings(app, codeRepos: repos, trustedSources: trusted)
            return ui.error.map { "error \($0)" } ?? "ok"
        case "automations-access-settings-state":
            await ui.load(app)
            let s = ui.settings
            return "repos \((s.codeRepos ?? s.prRepos).joined(separator: ","))|trusted \((s.trustedSources ?? []).joined(separator: ","))|sources \((s.externalSources ?? []).map(\.name).joined(separator: ","))|admin \(s.canManageSettings)|owner \(s.canManageSources ?? false)"
        default:
            return nil
        }
    }
}
