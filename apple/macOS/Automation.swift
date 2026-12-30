#if DEBUG
import AppKit
import Foundation
import Network
import TangentKit

/// Debug-only remote control for tests and agents.
///
/// Commands run through the same code paths as the keyboard (`KeyMonitor.handle`) and the
/// command menu, but no OS events are synthesised. That means driving the app never touches the
/// user's keyboard, pointer or window focus, and works while the app sits in the background.
///
/// Enable with `TANGENT_AUTOMATION_PORT=<port>`. It listens on 127.0.0.1 only and is compiled
/// out of Release builds. Send one command per line; each line gets one reply line:
///
///     key j | key cmd+k | key esc | key enter | key up | key down | key shift+x
///     palette-type <text>        type into the open command menu
///     palette-pick <key|title>   run a menu item by shortcut ("3") or title ("In Review")
///     title <text>               set the new-issue dialog's title
///     submit                     create the issue in the new-issue dialog
///     go mine | go <team key>    switch the list
///     scope all|active|backlog
///     toggle-group <state name>  collapse or expand a status group
///     wait <ms>
///     state                      JSON snapshot of the UI state
///
/// `tools/tangentctl` wraps this for the shell.
@MainActor
final class Automation {
    private static var shared: Automation?

    let app: AppModel
    private let listener: NWListener

