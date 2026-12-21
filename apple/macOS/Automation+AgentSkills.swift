#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for agent tabs, history, skills, the composer and chat search
/// (AgentChatTabs.swift). They call the same model methods the tab strip, menus, settings rows
/// and the New project dialog do.
///
///   agent-tabs                               one line per tab: n|*active|label|chat|unread|busy|draft
///   agent-tab <n> / agent-tab-close <n>      click tab n (1-based) / its close button
///   agent-history-sections                   the history list's sections as shown: title: chat, chat…
///   agent-read <n>                           the n-th chat of the list: unread?
///   agent-skills                             command|name|scope|team|can_edit per skill
///   agent-skill-new <name>|<desc>|<steps>[|<TEAM KEY>]   Settings' New skill → Save skill
///   agent-skill-form <personal|TEAM KEY>     open the New skill editor in that section
///   agent-skill-share <command>|<TEAM KEY or ->   the row menu's Share with team / Make it my own skill
///   agent-skill-delete <command>             the row menu's Delete
///   agent-skill-owner-only <TEAM KEY>|<on|off>   team settings › Agent skills management (`skill_management` owners|members)
///   agent-team-skills <TEAM KEY>             open team settings at Agent skills
///   agent-save-skill [TEAM KEY]              "…" › Save chat as a (team) skill
///   agent-run-skill <command>                the command menu's "Run skill: …" (puts /command in the composer)
///   agent-compose [name]                     "…" › Create project with agent
///   agent-compose-from-dialog                the New project dialog's "Create with agent"
///   agent-draft-state                        the composer's draft: name, brief, plan, teams, milestones, saved?
///   agent-draft-set <name|brief|plan>|<text> type into the composer's field (autosaves)
///   agent-draft-flush                        wait for the autosave
///   agent-publish                            "Publish project"
///   agent-search <words>                     what the command menu's chat search finds
///   agent-home <on|off|page>                 Preferences › Default home: Tangent agent / My issues / a page (inbox, …)
///   agent-slash <up|down|return|escape>      a key in the composer while the / menu may be open: the menu after it (> marks the highlight)
///   agent-drafts                             my unpublished project drafts, as history lists them: id|title|chat
///   agent-open-draft <n>                     click the n-th draft in history's Drafts section (reopens it in the composer)
extension Automation {
    func agentSkillsVerb(_ command: String, _ arg: String) async -> String? {
        let model = AgentChatModel.shared
        let ws = app.workspace
        let f = arg.components(separatedBy: "|")
        func settle(_ ms: Int = 250) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func team(_ key: String) -> Team? { ws.team(forKey: key.trimmingCharacters(in: .whitespaces)) }
        func skill(_ cmd: String) -> AgentSkill? { model.state.skills.first { $0.command == cmd.trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "/")) } }
        func draftLine() -> String {
            guard let d = model.state.projectDraft else { return "error no draft" }
            let teams = d.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ",")
            let ms = d.milestones.map { "\($0.name)@\($0.targetDate ?? "-")" }.joined(separator: ",")
            let esc = { (s: String) in s.replacingOccurrences(of: "\n", with: "\\n") }
            return "name|\(d.name)\nteams|\(teams)\ntarget|\(d.targetDate ?? "-")\nbrief|\(esc(d.brief))\nplan|\(esc(d.plan))\nmilestones|\(ms)\nsaving|\(model.draftSaving)\npublished|\(d.projectId ?? "-")"
        }
        switch command {
        case "agent-tabs":
            await model.loadChats(app)
            return model.state.tabs.enumerated().map { i, t in
                let fl = model.state.flags(i)
                return "\(i + 1)|\(i == model.state.activeTab ? "*" : "-")|\(t.label)|\(t.chatId ?? "-")|\(fl.unread ? "unread" : "-")|\(fl.busy ? "busy" : "-")|\(t.projectDraftId ?? "-")"
            }.joined(separator: "\n")
        case "agent-tab", "agent-tab-close":
            guard let n = Int(arg), model.state.tabs.indices.contains(n - 1) else { return "error no tab \(arg)" }
            if command == "agent-tab" { await model.selectTab(n - 1, app) } else { await model.closeTab(n - 1, app) }
            await settle()
            return "ok \(model.state.tabs.count) tabs, active \(model.state.activeTab + 1)"
        case "agent-history-sections":
            await model.loadChats(app)
            let page = model.context(app).map { "\($0.kind):\($0.id)" }
            return AgentRules.history(model.chats, drafts: model.state.projectDrafts, now: Date(), page: page).map { section in
                "\(section.title): " + section.items.map { item in
                    switch item {
                    case .chat(let c): c.title
                    case .draft(let d): "draft " + AgentRules.draftTitle(d)
                    }
                }.joined(separator: ", ")
            }.joined(separator: "\n")
        case "agent-skills":
            await model.loadSkills(app)
            return model.state.skills.map { "\($0.command)|\($0.name)|\($0.scope)|\($0.team?.key ?? "-")|\($0.canEdit)" }.joined(separator: "\n")
        case "agent-skill-form":
            model.skillForm = AgentSkillForm(teamId: arg == "personal" ? nil : team(arg)?.id)
            await settle()
            return "ok"
        case "agent-skill-new":
            guard f.count >= 3 else { return "error usage: agent-skill-new <name>|<desc>|<steps>[|<TEAM KEY>]" }
            var form = AgentSkillForm(teamId: f.count > 3 ? team(f[3])?.id : nil)
            form.name = f[0]; form.description = f[1]; form.instructions = f[2].replacingOccurrences(of: "\\n", with: "\n")
            let ok = await model.saveSkill(form, app)
            return ok ? "ok /\(AgentSkillRules.command(for: form.name))" : "error \(model.skillForm?.error ?? "failed")"
        case "agent-skill-share":
            guard f.count == 2, let s = skill(f[0]) else { return "error usage: agent-skill-share <command>|<TEAM KEY or ->" }
            let ok = await model.moveSkill(s, toTeam: f[1] == "-" ? nil : team(f[1])?.id, app)
            return ok ? "ok" : "error \(model.error ?? "failed")"
        case "agent-skill-delete":
            guard let s = skill(arg) else { return "error no skill \(arg)" }
            return await model.deleteSkill(s, app) ? "ok" : "error \(model.error ?? "failed")"
        case "agent-skill-owner-only":
            guard f.count == 2, let t = team(f[0]) else { return "error usage: agent-skill-owner-only <KEY>|<on|off>" }
            ws.updateTeam(t.id, ["skill_management": .string(f[1] == "on" ? "owners" : "members")])
            await settle(600)
            return "ok skill_management=\(AutomationRules.teamRule(ws, team: t.id, key: "skill_management")) error=\(ws.lastError ?? "-")"
        case "agent-team-skills":
            guard let t = team(arg) else { return "error no team \(arg)" }
            app.go(.settings(.team(t.id)))
            await model.loadSkills(app)
            await settle(400)
            app.settingsScrollTarget = "agent-skills"
            await settle(400)
            return "ok"
        case "agent-save-skill":
            await model.askToSaveAsSkill(teamKey: arg.isEmpty ? nil : arg, app)
            return "ok"
        case "agent-run-skill":
            guard let s = skill(arg) else { return "error no skill \(arg)" }
            model.runSkill(s, app)
            await settle()
            return "ok draft “\(model.draft)”"
        case "agent-compose":
            return await model.composeProject(app, name: arg) ? "ok draft \(model.state.projectDraft?.id ?? "-")" : "error \(model.error ?? "failed")"
        case "agent-compose-from-dialog":
            guard ProjectTemplateUI.shared.creating else { return "error no New project dialog" }
            await ProjectTemplateUI.shared.handToAgent(app)
            await settle()
            return "ok\n" + draftLine()
        case "agent-draft-state":
            return draftLine()
        case "agent-draft-set":
            guard f.count >= 2, ["name", "brief", "plan"].contains(f[0]) else { return "error usage: agent-draft-set <name|brief|plan>|<text>" }
            let text = f.dropFirst().joined(separator: "|").replacingOccurrences(of: "\\n", with: "\n")
            model.editDraft(app) { d in
                switch f[0] {
                case "name": d.name = text
                case "brief": d.brief = text
                default: d.plan = text
                }
            }
            return "ok saving=\(model.draftSaving)"
        case "agent-draft-flush":
            for _ in 0..<40 where model.draftSaving { await settle(100) }
            return model.draftSaving ? "error still saving" : "ok saved"
        case "agent-publish":
            guard let id = await model.publishDraft(app) else { return "error \(model.error ?? "failed")" }
            await settle(600)
            return "ok project \(ws.projects[id]?.name ?? id) open=\(app.destination == .project(id))"
        case "agent-search":
            await model.searchChats(arg, app)
            return model.state.searchHits.map { "\($0.title)|\($0.snippet ?? "")" }.joined(separator: "\n")
        case "agent-slash":
            let key: AgentSlashKey? = switch arg { case "up": .up; case "down": .down; case "return": .returnKey; case "escape": .escape; default: nil }
            guard let key else { return "error usage: agent-slash <up|down|return|escape>" }
            let outcome = model.state.slashKey(key)
            await settle()
            let menu = model.state.slashMenu.map { list in list.enumerated().map { ($0.offset == model.state.slashHighlighted ? ">" : " ") + "/" + $0.element.command }.joined(separator: "|") } ?? "closed"
            return "\(outcome == .handled ? "handled" : "pass-through") menu=\(menu) draft=“\(model.draft)”"
        case "agent-drafts":
            await model.loadChats(app)
            return model.state.projectDrafts.map { "\($0.id)|\(AgentRules.draftTitle($0))|\($0.chatId ?? "-")" }.joined(separator: "\n")
        case "agent-open-draft":
            await model.loadChats(app)
            let open = model.state.projectDrafts.filter { !$0.published }
            guard let n = Int(arg), open.indices.contains(n - 1) else { return "error no draft \(arg)" }
            await model.openDraft(open[n - 1], app)
            await settle()
            return "ok tab \(model.state.activeTab + 1) draft \(model.state.projectDraft?.id ?? "-") chat \(model.chat?.id ?? "-")"
        case "agent-home":
            ws.updateSettings(["default_home": arg == "on" ? .string(AgentHome.value) : arg == "off" ? .null : .string(arg)])
            await settle(600)
            return "ok default_home=\(ws.mySettings.defaultHome ?? "-")"
        default:
            return nil
        }
    }
}
#endif
