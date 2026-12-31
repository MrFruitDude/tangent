import AppKit
import Foundation
import TangentKit

/// Automation verbs for agent apps (Shared/AgentSessionViews.swift, Shared/AgentAppsSettings.swift).
/// They call the same model methods as the menus, buttons and fields.
///
///   agent-issue <TNG-1>                        open an issue (the agent session panel is in its detail)
///   delegate <TNG-1>|<agent name|none>         the Delegate menu
///   delegate-options <TNG-1>                   the agents the Delegate menu offers
///   agent-window <w>x<h>                       resize the main window (background, no focus change) for tall captures
///   agent-scroll <y|bottom>                    scroll the issue detail (to bring the session panel into view)
///   agent-sessions [TNG-1]                     per session: status|title|plan done/total|timeline kinds|choice options
///   agent-session-select <value>               pick an option in the open issue's waiting session
///   agent-session-reply <text>                 the session's reply box
///   agent-session-stop / agent-session-dismiss the session's Stop button and Dismiss menu item
///   agent-session-show                         unfold the open issue's newest session and scroll it into view
///   agents-settings                            open Settings › Agents (loads the list and guidance)
///   agents-state                               name|teams|capabilities|delegated|open per installed agent
///   agent-reach <name>|all|KEY,KEY             the Manage menu's team choices (admins)
///   agent-page <name> / agent-page-close       an agent's page in Settings › Agents: delegated issues and sessions
///   agent-user-page <name>                     the agent's user page: the issue list of what is delegated to it
///   agent-guidance-pick workspace|KEY          the guidance scope menu
///   agent-guidance-set <text>                  type into the guidance editor (\n for new lines) and Save
///   agent-guidance-history                     toggle the history list; replies with its entries
///   agent-board [grouping]                     Agent work as text, by status, agent, team or project
///   agent-filter [field=value …]               the filter of the Agent work or Agent activity page
///   agent-activity [agent name]                the Agent activity page, or one agent's
///   agent-graph [1h|3h|24h|7d|30d|<from>/<to>] the graph on the open activity page: its period (<to> may be empty)
///   agent-graph point <0-100>|off              the readout, at so many percent of the period
///   agent-graph custom|close                   the popover for a period of one's own
///   (filter by delegate with the filter verbs: filter-add <path> delegate <agent name|No delegate>)
extension Automation {
    func agentAppsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let sessions = AgentSessionsUI.shared
        let apps = AgentAppsUI.shared
        func issue(_ ref: String) -> Issue? {
            let r = ref.trimmingCharacters(in: .whitespaces).uppercased()
            return ws.issues.values.first { ws.identifier($0).uppercased() == r }
        }
        func agentNamed(_ name: String) -> User? { ws.agentUsers.first { $0.name.lowercased() == name.lowercased() } }
        func openIssue() -> Issue? { app.openIssueId.flatMap { ws.issues[$0] } }
        func settle(_ ms: Int = 700) async -> String {
            try? await Task.sleep(for: .milliseconds(ms))
            if let e = ws.lastError { return "refused-by-server \(e)" }
            if let e = sessions.error ?? apps.error { return "error \(e)" }
            return "ok"
        }
        func team(_ key: String) -> Team? { ws.teams.values.first { $0.key.lowercased() == key.lowercased() } }
        func line(_ s: AgentSession) -> String {
            let acts = ws.agentActivities(session: s.id)
            let p = AgentSessionRules.progress(s.plan)
            let kinds = AgentSessionRules.visible(acts).map { $0.kind.rawValue + ($0.signal.map { ":\($0)" } ?? "") }.joined(separator: ",")
            let choice = AgentSessionRules.pendingChoice(s, acts).map { $0.options.map(\.label).joined(separator: "/") } ?? "-"
            return "\(s.status.rawValue)|\(AgentSessionRules.title(s, agent: ws.users[s.appUserId]?.name ?? "Agent"))|plan \(p.done)/\(p.total)|\(kinds.isEmpty ? "-" : kinds)|choice \(choice)|links \(s.externalLinks.map(\.label).joined(separator: ",").agentOrIfEmpty("-"))|pill \(AgentSessionRules.statusText(s, acts))"
        }
        func waiting() -> AgentSession? {
            guard let i = openIssue() else { return nil }
            return ws.agentSessions(issue: i.id).last { !$0.isEnded } ?? ws.agentSessions(issue: i.id).last
        }