    static func start(_ app: AppModel) {
        guard shared == nil,
              let raw = ProcessInfo.processInfo.environment["TANGENT_AUTOMATION_PORT"],
              let port = NWEndpoint.Port(raw) else { return }
        let params = NWParameters.tcp
        params.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: port)
        params.allowLocalEndpointReuse = true
        guard let listener = try? NWListener(using: params) else {
            print("AUTOMATION could not listen on 127.0.0.1:\(raw)")
            return
        }
        let automation = Automation(app: app, listener: listener)
        shared = automation
        listener.newConnectionHandler = { connection in
            MainActor.assumeIsolated { automation.serve(connection) }
        }
        listener.stateUpdateHandler = { state in
            if case .ready = state { print("AUTOMATION listening on 127.0.0.1:\(raw)"); fflush(stdout) }
            if case .failed(let error) = state { print("AUTOMATION failed: \(error)"); fflush(stdout) }
        }
        listener.start(queue: .main)
    }

    private init(app: AppModel, listener: NWListener) {
        self.app = app
        self.listener = listener
    }

    /// Reads until the client stops sending, runs each line in order, replies, then closes.
    private func serve(_ connection: NWConnection) {
        connection.start(queue: .main)
        receive(connection, buffer: Data())
    }

    private func receive(_ connection: NWConnection, buffer: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { data, _, complete, error in
            MainActor.assumeIsolated {
                var buffer = buffer
                if let data { buffer.append(data) }
                // A trailing newline means the client sent a complete batch.
                if complete || error != nil || buffer.last == UInt8(ascii: "\n") {
                    let lines = String(decoding: buffer, as: UTF8.self)
                        .split(whereSeparator: \.isNewline).map(String.init).filter { !$0.isEmpty }
                    Task { @MainActor in
                        var replies: [String] = []
                        for line in lines { replies.append(await self.run(line)) }
                        let out = Data((replies.joined(separator: "\n") + "\n").utf8)
                        connection.send(content: out, completion: .contentProcessed { _ in connection.cancel() })
                    }
                } else {
                    self.receive(connection, buffer: buffer)
                }
            }
        }
    }

    private func run(_ line: String) async -> String {
        let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
        let command = parts.first?.lowercased() ?? ""
        let arg = parts.count > 1 ? parts[1] : ""
        let reply: String
        switch command {
        case "key":
            guard let (key, code, mods) = Self.parseKey(arg) else { return "error unknown key '\(arg)'" }
            let handled = KeyMonitor.handle(key: key, keyCode: code, modifiers: mods, app)
            reply = handled ? "ok" : "ignored"
        case "palette-type":
            guard app.palette != nil else { return "error no command menu open" }
            app.paletteCommand = .type(arg)
            reply = "ok"
        case "palette-pick":
            guard app.palette != nil else { return "error no command menu open" }
            app.paletteCommand = .pick(arg)
            reply = "ok"
        case "title":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.newIssue?.title = arg
            reply = "ok"
        case "submit":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.submitNewIssue()
            reply = "ok \(app.focusedIssueId.flatMap { app.workspace.issues[$0] }.map { app.workspace.identifier($0) } ?? "")"
        case "go":
            // "mine", "inbox", "projects", "views", "<KEY>", "<KEY>/triage|cycles|projects|views",
            // "<KEY>/cycle/<n>", "project/<name>", "view/<name>"
            let parts = arg.split(separator: "/", maxSplits: 2).map(String.init)
            let ws = app.workspace
            switch parts.first?.lowercased() {
            case "project" where parts.count > 1:
                guard let p = ws.projects.values.first(where: { $0.name.lowercased() == parts[1].lowercased() }) else { return "error unknown project" }
                app.go(.project(p.id))
            case "view" where parts.count > 1:
                guard let v = ws.views.values.first(where: { $0.name.lowercased() == parts[1].lowercased() }) else { return "error unknown view" }
                app.go(.view(v.id))
            case "settings":
                // "settings", "settings/integrations", "settings/<KEY>"
                switch parts.count > 1 ? parts[1].lowercased() : "teams" {
                case "teams": app.go(.settings(.teams))
                case "integrations": app.go(.settings(.integrations))
                case "services": app.go(.settings(.services))
                case "advanced": app.go(.settings(.advanced))
                case "members": app.go(.settings(.members))
                case "preferences": app.go(.settings(.preferences))
                case "account": app.go(.settings(.account))
                case "security": app.go(.settings(.security))
                case "workspace-security": app.go(.settings(.workspaceSecurity))
                case "identity": app.go(.settings(.identity))
                case "notifications": app.go(.settings(.notifications))
                case "templates": app.go(.settings(.templates))
                case "emoji": app.go(.settings(.emoji))
                case "import": app.go(.settings(.imports))
                case "workspace": app.go(.settings(.workspace))
                case "code-reviews": app.go(.settings(.codeReviews))
                case "mcp-connectors": app.go(.settings(.mcpConnectors))
                default:
                    guard let t = ws.team(forKey: parts[1]) else { return "error unknown team '\(parts[1])'" }
                    app.go(.settings(.team(t.id)))
                }
            case "mine": app.go(.myIssues)
            case "inbox": app.go(.inbox)
            case "projects": app.go(.projects(nil))
            case "views": app.go(.views(nil))
            case "search": app.go(.search)
            case "user" where parts.count > 1:
                guard let u = ws.users.values.first(where: { $0.name.lowercased().hasPrefix(parts[1].lowercased()) }) else { return "error unknown person" }
                app.go(.user(u.id))
            default:
                guard let team = app.workspace.allTeamsSorted.first(where: { $0.key.lowercased() == parts.first?.lowercased() })
                else { return "error unknown destination '\(arg)'" }
                switch parts.count > 1 ? parts[1] : "issues" {
                case "issues": app.go(.team(team.id))
                case "triage": app.go(.triage(team.id))
                case "cycles": app.go(.cycles(team.id))
                case "projects": app.go(.projects(team.id))
                case "views": app.go(.views(team.id))
                case "archive": app.go(.archive(team.id))
                case "cycle":
                    guard parts.count > 2, let n = Int(parts[2]), let c = ws.cycles(team: team.id).first(where: { $0.number == n }) else { return "error unknown cycle" }
                    app.go(.cycle(c.id))
                default: return "error unknown team page '\(parts[1])'"
                }
            }
            reply = "ok"
        case "alerts":
            // What desktop alerts would have been posted (automation never posts): "title — body [post|skip]".
            let all = DesktopAlerts.shared.recorded
            reply = all.isEmpty ? "none" : all.map { "\($0.title) — \($0.body) [\($0.wouldPost ? "post" : $0.off ? "skip: off in settings" : "skip: app active")]" }.joined(separator: " | ")
        case "new-team-sheet":
            app.settingsCommand = .newTeam
            app.go(.settings(.teams))
            reply = "ok"
        case "create-team", "pr-rule", "add-state", "rename-state", "move-state", "delete-state", "team-set", "states":
            reply = settings(command, arg)
        case "back": app.goBack(); reply = "ok"
        case "forward": app.goForward(); reply = "ok"
        case "new-tab": app.newTab(); reply = "ok"
        case "tab":
            guard let i = Int(arg), app.tabs.indices.contains(i - 1) else { return "error no tab '\(arg)'" }
            app.selectTab(i - 1); reply = "ok"
        case "close-tab": app.closeTab(app.activeTab); reply = "ok"
        case "sidebar": app.sidebarVisible.toggle(); reply = "ok"
        case "scope":
            switch arg {
            case "all": app.scope = .all
            case "active": app.scope = .active
            case "backlog": app.scope = .backlog
            default: return "error unknown scope '\(arg)'"
            }
            reply = "ok"
        case "toggle-group":
            guard let group = app.sections.first(where: { $0.title.lowercased() == arg.lowercased() }) else { return "error no group '\(arg)'" }
            app.toggleGroup(group.id)
            reply = "ok"
        case "mytab":
            guard let tab = MyIssuesTab(rawValue: arg.lowercased()) else { return "error unknown tab '\(arg)'" }
            app.setMyTab(tab); reply = "ok"
        case "layout":
            guard let l = ViewLayout(rawValue: arg.lowercased()) else { return "error layout list|board" }
            app.setLayout(l); reply = "ok"
        case "group":
            guard let g = IssueGrouping(rawValue: arg) else { return "error unknown grouping '\(arg)'" }
            app.display.grouping = g; reply = "ok"
        case "order":
            guard let o = IssueSort(rawValue: arg) else { return "error unknown ordering '\(arg)'" }
            app.display.ordering = o; reply = "ok"
        case "completed":
            guard let c = CompletedIssues(rawValue: arg) else { return "error unknown completed window '\(arg)'" }
            app.display.completed = c; reply = "ok"
        case "fields":
            // "fields priority,identifier,status,dueDate"
            let f = arg.split(separator: ",").compactMap { DisplayField(rawValue: String($0)) }
            app.display.fields = f; reply = "ok"
        case "display-reset": app.resetDisplay(); app.viewFilters[app.viewKey] = nil; reply = "ok"
        case "panel":
            // "panel filter" / "panel display" / "panel none": open the popovers the toolbar buttons open.
            app.filterPanelOpen = arg == "filter"
            app.displayPanelOpen = arg == "display"
            reply = "ok"
        case "filter":
            // "filter clear" | "filter <field> <option title>[/<option title>…]": toggles each option
            // the filter menu shows, as ticking them one after another does (INT-52: "filter source
            // Zendesk/Intercom/Front/Discord"). A title that itself holds "/" matches whole first.
            if arg == "clear" { app.viewFilter = ViewFilter(); reply = "ok"; break }
            let fp = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard fp.count == 2, let field = FilterCondition.Field(rawValue: fp[0]) else { return "error usage: filter <field> <option>[/<option>…]" }
            let options = app.filterOptions(field)
            func named(_ t: String) -> FilterOption? { options.first { $0.title.lowercased() == t.lowercased() } }
            let picked: [FilterOption]
            if let whole = named(fp[1]) { picked = [whole] } else {
                let parts = fp[1].components(separatedBy: "/").map { $0.trimmingCharacters(in: .whitespaces) }
                var found: [FilterOption] = []
                for p in parts {
                    guard let o = named(p) else { return "error no option '\(p)' for \(field.rawValue)" }
                    found.append(o)
                }
                picked = found
            }
            for o in picked { app.applyFilterOption(field, o) }
            reply = "ok"
        case "match":
            guard let m = ViewFilter.Match(rawValue: arg) else { return "error match all|any" }
            app.viewFilter.match = m; reply = "ok"
        case "select":
            // "select TNG-1,TNG-3" (exact set) | "select-add TNG-4" style via extend below.
            let ids = arg.split(separator: ",").compactMap { issueId(String($0)) }
            app.selection = ids; app.selectionAnchor = ids.first; app.focusedIssueId = ids.last; reply = "ok"
        case "click":
            // "click TNG-3 [cmd|shift]": what a click on that row does.
            let cp = arg.split(separator: " ").map(String.init)
            guard let id = cp.first.flatMap(issueId) else { return "error unknown issue" }
            let mod = cp.count > 1 ? cp[1] : ""
            if mod.isEmpty { app.clearSelection(); app.open(id) } else { app.select(id, extend: mod == "shift", toggle: mod == "cmd") }
            reply = "ok"
        case "focus":
            guard let id = issueId(arg) else { return "error unknown issue" }
            app.focusedIssueId = id; reply = "ok"
        case "drop":
            // "drop TNG-1,TNG-2 <section title> [before TNG-3]": a board drag onto that column.
            let dp = arg.components(separatedBy: " before ")
            let head = dp[0].split(separator: " ", maxSplits: 1).map(String.init)
            guard head.count == 2 else { return "error usage: drop <ids> <section> [before <id>]" }
            let ids = head[0].split(separator: ",").compactMap { issueId(String($0)) }
            guard let section = app.sections.first(where: { $0.title.lowercased() == head[1].lowercased() }) else { return "error no section '\(head[1])'" }
            app.drop(ids, into: section.id, before: dp.count > 1 ? issueId(dp[1]) : nil)
            reply = "ok"
        case "editor":
            // "editor <name> focus|blur|text|type <text>|select <loc> <len>|wrap bold|italic|code|strike|link [url]|slash [down|up|pick|close]"
            // Typed text takes \n for Return and \t for Tab. Nothing here sends key events.
            let ep = arg.split(separator: " ", maxSplits: 2).map(String.init)
            guard ep.count >= 2, let c = MarkdownEditorController.named(ep[0]), c.view != nil else { return "error no editor '\(ep.first ?? "")' on screen" }
            let rest = ep.count > 2 ? ep[2] : ""
            switch ep[1] {
            case "focus": c.focus()
            case "blur": c.blur()
            case "text": return c.text.replacingOccurrences(of: "\n", with: "\\n")
            case "type":
                for piece in rest.replacingOccurrences(of: "\\n", with: "\n").components(separatedBy: "\\t").enumerated() {
                    if piece.offset > 0, let v = c.view, let e = MarkdownEditing.indent(v.markdown, selection: v.selection, outdent: false) { v.applyEdit(e) }
                    c.type(piece.element)
                }
            case "select":
                let n = rest.split(separator: " ").compactMap { Int($0) }
                guard n.count == 2 else { return "error usage: editor <name> select <loc> <len>" }
                c.select(NSRange(location: n[0], length: n[1]))
            case "wrap":
                if rest == "underline" { c.underline(); return "ok" }
                guard let m = ["bold": "**", "italic": "*", "code": "`", "strike": "~~"][rest] else { return "error wrap bold|italic|code|strike|underline" }
                c.wrap(m)
            case "link": c.link(url: rest.isEmpty ? nil : rest)
            case "submit": c.view?.onSubmit?()
            case "attach":
                // "editor <name> attach <path>": the same upload a paste or drop runs.
                let url = URL(fileURLWithPath: (rest as NSString).expandingTildeInPath)
                guard let data = try? Data(contentsOf: url) else { return "error cannot read \(rest)" }
                guard MarkdownEditorController.uploader != nil else { return "error not connected" }
                c.attach(data, filename: url.lastPathComponent)
            case "slash":
                switch rest {
                case "down": c.moveHighlight(1)
                case "up": c.moveHighlight(-1)
                case "pick": c.pickHighlighted()
                case "close": c.closeSlash()
                case "": return c.slash.map { s in s.items.enumerated().map { ($0.offset == s.highlighted ? ">" : " ") + $0.element.title }.joined(separator: "|") } ?? "closed"
                default: return "error slash down|up|pick|close"
                }
            default: return "error unknown editor command '\(ep[1])'"
            }
            reply = "ok"
        case "project-tab":
            guard let t = ProjectTab(rawValue: arg) else { return "error project-tab overview|updates|issues" }
            app.projectTab = t; reply = "ok"
        case "save-view":
            guard app.saveAsView(name: arg) != nil else { return "error usage: save-view <name>" }
            reply = "ok"
        case "view-save": app.saveViewChanges(); reply = "ok"
        case "view-discard": app.discardViewChanges(); reply = "ok"
        case "create-project":
            // "create-project <name>|<status>|<TEAMKEY,…>"
            let f = arg.components(separatedBy: "|")
            let teams = f.count > 2 ? f[2].split(separator: ",").compactMap { app.workspace.team(forKey: String($0))?.id } : []
            let id = app.workspace.createProject(name: f[0], status: f.count > 1 ? ProjectStatus(rawValue: f[1]) ?? .planned : .planned, teamIds: teams)
            app.go(.project(id)); reply = "ok"
        case "project-dates", "project-status":
            // "project-dates <name>|<start or ->|<target or ->", "project-status <name>|<status>" (what a board drop does).
            let f = arg.components(separatedBy: "|")
            guard f.count >= 2, let p = app.workspace.projects.values.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error unknown project" }
            if command == "project-status" {
                guard let st = ProjectStatus(rawValue: f[1]) else { return "error unknown status" }
                app.workspace.updateProject(p.id, ["status": .string(st.rawValue)])
            } else {
                let v = { (s: String) -> JSON in s == "-" ? .null : .string(s) }
                app.workspace.updateProject(p.id, ["start_date": v(f[1]), "target_date": f.count > 2 ? v(f[2]) : .null])
            }
            reply = "ok"
        case "invite":
            // "invite <emails>|<role>|<TEAMKEY,…>": Settings › Members' form, then Send.
            let f = arg.components(separatedBy: "|")
            let form = app.inviteForm
            form.emails = f[0].replacingOccurrences(of: ";", with: "\n")
            form.role = f.count > 1 && !f[1].isEmpty ? f[1] : "member"
            form.teamIds = Set(f.count > 2 ? f[2].split(separator: ",").compactMap { app.workspace.team(forKey: String($0))?.id } : [])
            await form.send(app)
            if let e = form.error { return "error \(e)" }
            let r = form.result
            reply = "ok invited \(r?.invites.map(\.email).joined(separator: ",") ?? "") skipped \(r?.skipped.map { "\($0.email):\($0.reason)" }.joined(separator: ",") ?? "")"
        case "invite-link":
            // The newest result's link for one address (what "Copy link" copies).
            guard let link = app.inviteForm.result?.invites.first(where: { $0.email == arg.lowercased() })?.link else { return "error no link" }
            return link
        case "signout": app.signOut(); reply = "ok"
        case "signin-email":
            // "signin-email <server>|<email>": the connect screen's email path, up to "Send code".
            let f = arg.components(separatedBy: "|")
            guard f.count == 2 else { return "error usage: signin-email <server>|<email>" }
            let form = app.connectForm
            form.method = .email; form.reset(); form.server = f[0]; form.email = f[1]
            await form.sendCode()
            reply = form.error.map { "error \($0)" } ?? "ok \(form.notice ?? "")"
        case "signin-code":
            let form = app.connectForm
            form.code = arg
            await form.verify(app)
            reply = form.error.map { "error \($0)" } ?? (app.needsConnection ? "error still signed out" : "ok")
        case "project-icon", "project-label":
            // "project-icon <name>|<icon from the pack or ->", "project-label <name>|<label>" (toggles; creates the label if new).
            let ws = app.workspace
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let p = ws.projects.values.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error unknown project" }
            if command == "project-icon" {
                ws.updateProject(p.id, ["icon": .string(f[1] == "-" ? "" : f[1])])
            } else {
                let id = ws.projectLabels.values.first { $0.name.lowercased() == f[1].lowercased() }?.id
                    ?? ws.createProjectLabel(name: f[1], color: ProjectIconPicker.colors[ws.projectLabels.count % ProjectIconPicker.colors.count])
                ws.toggleProjectLabel(p.id, id)
            }
            reply = "ok"
        case "icon-picker":
            app.projectIconPickerOpen = arg != "close"; reply = "ok"
        case "show-milestone":
            // On the open project: what a click on a milestone row does.
            guard case .project(let pid) = app.destination,
                  let m = app.workspace.milestones(of: pid).first(where: { $0.name.lowercased() == arg.lowercased() }) else { return "error unknown milestone" }
            app.showMilestone(m.id); reply = "ok"
        case "set-milestone":
            // On the open or selected issues: "set-milestone <name>" (in the issue's project) or "set-milestone none".
            let ws = app.workspace
            for id in app.targetIssueIds {
                let m = ws.issues[id]?.projectId.flatMap { pid in ws.milestones(of: pid).first { $0.name.lowercased() == arg.lowercased() } }
                guard arg == "none" || m != nil else { return "error unknown milestone" }
                ws.setMilestone([id], m?.id)
            }
            reply = "ok"
        case "relate", "unrelate":
            // "relate blockedBy|blocking|related|duplicateOf <ID>" or "unrelate <ID>", on the open issue.
            let ws = app.workspace
            guard let me = app.openIssueId ?? app.focusedIssueId else { return "error no issue" }
            let rp = arg.split(separator: " ").map(String.init)
            if command == "unrelate" {
                guard let other = rp.first.flatMap(issueId) else { return "error unknown issue" }
                for r in ws.relations.values where (r.issueId == me && r.relatedIssueId == other) || (r.issueId == other && r.relatedIssueId == me) {
                    ws.removeRelation(r.id)
                }
                reply = "ok"; break
            }
            guard rp.count == 2, let kind = RelationPick(rawValue: rp[0]), let other = issueId(rp[1]) else { return "error usage: relate <kind> <ID>" }
            reply = kind.add(ws, issue: me, other: other) == nil ? "error exists" : "ok"
        case "set-project":
            // On the open or selected issues: "set-project <name>" or "set-project none".
            let ws = app.workspace
            let p = arg == "none" ? nil : ws.projects.values.first { $0.name.lowercased() == arg.lowercased() }
            guard arg == "none" || p != nil else { return "error unknown project" }
            ws.setProject(app.targetIssueIds, p?.id); reply = "ok"
        case "set-cycle":
            // "set-cycle <n>" (in the issue's own team) or "set-cycle none".
            let ws = app.workspace
            for id in app.targetIssueIds {
                guard let issue = ws.issues[id] else { continue }
                let c = Int(arg).flatMap { n in ws.cycles(team: issue.teamId).first { $0.number == n } }
                guard arg == "none" || c != nil else { return "error unknown cycle" }
                ws.setCycle([id], c?.id)
            }
            reply = "ok"
        case "subscribe", "unsubscribe":
            guard let id = app.openIssueId ?? app.focusedIssueId else { return "error no issue" }
            if command == "subscribe" { app.workspace.subscribe(id) } else { app.workspace.unsubscribe(id) }
            reply = "ok"
        case "inbox":
            // "inbox list" | "inbox open <n>" | "inbox read|unread|delete <n>" | "inbox all-read" | "inbox delete-read" (n from 1)
            let ws = app.workspace
            let items = ws.inbox()
            let ip = arg.split(separator: " ").map(String.init)
            let pick = ip.count > 1 ? Int(ip[1]).flatMap { items.indices.contains($0 - 1) ? items[$0 - 1] : nil } : nil
            switch ip.first {
            case "list":
                return items.enumerated().map { "\($0.offset + 1)\($0.element.isUnread ? "*" : " ") \($0.element.issueId.flatMap { ws.issues[$0] }.map(ws.identifier) ?? "-") \($0.element.sentence(in: ws))" }.joined(separator: " | ")
            case "open": guard let n = pick else { return "error no such notification" }; app.openNotification(n.id)
            case "read": guard let n = pick else { return "error no such notification" }; ws.markRead([n.id])
            case "unread": guard let n = pick else { return "error no such notification" }; ws.markUnread([n.id])
            case "delete": guard let n = pick else { return "error no such notification" }; ws.deleteNotifications([n.id])
            case "open-reply":
                // The newest notification about a reply in a thread (its data carries thread_id).
                guard let n = items.first(where: { $0.data["thread_id"] != nil }) else { return "error no reply notification" }
                app.openNotification(n.id)
            case "all-read": ws.markAllRead()
            case "delete-read": ws.deleteAllRead()
            default: return "error inbox list|open|read|unread|delete <n>|all-read|delete-read"
            }
            reply = "ok"
        // `copy-branch skip` is ⌥ held: copied, not started (GIT-30). Never the real clipboard.
        case "copy-branch": return app.copyBranchName(skipStart: arg == "skip") ?? "error no issue"
        case "copy-id": return app.copyIdentifier() ?? "error no issue"
        case "search":
            app.go(.search); app.searchQuery = arg; reply = "ok"
        case "project-layout":
            guard let l = ProjectLayout(rawValue: arg) else { return "error project-layout list|board|timeline" }
            app.projectLayout = l; reply = "ok"
        case "search-kind":
            guard let k = SearchKind(rawValue: arg) else { return "error search-kind issues|projects|views" }
            app.searchKind = k; reply = "ok"
        case "sections":
            // One line: "Title (count): KEY-1 KEY-2 | …" for the current view.
            let ws = app.workspace
            return app.sections.map { "\($0.title) (\($0.issues.count)): " + $0.issues.prefix(12).map { ws.identifier($0) }.joined(separator: " ") }.joined(separator: " | ")
        case "wait":
            try? await Task.sleep(for: .milliseconds(Int(arg) ?? 250))
            return "ok"
        case "hittest":
            // "hittest x y" in window points from the top-left: what a click there would reach.
            let nums = arg.split(separator: " ").compactMap { Double($0) }
            guard nums.count == 2, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil }),
                  let frameView = window.contentView?.superview else { return "error usage: hittest x y" }
            let p = NSPoint(x: nums[0], y: window.frame.height - nums[1])
            guard let hit = frameView.hitTest(p) else { return "none" }
            var chain: [String] = []
            var v: NSView? = hit
            while let view = v, chain.count < 4 { chain.append(String(describing: type(of: view))); v = view.superview }
            return "\(chain.joined(separator: " < ")) movesWindow=\(hit.mouseDownCanMoveWindow)"
        case "favorite":
            // favorite            toggles the open issue or current page
            // favorite move <title>|<index>   favorite remove <title>   favorite list
            let ws = app.workspace
            let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
            func find(_ t: String) -> Favorite? {
                app.sidebarFavorites.first { app.favoriteTitle($0).lowercased().hasPrefix(t.lowercased()) }
            }
            switch words.first ?? "" {
            case "":
                guard app.favoriteHere != nil else { return "error nothing to favorite here" }
                app.toggleFavoriteHere()
                reply = app.isFavoriteHere ? "on" : "off"
            case "list":
                return app.sidebarFavorites.map { app.favoriteTitle($0) }.joined(separator: "|")
            case "move":
                let p = (words.count > 1 ? words[1] : "").split(separator: "|").map(String.init)
                guard p.count == 2, let f = find(p[0]), let i = Int(p[1]) else { return "error usage: favorite move <title>|<index>" }
                ws.moveFavorite(f.id, to: i)
                reply = "ok"
            case "remove":
                guard words.count > 1, let f = find(words[1]) else { return "error no such favorite" }
                ws.toggleFavorite(f.kind, f.targetId)
                reply = "ok"
            case "open":
                guard words.count > 1, let f = find(words[1]) else { return "error no such favorite" }
                app.open(favorite: f)
                reply = "ok"
            default: return "error usage: favorite [list|move|remove|open]"
            }
        case "thread":
            // thread list | thread <n> reply <body> | thread <n> follow | thread <n> open | thread close
            // <n>: 1-based top-level comment of the open issue (or the inbox's selected issue).
            let ws = app.workspace
            let inboxIssue = app.inboxSelection.flatMap { ws.notifications[$0]?.issueId }
            guard let issueId = app.openIssueId ?? (app.destination == .inbox ? inboxIssue : nil) else { return "error no issue open" }
            let roots = ws.topLevelComments(issueId)
            let words = arg.split(separator: " ", maxSplits: 2).map(String.init)
            if words.first == "list" {
                return roots.enumerated().map { i, c in
                    "\(i + 1):\(ws.author(c.userId, agent: c.agentId)?.signature ?? "?")(\(ws.replies(to: c.id).count) replies\(ws.followsThread(c.id) ? ", following" : ""))"
                }.joined(separator: "|")
            }
            if words.first == "close" { app.replyingTo = nil; reply = "ok"; break }
            guard let n = words.first.flatMap(Int.init), (1...roots.count).contains(n), words.count > 1 else {
                return "error usage: thread list|close|<n> reply <body>|<n> follow|<n> open"
            }
            let root = roots[n - 1]
            switch words[1] {
            case "reply":
                guard words.count > 2 else { return "error missing body" }
                reply = ws.reply(to: root.id, body: words[2]) ?? "error"
            case "follow": ws.toggleThreadFollow(root.id); reply = ws.followsThread(root.id) ? "following" : "not following"
            case "open": app.replyingTo = root.id; reply = "ok"
            case "edit", "edit-reply", "delete":
                // thread <n> edit <body> | thread <n> edit-reply <i>|<body> | thread <n> delete [<i>]  (<i>: 1-based reply)
                var target = root
                var body = words.count > 2 ? words[2] : ""
                if words[1] == "edit-reply" || (words[1] == "delete" && !body.isEmpty) {
                    let p = body.split(separator: "|", maxSplits: 1).map(String.init)
                    let rs = ws.replies(to: root.id)
                    guard let i = p.first.flatMap(Int.init), (1...max(1, rs.count)).contains(i), i <= rs.count else { return "error no such reply" }
                    target = rs[i - 1]
                    body = p.count > 1 ? p[1] : ""
                }
                if words[1] == "delete" {
                    guard ws.canDelete(target) else { return "error not allowed" }
                    ws.deleteComment(target.id)
                    reply = "deleted"
                } else if body == "-" {
                    // Opens the in-place editor instead of saving, for a capture.
                    guard ws.canEdit(target) else { return "error not the author" }
                    app.editingCommentId = target.id
                    reply = "editing"
                } else {
                    guard ws.canEdit(target) else { return "error not the author" }
                    ws.editComment(target.id, body: body)
                    reply = ws.comments[target.id]?.body == body ? "edited" : "error unchanged"
                }
            default: return "error unknown thread action"
            }
        case "team-menu":
            // Shows (or hides with -) a team row's "…" button, which normally appears on hover.
            if arg == "-" {
                app.teamMenuOpen = nil
            } else {
                guard let team = app.workspace.teams.values.first(where: { $0.key.lowercased() == arg.lowercased() }) else { return "error unknown team" }
                app.teamMenuOpen = team.id
            }
            reply = "ok"
        case "state":
            return state()
        default:
            // Verbs added by feature areas live in Automation+<Area>.swift (see AutomationAreas.swift).
            if let r = await areaVerb(command, arg) {
                try? await Task.sleep(for: .milliseconds(120))
                return r
            }
            return "error unknown command '\(command)'"
        }
        // Let SwiftUI and the table apply the change before the next command (or a screenshot).
        try? await Task.sleep(for: .milliseconds(120))
        return reply
    }

    private func issueId(_ ident: String) -> String? {
        let ws = app.workspace
        return ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }?.id
    }

    /// Settings changes, through the same workspace calls the Settings page makes.
    ///   create-team <KEY> <name…> [copy <KEY>]      pr-rule <KEY> <stage> none|default|<status name>
    ///   add-state <KEY> <type> <name…>              rename-state <KEY> <old>|<new>
    ///   move-state <KEY> <name>|up|down             delete-state <KEY> <name>|<move-to name>
    ///   team-set <KEY> <field> <value>              states <KEY>  (lists statuses in workflow order)
    private func settings(_ command: String, _ arg: String) -> String {
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let first = words.first else { return "error missing team key" }
        let rest = words.count > 1 ? words[1] : ""
        if command == "create-team" {
            var name = rest
            var source: String?
            if let r = name.range(of: " copy ", options: .backwards) {
                guard let t = ws.team(forKey: String(name[r.upperBound...])) else { return "error unknown source team" }
                source = t.id
                name = String(name[..<r.lowerBound])
            }
            guard TeamKey.isValid(first), ws.team(forKey: first) == nil, !name.isEmpty else { return "error invalid or taken key, or empty name" }
            let id = source.map { ws.createTeam(key: first, name: name, copying: $0) } ?? ws.createTeam(key: first, name: name)
            app.go(.settings(.team(id)))
            return "ok"
        }
        guard let team = ws.team(forKey: first) else { return "error unknown team '\(first)'" }
        func state(_ name: String) -> WorkflowState? {
            ws.workflowStates(team.id).first { $0.name.lowercased() == name.trimmingCharacters(in: .whitespaces).lowercased() }
        }
        switch command {
        case "states":
            return ws.workflowStates(team.id).map { "\($0.type.rawValue):\($0.name)(\(ws.issueCount(state: $0.id)))" }.joined(separator: ", ")
        case "pr-rule":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, Team.prStages.contains(p[0]) else { return "error usage: pr-rule KEY <stage> none|default|<status>" }
            switch p[1].lowercased() {
            case "none": ws.setPRRule(team: team.id, stage: p[0], stateId: nil)
            case "default": ws.setPRRule(team: team.id, stage: p[0], stateId: nil, useDefault: true)
            default:
                guard let st = state(p[1]) else { return "error unknown status" }
                ws.setPRRule(team: team.id, stage: p[0], stateId: st.id)
            }
        case "add-state":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let type = StateType(rawValue: p[0]) else { return "error usage: add-state KEY <type> <name>" }
            _ = ws.createState(team: team.id, name: p[1], type: type)
        case "rename-state":
            let p = rest.split(separator: "|").map(String.init)
            guard p.count == 2, let st = state(p[0]) else { return "error usage: rename-state KEY <old>|<new>" }
            ws.updateState(st.id, name: p[1])
        case "move-state":
            let p = rest.split(separator: "|").map(String.init)
            guard p.count == 2, let st = state(p[0]) else { return "error usage: move-state KEY <name>|up|down" }
            ws.moveState(st.id, by: p[1] == "up" ? -1 : 1)
        case "delete-state":
            let p = rest.split(separator: "|").map(String.init)
            guard p.count == 2, let st = state(p[0]), let to = state(p[1]) else { return "error usage: delete-state KEY <name>|<move-to>" }
            guard ws.canDeleteState(st.id) else { return "error last status in its category" }
            ws.deleteState(st.id, moveTo: to.id)
        case "team-set":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2 else { return "error usage: team-set KEY <field> <value>" }
            let value: JSON = switch p[1] {
            case "true": .bool(true)
            case "false": .bool(false)
            default: Int(p[1]).map { .number(Double($0)) } ?? .string(p[1])
            }
            ws.updateTeam(team.id, [p[0]: value])
        default: return "error unknown command"
        }
        return "ok"
    }

    private func state() -> String {
        let ws = app.workspace
        func ident(_ id: String?) -> Any { id.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? NSNull() }
        func key(_ id: String?) -> String { id.flatMap { ws.teams[$0]?.key } ?? "workspace" }
        let destination: String = switch app.destination {
        case .inbox: "inbox"
        case .myIssues: "mine"
        case .team(let id): key(id)
        case .triage(let id): "\(key(id))/triage"
        case .cycles(let id): "\(key(id))/cycles"
        case .projects(let id): "\(key(id))/projects"
        case .views(let id): "\(key(id))/views"
        case .search: "search"
        case .cycle(let id): "cycle/\(ws.cycles[id]?.displayName ?? id)"
        case .project(let id): "project/\(ws.projects[id]?.name ?? id)"
        case .view(let id): "view/\(ws.views[id]?.name ?? id)"
        case .newView(let id): "\(key(id))/new-view"
        case .label(let id): "label/\(ws.labels[id].map(ws.labelPath) ?? id)"
        case .settings(.labels): "settings/labels"
        case .settings(.teams): "settings/teams"
        case .settings(.team(let id)): "settings/team/\(key(id))"
        case .settings(.members): "settings/members"
        case .settings(.integrations): "settings/integrations"
        case .settings(.services): "settings/services"
        case .settings(.advanced): "settings/advanced"
        case .settings(.preferences): "settings/preferences"
        case .settings(.account): "settings/account"
        case .settings(.security): "settings/security"
        case .settings(.workspaceSecurity): "settings/workspace-security"
        case .settings(.identity): "settings/identity"
        case .settings(.auditLog): "settings/audit-log"
        case .settings(.api): "settings/api"
        case .settings(.templates): "settings/templates"
        case .settings(.emoji): "settings/emoji"
        case .settings(.ai): "settings/ai"
        case .settings(.usage): "settings/usage"
        case .settings(.agent): "settings/agent"
        case .settings(.agentPersonal): "settings/agent-personalization"
        case .settings(.imports): "settings/import"
        case .settings(.workspace): "settings/workspace"
        case .settings(.notifications): "settings/notifications"
        case .drafts: "drafts"
        case .initiatives: "initiatives"
        case .initiative(let id): "initiative/\(ws.initiatives[id]?.name ?? id)"
        case .archive(let id): "\(key(id))/archive"
        case .teamHome(let id): "\(key(id))/home"
        case .home: "home"
        case .issueList(let ids): "issues/" + ids.split(separator: ",").compactMap { ws.issues[String($0)].map(ws.identifier) }.joined(separator: ",")
        case .user(let id): "user/\(ws.users[id]?.name ?? id)"
        case .documents: "documents/\(DocumentsUI.shared.tab.rawValue)"
        case .document(let id): "document/\(ws.documents[id]?.title ?? id)"
        case .automations(let id): id.map { "\(key($0))/automations" } ?? "automations"
        case .automation(let id): "automation/\(ws.automation(id)?.name ?? id)"
        case .customers: "customers"
        case .customer(let id): "customer/\(ws.customers[id]?.name ?? id)"
        case .settings(.automations): "settings/automations"
        case .settings(.agents): "settings/agents"
        case .settings(.projects): "settings/projects"
        case .settings(.releases): "settings/releases"
        case .settings(.asks): "settings/asks"
        case .releases: "releases"
        case .agentWork: "agent-work"
        case .activity: "agent-activity"
        case .agentActivity(let id): "agent-activity/\(ws.agent(id)?.name ?? id)"
        case .reviews: "reviews"
        case .pulse: "pulse"
        case .dashboard(let id): "dashboard/\(ws.dashboards[id]?.name ?? id)"
        case .settings(.pulse): "settings/pulse"
        case .settings(.codeReviews): "settings/code-reviews"
        case .settings(.mcpConnectors): "settings/mcp-connectors"
        case .pipeline(let id): "pipeline/\(ws.releasePipelines[id]?.name ?? id)/\(ReleasesUI.shared.tab.rawValue)"
        case .release(let id): "release/\(ws.releases[id]?.name ?? id)"
        }
        let palette: Any = app.palette.map { String(describing: $0).components(separatedBy: "(").first ?? "" } ?? NSNull()
        let dict: [String: Any] = [
            "destination": destination,
            "scope": String(describing: app.scope),
            "focused": ident(app.focusedIssueId),
            "focusedComment": app.focusedCommentId.flatMap { app.workspace.comments[$0] }.map { "\($0.id)\($0.parentId == nil ? "" : " in " + $0.parentId!)" } ?? NSNull(),
            "open": ident(app.openIssueId),
            "selection": app.selection.map { ident($0) },
            "palette": palette,
            "newIssue": app.newIssue != nil,
            "collapsedGroups": app.sections.filter { app.collapsedGroups.contains($0.id) }.map(\.title),
            "layout": app.display.layout.rawValue,
            "grouping": app.display.grouping.rawValue,
            "ordering": app.display.ordering.rawValue,
            "filters": app.viewFilter.conditions.map { let d = app.describe($0); return "\(d.field) \(d.op) \(d.value)" },
            "sections": app.sections.map(\.title),
            "myTab": app.myTab.rawValue,
            "projectTab": app.projectTab.rawValue,
            "viewHasChanges": app.viewHasChanges,
            "search": app.searchQuery,
            "panels": [app.filterPanelOpen ? "filter" : nil, app.displayPanelOpen ? "display" : nil].compactMap { $0 },
            "sync": String(describing: app.sync.status),
            "visibleIssues": app.visibleIssueIds.count,
            "tabs": app.tabs.indices.map { $0 == app.activeTab ? app.tabTitle(app.location) : app.tabTitle(app.tabs[$0].location) },
            "activeTab": app.activeTab + 1,
            "back": app.back.count,
            "help": KeyboardUI.shared.helpOpen,
            "chord": KeyboardUI.shared.parser.prefix ?? NSNull(),
            "forward": app.forward.count,
        ]
        let data = (try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys])) ?? Data()
        return String(decoding: data, as: UTF8.self)
    }

    /// "j", "cmd+k", "shift+x", "esc", "enter", "up", "down".
    static func parseKey(_ spec: String) -> (String, UInt16, NSEvent.ModifierFlags)? {
        var mods: NSEvent.ModifierFlags = []
        var parts = spec.lowercased().split(separator: "+").map(String.init)
        guard let last = parts.popLast() else { return nil }
        for m in parts {
            switch m {
            case "cmd", "command": mods.insert(.command)
            case "shift": mods.insert(.shift)
            case "opt", "option", "alt": mods.insert(.option)
            case "ctrl", "control": mods.insert(.control)
            default: return nil
            }
        }
        switch last {
        case "esc", "escape": return ("\u{1b}", 53, mods)
        case "enter", "return": return ("\r", 36, mods)
        case "up": return ("", 126, mods)
        case "down": return ("", 125, mods)
        case "backspace", "delete": return ("\u{7f}", 51, mods)
        case "left": return ("", 123, mods)
        case "right": return ("", 124, mods)
        case "space": return (" ", 49, mods)
        default:
            guard last.count == 1 else { return nil }
            return (last, UInt16.max, mods)
        }
    }
}
#endif