        switch command {
        case "agent-window":
            // Resize the main window in the background (no activation), so a tall capture shows the session panel.
            let wh = arg.split(separator: "x").compactMap { Double($0) }
            guard wh.count == 2, let window = NSApp.windows.filter({ $0.isVisible && $0.level == .normal }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else { return "error usage: agent-window <w>x<h>" }
            window.setContentSize(NSSize(width: wh[0], height: wh[1]))
            try? await Task.sleep(for: .milliseconds(400))
            return "ok \(Int(window.frame.width))x\(Int(window.frame.height))"
        case "agent-scroll", "issue-scroll":
            // `agent-scroll` is also the built-in agent's settings verb (Automation+Agent.swift),
            // which runs first; `issue-scroll` always reaches this one.
            // The issue detail's scroll view (the tallest SwiftUI scroll view in the window): to an offset, or the bottom.
            guard let window = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
                  let root = window.contentView else { return "error no window" }
            var found: [NSScrollView] = []
            func walk(_ v: NSView) {
                if let sv = v as? NSScrollView, let doc = sv.documentView, !(doc is NSTableView), !(doc is NSTextView), sv.frame.width > 400 { found.append(sv) }
                v.subviews.forEach(walk)
            }
            walk(root)
            guard let sv = found.max(by: { ($0.documentView?.frame.height ?? 0) < ($1.documentView?.frame.height ?? 0) }), let doc = sv.documentView else { return "error no scroll view" }
            let maxY = max(0, doc.frame.height - sv.contentView.bounds.height)
            let y = arg == "bottom" ? maxY : min(maxY, Double(arg) ?? 0)
            sv.contentView.scroll(to: NSPoint(x: 0, y: doc.isFlipped ? y : maxY - y))
            sv.reflectScrolledClipView(sv.contentView)
            try? await Task.sleep(for: .milliseconds(250))
            return "ok \(Int(y)) of \(Int(maxY))"
        case "agent-work":
            // With a task's id, as from its notification in the inbox.
            if !arg.isEmpty { AgentWorkUI.shared.opening = arg }
            app.go(.agentWork)
            return await settle()
        case "agent-card":
            // The card that hovering over an agent's name shows; with no name, closes it.
            guard !arg.isEmpty else { AgentHoverCard.shared.close(); return "ok" }
            guard let window = NSApp.windows.filter({ $0.isVisible && $0.level == .normal }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else { return "error no window" }
            guard AgentHoverCard.shared.show(named: arg, in: window), let f = AgentHoverCard.shared.frame else { return "error no agent on screen is called \(arg)" }
            try? await Task.sleep(for: .milliseconds(200))
            return "ok \(Int(f.minX - window.frame.minX)),\(Int(window.frame.maxY - f.maxY)) \(Int(f.width))x\(Int(f.height)) focus=\(NSApp.keyWindow === window || NSApp.keyWindow == nil)"
        case "agent-card-press":
            // Presses the name on the open card, as a click there does.
            guard let card = AgentHoverCard.shared.window else { return "error no card is open" }
            let spot = NSPoint(x: 90, y: card.frame.height - 32)
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] { Self.post(type, spot, card); try? await Task.sleep(for: .milliseconds(60)) }
            try? await Task.sleep(for: .milliseconds(500))
            return "ok \(app.title) card=\(AgentHoverCard.shared.frame == nil ? "closed" : "open")"
        case "agent-activity":
            // With an agent's name: only what it did.
            app.go(.activity)
            let ui = AgentActivityUI.shared
            ui.choose(nil)
            await ui.refresh(app)
            await AgentRoster.shared.refresh(app)
            if !arg.isEmpty {
                guard let one = ws.agentFilterOptions(.agent).first(where: { $0.title.lowercased() == arg.lowercased() }) else { return "error no agent is called \(arg)" }
                app.go(.agentActivity(one.id))
                ui.choose(one.id)
                await ui.refresh(app)
            }
            return "ok entries=\(ui.entries.count) agents=\(AgentRoster.shared.seen.count) trouble=\(ui.trouble.map { "\($0)" } ?? "none")"
        case "agent-board":
            // The columns as text; with a grouping, in that one. In brackets: what an agent does right now.
            app.go(.agentWork)
            let ui = AgentBoardUI.shared
            if let g = AgentBoardGrouping(rawValue: arg) { ui.grouping = g } else if !arg.isEmpty { return "error usage: agent-board [status|agent|team|project]" }
            ui.refresh(app)
            try? await Task.sleep(for: .milliseconds(900))
            guard let board = ui.board else { return "error no board, trouble=\(ui.trouble.map { "\($0)" } ?? "none")" }
            return ws.lanes(board, by: ui.grouping).map { l in "\(l.title) \(l.count): " + l.cards.map { "\(ws.agent($0.who)?.name ?? "?") (\(ws.waitsFor($0) ?? $0.state.title)) \(ws.headline($0))\($0.agentId.flatMap { ui.lines[$0] }.map { " [\($0.kind): \($0.text)]" } ?? "")" }.joined(separator: " | ") }.joined(separator: "\n")
        case "agent-filter":
            // `agent-filter [field=value…]` on the page that is open; values as the filter keeps them. Nothing clears it.
            let page = app.destination == .agentWork ? AgentFilterUI.work : AgentFilterUI.activity
            page.clear()
            for part in arg.split(separator: " ") {
                let kv = part.split(separator: "=", maxSplits: 1).map(String.init)
                if kv.count == 2, kv[0] == "text" { page.typed = kv[1]; page.filter.text = kv[1] }
                else if kv.count == 2, let f = AgentFilter.Field(rawValue: kv[0]) { page.filter.toggle(f, kv[1]) }
                else { return "error usage: agent-filter [\(AgentFilter.Field.allCases.map(\.rawValue).joined(separator: "|"))|text]=<value> …" }
            }
            try? await Task.sleep(for: .milliseconds(900))
            return "ok \(page.filter.fields.map { "\($0.rawValue)=\(ws.agentFilterTitle(page.filter, $0))" }.joined(separator: " "))"
        case "agent-graph":
            let ui = AgentActivityGraphUI.shared
            let agent: String?
            switch app.destination {
            case .activity: agent = nil
            case .agentActivity(let who): agent = who
            default: return "error open agent-activity first"
            }
            let words = arg.split(separator: " ").map(String.init)
            switch words.first ?? "" {
            case "": break
            case "custom": ui.choosing = AgentActivityGraphUI.place(agent)
            case "close": ui.choosing = nil
            case "point":
                guard let graph = ui.graph else { return "error no graph" }
                ui.picked = words.last.flatMap(Double.init).map { graph.bucket(at: graph.from.addingTimeInterval(graph.to.timeIntervalSince(graph.from) * $0 / 100)) }
            default:
                guard let period = AgentActivityPeriod(stored: words[0]) else { return "error usage: agent-graph 1h|3h|24h|7d|30d|<from>/<to>" }
                ui.choose(period)
                await ui.load(app, agent: agent, filter: agent == nil ? AgentFilterUI.activity.filter : AgentFilter())
            }
            try? await Task.sleep(for: .milliseconds(300))
            guard let graph = ui.graph else { return "error no graph, trouble=\(ui.trouble.map { "\($0)" } ?? "none")" }
            return "ok period=\(ui.period.stored) actions=\(graph.total) lines=\(graph.agents.count) others=\(graph.others?.agents ?? 0) buckets=\(graph.starts.count)x\(graph.stepMinutes)min point=\(ui.picked.map(String.init) ?? "off") trouble=\(ui.trouble.map { "\($0)" } ?? "none")"
        case "agent-issue":
            guard let i = issue(arg) else { return "error unknown issue" }
            app.open(i.id)
            try? await Task.sleep(for: .milliseconds(300))
            return "ok \(ws.identifier(i))"
        case "delegate":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let i = issue(f[0]) else { return "error usage: delegate <TNG-1>|<agent|none>" }
            if f[1].lowercased() == "none" { ws.setDelegate([i.id], to: nil) } else {
                let offered = AgentSessionRules.agents(Array(ws.users.values), team: i.teamId, me: ws.meId).map { ($0.name, $0.id) }
                    + ws.ownAgentChoices(team: i.teamId, current: i.delegateAgentId).compactMap { a in a.agentId.map { (a.name, $0) } }
                guard let a = offered.first(where: { $0.0.lowercased() == f[1].lowercased() }) else { return "error the Delegate menu doesn't offer \(f[1])" }
                ws.setDelegate([i.id], to: a.1)
            }
            let r = await settle()
            return "\(r) delegate=\(ws.issues[i.id].flatMap { ws.delegate(of: $0)?.name } ?? "none") assignee=\(ws.issues[i.id]?.assigneeId.flatMap { ws.users[$0]?.name } ?? "none")"
        case "delegate-options":
            guard let i = issue(arg) else { return "error unknown issue" }
            return (AgentSessionRules.agents(Array(ws.users.values), team: i.teamId, me: ws.meId).map(\.name) + ws.ownAgentChoices(team: i.teamId, current: i.delegateAgentId).map(\.name))
                .joined(separator: ",").agentOrIfEmpty("-")
        case "agent-sessions":
            guard let i = arg.isEmpty ? openIssue() : issue(arg) else { return "error no issue" }
            let list = ws.agentSessions(issue: i.id)
            return list.isEmpty ? "none" : list.map(line).joined(separator: " ;; ")
        case "agent-session-select":
            guard let s = waiting() else { return "error no session" }
            guard AgentSessionRules.pendingChoice(s, ws.agentActivities(session: s.id))?.options.contains(where: { $0.value == arg || $0.label == arg }) == true else { return "error no such option" }
            let value = AgentSessionRules.pendingChoice(s, ws.agentActivities(session: s.id))?.options.first { $0.value == arg || $0.label == arg }?.value ?? arg
            await sessions.choose(app, session: s.id, value: value)
            return await settle()
        case "agent-session-type":
            guard let s = waiting() else { return "error no session" }
            sessions.replies[s.id] = arg
            return "ok"
        case "agent-session-reply":
            guard let s = waiting() else { return "error no session" }
            sessions.replies[s.id] = arg.replacingOccurrences(of: "\\n", with: "\n")
            await sessions.reply(app, session: s.id)
            return await settle()
        case "agent-session-stop":
            guard let s = waiting() else { return "error no session" }
            await sessions.stop(app, session: s.id)
            return await settle()
        case "agent-session-dismiss":
            guard let s = waiting() else { return "error no session" }
            await sessions.dismiss(app, session: s.id)
            return await settle()
        case "agent-session-expand", "agent-session-show":
            // Unfold the open issue's newest session and scroll its card into view (the agent page's row does the same).
            guard let i = openIssue(), let s = ws.agentSessions(issue: i.id).last else { return "error no session" }
            sessions.show(app, s)
            try? await Task.sleep(for: .milliseconds(600))
            return "ok \(s.status.rawValue)"
        case "agents-settings":
            apps.openAgent = nil
            app.go(.settings(.agents))
            await apps.load(app)
            return apps.error.map { "error \($0)" } ?? "ok \(apps.agents.count) agents"
        case "agents-state":
            if !apps.loaded { await apps.load(app) }
            return apps.agents.map { a in
                let teams = a.teams.map { $0.compactMap { ws.teams[$0]?.key }.joined(separator: ",") } ?? "all"
                return "\(a.name)|teams \(teams)|\(a.mentionable ? "mentionable" : "-")|\(a.assignable ? "assignable" : "-")|delegated \(a.delegatedIssues)|open \(a.openSessions)|by \(a.installedBy ?? "-")"
            }.joined(separator: " ;; ").agentOrIfEmpty("none")
        case "agent-reach":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let a = apps.agents.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error usage: agent-reach <name>|all|KEY,KEY" }
            var teams: [String]? = nil
            if f[1].lowercased() != "all" {
                var ids: [String] = []
                for k in f[1].split(separator: ",") { guard let t = team(String(k)) else { return "error unknown team \(k)" }; ids.append(t.id) }
                teams = ids
            }
            await apps.setTeams(app, client: a.clientId, teams: teams)
            return await settle(400)
        case "agent-page":
            guard let a = agentNamed(arg) else { return "error unknown agent" }
            app.go(.settings(.agents))
            apps.openAgent = a.id
            return "ok delegated \(ws.delegatedIssues(a.id).count) sessions \(ws.agentSessions(agent: a.id).count)"
        case "agent-user-page":
            // The agent's user page (the same destination a person's page uses), listing its delegated issues.
            guard let a = agentNamed(arg) else { return "error unknown agent" }
            app.go(.user(a.id))
            try? await Task.sleep(for: .milliseconds(400))
            return "ok \(app.title)"
        case "agent-page-close":
            apps.openAgent = nil
            return "ok"
        case "agent-guidance-pick":
            if arg.lowercased() == "workspace" { await apps.pickGuidance(app, team: nil) } else {
                guard let t = team(arg) else { return "error unknown team" }
                await apps.pickGuidance(app, team: t.id)
            }
            return "ok editable=\(apps.mayEditGuidance()) revisions=\(apps.revisions.count)"
        case "agent-guidance-set":
            guard apps.mayEditGuidance() else { return "error read-only" }
            apps.guidanceDraft = arg.replacingOccurrences(of: "\\n", with: "\n")
            await apps.saveGuidance(app)
            return apps.error.map { "error \($0)" } ?? "ok revisions=\(apps.revisions.count)"
        case "agent-guidance-history":
            apps.historyOpen.toggle()
            return apps.revisions.map { "\($0.author ?? "-"): \($0.body.prefix(60))" }.joined(separator: " ;; ").agentOrIfEmpty("none")
        default:
            return nil
        }
    }
}

private extension String {
    func agentOrIfEmpty(_ other: String) -> String { isEmpty ? other : self }
}
